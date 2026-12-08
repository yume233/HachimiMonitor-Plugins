use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelGroupFilter {
    Gemini,
    Claude,
    WorstGroup,
}

impl ModelGroupFilter {
    pub fn from_config(s: Option<&str>) -> Self {
        match s.unwrap_or("gemini").trim().to_ascii_lowercase().as_str() {
            "claude" | "3p" => Self::Claude,
            "worst_group" | "auto_max" => Self::WorstGroup,
            _ => Self::Gemini,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct QuotaBucket {
    pub group_name: String,
    pub used_fraction: f32,
    pub remaining_fraction: f32,
    pub reset_time: Option<String>,
    pub disabled: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct QuotaSnapshot {
    pub five_hour: Option<QuotaBucket>,
    pub weekly: Option<QuotaBucket>,
    pub source_label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WindowKind {
    FiveHour,
    Weekly,
}

pub fn parse_quota_json(
    raw: &str,
    filter: ModelGroupFilter,
    source_label: &str,
) -> Result<QuotaSnapshot, String> {
    let trimmed = raw.trim().trim_start_matches('\u{FEFF}').trim();
    if trimmed.is_empty() {
        return Err("empty JSON output".into());
    }

    let root = parse_json_possibly_ndjson(trimmed)?;
    let mut five_candidates: Vec<QuotaBucket> = Vec::new();
    let mut week_candidates: Vec<QuotaBucket> = Vec::new();

    collect_from_root(&root, &mut five_candidates, &mut week_candidates);

    let (five_hour, weekly) = pick_pair_by_filter(&five_candidates, &week_candidates, filter);

    if five_hour.is_none() && weekly.is_none() {
        return Err("no 5h or weekly quota buckets found in JSON".into());
    }

    Ok(QuotaSnapshot {
        five_hour,
        weekly,
        source_label: source_label.to_string(),
    })
}

fn parse_json_possibly_ndjson(trimmed: &str) -> Result<Value, String> {
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        return Ok(unwrap_embedded_result(val));
    }

    // Stream-json / NDJSON may emit multiple lines; scan from the last line backwards
    // for a line carrying quota groups/buckets or command_result.
    let mut last_valid: Option<Value> = None;
    for line in trimmed.lines().rev() {
        let l = line.trim().trim_start_matches('\u{FEFF}').trim();
        if l.is_empty() || !l.starts_with('{') {
            continue;
        }
        if let Ok(v) = serde_json::from_str::<Value>(l) {
            let unwrapped = unwrap_embedded_result(v);
            if has_quota_keys(&unwrapped) {
                return Ok(unwrapped);
            }
            if last_valid.is_none() {
                last_valid = Some(unwrapped);
            }
        }
    }

    last_valid.ok_or_else(|| "invalid JSON output from agy".to_string())
}

fn unwrap_embedded_result(val: Value) -> Value {
    if let Some(s) = val.get("result").and_then(|r| r.as_str())
        && let Ok(inner) = serde_json::from_str::<Value>(s.trim())
    {
        return inner;
    }
    val
}

fn has_quota_keys(v: &Value) -> bool {
    v.pointer("/command/data/groups").is_some()
        || v.pointer("/data/groups").is_some()
        || v.get("groups").is_some()
        || v.get("buckets").is_some()
        || v.get("five_hour").is_some()
        || v.get("5h").is_some()
        || v.get("weekly").is_some()
        || v.get("7d").is_some()
}

fn collect_from_root(
    root: &Value,
    five_out: &mut Vec<QuotaBucket>,
    week_out: &mut Vec<QuotaBucket>,
) {
    // 1. Official `agy usage --json` structure: command.data.groups[] / data.groups[] / groups[]
    let group_arrays = [
        root.pointer("/command/data/groups"),
        root.pointer("/data/groups"),
        root.pointer("/result/groups"),
        root.get("groups"),
    ];
    for arr_opt in group_arrays {
        if let Some(groups) = arr_opt.and_then(|v| v.as_array()) {
            for g in groups {
                let gname = extract_group_name(g);
                if let Some(buckets) = g.get("buckets").and_then(|b| b.as_array()) {
                    for b in buckets {
                        push_bucket_candidate(b, &gname, five_out, week_out);
                    }
                }
                // Some schemas nest windows directly under the group object
                collect_named_window_fields(g, &gname, five_out, week_out);
            }
        }
    }

    // 2. Direct `buckets` array at root / data / command.data
    let bucket_arrays = [
        root.pointer("/command/data/buckets"),
        root.pointer("/data/buckets"),
        root.get("buckets"),
    ];
    for arr_opt in bucket_arrays {
        if let Some(buckets) = arr_opt.and_then(|v| v.as_array()) {
            for b in buckets {
                let gname = extract_group_name(b);
                push_bucket_candidate(b, &gname, five_out, week_out);
            }
        }
    }

    // 3. Flat / custom JSON object fields (`five_hour`, `5h`, `weekly`, `7d`, etc.)
    collect_named_window_fields(root, "Default", five_out, week_out);
    if let Some(data) = root.get("data") {
        collect_named_window_fields(data, "Default", five_out, week_out);
    }
    if let Some(cmd_data) = root.pointer("/command/data") {
        collect_named_window_fields(cmd_data, "Default", five_out, week_out);
    }
}

fn extract_group_name(v: &Value) -> String {
    for key in [
        "name",
        "display_name",
        "displayName",
        "label",
        "group",
        "id",
    ] {
        if let Some(s) = v.get(key).and_then(|x| x.as_str()) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    "Default".to_string()
}

fn push_bucket_candidate(
    b: &Value,
    group_name: &str,
    five_out: &mut Vec<QuotaBucket>,
    week_out: &mut Vec<QuotaBucket>,
) {
    let window_str = b
        .get("window")
        .or_else(|| b.get("window_type"))
        .or_else(|| b.get("windowType"))
        .or_else(|| b.get("period"))
        .and_then(|v| v.as_str());
    let id_str = b
        .get("id")
        .or_else(|| b.get("name"))
        .or_else(|| b.get("label"))
        .and_then(|v| v.as_str());

    let Some(kind) = classify_window(window_str).or_else(|| classify_window(id_str)) else {
        return;
    };

    if let Some(bucket) = parse_bucket_metrics(b, group_name) {
        match kind {
            WindowKind::FiveHour => five_out.push(bucket),
            WindowKind::Weekly => week_out.push(bucket),
        }
    }
}

fn collect_named_window_fields(
    obj: &Value,
    group_name: &str,
    five_out: &mut Vec<QuotaBucket>,
    week_out: &mut Vec<QuotaBucket>,
) {
    for key in ["five_hour", "fiveHour", "5h", "5hour", "quota_5h"] {
        if let Some(sub) = obj.get(key)
            && let Some(bucket) = parse_bucket_metrics(sub, group_name)
        {
            five_out.push(bucket);
        }
    }
    for key in ["weekly", "week", "7d", "7day", "quota_weekly"] {
        if let Some(sub) = obj.get(key)
            && let Some(bucket) = parse_bucket_metrics(sub, group_name)
        {
            week_out.push(bucket);
        }
    }

    // Flat numeric shortcuts: 5h_used_pct / 5h_remaining_pct / weekly_used_pct / weekly_remaining_pct
    if let Some(pct) = get_f32(obj, &["5h_used_pct", "five_hour_used_pct"]) {
        let used = normalize_pct(pct);
        five_out.push(QuotaBucket {
            group_name: group_name.to_string(),
            used_fraction: used,
            remaining_fraction: (1.0 - used).clamp(0.0, 1.0),
            reset_time: get_str(obj, &["5h_reset_time", "five_hour_reset_time"]),
            disabled: false,
        });
    } else if let Some(pct) = get_f32(obj, &["5h_remaining_pct", "five_hour_remaining_pct"]) {
        let rem = normalize_pct(pct);
        five_out.push(QuotaBucket {
            group_name: group_name.to_string(),
            used_fraction: (1.0 - rem).clamp(0.0, 1.0),
            remaining_fraction: rem,
            reset_time: get_str(obj, &["5h_reset_time", "five_hour_reset_time"]),
            disabled: false,
        });
    }

    if let Some(pct) = get_f32(obj, &["weekly_used_pct", "7d_used_pct"]) {
        let used = normalize_pct(pct);
        week_out.push(QuotaBucket {
            group_name: group_name.to_string(),
            used_fraction: used,
            remaining_fraction: (1.0 - used).clamp(0.0, 1.0),
            reset_time: get_str(obj, &["weekly_reset_time", "7d_reset_time"]),
            disabled: false,
        });
    } else if let Some(pct) = get_f32(obj, &["weekly_remaining_pct", "7d_remaining_pct"]) {
        let rem = normalize_pct(pct);
        week_out.push(QuotaBucket {
            group_name: group_name.to_string(),
            used_fraction: (1.0 - rem).clamp(0.0, 1.0),
            remaining_fraction: rem,
            reset_time: get_str(obj, &["weekly_reset_time", "7d_reset_time"]),
            disabled: false,
        });
    }
}

fn parse_bucket_metrics(v: &Value, group_name: &str) -> Option<QuotaBucket> {
    if let Some(num) = v.as_f64() {
        let rem = normalize_fraction_or_pct(num as f32);
        return Some(QuotaBucket {
            group_name: group_name.to_string(),
            used_fraction: (1.0 - rem).clamp(0.0, 1.0),
            remaining_fraction: rem,
            reset_time: None,
            disabled: false,
        });
    }

    let disabled = v.get("disabled").and_then(|x| x.as_bool()).unwrap_or(false);
    let reset_time = get_str(
        v,
        &[
            "reset_time",
            "resetTime",
            "resets_at",
            "resetsAt",
            "reset_at",
        ],
    );

    let remaining_opt = if let Some(f) = get_f32(
        v,
        &[
            "remaining_fraction",
            "remainingFraction",
            "remaining_ratio",
            "remainingRatio",
        ],
    ) {
        Some(normalize_fraction_or_pct(f))
    } else if let Some(p) = get_f32(
        v,
        &[
            "remaining_pct",
            "remainingPct",
            "remaining_percentage",
            "remainingPercentage",
        ],
    ) {
        Some(normalize_pct(p))
    } else if let Some(u) = get_f32(v, &["used_fraction", "usedFraction", "used_ratio"]) {
        Some((1.0 - normalize_fraction_or_pct(u)).clamp(0.0, 1.0))
    } else if let Some(p) = get_f32(
        v,
        &["used_pct", "usedPct", "used_percentage", "usedPercentage"],
    ) {
        Some((1.0 - normalize_pct(p)).clamp(0.0, 1.0))
    } else if reset_time
        .as_deref()
        .is_some_and(|t| !is_epoch_placeholder(t))
    {
        // Proto3 JSON omits zero-valued `remaining_fraction: 0.0` when exhausted.
        Some(0.0)
    } else {
        None
    };

    let rem = remaining_opt?;
    Some(QuotaBucket {
        group_name: group_name.to_string(),
        used_fraction: (1.0 - rem).clamp(0.0, 1.0),
        remaining_fraction: rem,
        reset_time,
        disabled,
    })
}

fn classify_window(raw: Option<&str>) -> Option<WindowKind> {
    let s = raw?.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    if s == "5h"
        || s == "5hr"
        || s == "5hour"
        || s == "5_hour"
        || s == "five_hour"
        || s.contains("5h")
        || s.contains("5_hour")
        || s.contains("5-hour")
        || s.contains("five_hour")
        || s.contains("five-hour")
    {
        return Some(WindowKind::FiveHour);
    }
    if s == "weekly"
        || s == "week"
        || s == "7d"
        || s == "7day"
        || s.contains("weekly")
        || s.contains("7d")
        || s.contains("7_day")
        || s.contains("7-day")
    {
        return Some(WindowKind::Weekly);
    }
    None
}

fn group_matches_filter(group_name: &str, filter: ModelGroupFilter) -> bool {
    let g = group_name.to_ascii_lowercase();
    match filter {
        ModelGroupFilter::Gemini => g.contains("gemini"),
        ModelGroupFilter::Claude => {
            g.contains("claude") || g.contains("anthropic") || g.contains("3p") || g.contains("gpt")
        }
        ModelGroupFilter::WorstGroup => true,
    }
}

/// Picks a consistent (5h, weekly) bucket pair belonging to the SAME model group so
/// A5H and AWK never mix different pools (e.g. Gemini 5h + Claude Weekly).
fn pick_pair_by_filter(
    five_candidates: &[QuotaBucket],
    week_candidates: &[QuotaBucket],
    filter: ModelGroupFilter,
) -> (Option<QuotaBucket>, Option<QuotaBucket>) {
    let mut group_names: Vec<String> = Vec::new();
    for b in five_candidates.iter().chain(week_candidates.iter()) {
        if !group_names.contains(&b.group_name) {
            group_names.push(b.group_name.clone());
        }
    }
    if group_names.is_empty() {
        return (None, None);
    }

    let matching: Vec<&String> = group_names
        .iter()
        .filter(|name| group_matches_filter(name, filter))
        .collect();
    let pool: Vec<&String> = if matching.is_empty() {
        group_names.iter().collect()
    } else {
        matching
    };

    let best_group = match filter {
        ModelGroupFilter::WorstGroup => pool
            .into_iter()
            .max_by(|a, b| {
                let score = |g: &str| -> f32 {
                    five_candidates
                        .iter()
                        .chain(week_candidates.iter())
                        .filter(|x| x.group_name == g && !x.disabled)
                        .map(|x| x.used_fraction)
                        .fold(0.0f32, f32::max)
                };
                score(a)
                    .partial_cmp(&score(b))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .cloned(),
        _ => pool.into_iter().next().cloned(),
    };

    let Some(chosen) = best_group else {
        return (None, None);
    };

    let five = five_candidates
        .iter()
        .find(|b| b.group_name == chosen)
        .cloned();
    let week = week_candidates
        .iter()
        .find(|b| b.group_name == chosen)
        .cloned();
    (five, week)
}

fn get_f32(v: &Value, keys: &[&str]) -> Option<f32> {
    for k in keys {
        if let Some(num) = v.get(*k).and_then(|x| x.as_f64())
            && num.is_finite()
        {
            return Some(num as f32);
        }
    }
    None
}

fn get_str(v: &Value, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(s) = v.get(*k).and_then(|x| x.as_str()) {
            let t = s.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    None
}

fn normalize_fraction_or_pct(v: f32) -> f32 {
    if v > 1.0 && v <= 100.0 {
        (v / 100.0).clamp(0.0, 1.0)
    } else {
        v.clamp(0.0, 1.0)
    }
}

fn normalize_pct(v: f32) -> f32 {
    (v / 100.0).clamp(0.0, 1.0)
}

pub fn is_epoch_placeholder(ts: &str) -> bool {
    ts.trim().starts_with("1970-01-01")
}

/// Parses an ISO-8601 timestamp (`2026-12-08T18:30:00Z` or `+08:00`) into UTC Unix seconds.
pub fn parse_iso8601_utc_secs(ts: &str) -> Option<i64> {
    let s = ts.trim();
    if s.len() < 19 || is_epoch_placeholder(s) {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || (bytes.get(10) != Some(&b'T') && bytes.get(10) != Some(&b' '))
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return None;
    }

    let year: i64 = s[0..4].parse().ok()?;
    let month: i64 = s[5..7].parse().ok()?;
    let day: i64 = s[8..10].parse().ok()?;
    let hour: i64 = s[11..13].parse().ok()?;
    let min: i64 = s[14..16].parse().ok()?;
    let sec: i64 = s[17..19].parse().ok()?;

    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return None;
    }

    let rest = &s[19..];
    let tz_start = rest.find(['Z', 'z', '+', '-']);
    let offset_secs: i64 = match tz_start {
        None => 0,
        Some(idx) => {
            let tz = &rest[idx..];
            if tz.starts_with('Z') || tz.starts_with('z') {
                0
            } else if tz.len() >= 6 && tz.as_bytes()[3] == b':' {
                let sign = if tz.starts_with('-') { -1 } else { 1 };
                let oh: i64 = tz[1..3].parse().ok()?;
                let om: i64 = tz[4..6].parse().ok()?;
                sign * (oh * 3600 + om * 60)
            } else if tz.len() >= 5 {
                let sign = if tz.starts_with('-') { -1 } else { 1 };
                let oh: i64 = tz[1..3].parse().ok()?;
                let om: i64 = tz[3..5].parse().ok()?;
                sign * (oh * 3600 + om * 60)
            } else {
                0
            }
        }
    };

    let days = days_from_civil(year, month, day);
    Some(days * 86400 + hour * 3600 + min * 60 + sec - offset_secs)
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

pub fn format_reset_countdown(reset_time: Option<&str>) -> Option<String> {
    let raw = reset_time?;
    if is_epoch_placeholder(raw) {
        return Some("未开始计周期".into());
    }
    let target = parse_iso8601_utc_secs(raw)?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let diff = target - now;
    if diff <= 0 {
        return Some("即将重置".into());
    }
    let days = diff / 86400;
    let hours = (diff % 86400) / 3600;
    let mins = (diff % 3600) / 60;
    if days > 0 {
        Some(format!("{days}d{hours}h后重置"))
    } else if hours > 0 {
        Some(format!("{hours}h{mins}m后重置"))
    } else {
        Some(format!("{}m后重置", mins.max(1)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_official_agy_usage_json() {
        let json = r#"{
          "status": "SUCCESS",
          "command": {
            "data": {
              "groups": [
                {
                  "name": "Gemini",
                  "buckets": [
                    {
                      "id": "gemini-5h",
                      "window": "5h",
                      "remaining_fraction": 0.85,
                      "reset_time": "2026-12-08T18:30:00Z"
                    },
                    {
                      "id": "gemini-weekly",
                      "window": "weekly",
                      "remaining_fraction": 0.40,
                      "reset_time": "2026-12-14T00:00:00Z"
                    }
                  ]
                },
                {
                  "name": "Claude",
                  "buckets": [
                    {
                      "id": "claude-5h",
                      "window": "5h",
                      "remaining_fraction": 0.25,
                      "reset_time": "2026-12-08T17:00:00Z"
                    },
                    {
                      "id": "claude-weekly",
                      "window": "weekly",
                      "remaining_fraction": 0.70,
                      "reset_time": "2026-12-14T00:00:00Z"
                    }
                  ]
                }
              ]
            }
          }
        }"#;

        let worst = parse_quota_json(json, ModelGroupFilter::WorstGroup, "agy").unwrap();
        let f = worst.five_hour.unwrap();
        assert_eq!(f.group_name, "Claude");
        assert!((f.used_fraction - 0.75).abs() < 1e-4);
        let w = worst.weekly.unwrap();
        assert_eq!(w.group_name, "Claude");
        assert!((w.used_fraction - 0.30).abs() < 1e-4);

        let gem = parse_quota_json(json, ModelGroupFilter::Gemini, "agy").unwrap();
        assert_eq!(gem.five_hour.unwrap().group_name, "Gemini");
        assert_eq!(gem.weekly.unwrap().group_name, "Gemini");
    }

    #[test]
    fn parses_real_agy_usage_with_disabled_5h_bucket() {
        let real = r#"{"conversation_id":"","status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.5636596083641052,"reset_time":"2026-12-13T04:53:29Z"},{"id":"gemini-5h","window":"5h","remaining_fraction":0.950823187828064,"reset_time":"2026-12-08T11:47:05Z"}]},{"name":"Claude and GPT models","buckets":[{"id":"3p-weekly","window":"weekly","remaining_fraction":0,"reset_time":"2026-12-08T17:11:38Z"},{"id":"3p-5h","window":"5h","disabled":true,"remaining_fraction":1}]}]}}}"#;

        let gem = parse_quota_json(real, ModelGroupFilter::Gemini, "agy").unwrap();
        let g5 = gem.five_hour.unwrap();
        let gw = gem.weekly.unwrap();
        assert_eq!(g5.group_name, "Gemini Models");
        assert_eq!(gw.group_name, "Gemini Models");
        assert!((g5.remaining_fraction - 0.950823).abs() < 1e-4);
        assert!((gw.remaining_fraction - 0.563659).abs() < 1e-4);
        assert!(!g5.disabled);

        let claude = parse_quota_json(real, ModelGroupFilter::Claude, "agy").unwrap();
        let c5 = claude.five_hour.unwrap();
        let cw = claude.weekly.unwrap();
        assert_eq!(c5.group_name, "Claude and GPT models");
        assert!(c5.disabled);
        assert!((cw.used_fraction - 1.0).abs() < 1e-4);
    }

    #[test]
    fn handles_proto3_omitted_zero_remaining_fraction() {
        let json = r#"{
          "groups": [
            {
              "name": "Gemini",
              "buckets": [
                {
                  "id": "gemini-5h",
                  "window": "5h",
                  "reset_time": "2026-12-08T20:00:00Z"
                },
                {
                  "id": "gemini-weekly",
                  "window": "weekly",
                  "remaining_fraction": 0.5,
                  "reset_time": "2026-12-14T00:00:00Z"
                }
              ]
            }
          ]
        }"#;

        let parsed = parse_quota_json(json, ModelGroupFilter::Gemini, "agy").unwrap();
        let f = parsed.five_hour.unwrap();
        assert!((f.remaining_fraction - 0.0).abs() < 1e-4);
        assert!((f.used_fraction - 1.0).abs() < 1e-4);
    }

    #[test]
    fn parses_flat_snapshot_and_ndjson() {
        let flat = r#"{"five_hour":{"used_pct":22.5,"reset_time":"2026-12-08T19:00:00+08:00"},"weekly":{"remaining_pct":35}}"#;
        let parsed = parse_quota_json(flat, ModelGroupFilter::Gemini, "file").unwrap();
        assert!((parsed.five_hour.unwrap().used_fraction - 0.225).abs() < 1e-4);
        assert!((parsed.weekly.unwrap().used_fraction - 0.65).abs() < 1e-4);

        let ndjson = "{\"type\":\"init\"}\n{\"type\":\"command_result\",\"command\":{\"data\":{\"groups\":[{\"name\":\"Gemini\",\"buckets\":[{\"window\":\"5h\",\"remaining_fraction\":0.9},{\"window\":\"weekly\",\"remaining_fraction\":0.8}]}]}}}\n";
        let nd = parse_quota_json(ndjson, ModelGroupFilter::Gemini, "agy").unwrap();
        assert!((nd.five_hour.unwrap().used_fraction - 0.1).abs() < 1e-4);
        assert!((nd.weekly.unwrap().used_fraction - 0.2).abs() < 1e-4);
    }

    #[test]
    fn parses_iso8601_with_offset() {
        let utc = parse_iso8601_utc_secs("2026-12-08T10:00:00Z").unwrap();
        let cst = parse_iso8601_utc_secs("2026-12-08T18:00:00+08:00").unwrap();
        assert_eq!(utc, cst);
        assert!(parse_iso8601_utc_secs("1970-01-01T00:00:00Z").is_none());
    }

    #[test]
    fn strips_utf8_bom_from_json() {
        let bom_json = "\u{FEFF}{\"five_hour\":{\"remaining_fraction\":0.4},\"weekly\":{\"remaining_fraction\":0.2}}";
        let parsed = parse_quota_json(bom_json, ModelGroupFilter::Gemini, "file").unwrap();
        assert!((parsed.five_hour.unwrap().used_fraction - 0.6).abs() < 1e-4);
        assert!((parsed.weekly.unwrap().used_fraction - 0.8).abs() < 1e-4);
    }
}
