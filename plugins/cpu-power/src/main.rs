use hachimi_plugin_sdk::{
    HostMetricsView, PluginActionResponse, PluginBarMetric, PluginCardAction, PluginHandler,
    PluginNotification, PluginNotifyLevel, PluginPollResponse, PluginPopoverCard, run_stdio_plugin,
};
use serde_json::Value;
use std::collections::BTreeMap;

struct CpuPowerPlugin {
    last_w: Option<f32>,
    peak_w: f32,
    sum_w: f64,
    samples: u64,
    tdp_w: f32,
    show_decimal: bool,
    alert_enabled: bool,
    alert_threshold_w: f32,
}

impl Default for CpuPowerPlugin {
    fn default() -> Self {
        Self {
            last_w: None,
            peak_w: 0.0,
            sum_w: 0.0,
            samples: 0,
            tdp_w: 105.0,
            show_decimal: false,
            alert_enabled: false,
            alert_threshold_w: 120.0,
        }
    }
}

impl CpuPowerPlugin {
    fn apply_config(&mut self, cfg: &BTreeMap<String, Value>) {
        if let Some(v) = cfg.get("tdp_w").and_then(|v| v.as_f64()) {
            self.tdp_w = (v as f32).clamp(35.0, 300.0);
        }
        if let Some(v) = cfg.get("show_decimal").and_then(|v| v.as_bool()) {
            self.show_decimal = v;
        }
        if let Some(v) = cfg.get("alert_enabled").and_then(|v| v.as_bool()) {
            self.alert_enabled = v;
        }
        if let Some(v) = cfg.get("alert_threshold_w").and_then(|v| v.as_f64()) {
            self.alert_threshold_w = (v as f32).clamp(45.0, 300.0);
        }
    }

    fn fmt_w(&self, w: f32) -> String {
        if self.show_decimal {
            format!("{w:.1}W")
        } else {
            format!("{w:.0}W")
        }
    }
}

impl PluginHandler for CpuPowerPlugin {
    fn on_config_changed(&mut self, config: &BTreeMap<String, Value>) {
        self.apply_config(config);
    }

    fn poll(
        &mut self,
        config: &BTreeMap<String, Value>,
        host_metrics: Option<&HostMetricsView>,
    ) -> PluginPollResponse {
        self.apply_config(config);
        let cur_w = host_metrics.and_then(|m| m.cpu_power_w);
        if let Some(w) = cur_w {
            self.last_w = Some(w);
            if w > self.peak_w {
                self.peak_w = w;
            }
            self.sum_w += w as f64;
            self.samples += 1;
        }

        let (val_str, ratio, heat, meta, spark) = match cur_w {
            Some(w) => {
                let ratio = (w / self.tdp_w).clamp(0.0, 1.0);
                let heat = ((ratio - 0.35) / 0.65).clamp(0.0, 1.0);
                let avg = if self.samples > 0 {
                    (self.sum_w / self.samples as f64) as f32
                } else {
                    w
                };
                let meta = format!(
                    "峰值 {} · 均值 {} · TDP {:.0}W",
                    self.fmt_w(self.peak_w),
                    self.fmt_w(avg),
                    self.tdp_w
                );
                (self.fmt_w(w), Some(ratio), heat, meta, Some(ratio * 100.0))
            }
            None => (
                "N/A".to_string(),
                Some(0.0),
                0.0,
                "等待 PawnIO RAPL 读数".to_string(),
                None,
            ),
        };

        let mut notifications = Vec::new();
        if self.alert_enabled
            && let Some(w) = cur_w
            && w >= self.alert_threshold_w
        {
            notifications.push(PluginNotification {
                title: "CPU 功耗偏高".into(),
                body: format!(
                    "当前 CPU 封装功耗 {w:.1}W，已超过设定阈值 {:.0}W",
                    self.alert_threshold_w
                ),
                level: PluginNotifyLevel::Warn,
            });
        }

        PluginPollResponse {
            metrics: vec![PluginBarMetric {
                id: "cpu_pkg_power".into(),
                label: "CPW".into(),
                display_name: "CPU 功耗".into(),
                value: val_str.clone(),
                heat,
                progress: None,
            }],
            cards: vec![PluginPopoverCard {
                id: "cpu_power_card".into(),
                title: "CPU 功耗".into(),
                headline: val_str,
                meta,
                progress: ratio,
                heat,
                sparkline_value: spark,
                actions: vec![
                    PluginCardAction {
                        id: "reset_peak".into(),
                        label: "重置峰值".into(),
                    },
                    PluginCardAction {
                        id: "copy".into(),
                        label: "复制".into(),
                    },
                    PluginCardAction {
                        id: "test_notify".into(),
                        label: "测试通知".into(),
                    },
                ],
            }],
            notifications,
        }
    }

    fn on_action(
        &mut self,
        _card_id: &str,
        action_id: &str,
        config: &BTreeMap<String, Value>,
    ) -> PluginActionResponse {
        self.apply_config(config);
        match action_id {
            "reset_peak" => {
                self.peak_w = self.last_w.unwrap_or(0.0);
                self.sum_w = self.last_w.unwrap_or(0.0) as f64;
                self.samples = if self.last_w.is_some() { 1 } else { 0 };
                PluginActionResponse {
                    message: Some("峰值与均值已重置".into()),
                    copy_text: None,
                    refresh_now: true,
                    notify: None,
                }
            }
            "copy" => {
                let summary = match self.last_w {
                    Some(w) => format!("CPU 功耗: {:.1}W (峰值 {:.1}W)", w, self.peak_w),
                    None => "CPU 功耗: N/A".into(),
                };
                PluginActionResponse {
                    message: Some("已复制到剪贴板".into()),
                    copy_text: Some(summary),
                    refresh_now: false,
                    notify: None,
                }
            }
            "test_notify" => {
                let body = match self.last_w {
                    Some(w) => format!("当前 CPU 封装功耗 {:.1}W，峰值 {:.1}W", w, self.peak_w),
                    None => "插件通知通道工作正常".into(),
                };
                PluginActionResponse {
                    message: Some("已发送桌面通知".into()),
                    copy_text: None,
                    refresh_now: false,
                    notify: Some(PluginNotification {
                        title: "CPU 功耗监控".into(),
                        body,
                        level: PluginNotifyLevel::Info,
                    }),
                }
            }
            _ => PluginActionResponse {
                message: Some("未知操作".into()),
                copy_text: None,
                refresh_now: false,
                notify: None,
            },
        }
    }
}

fn main() {
    run_stdio_plugin(CpuPowerPlugin::default());
}
