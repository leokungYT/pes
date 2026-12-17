use crate::config::AppConfig;
use crate::vision::{find_all_matches, PositionCache, Region, ScreenFrame, Template, TemplateBank};
use image::{GrayImage, ImageBuffer, Luma};
use std::collections::{HashMap, HashSet};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

const CREATE_NO_WINDOW: u32 = 0x08000000;

static OCR_LOCK: Mutex<()> = Mutex::new(());
static OCR_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn find_tesseract_exe() -> Option<String> {
    let candidates = [
        r"Tesseract-OCR\tesseract.exe",
        r"C:\Program Files\Tesseract-OCR\tesseract.exe",
        r"C:\Program Files (x86)\Tesseract-OCR\tesseract.exe",
        "tesseract.exe",
        "tesseract",
    ];
    for c in candidates {
        if Path::new(c).is_file() {
            return Some(c.to_string());
        }
        let ok = Command::new(c)
            .arg("--version")
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            return Some(c.to_string());
        }
    }
    None
}

pub fn read_screen_text(
    frame: &ScreenFrame,
    region: Option<Region>,
    serial: &str,
    debug_ocr: bool,
) -> String {
    let _guard = OCR_LOCK.lock().unwrap();
    let Some(tess) = find_tesseract_exe() else {
        return String::new();
    };

    let (x0, y0, cw, ch) = if let Some(r) = region {
        let x0 = r.x.min(frame.width.saturating_sub(1));
        let y0 = r.y.min(frame.height.saturating_sub(1));
        let cw = r.w.min(frame.width.saturating_sub(x0));
        let ch = r.h.min(frame.height.saturating_sub(y0));
        (x0, y0, cw, ch)
    } else {
        (0, 0, frame.width, frame.height)
    };
    if cw == 0 || ch == 0 {
        return String::new();
    }

    let mut crop: GrayImage = ImageBuffer::new(cw as u32, ch as u32);
    for y in 0..ch {
        let row = (y0 + y) * frame.width + x0;
        for x in 0..cw {
            crop.put_pixel(x as u32, y as u32, Luma([frame.gray[row + x]]));
        }
    }

    // Upscale 4x for crisp small-font OCR (matching login.py's 4x resize + --psm 7)
    let up = image::imageops::resize(
        &crop,
        (cw * 4) as u32,
        (ch * 4) as u32,
        image::imageops::FilterType::CatmullRom,
    );

    let seq = OCR_SEQ.fetch_add(1, Ordering::Relaxed);
    let safe_serial: String = serial
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();

    if debug_ocr {
        let _ = std::fs::create_dir_all("debug-ocr");
        let ts = chrono::Local::now().format("%Y%m%d_%H%M%S");
        let _ = crop.save(format!("debug-ocr/{}_{}_{}_raw.png", safe_serial, ts, seq));
        let _ = up.save(format!("debug-ocr/{}_{}_{}_up4x.png", safe_serial, ts, seq));
    }

    let tmp_path = std::env::temp_dir().join(format!("pes_ocr_{}_{}.png", safe_serial, seq));
    if up.save(&tmp_path).is_err() {
        return String::new();
    }

    let out = Command::new(&tess)
        .args([
            tmp_path.to_string_lossy().as_ref(),
            "stdout",
            "-l",
            "eng",
            "--psm",
            "7",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output();

    let _ = std::fs::remove_file(&tmp_path);

    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        _ => String::new(),
    }
}

pub fn read_coin_from_frame(frame: &ScreenFrame, serial: &str, debug_ocr: bool) -> u32 {
    let text = read_screen_text(
        frame,
        Some(Region {
            x: 52,
            y: 10,
            w: 106,
            h: 41,
        }),
        serial,
        debug_ocr,
    );
    let digits: String = text.chars().filter(|c| c.is_ascii_digit()).collect();
    digits.parse::<u32>().unwrap_or(0)
}

fn clean_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c.is_ascii_whitespace() {
            out.push(c.to_ascii_lowercase());
        }
    }
    out.trim().to_string()
}

pub fn is_hero_match(hero_name: &str, ocr_text: &str) -> bool {
    if hero_name.is_empty() || ocr_text.is_empty() {
        return false;
    }
    let mut cleaned_hero = clean_ascii(hero_name);
    let mut cleaned_ocr = clean_ascii(ocr_text);

    if cleaned_ocr.contains("aubamevang") {
        cleaned_ocr = cleaned_ocr.replace("aubamevang", "aubameyang");
    }
    if cleaned_hero.contains("aubamevang") {
        cleaned_hero = cleaned_hero.replace("aubamevang", "aubameyang");
    }

    if cleaned_hero.is_empty() || cleaned_ocr.len() < 3 {
        return false;
    }

    let skip: HashSet<&str> = [
        "de", "van", "der", "dos", "das", "del", "los", "la", "el", "al", "di", "da",
    ]
    .into_iter()
    .collect();

    let hero_words: Vec<&str> = cleaned_hero.split_whitespace().collect();
    let ocr_words: HashSet<&str> = cleaned_ocr.split_whitespace().collect();
    let required: Vec<&str> = hero_words
        .iter()
        .copied()
        .filter(|w| w.len() >= 3 && !skip.contains(w))
        .collect();

    if !required.is_empty() && required.iter().all(|w| ocr_words.contains(w)) {
        return true;
    }

    if hero_words.len() > 1 {
        let h_joined: String = cleaned_hero.chars().filter(|c| !c.is_whitespace()).collect();
        let o_joined: String = cleaned_ocr.chars().filter(|c| !c.is_whitespace()).collect();
        if o_joined.contains(&h_joined) {
            return true;
        }
    }
    false
}

pub fn parse_hero_config(config_list: &[String]) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for item in config_list {
        let s = item.trim();
        if s.is_empty() {
            continue;
        }
        let mut name = s.to_string();
        let mut req = 1usize;
        for sep in [':', '='] {
            if let Some(pos) = s.find(sep) {
                name = s[..pos].trim().to_string();
                let val = s[pos + 1..].trim().to_ascii_lowercase();
                let val = val.strip_prefix('x').unwrap_or(&val);
                if let Ok(n) = val.parse::<usize>() {
                    req = n.max(1);
                }
                break;
            }
        }
        if name.is_empty() {
            continue;
        }
        if let Some(&idx) = seen.get(&name) {
            out[idx].1 = req;
        } else {
            seen.insert(name.clone(), out.len());
            out.push((name, req));
        }
    }
    out
}

/// Returns:
/// - None => rejected (OCR matched, but none of the EXTAR_FIND images matched)
/// - Some(None) => accepted with original hero name
/// - Some(Some(custom_name)) => accepted with custom variant name
pub fn extar_img_confirm(
    frame: &ScreenFrame,
    hero_name: &str,
    cfg: &AppConfig,
    bank: &TemplateBank,
    pos_cache: &mut PositionCache,
    cache: &mut HashMap<String, Option<Option<String>>>,
) -> Option<Option<String>> {
    let Some(variants) = cfg.extar_variants(hero_name) else {
        return Some(None);
    };
    let ckey = hero_name.trim().to_ascii_lowercase();
    if let Some(cached) = cache.get(&ckey) {
        return cached.clone();
    }

    let mut missing = 0usize;
    for (fname, cname) in &variants {
        let rel = format!("extar/{}", fname);
        let Some(tmpl) = bank.get(&rel) else {
            missing += 1;
            continue;
        };
        if pos_cache.find(frame, &tmpl, &rel, cfg.extar_find_threshold).is_some() {
            let res = Some(cname.clone());
            cache.insert(ckey, res.clone());
            return res;
        }
    }
    if missing == variants.len() {
        return Some(None);
    }
    cache.insert(ckey, None);
    None
}

pub fn scan_find_img(frame: &ScreenFrame, cfg: &AppConfig) -> Vec<String> {
    let dir = PathBuf::from(&cfg.img_dir).join(&cfg.find_img_dir);
    let Ok(rd) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut entries: Vec<(String, PathBuf)> = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if !p.is_file() {
            continue;
        }
        let ext = p
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if matches!(ext.as_str(), "png" | "bmp" | "jpg" | "jpeg") {
            if let Some(stem) = p.file_stem().and_then(|s| s.to_str()) {
                if !stem.is_empty() {
                    entries.push((stem.to_string(), p));
                }
            }
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut found = Vec::new();
    for (name, path) in entries {
        if let Some(tmpl) = Template::load(&path) {
            let pts = find_all_matches(frame, &tmpl, cfg.find_img_threshold);
            if !pts.is_empty() {
                if pts.len() > 1 {
                    found.push(format!("{}x{}", name, pts.len()));
                } else {
                    found.push(name);
                }
            }
        }
    }
    found
}
