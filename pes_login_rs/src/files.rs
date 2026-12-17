use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const BACKUP_ID_DIR: &str = "backup-id";
pub const NO_HERO_DIR: &str = "no-hero";
pub const FOUND_HERO_DIR: &str = "found-hero";
pub const TIMEOUT_DIR: &str = "timeout";
pub const FAST_RANDOM_DIR: &str = "fast-random";
pub const FILE_ERROR_DIR: &str = "file-error";
pub const RUN_FILE_DIR: &str = "run-file";
pub const RANDOM_FAIL_DIR: &str = "random-fail";
pub const LOGIN_FAILED_DIR: &str = "login-failed";
pub const CHECK_COIN_DIR: &str = "check-coin";

pub struct FileQueue {
    in_use: Mutex<HashSet<String>>,
}

impl FileQueue {
    pub fn new() -> Self {
        Self {
            in_use: Mutex::new(HashSet::new()),
        }
    }

    pub fn count_queue(&self, input_dir: &str) -> usize {
        let Ok(rd) = std::fs::read_dir(input_dir) else {
            return 0;
        };
        rd.flatten()
            .filter(|e| {
                let p = e.path();
                p.is_file()
                    && p.extension()
                        .and_then(|s| s.to_str())
                        .map(|s| s.eq_ignore_ascii_case("dat"))
                        .unwrap_or(false)
                    && !p
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .starts_with("_push_")
            })
            .count()
    }

    pub fn pick_next(&self, input_dir: &str) -> Option<(PathBuf, String)> {
        let mut in_use = self.in_use.lock().unwrap();
        let _ = std::fs::create_dir_all(input_dir);
        for attempt in 0..2 {
            let mut files: Vec<PathBuf> = std::fs::read_dir(input_dir)
                .ok()
                .map(|rd| {
                    rd.flatten()
                        .map(|e| e.path())
                        .filter(|p| {
                            p.is_file()
                                && p.extension()
                                    .and_then(|s| s.to_str())
                                    .map(|s| s.eq_ignore_ascii_case("dat"))
                                    .unwrap_or(false)
                                && !p
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("")
                                    .starts_with("_push_")
                        })
                        .collect()
                })
                .unwrap_or_default();
            files.sort();

            for f in files {
                let Some(name) = f.file_name().and_then(|s| s.to_str()).map(String::from) else {
                    continue;
                };
                if in_use.contains(&name) {
                    continue;
                }
                in_use.insert(name.clone());
                let _ = safe_copy(&f, &Path::new(RUN_FILE_DIR).join(&name));
                return Some((f, name));
            }

            if attempt == 0 {
                let moved = move_timeout_to_input_locked(input_dir, &in_use);
                if moved == 0 {
                    break;
                }
            }
        }
        None
    }

    pub fn release(&self, name: &str) {
        if name.is_empty() {
            return;
        }
        let mut in_use = self.in_use.lock().unwrap();
        in_use.remove(name);
        let run_path = Path::new(RUN_FILE_DIR).join(name);
        let _ = std::fs::remove_file(run_path);
    }
}

fn move_timeout_to_input_locked(input_dir: &str, in_use: &HashSet<String>) -> usize {
    let src_dir = Path::new(TIMEOUT_DIR);
    if !src_dir.is_dir() {
        return 0;
    }
    let _ = std::fs::create_dir_all(input_dir);
    let mut moved = 0usize;
    if let Ok(rd) = std::fs::read_dir(src_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_file() {
                continue;
            }
            if !p
                .extension()
                .and_then(|s| s.to_str())
                .map(|s| s.eq_ignore_ascii_case("dat"))
                .unwrap_or(false)
            {
                continue;
            }
            let Some(name) = p.file_name().and_then(|s| s.to_str()).map(String::from) else {
                continue;
            };
            if in_use.contains(&name) {
                continue;
            }
            let dest = Path::new(input_dir).join(&name);
            if save_result(&p, &dest).is_ok() {
                moved += 1;
            }
        }
    }
    moved
}

pub fn move_login_success_to_input(login_success_dir: &str, input_dir: &str) -> usize {
    let src_dir = Path::new(login_success_dir);
    if !src_dir.is_dir() {
        return 0;
    }
    let _ = std::fs::create_dir_all(input_dir);
    let mut moved = 0usize;
    if let Ok(rd) = std::fs::read_dir(src_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_file() {
                continue;
            }
            let Some(name) = p.file_name() else {
                continue;
            };
            let dest = Path::new(input_dir).join(name);
            if save_result(&p, &dest).is_ok() {
                moved += 1;
            }
        }
    }
    moved
}

pub fn safe_copy(src: &Path, dest: &Path) -> std::io::Result<()> {
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::copy(src, dest)?;
    Ok(())
}

pub fn save_result(src: &Path, dest: &Path) -> std::io::Result<()> {
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    if dest.exists() {
        let _ = std::fs::remove_file(dest);
    }
    if std::fs::rename(src, dest).is_err() {
        std::fs::copy(src, dest)?;
        let _ = std::fs::remove_file(src);
    }
    Ok(())
}

pub fn extract_user_code(dat_path: &Path) -> Option<String> {
    let bytes = std::fs::read(dat_path).ok()?;
    let content = String::from_utf8_lossy(&bytes);
    let s = content.find('{')?;
    let e = content.rfind('}')?;
    if e < s {
        return None;
    }
    let val: serde_json::Value = serde_json::from_str(&content[s..=e]).ok()?;
    let uc = val.get("user_code")?.as_str()?.trim();
    if uc.is_empty() {
        None
    } else {
        Some(uc.to_string())
    }
}

pub fn strip_coin_tag(name: &str) -> String {
    let (stem, ext) = match name.rfind('.') {
        Some(i) => (&name[..i], &name[i..]),
        None => (name, ""),
    };
    let mut s = stem.to_string();
    // Strip leading `[123]-` or `[123]+`
    if let Some(rest) = s.strip_prefix('[') {
        if let Some(close) = rest.find(']') {
            if !rest[..close].is_empty() && rest[..close].chars().all(|c| c.is_ascii_digit()) {
                let after = rest[close + 1..].trim_start();
                if let Some(stripped) = after.strip_prefix('-').or_else(|| after.strip_prefix('+')) {
                    s = stripped.to_string();
                }
            }
        }
    }
    // Strip trailing `-[123]` or `+[123]`
    if let Some(open) = s.rfind('[') {
        if s.ends_with(']') && open > 0 {
            let inside = &s[open + 1..s.len() - 1];
            let prev = s.as_bytes()[open - 1];
            if !inside.is_empty()
                && inside.chars().all(|c| c.is_ascii_digit())
                && (prev == b'-' || prev == b'+')
            {
                s = s[..open - 1].to_string();
            }
        }
    }
    format!("{}{}", s, ext)
}

pub fn apply_coin_tag(name: &str, coin: Option<&str>) -> String {
    let base = strip_coin_tag(name);
    match coin.map(str::trim) {
        Some(c) if !c.is_empty() => format!("[{}]-{}", c, base),
        _ => base,
    }
}

pub fn carry_coin_tag(final_name: &str, check_coin: bool, coin: Option<&str>) -> String {
    if !check_coin {
        strip_coin_tag(final_name)
    } else {
        apply_coin_tag(final_name, coin)
    }
}

pub fn export_base_name(file_path: &Path, original_name: &str) -> String {
    let clean = strip_coin_tag(original_name);
    if let Some(uc) = extract_user_code(file_path) {
        return format!("{}.dat", uc);
    }
    let (stem, ext) = match clean.rfind('.') {
        Some(i) => (&clean[..i], &clean[i..]),
        None => (clean.as_str(), ""),
    };
    let tail = stem
        .rsplit('+')
        .next()
        .unwrap_or(stem)
        .rsplit('-')
        .next()
        .unwrap_or(stem)
        .trim();
    if tail.is_empty() {
        clean
    } else {
        format!("{}{}", tail, ext)
    }
}

pub fn export_final_name(file_path: &Path, original_name: &str, check_coin: bool, coin: Option<&str>) -> String {
    let base = export_base_name(file_path, original_name);
    carry_coin_tag(&base, check_coin, coin)
}
