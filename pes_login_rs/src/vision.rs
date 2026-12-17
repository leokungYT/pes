use image::GenericImageView;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone, Copy, Debug)]
pub struct Region {
    pub x: usize,
    pub y: usize,
    pub w: usize,
    pub h: usize,
}

pub struct ScreenFrame {
    pub width: usize,
    pub height: usize,
    pub gray: Vec<u8>,
    pub ii: Vec<u64>,
    pub ii2: Vec<u64>,
    pub w2: usize,
    pub h2: usize,
    pub gray2: Vec<u8>,
    pub w4: usize,
    pub h4: usize,
    pub gray4: Vec<u8>,
}

fn box_downsample_2x(src: &[u8], w: usize, h: usize) -> (usize, usize, Vec<u8>) {
    let nw = (w / 2).max(1);
    let nh = (h / 2).max(1);
    let mut dst = vec![0u8; nw * nh];
    for y in 0..nh {
        let sy = y * 2;
        let sy1 = (sy + 1).min(h - 1);
        for x in 0..nw {
            let sx = x * 2;
            let sx1 = (sx + 1).min(w - 1);
            let sum = src[sy * w + sx] as u32
                + src[sy * w + sx1] as u32
                + src[sy1 * w + sx] as u32
                + src[sy1 * w + sx1] as u32;
            dst[y * nw + x] = (sum >> 2) as u8;
        }
    }
    (nw, nh, dst)
}

fn build_integral(gray: &[u8], w: usize, h: usize) -> (Vec<u64>, Vec<u64>) {
    let stride = w + 1;
    let mut ii = vec![0u64; stride * (h + 1)];
    let mut ii2 = vec![0u64; stride * (h + 1)];
    for y in 0..h {
        let mut rsum = 0u64;
        let mut rsum2 = 0u64;
        let src_row = y * w;
        let dst_row = (y + 1) * stride;
        let prev_row = y * stride;
        for x in 0..w {
            let v = gray[src_row + x] as u64;
            rsum += v;
            rsum2 += v * v;
            ii[dst_row + x + 1] = ii[prev_row + x + 1] + rsum;
            ii2[dst_row + x + 1] = ii2[prev_row + x + 1] + rsum2;
        }
    }
    (ii, ii2)
}

impl ScreenFrame {
    pub fn from_rgba(w: usize, h: usize, rgba: &[u8]) -> Option<Self> {
        if w == 0 || h == 0 || rgba.len() < w * h * 4 {
            return None;
        }
        let mut gray = Vec::with_capacity(w * h);
        for px in rgba[..w * h * 4].chunks_exact(4) {
            let r = px[0] as u32;
            let g = px[1] as u32;
            let b = px[2] as u32;
            let y = ((77 * r + 150 * g + 29 * b) >> 8) as u8;
            gray.push(y);
        }
        let (ii, ii2) = build_integral(&gray, w, h);
        let (w2, h2, gray2) = box_downsample_2x(&gray, w, h);
        let (w4, h4, gray4) = box_downsample_2x(&gray2, w2, h2);
        Some(Self {
            width: w,
            height: h,
            gray,
            ii,
            ii2,
            w2,
            h2,
            gray2,
            w4,
            h4,
            gray4,
        })
    }

    pub fn from_encoded_bytes(bytes: &[u8]) -> Option<Self> {
        let img = image::load_from_memory(bytes).ok()?;
        let (w, h) = img.dimensions();
        let rgba = img.to_rgba8();
        Self::from_rgba(w as usize, h as usize, rgba.as_raw())
    }

    pub fn mean_std(&self) -> (f64, f64) {
        let n = self.gray.len() as f64;
        if n == 0.0 {
            return (0.0, 0.0);
        }
        let stride = self.width + 1;
        let idx = self.height * stride + self.width;
        let sum = self.ii[idx] as f64;
        let sum2 = self.ii2[idx] as f64;
        let mean = sum / n;
        let var = (sum2 / n - mean * mean).max(0.0);
        (mean, var.sqrt())
    }
}

fn build_zm(vals: &[u8]) -> (Vec<f32>, f32) {
    let n = vals.len();
    if n == 0 {
        return (Vec::new(), 0.0);
    }
    let sum: u64 = vals.iter().map(|&v| v as u64).sum();
    let mean = (sum as f64 / n as f64) as f32;
    let mut zm = Vec::with_capacity(n);
    let mut sq = 0.0f64;
    for &v in vals {
        let d = v as f32 - mean;
        zm.push(d);
        sq += (d as f64) * (d as f64);
    }
    (zm, sq.sqrt() as f32)
}

pub struct Template {
    pub w: usize,
    pub h: usize,
    pub gray_zm: Vec<f32>,
    pub gray_norm: f32,
    pub w2: usize,
    pub h2: usize,
    pub gray2_zm: Vec<f32>,
    pub gray2_norm: f32,
    pub w4: usize,
    pub h4: usize,
    pub gray4_zm: Vec<f32>,
    pub gray4_norm: f32,
}

impl Template {
    pub fn load(path: &Path) -> Option<Self> {
        let bytes = std::fs::read(path).ok()?;
        let img = image::load_from_memory(&bytes).ok()?;
        let (w_u, h_u) = img.dimensions();
        let w = w_u as usize;
        let h = h_u as usize;
        if w == 0 || h == 0 {
            return None;
        }
        let rgb_img = img.to_rgb8();
        let raw = rgb_img.as_raw();
        let mut gray_u8 = Vec::with_capacity(w * h);
        for px in raw.chunks_exact(3) {
            let y = ((77u32 * px[0] as u32 + 150u32 * px[1] as u32 + 29u32 * px[2] as u32) >> 8) as u8;
            gray_u8.push(y);
        }
        let (gray_zm, gray_norm) = build_zm(&gray_u8);
        let (w2, h2, g2) = box_downsample_2x(&gray_u8, w, h);
        let (gray2_zm, gray2_norm) = build_zm(&g2);
        let (w4, h4, g4) = box_downsample_2x(&g2, w2, h2);
        let (gray4_zm, gray4_norm) = build_zm(&g4);

        Some(Self {
            w,
            h,
            gray_zm,
            gray_norm,
            w2,
            h2,
            gray2_zm,
            gray2_norm,
            w4,
            h4,
            gray4_zm,
            gray4_norm,
        })
    }
}

pub struct TemplateBank {
    pub base_dir: PathBuf,
    cache: Mutex<HashMap<String, Option<Arc<Template>>>>,
}

impl TemplateBank {
    pub fn new(base_dir: PathBuf) -> Self {
        Self {
            base_dir,
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn resolve_path(&self, rel_or_path: &str) -> Option<PathBuf> {
        let p = PathBuf::from(rel_or_path);
        let candidates = if p.is_absolute() || rel_or_path.starts_with("img/") || rel_or_path.starts_with("img\\") {
            vec![p]
        } else {
            vec![self.base_dir.join(rel_or_path), p]
        };
        for cand in candidates {
            if cand.is_file() {
                return Some(cand);
            }
            let ext = cand.extension().and_then(|e| e.to_str()).unwrap_or("");
            let alt = if ext.eq_ignore_ascii_case("png") {
                cand.with_extension("bmp")
            } else {
                cand.with_extension("png")
            };
            if alt.is_file() {
                return Some(alt);
            }
        }
        None
    }

    pub fn get(&self, rel_or_path: &str) -> Option<Arc<Template>> {
        let mut guard = self.cache.lock().unwrap();
        if let Some(cached) = guard.get(rel_or_path) {
            return cached.clone();
        }
        let loaded = self
            .resolve_path(rel_or_path)
            .and_then(|full| Template::load(&full))
            .map(Arc::new);
        guard.insert(rel_or_path.to_string(), loaded.clone());
        loaded
    }

    #[allow(dead_code)]
    pub fn clear_cache(&self) {
        self.cache.lock().unwrap().clear();
    }
}

pub struct PositionCache {
    pub enabled: bool,
    pub margin: i32,
    mem: HashMap<String, (usize, usize)>,
}

impl PositionCache {
    pub fn new(enabled: bool, margin: i32) -> Self {
        Self {
            enabled,
            margin,
            mem: HashMap::new(),
        }
    }

    pub fn find(
        &mut self,
        screen: &ScreenFrame,
        tmpl: &Template,
        key: &str,
        threshold: f32,
    ) -> Option<(i32, i32, f32)> {
        if screen.width < tmpl.w || screen.height < tmpl.h || tmpl.gray_norm < 1e-5 {
            return None;
        }
        let max_x = screen.width - tmpl.w;
        let max_y = screen.height - tmpl.h;

        // 1) Fast ROI re-check around remembered position
        if self.enabled {
            if let Some(&(rx, ry)) = self.mem.get(key) {
                let x0 = (rx as i32 - self.margin).max(0) as usize;
                let y0 = (ry as i32 - self.margin).max(0) as usize;
                let x1 = (rx as i32 + self.margin).min(max_x as i32) as usize;
                let y1 = (ry as i32 + self.margin).min(max_y as i32) as usize;
                if let Some((bx, by, score)) = search_region(screen, tmpl, x0, y0, x1, y1, 1, threshold) {
                    self.mem.insert(key.to_string(), (bx, by));
                    return Some(((bx + tmpl.w / 2) as i32, (by + tmpl.h / 2) as i32, score));
                }
            }
        }

        // 2) Exact integral or coarse-to-fine search
        let mut best: Option<(usize, usize, f32)> = None;

        if tmpl.w <= 36 && tmpl.h <= 36 {
            best = search_exact_integral(screen, tmpl, threshold);
        } else if tmpl.w >= 48
            && tmpl.h >= 36
            && tmpl.w4 >= 8
            && tmpl.h4 >= 8
            && tmpl.gray4_norm > 1e-4
            && screen.w4 >= tmpl.w4
            && screen.h4 >= tmpl.h4
        {
            let mx4 = screen.w4 - tmpl.w4;
            let my4 = screen.h4 - tmpl.h4;
            let coarse_th = (threshold - 0.30).max(0.35);
            let mut top_peaks: Vec<(f32, usize, usize)> = Vec::with_capacity(16);
            for y4 in 0..=my4 {
                for x4 in 0..=mx4 {
                    let s4 = ncc_plane(&screen.gray4, screen.w4, &tmpl.gray4_zm, tmpl.w4, tmpl.h4, tmpl.gray4_norm, x4, y4);
                    if s4 >= coarse_th {
                        let fx = x4 * 4;
                        let fy = y4 * 4;
                        let rx0 = fx.saturating_sub(4);
                        let ry0 = fy.saturating_sub(4);
                        let rx1 = (fx + 4).min(max_x);
                        let ry1 = (fy + 4).min(max_y);
                        if let Some((bx, by, bs)) = search_region(screen, tmpl, rx0, ry0, rx1, ry1, 1, threshold) {
                            if best.map(|b| bs > b.2).unwrap_or(true) {
                                best = Some((bx, by, bs));
                                if bs >= 0.97 {
                                    break;
                                }
                            }
                        }
                    } else if s4 > 0.10 {
                        push_top_k(&mut top_peaks, 16, (s4, x4 * 4, y4 * 4));
                    }
                }
                if best.map(|b| b.2 >= 0.97).unwrap_or(false) {
                    break;
                }
            }
            if best.is_none() {
                for (_, fx, fy) in top_peaks {
                    let rx0 = fx.saturating_sub(4);
                    let ry0 = fy.saturating_sub(4);
                    let rx1 = (fx + 4).min(max_x);
                    let ry1 = (fy + 4).min(max_y);
                    if let Some((bx, by, bs)) = search_region(screen, tmpl, rx0, ry0, rx1, ry1, 1, threshold) {
                        if best.map(|b| bs > b.2).unwrap_or(true) {
                            best = Some((bx, by, bs));
                        }
                    }
                }
            }
        } else if tmpl.w2 >= 4
            && tmpl.h2 >= 4
            && tmpl.gray2_norm > 1e-4
            && screen.w2 >= tmpl.w2
            && screen.h2 >= tmpl.h2
        {
            let mx2 = screen.w2 - tmpl.w2;
            let my2 = screen.h2 - tmpl.h2;
            let coarse_th = (threshold - 0.28).max(0.38);
            let mut top_peaks: Vec<(f32, usize, usize)> = Vec::with_capacity(16);
            for y2 in 0..=my2 {
                for x2 in 0..=mx2 {
                    let s2 = ncc_plane(&screen.gray2, screen.w2, &tmpl.gray2_zm, tmpl.w2, tmpl.h2, tmpl.gray2_norm, x2, y2);
                    if s2 >= coarse_th {
                        let fx = x2 * 2;
                        let fy = y2 * 2;
                        let rx0 = fx.saturating_sub(3);
                        let ry0 = fy.saturating_sub(3);
                        let rx1 = (fx + 3).min(max_x);
                        let ry1 = (fy + 3).min(max_y);
                        if let Some((bx, by, bs)) = search_region(screen, tmpl, rx0, ry0, rx1, ry1, 1, threshold) {
                            if best.map(|b| bs > b.2).unwrap_or(true) {
                                best = Some((bx, by, bs));
                                if bs >= 0.97 {
                                    break;
                                }
                            }
                        }
                    } else if s2 > 0.15 {
                        push_top_k(&mut top_peaks, 16, (s2, x2 * 2, y2 * 2));
                    }
                }
                if best.map(|b| b.2 >= 0.97).unwrap_or(false) {
                    break;
                }
            }
            if best.is_none() {
                for (_, fx, fy) in top_peaks {
                    let rx0 = fx.saturating_sub(3);
                    let ry0 = fy.saturating_sub(3);
                    let rx1 = (fx + 3).min(max_x);
                    let ry1 = (fy + 3).min(max_y);
                    if let Some((bx, by, bs)) = search_region(screen, tmpl, rx0, ry0, rx1, ry1, 1, threshold) {
                        if best.map(|b| bs > b.2).unwrap_or(true) {
                            best = Some((bx, by, bs));
                        }
                    }
                }
            }
        } else {
            best = search_region(screen, tmpl, 0, 0, max_x, max_y, 1, threshold);
        }

        if let Some((bx, by, bs)) = best {
            if self.enabled {
                self.mem.insert(key.to_string(), (bx, by));
            }
            Some(((bx + tmpl.w / 2) as i32, (by + tmpl.h / 2) as i32, bs))
        } else {
            None
        }
    }
}

/// Find ALL distinct non-overlapping matches (used for `verify.png` count >= 2/3 and `FIND_IMG` xN).
pub fn find_all_matches(screen: &ScreenFrame, tmpl: &Template, threshold: f32) -> Vec<(i32, i32, f32)> {
    if screen.width < tmpl.w || screen.height < tmpl.h || tmpl.gray_norm < 1e-5 {
        return Vec::new();
    }
    let max_x = screen.width - tmpl.w;
    let max_y = screen.height - tmpl.h;
    let mut hits: Vec<(usize, usize, f32)> = Vec::new();

    if tmpl.w <= 36 && tmpl.h <= 36 {
        let sw = screen.width;
        let tw = tmpl.w;
        let th = tmpl.h;
        let stride = sw + 1;
        let n = (tw * th) as f64;
        let t_norm = tmpl.gray_norm;
        for y in 0..=max_y {
            let r0 = y * stride;
            let r1 = (y + th) * stride;
            for x in 0..=max_x {
                let sum_i = (screen.ii[r1 + x + tw] + screen.ii[r0 + x] - screen.ii[r0 + x + tw] - screen.ii[r1 + x]) as f64;
                let sum_i2 = (screen.ii2[r1 + x + tw] + screen.ii2[r0 + x] - screen.ii2[r0 + x + tw] - screen.ii2[r1 + x]) as f64;
                let var_i = sum_i2 - (sum_i * sum_i) / n;
                if var_i <= 1e-3 {
                    continue;
                }
                let mut dot = 0.0f32;
                let mut ti = 0usize;
                for ty in 0..th {
                    let srow = &screen.gray[(y + ty) * sw + x..(y + ty) * sw + x + tw];
                    let trow = &tmpl.gray_zm[ti..ti + tw];
                    for k in 0..tw {
                        dot += (srow[k] as f32) * trow[k];
                    }
                    ti += tw;
                }
                let s = dot / ((var_i.sqrt() as f32) * t_norm);
                if s >= threshold {
                    hits.push((x, y, s));
                }
            }
        }
    } else if tmpl.w2 >= 4 && tmpl.h2 >= 4 && tmpl.gray2_norm > 1e-4 && screen.w2 >= tmpl.w2 && screen.h2 >= tmpl.h2 {
        let mx2 = screen.w2 - tmpl.w2;
        let my2 = screen.h2 - tmpl.h2;
        let coarse_th = (threshold - 0.25).max(0.35);
        for y2 in 0..=my2 {
            for x2 in 0..=mx2 {
                let s2 = ncc_plane(&screen.gray2, screen.w2, &tmpl.gray2_zm, tmpl.w2, tmpl.h2, tmpl.gray2_norm, x2, y2);
                if s2 >= coarse_th {
                    let fx = x2 * 2;
                    let fy = y2 * 2;
                    let rx0 = fx.saturating_sub(2);
                    let ry0 = fy.saturating_sub(2);
                    let rx1 = (fx + 2).min(max_x);
                    let ry1 = (fy + 2).min(max_y);
                    if let Some((bx, by, bs)) = search_region(screen, tmpl, rx0, ry0, rx1, ry1, 1, threshold) {
                        hits.push((bx, by, bs));
                    }
                }
            }
        }
    } else {
        for y in 0..=max_y {
            for x in 0..=max_x {
                let s = ncc_plane(&screen.gray, screen.width, &tmpl.gray_zm, tmpl.w, tmpl.h, tmpl.gray_norm, x, y);
                if s >= threshold {
                    hits.push((x, y, s));
                }
            }
        }
    }

    // Non-maximum suppression (group nearby detections within half template size)
    hits.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
    let min_dx = (tmpl.w as i32 / 2).max(6);
    let min_dy = (tmpl.h as i32 / 2).max(6);
    let mut kept: Vec<(i32, i32, f32)> = Vec::new();
    for (x, y, s) in hits {
        let cx = (x + tmpl.w / 2) as i32;
        let cy = (y + tmpl.h / 2) as i32;
        let dup = kept
            .iter()
            .any(|&(kx, ky, _)| (kx - cx).abs() < min_dx && (ky - cy).abs() < min_dy);
        if !dup {
            kept.push((cx, cy, s));
        }
    }
    kept
}

fn search_exact_integral(screen: &ScreenFrame, tmpl: &Template, threshold: f32) -> Option<(usize, usize, f32)> {
    let sw = screen.width;
    let tw = tmpl.w;
    let th = tmpl.h;
    if sw < tw || screen.height < th || tmpl.gray_norm < 1e-5 {
        return None;
    }
    let max_x = sw - tw;
    let max_y = screen.height - th;
    let stride = sw + 1;
    let n = (tw * th) as f64;
    let t_norm = tmpl.gray_norm;
    let mut best: Option<(usize, usize, f32)> = None;

    for y in 0..=max_y {
        let r0 = y * stride;
        let r1 = (y + th) * stride;
        for x in 0..=max_x {
            let sum_i = (screen.ii[r1 + x + tw] + screen.ii[r0 + x] - screen.ii[r0 + x + tw] - screen.ii[r1 + x]) as f64;
            let sum_i2 = (screen.ii2[r1 + x + tw] + screen.ii2[r0 + x] - screen.ii2[r0 + x + tw] - screen.ii2[r1 + x]) as f64;
            let var_i = sum_i2 - (sum_i * sum_i) / n;
            if var_i <= 1e-3 {
                continue;
            }
            let mut dot = 0.0f32;
            let mut ti = 0usize;
            for ty in 0..th {
                let srow = &screen.gray[(y + ty) * sw + x..(y + ty) * sw + x + tw];
                let trow = &tmpl.gray_zm[ti..ti + tw];
                for k in 0..tw {
                    dot += (srow[k] as f32) * trow[k];
                }
                ti += tw;
            }
            let s = dot / ((var_i.sqrt() as f32) * t_norm);
            if s >= threshold && best.map(|b| s > b.2).unwrap_or(true) {
                best = Some((x, y, s));
                if s >= 0.97 {
                    return best;
                }
            }
        }
    }
    best
}

#[inline]
fn push_top_k(peaks: &mut Vec<(f32, usize, usize)>, k: usize, item: (f32, usize, usize)) {
    if peaks.len() < k {
        peaks.push(item);
        return;
    }
    let mut min_i = 0usize;
    let mut min_v = peaks[0].0;
    for (i, p) in peaks.iter().enumerate().skip(1) {
        if p.0 < min_v {
            min_v = p.0;
            min_i = i;
        }
    }
    if item.0 > min_v {
        peaks[min_i] = item;
    }
}

fn search_region(
    screen: &ScreenFrame,
    tmpl: &Template,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    step: usize,
    threshold: f32,
) -> Option<(usize, usize, f32)> {
    let mut best: Option<(usize, usize, f32)> = None;
    let mut y = y0;
    while y <= y1 {
        let mut x = x0;
        while x <= x1 {
            let s = ncc_plane(&screen.gray, screen.width, &tmpl.gray_zm, tmpl.w, tmpl.h, tmpl.gray_norm, x, y);
            if s >= threshold && best.map(|b| s > b.2).unwrap_or(true) {
                best = Some((x, y, s));
            }
            x += step;
        }
        y += step;
    }
    best
}

#[inline]
fn ncc_plane(
    plane: &[u8],
    sw: usize,
    tmpl_zm: &[f32],
    tw: usize,
    th: usize,
    t_norm: f32,
    x: usize,
    y: usize,
) -> f32 {
    let n = (tw * th) as f32;
    let mut sum_i = 0.0f32;
    let mut sum_i2 = 0.0f32;
    let mut dot = 0.0f32;
    let mut ti = 0usize;
    for ty in 0..th {
        let row = (y + ty) * sw + x;
        let srow = &plane[row..row + tw];
        let trow = &tmpl_zm[ti..ti + tw];
        for k in 0..tw {
            let v = srow[k] as f32;
            sum_i += v;
            sum_i2 += v * v;
            dot += v * trow[k];
        }
        ti += tw;
    }
    let var_i = sum_i2 - (sum_i * sum_i) / n;
    if var_i <= 1e-5 {
        return 0.0;
    }
    dot / (var_i.sqrt() * t_norm)
}

#[allow(dead_code)]
pub fn best_score(screen: &ScreenFrame, tmpl: &Template) -> f32 {
    if screen.width < tmpl.w || screen.height < tmpl.h || tmpl.gray_norm < 1e-5 {
        return 0.0;
    }
    let max_x = screen.width - tmpl.w;
    let max_y = screen.height - tmpl.h;
    if tmpl.w2 >= 4 && tmpl.h2 >= 4 && tmpl.gray2_norm > 1e-4 && screen.w2 >= tmpl.w2 && screen.h2 >= tmpl.h2 {
        let mx2 = screen.w2 - tmpl.w2;
        let my2 = screen.h2 - tmpl.h2;
        let mut top_s = -1.0f32;
        let mut top_x = 0usize;
        let mut top_y = 0usize;
        for y2 in 0..=my2 {
            for x2 in 0..=mx2 {
                let s2 = ncc_plane(&screen.gray2, screen.w2, &tmpl.gray2_zm, tmpl.w2, tmpl.h2, tmpl.gray2_norm, x2, y2);
                if s2 > top_s {
                    top_s = s2;
                    top_x = x2;
                    top_y = y2;
                }
            }
        }
        let fx = top_x * 2;
        let fy = top_y * 2;
        let rx0 = fx.saturating_sub(3);
        let ry0 = fy.saturating_sub(3);
        let rx1 = (fx + 3).min(max_x);
        let ry1 = (fy + 3).min(max_y);
        let mut best = 0.0f32;
        for y in ry0..=ry1 {
            for x in rx0..=rx1 {
                let s = ncc_plane(&screen.gray, screen.width, &tmpl.gray_zm, tmpl.w, tmpl.h, tmpl.gray_norm, x, y);
                if s > best {
                    best = s;
                }
            }
        }
        best
    } else {
        let mut best = 0.0f32;
        for y in 0..=max_y {
            for x in 0..=max_x {
                let s = ncc_plane(&screen.gray, screen.width, &tmpl.gray_zm, tmpl.w, tmpl.h, tmpl.gray_norm, x, y);
                if s > best {
                    best = s;
                }
            }
        }
        best
    }
}
