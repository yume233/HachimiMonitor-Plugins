use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct UserEnv {
    pub user_profile: Option<PathBuf>,
    pub app_data: Option<PathBuf>,
    pub local_app_data: Option<PathBuf>,
    pub path_entries: Vec<PathBuf>,
}

/// Discovers standard Windows user directories and PATH entries even when running inside
/// HachimiMonitor's sanitized plugin sandbox (which strips USERPROFILE/APPDATA/PATH).
pub fn discover_user_env() -> UserEnv {
    let mut env = UserEnv::default();

    // 1. Try HKCU Volatile Environment / Environment first (fast, non-spawning).
    if let Some(p) = reg_get_string(HKEY_CURRENT_USER, r"Volatile Environment", "USERPROFILE") {
        env.user_profile = Some(PathBuf::from(p));
    }
    if let Some(p) = reg_get_string(HKEY_CURRENT_USER, r"Volatile Environment", "APPDATA") {
        env.app_data = Some(PathBuf::from(p));
    }
    if let Some(p) = reg_get_string(HKEY_CURRENT_USER, r"Volatile Environment", "LOCALAPPDATA") {
        env.local_app_data = Some(PathBuf::from(p));
    }

    // 2. Fallback derivation from HACHIMI_PLUGIN_DATA_DIR and TEMP/TMP.
    if env.app_data.is_none()
        && let Ok(data_dir) = std::env::var("HACHIMI_PLUGIN_DATA_DIR")
    {
        // %APPDATA%\HachimiMonitor\HachimiMonitor\config\plugin_data\agy-quota
        let p = PathBuf::from(&data_dir);
        for anc in p.ancestors() {
            if anc
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("Roaming"))
            {
                env.app_data = Some(anc.to_path_buf());
                break;
            }
        }
    }

    if env.local_app_data.is_none()
        && let Ok(tmp) = std::env::var("TEMP").or_else(|_| std::env::var("TMP"))
    {
        let p = PathBuf::from(&tmp);
        if let Some(parent) = p.parent()
            && parent
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.eq_ignore_ascii_case("Local"))
        {
            env.local_app_data = Some(parent.to_path_buf());
        }
    }

    if env.user_profile.is_none() {
        if let Ok(up) = std::env::var("USERPROFILE") {
            env.user_profile = Some(PathBuf::from(up));
        } else if let Some(local) = env.local_app_data.as_ref() {
            // C:\Users\<user>\AppData\Local -> parent -> parent
            if let Some(user) = local.parent().and_then(|p| p.parent()) {
                env.user_profile = Some(user.to_path_buf());
            }
        } else if let Some(roaming) = env.app_data.as_ref()
            && let Some(user) = roaming.parent().and_then(|p| p.parent())
        {
            env.user_profile = Some(user.to_path_buf());
        }
    }

    if env.app_data.is_none()
        && let Some(up) = env.user_profile.as_ref()
    {
        env.app_data = Some(up.join("AppData").join("Roaming"));
    }
    if env.local_app_data.is_none()
        && let Some(up) = env.user_profile.as_ref()
    {
        env.local_app_data = Some(up.join("AppData").join("Local"));
    }

    // 3. Collect PATH entries from process PATH (if any), HKCU\Environment, and HKLM.
    let mut raw_paths = Vec::new();
    if let Ok(p) = std::env::var("PATH") {
        raw_paths.push(p);
    }
    if let Some(p) = reg_get_string(HKEY_CURRENT_USER, r"Environment", "Path") {
        raw_paths.push(p);
    }
    if let Some(p) = reg_get_string(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
        "Path",
    ) {
        raw_paths.push(p);
    }

    for chunk in raw_paths {
        for seg in chunk.split(';') {
            let expanded = expand_known_vars(seg.trim(), &env);
            if !expanded.is_empty() {
                let pb = PathBuf::from(expanded);
                if !env.path_entries.contains(&pb) {
                    env.path_entries.push(pb);
                }
            }
        }
    }

    env
}

pub fn find_agy_executable(custom_path: Option<&str>, env: &UserEnv) -> Option<PathBuf> {
    if let Some(raw) = custom_path {
        let trimmed = raw.trim().trim_matches('"');
        if !trimmed.is_empty() {
            let expanded = expand_known_vars(trimmed, env);
            let p = PathBuf::from(expanded);
            if p.is_file() {
                return Some(p);
            }
        }
    }

    const NAMES: [&str; 3] = ["agy.exe", "agy.cmd", "agy.bat"];

    for dir in &env.path_entries {
        for name in NAMES {
            let cand = dir.join(name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }

    let mut common_dirs: Vec<PathBuf> = Vec::new();
    if let Some(up) = &env.user_profile {
        common_dirs.push(up.join(".local").join("bin"));
        common_dirs.push(up.join(".antigravity").join("bin"));
        common_dirs.push(up.join(".gemini").join("antigravity").join("bin"));
        common_dirs.push(up.join("scoop").join("shims"));
        common_dirs.push(up.join(".cargo").join("bin"));
        common_dirs.push(up.join("bin"));
    }
    if let Some(local) = &env.local_app_data {
        common_dirs.push(local.join("Programs").join("antigravity-cli"));
        common_dirs.push(local.join("Programs").join("antigravity"));
        common_dirs.push(
            local
                .join("Programs")
                .join("antigravity")
                .join("resources")
                .join("bin"),
        );
        common_dirs.push(local.join("Microsoft").join("WinGet").join("Links"));
    }
    if let Some(roaming) = &env.app_data {
        common_dirs.push(roaming.join("npm"));
    }
    common_dirs.push(PathBuf::from(r"C:\Program Files\Antigravity"));
    common_dirs.push(PathBuf::from(r"C:\Program Files\Antigravity\bin"));

    for dir in common_dirs {
        for name in NAMES {
            let cand = dir.join(name);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }

    None
}

pub fn expand_known_vars(input: &str, env: &UserEnv) -> String {
    let mut out = input.to_string();
    if let Some(p) = &env.user_profile {
        out = replace_ci(&out, "%USERPROFILE%", &p.to_string_lossy());
    }
    if let Some(p) = &env.app_data {
        out = replace_ci(&out, "%APPDATA%", &p.to_string_lossy());
    }
    if let Some(p) = &env.local_app_data {
        out = replace_ci(&out, "%LOCALAPPDATA%", &p.to_string_lossy());
    }
    if let Ok(sr) = std::env::var("SystemRoot") {
        out = replace_ci(&out, "%SystemRoot%", &sr);
        out = replace_ci(&out, "%WINDIR%", &sr);
    }
    out
}

pub fn joined_path_env(env: &UserEnv) -> Option<String> {
    if env.path_entries.is_empty() {
        return None;
    }
    let joined = env
        .path_entries
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect::<Vec<_>>()
        .join(";");
    Some(joined)
}

pub fn is_batch_script(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"))
}

fn replace_ci(haystack: &str, needle: &str, replacement: &str) -> String {
    let lower_h = haystack.to_ascii_lowercase();
    let lower_n = needle.to_ascii_lowercase();
    let mut result = String::with_capacity(haystack.len());
    let mut pos = 0;
    while let Some(found) = lower_h[pos..].find(&lower_n) {
        result.push_str(&haystack[pos..pos + found]);
        result.push_str(replacement);
        pos += found + needle.len();
    }
    result.push_str(&haystack[pos..]);
    result
}

const HKEY_CURRENT_USER: isize = -0x7FFF_FFFF; // 0x80000001u32 as isize
const HKEY_LOCAL_MACHINE: isize = -0x7FFF_FFFE; // 0x80000002u32 as isize
const RRF_RT_REG_SZ: u32 = 0x0000_0002;
const RRF_RT_REG_EXPAND_SZ: u32 = 0x0000_0004;
const RRF_NOEXPAND: u32 = 0x1000_0000;

#[cfg(windows)]
#[link(name = "advapi32")]
unsafe extern "system" {
    fn RegGetValueW(
        hkey: isize,
        lpsubkey: *const u16,
        lpvalue: *const u16,
        dwflags: u32,
        pdwtype: *mut u32,
        pvdata: *mut core::ffi::c_void,
        pcbdata: *mut u32,
    ) -> i32;
}

#[cfg(windows)]
fn reg_get_string(root: isize, subkey: &str, value_name: &str) -> Option<String> {
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    let sub_w: Vec<u16> = std::ffi::OsStr::new(subkey)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let val_w: Vec<u16> = std::ffi::OsStr::new(value_name)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND;

    let mut bytes_needed: u32 = 0;
    let status = unsafe {
        RegGetValueW(
            root,
            sub_w.as_ptr(),
            val_w.as_ptr(),
            flags,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut bytes_needed,
        )
    };
    if status != 0 || bytes_needed < 2 {
        return None;
    }

    let mut buf: Vec<u16> = vec![0; (bytes_needed as usize).div_ceil(2)];
    let mut actual_bytes = (buf.len() * 2) as u32;
    let status2 = unsafe {
        RegGetValueW(
            root,
            sub_w.as_ptr(),
            val_w.as_ptr(),
            flags,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as *mut core::ffi::c_void,
            &mut actual_bytes,
        )
    };
    if status2 != 0 {
        return None;
    }

    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let s = OsString::from_wide(&buf[..end])
        .to_string_lossy()
        .trim()
        .to_string();
    if s.is_empty() { None } else { Some(s) }
}

#[cfg(not(windows))]
fn reg_get_string(_root: isize, _subkey: &str, _value_name: &str) -> Option<String> {
    None
}
