mod parser;
mod win_env;

use hachimi_plugin_sdk::{
    HostMetricsView, PluginActionResponse, PluginBarMetric, PluginCardAction, PluginHandler,
    PluginNotification, PluginNotifyLevel, PluginPollResponse, PluginPopoverCard, run_stdio_plugin,
};
use parser::{
    ModelGroupFilter, QuotaBucket, QuotaSnapshot, format_reset_countdown, parse_quota_json,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use win_env::{
    UserEnv, discover_user_env, expand_known_vars, find_agy_executable, is_batch_script,
    joined_path_env,
};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const CLI_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DisplayMode {
    UsedPct,
    RemainingPct,
}

impl DisplayMode {
    fn from_config(s: Option<&str>) -> Self {
        match s.unwrap_or("used_pct").trim().to_ascii_lowercase().as_str() {
            "remaining_pct" | "remaining" => Self::RemainingPct,
            _ => Self::UsedPct,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct PluginSettings {
    display_mode: DisplayMode,
    model_group: ModelGroupFilter,
    refresh_interval_s: u64,
    show_decimal: bool,
    alert_enabled: bool,
    alert_threshold_pct: f32,
    agy_path: String,
    json_file_path: String,
}

impl Default for PluginSettings {
    fn default() -> Self {
        Self {
            display_mode: DisplayMode::UsedPct,
            model_group: ModelGroupFilter::Gemini,
            refresh_interval_s: 60,
            show_decimal: false,
            alert_enabled: false,
            alert_threshold_pct: 85.0,
            agy_path: String::new(),
            json_file_path: String::new(),
        }
    }
}

impl PluginSettings {
    fn from_map(cfg: &BTreeMap<String, Value>) -> Self {
        let mut s = Self::default();
        if let Some(v) = cfg.get("display_mode").and_then(|v| v.as_str()) {
            s.display_mode = DisplayMode::from_config(Some(v));
        }
        if let Some(v) = cfg.get("model_group").and_then(|v| v.as_str()) {
            s.model_group = ModelGroupFilter::from_config(Some(v));
        }
        if let Some(v) = cfg.get("refresh_interval_s").and_then(|v| v.as_f64()) {
            s.refresh_interval_s = (v.round() as u64).clamp(15, 300);
        }
        if let Some(v) = cfg.get("show_decimal").and_then(|v| v.as_bool()) {
            s.show_decimal = v;
        }
        if let Some(v) = cfg.get("alert_enabled").and_then(|v| v.as_bool()) {
            s.alert_enabled = v;
        }
        if let Some(v) = cfg.get("alert_threshold_pct").and_then(|v| v.as_f64()) {
            s.alert_threshold_pct = (v as f32).clamp(50.0, 99.0);
        }
        if let Some(v) = cfg.get("agy_path").and_then(|v| v.as_str()) {
            s.agy_path = v.trim().to_string();
        }
        if let Some(v) = cfg.get("json_file_path").and_then(|v| v.as_str()) {
            s.json_file_path = v.trim().to_string();
        }
        s
    }

    fn source_changed(&self, other: &Self) -> bool {
        self.model_group != other.model_group
            || self.agy_path != other.agy_path
            || self.json_file_path != other.json_file_path
    }
}

#[derive(Debug)]
struct SharedWorkerState {
    settings: PluginSettings,
    snapshot: Option<QuotaSnapshot>,
    last_error: Option<String>,
    last_success: Option<Instant>,
    refresh_requested: bool,
    stop: bool,
}

struct WorkerHandle {
    shared: Arc<(Mutex<SharedWorkerState>, Condvar)>,
}

impl WorkerHandle {
    fn spawn() -> Self {
        let shared = Arc::new((
            Mutex::new(SharedWorkerState {
                settings: PluginSettings::default(),
                snapshot: None,
                last_error: Some("正在读取 AGY 额度...".into()),
                last_success: None,
                refresh_requested: true,
                stop: false,
            }),
            Condvar::new(),
        ));

        let worker_shared = Arc::clone(&shared);
        thread::Builder::new()
            .name("agy-quota-worker".into())
            .spawn(move || worker_loop(worker_shared))
            .ok();

        Self { shared }
    }

    fn update_settings(&self, next: PluginSettings) {
        let (lock, cvar) = &*self.shared;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        let need_refresh = st.settings.source_changed(&next);
        let interval_changed = st.settings.refresh_interval_s != next.refresh_interval_s;
        st.settings = next;
        if need_refresh {
            st.refresh_requested = true;
            cvar.notify_one();
        } else if interval_changed {
            cvar.notify_one();
        }
    }

    fn trigger_refresh(&self) {
        let (lock, cvar) = &*self.shared;
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        st.refresh_requested = true;
        cvar.notify_one();
    }

    fn read_state(&self) -> (Option<QuotaSnapshot>, Option<String>, Option<Instant>) {
        let (lock, _) = &*self.shared;
        let st = lock.lock().unwrap_or_else(|e| e.into_inner());
        (st.snapshot.clone(), st.last_error.clone(), st.last_success)
    }
}

impl Drop for WorkerHandle {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.stop = true;
            cvar.notify_one();
        }
    }
}

fn worker_loop(shared: Arc<(Mutex<SharedWorkerState>, Condvar)>) {
    let user_env = discover_user_env();
    let (lock, cvar) = &*shared;

    loop {
        let settings = {
            let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if st.stop {
                    return;
                }
                if st.refresh_requested {
                    st.refresh_requested = false;
                    break st.settings.clone();
                }
                let wait_dur = Duration::from_secs(st.settings.refresh_interval_s);
                let (guard, timeout_res) = cvar
                    .wait_timeout(st, wait_dur)
                    .unwrap_or_else(|e| e.into_inner());
                st = guard;
                if st.stop {
                    return;
                }
                if st.refresh_requested || timeout_res.timed_out() {
                    st.refresh_requested = false;
                    break st.settings.clone();
                }
            }
        };

        let result = fetch_quota_once(&settings, &user_env);
        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
        match result {
            Ok(snap) => {
                st.snapshot = Some(snap);
                st.last_error = None;
                st.last_success = Some(Instant::now());
            }
            Err(err) => {
                st.last_error = Some(err);
            }
        }
    }
}

fn fetch_quota_once(
    settings: &PluginSettings,
    user_env: &UserEnv,
) -> Result<QuotaSnapshot, String> {
    if !settings.json_file_path.is_empty() {
        let expanded = expand_known_vars(&settings.json_file_path, user_env);
        let path = PathBuf::from(&expanded);
        let raw = fs::read_to_string(&path)
            .map_err(|e| format!("读取快照文件失败 ({}): {e}", path.display()))?;
        return parse_quota_json(&raw, settings.model_group, "JSON文件");
    }

    let custom = if settings.agy_path.is_empty() {
        None
    } else {
        Some(settings.agy_path.as_str())
    };
    let exe = find_agy_executable(custom, user_env).ok_or_else(|| {
        "未找到 agy CLI（可安装 agy 或在配置中设置 agy_path / json_file_path）".to_string()
    })?;

    match run_agy_command(&exe, &["usage", "--json"], user_env) {
        Ok(out) => parse_quota_json(&out, settings.model_group, "agy"),
        Err(first_err) => {
            if let Ok(out) =
                run_agy_command(&exe, &["-p", "/usage", "--output-format", "json"], user_env)
                && let Ok(parsed) = parse_quota_json(&out, settings.model_group, "agy")
            {
                return Ok(parsed);
            }
            Err(first_err)
        }
    }
}

fn run_agy_command(exe: &Path, args: &[&str], user_env: &UserEnv) -> Result<String, String> {
    let is_batch = is_batch_script(exe);
    let mut cmd = if is_batch {
        let comspec = std::env::var("ComSpec").unwrap_or_else(|_| "cmd.exe".to_string());
        let mut c = Command::new(comspec);
        c.arg("/C").arg(exe).args(args);
        c
    } else {
        let mut c = Command::new(exe);
        c.args(args);
        c
    };

    cmd.current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    if let Some(up) = &user_env.user_profile {
        cmd.env("USERPROFILE", up);
        cmd.env("HOME", up);
    }
    if let Some(ad) = &user_env.app_data {
        cmd.env("APPDATA", ad);
    }
    if let Some(lad) = &user_env.local_app_data {
        cmd.env("LOCALAPPDATA", lad);
    }
    if is_batch {
        if let Some(path_str) = joined_path_env(user_env) {
            cmd.env("PATH", path_str);
        }
    } else {
        // Keep PATH minimal for native agy.exe so it does not spawn global MCP/git helper
        // tools (e.g. uvx, git) that allocate visible console windows on Windows 11.
        let sys32 = std::env::var("SystemRoot")
            .map(|sr| format!(r"{sr}\System32"))
            .unwrap_or_else(|_| r"C:\Windows\System32".to_string());
        cmd.env("PATH", sys32);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 agy 失败 ({}): {e}", exe.display()))?;

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    let out_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut r) = stdout_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });
    let err_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut r) = stderr_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });

    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if start.elapsed() >= CLI_TIMEOUT {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("agy 执行超时 (>{}s)", CLI_TIMEOUT.as_secs()));
                }
                thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("等待 agy 进程失败: {e}")),
        }
    };

    let stdout_bytes = out_handle.join().unwrap_or_default();
    let stderr_bytes = err_handle.join().unwrap_or_default();
    let stdout_str = String::from_utf8_lossy(&stdout_bytes).to_string();
    let stderr_str = String::from_utf8_lossy(&stderr_bytes).trim().to_string();

    if !status.success() {
        let detail = if !stderr_str.is_empty() {
            stderr_str
        } else if !stdout_str.trim().is_empty() {
            stdout_str.trim().to_string()
        } else {
            format!("退出码 {}", status.code().unwrap_or(-1))
        };
        return Err(format!("agy 返回错误: {detail}"));
    }

    Ok(stdout_str)
}

struct AgyQuotaPlugin {
    worker: WorkerHandle,
    settings: PluginSettings,
    alerted_5h: bool,
    alerted_weekly: bool,
}

impl AgyQuotaPlugin {
    fn new() -> Self {
        Self {
            worker: WorkerHandle::spawn(),
            settings: PluginSettings::default(),
            alerted_5h: false,
            alerted_weekly: false,
        }
    }

    fn apply_config(&mut self, cfg: &BTreeMap<String, Value>) {
        let next = PluginSettings::from_map(cfg);
        if next != self.settings {
            self.settings = next.clone();
            self.worker.update_settings(next);
        }
    }

    fn fmt_pct(&self, ratio: f32) -> String {
        let pct = (ratio.clamp(0.0, 1.0) * 100.0).clamp(0.0, 100.0);
        if self.settings.show_decimal {
            format!("{pct:.1}%")
        } else {
            format!("{pct:.0}%")
        }
    }

    fn heat_from_used(used_fraction: f32) -> f32 {
        // 0%..25% used -> 0.0 (cool), ~60% -> 0.5 (yellow), 95%..100% -> 1.0 (vivid red)
        ((used_fraction.clamp(0.0, 1.0) - 0.25) / 0.70).clamp(0.0, 1.0)
    }

    fn build_bar_metric(
        &self,
        id: &str,
        label: &str,
        display_name: &str,
        bucket: Option<&QuotaBucket>,
    ) -> PluginBarMetric {
        match bucket {
            Some(b) if b.disabled => PluginBarMetric {
                id: id.into(),
                label: label.into(),
                display_name: display_name.into(),
                value: "--".into(),
                heat: 0.0,
                progress: Some(0.0),
            },
            Some(b) => {
                let shown_ratio = match self.settings.display_mode {
                    DisplayMode::UsedPct => b.used_fraction,
                    DisplayMode::RemainingPct => b.remaining_fraction,
                };
                PluginBarMetric {
                    id: id.into(),
                    label: label.into(),
                    display_name: display_name.into(),
                    value: self.fmt_pct(shown_ratio),
                    heat: Self::heat_from_used(b.used_fraction),
                    progress: Some(shown_ratio.clamp(0.0, 1.0)),
                }
            }
            None => PluginBarMetric {
                id: id.into(),
                label: label.into(),
                display_name: display_name.into(),
                value: "N/A".into(),
                heat: 0.0,
                progress: Some(0.0),
            },
        }
    }

    fn build_popover_card(
        &self,
        id: &str,
        title: &str,
        bucket: Option<&QuotaBucket>,
        last_error: Option<&str>,
        last_success: Option<Instant>,
    ) -> PluginPopoverCard {
        let actions = vec![
            PluginCardAction {
                id: "refresh".into(),
                label: "立即刷新".into(),
            },
            PluginCardAction {
                id: "copy".into(),
                label: "复制摘要".into(),
            },
        ];

        match bucket {
            Some(b) if b.disabled => PluginPopoverCard {
                id: id.into(),
                title: title.into(),
                headline: "已暂停".into(),
                meta: format!("已触达周上限，当前窗口暂不适用 · {}", b.group_name),
                progress: Some(0.0),
                heat: 0.0,
                sparkline_value: None,
                actions,
            },
            Some(b) => {
                let headline = match self.settings.display_mode {
                    DisplayMode::UsedPct => format!("已用 {}", self.fmt_pct(b.used_fraction)),
                    DisplayMode::RemainingPct => {
                        format!("剩余 {}", self.fmt_pct(b.remaining_fraction))
                    }
                };
                let alt_part = match self.settings.display_mode {
                    DisplayMode::UsedPct => format!("剩余 {}", self.fmt_pct(b.remaining_fraction)),
                    DisplayMode::RemainingPct => format!("已用 {}", self.fmt_pct(b.used_fraction)),
                };
                let reset_part = format_reset_countdown(b.reset_time.as_deref())
                    .unwrap_or_else(|| "重置时间未知".into());
                let stale_or_err = if let Some(err) = last_error {
                    format!("缓存 · {}", short_hint(err, 20))
                } else if let Some(ts) = last_success {
                    let age_s = ts.elapsed().as_secs();
                    if age_s < 5 {
                        b.group_name.clone()
                    } else {
                        format!("{} · {}s前", b.group_name, age_s)
                    }
                } else {
                    b.group_name.clone()
                };

                let meta = format!("{alt_part} · {reset_part} · {stale_or_err}");
                let heat = Self::heat_from_used(b.used_fraction);

                PluginPopoverCard {
                    id: id.into(),
                    title: title.into(),
                    headline,
                    meta,
                    progress: Some(b.used_fraction.clamp(0.0, 1.0)),
                    heat,
                    sparkline_value: Some((b.used_fraction * 100.0).clamp(0.0, 100.0)),
                    actions,
                }
            }
            None => {
                let meta = last_error
                    .map(|e| short_hint(e, 60))
                    .unwrap_or_else(|| "等待读取 agy 额度...".into());
                PluginPopoverCard {
                    id: id.into(),
                    title: title.into(),
                    headline: "N/A".into(),
                    meta,
                    progress: Some(0.0),
                    heat: 0.0,
                    sparkline_value: None,
                    actions,
                }
            }
        }
    }

    fn check_alert(
        settings: &PluginSettings,
        label: &str,
        bucket: Option<&QuotaBucket>,
        already_alerted: &mut bool,
    ) -> Option<PluginNotification> {
        let b = bucket?;
        if b.disabled {
            *already_alerted = false;
            return None;
        }
        let used_pct = b.used_fraction * 100.0;
        let threshold = settings.alert_threshold_pct;

        if !settings.alert_enabled {
            *already_alerted = false;
            return None;
        }

        if used_pct >= threshold {
            if !*already_alerted {
                *already_alerted = true;
                let reset = format_reset_countdown(b.reset_time.as_deref())
                    .unwrap_or_else(|| "等待周期重置".into());
                return Some(PluginNotification {
                    title: format!("{label}额度告急"),
                    body: format!(
                        "{} 已用 {used_pct:.0}%（剩余 {:.0}%），{reset}",
                        b.group_name,
                        b.remaining_fraction * 100.0
                    ),
                    level: if used_pct >= 95.0 {
                        PluginNotifyLevel::Error
                    } else {
                        PluginNotifyLevel::Warn
                    },
                });
            }
        } else if used_pct < (threshold - 5.0).max(0.0) {
            *already_alerted = false;
        }
        None
    }
}

fn short_hint(s: &str, max_chars: usize) -> String {
    let clean = s.replace(['\r', '\n'], " ");
    clean.trim().chars().take(max_chars).collect()
}

impl PluginHandler for AgyQuotaPlugin {
    fn on_config_changed(&mut self, config: &BTreeMap<String, Value>) {
        self.apply_config(config);
    }

    fn poll(
        &mut self,
        config: &BTreeMap<String, Value>,
        _host_metrics: Option<&HostMetricsView>,
    ) -> PluginPollResponse {
        self.apply_config(config);
        let (snap_opt, last_error, last_success) = self.worker.read_state();

        let five_b = snap_opt.as_ref().and_then(|s| s.five_hour.as_ref());
        let week_b = snap_opt.as_ref().and_then(|s| s.weekly.as_ref());

        let metrics = vec![
            self.build_bar_metric("agy_5h", "A5H", "AGY 5小时额度", five_b),
            self.build_bar_metric("agy_weekly", "AWK", "AGY 周额度", week_b),
        ];

        let cards = vec![
            self.build_popover_card(
                "agy_5h_card",
                "AGY 5小时额度",
                five_b,
                last_error.as_deref(),
                last_success,
            ),
            self.build_popover_card(
                "agy_weekly_card",
                "AGY 周额度",
                week_b,
                last_error.as_deref(),
                last_success,
            ),
        ];

        let mut notifications = Vec::new();
        if let Some(n) = Self::check_alert(&self.settings, "5小时", five_b, &mut self.alerted_5h)
        {
            notifications.push(n);
        }
        if let Some(n) = Self::check_alert(&self.settings, "周", week_b, &mut self.alerted_weekly)
        {
            notifications.push(n);
        }

        PluginPollResponse {
            metrics,
            cards,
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
            "refresh" => {
                self.worker.trigger_refresh();
                PluginActionResponse {
                    message: Some("正在刷新 AGY 额度...".into()),
                    copy_text: None,
                    refresh_now: true,
                    notify: None,
                }
            }
            "copy" => {
                let (snap_opt, last_error, _) = self.worker.read_state();
                let summary = match snap_opt {
                    Some(s) => {
                        let p5 = match s.five_hour {
                            Some(b) if b.disabled => {
                                format!("5h: 已暂停 ({})", b.group_name)
                            }
                            Some(b) => format!(
                                "5h: 已用 {} / 剩余 {} ({}, {})",
                                self.fmt_pct(b.used_fraction),
                                self.fmt_pct(b.remaining_fraction),
                                b.group_name,
                                format_reset_countdown(b.reset_time.as_deref())
                                    .unwrap_or_else(|| "未知重置".into())
                            ),
                            None => "5h: N/A".into(),
                        };
                        let pw = match s.weekly {
                            Some(b) => format!(
                                "周: 已用 {} / 剩余 {} ({}, {})",
                                self.fmt_pct(b.used_fraction),
                                self.fmt_pct(b.remaining_fraction),
                                b.group_name,
                                format_reset_countdown(b.reset_time.as_deref())
                                    .unwrap_or_else(|| "未知重置".into())
                            ),
                            None => "周: N/A".into(),
                        };
                        format!("AGY 额度 | {p5} | {pw}")
                    }
                    None => format!(
                        "AGY 额度暂不可用: {}",
                        last_error.unwrap_or_else(|| "无数据".into())
                    ),
                };
                PluginActionResponse {
                    message: Some("已复制额度摘要".into()),
                    copy_text: Some(summary),
                    refresh_now: false,
                    notify: None,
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
    run_stdio_plugin(AgyQuotaPlugin::new());
}
