use crate::adb::AdbClient;
use crate::config::AppConfig;
use crate::files::{
    export_base_name, export_final_name, save_result, FileQueue, BACKUP_ID_DIR, FAST_RANDOM_DIR,
    FILE_ERROR_DIR, LOGIN_FAILED_DIR, NO_HERO_DIR, TIMEOUT_DIR,
};
use crate::ocr::{read_coin_from_frame, read_screen_text};
use crate::tasks;
use crate::vision::{best_score, find_all_matches, PositionCache, Region, ScreenFrame, TemplateBank};
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const GPLAY_TAP_X: i32 = 60;
const GPLAY_TAP_Y: i32 = 60;
const UNLOCK_HERO_STUCK_SECS: f64 = 8.0;
const GACHA_BACKHOME_STUCK_SECS: f64 = 7.0;
const FIXOUT_COOLDOWN_SECS: f64 = 60.0;

#[derive(Clone, Debug)]
pub enum FlowAbort {
    Stopped,
    Reset(String),
    Timeout,
    SellScreen(String),
    RestartFromPlay8(String),
    RestartFromQuest8,
    #[allow(dead_code)]
    ResetGacha(String),
    GachaCoinCollected(String),
}

pub type FlowResult<T> = Result<T, FlowAbort>;

#[derive(Clone, Debug)]
pub struct DeviceUiState {
    pub device_id: String,
    pub step: String,
    pub status: String,
    pub badge: String, // idle, working, stuck, error
    pub current_file: String,
    pub iter: usize,
}

pub struct SharedAppState {
    pub cfg: Mutex<AppConfig>,
    pub running: AtomicBool,
    pub devices: Mutex<Vec<DeviceUiState>>,
    pub reset_flags: Mutex<HashMap<String, bool>>,
    pub logs: Mutex<VecDeque<String>>,
    pub file_queue: FileQueue,
    pub queue_count: AtomicUsize,
    pub success_count: AtomicUsize,
    pub hero_count: AtomicUsize,
    pub fail_count: AtomicUsize,
    pub timeout_count: AtomicUsize,
    pub heroes_found: Mutex<HashMap<String, usize>>,
}

impl SharedAppState {
    pub fn new(cfg: AppConfig) -> Arc<Self> {
        let _ = std::fs::create_dir_all("logs");
        let _ = std::fs::create_dir_all(&cfg.input_dir);
        let fq = FileQueue::new();
        let q = fq.count_queue(&cfg.input_dir);
        Arc::new(Self {
            cfg: Mutex::new(cfg),
            running: AtomicBool::new(false),
            devices: Mutex::new(Vec::new()),
            reset_flags: Mutex::new(HashMap::new()),
            logs: Mutex::new(VecDeque::with_capacity(600)),
            file_queue: fq,
            queue_count: AtomicUsize::new(q),
            success_count: AtomicUsize::new(0),
            hero_count: AtomicUsize::new(0),
            fail_count: AtomicUsize::new(0),
            timeout_count: AtomicUsize::new(0),
            heroes_found: Mutex::new(HashMap::new()),
        })
    }

    pub fn log(&self, msg: impl AsRef<str>) {
        let ts = chrono::Local::now().format("%H:%M:%S");
        let line = format!("[{}] {}", ts, msg.as_ref());
        let mut g = self.logs.lock().unwrap();
        if g.len() >= 500 {
            g.pop_front();
        }
        g.push_back(line);
    }

    pub fn device_log(&self, serial: &str, msg: &str, step: Option<&str>, badge: Option<&str>) {
        let ts = chrono::Local::now().format("%H:%M:%S");
        let line = format!("[{}] [{}] {}", ts, serial, msg);
        {
            let mut g = self.logs.lock().unwrap();
            if g.len() >= 500 {
                g.pop_front();
            }
            g.push_back(line.clone());
        }
        {
            let mut devs = self.devices.lock().unwrap();
            if let Some(d) = devs.iter_mut().find(|x| x.device_id == serial) {
                d.status = msg.to_string();
                if let Some(st) = step {
                    d.step = st.to_string();
                }
                if let Some(b) = badge {
                    d.badge = b.to_string();
                }
            }
        }
        // Append to logs/<serial>.txt
        let safe: String = serial
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(format!("logs/{}.txt", safe))
        {
            let _ = writeln!(f, "{}", line);
        }
    }

    pub fn set_device_file(&self, serial: &str, fname: &str, inc_iter: bool) {
        let mut devs = self.devices.lock().unwrap();
        if let Some(d) = devs.iter_mut().find(|x| x.device_id == serial) {
            d.current_file = fname.to_string();
            if inc_iter {
                d.iter += 1;
            }
        }
    }

    pub fn trigger_manual_reset(&self, serial: &str) {
        self.reset_flags
            .lock()
            .unwrap()
            .insert(serial.to_string(), true);
        self.device_log(serial, "Manual reset requested!", Some("Resetting"), Some("stuck"));
    }

    pub fn record_hero(&self, name: &str) {
        self.hero_count.fetch_add(1, Ordering::Relaxed);
        let mut h = self.heroes_found.lock().unwrap();
        *h.entry(name.to_string()).or_insert(0) += 1;
    }

    pub fn refresh_queue_count(&self) {
        let input_dir = self.cfg.lock().unwrap().input_dir.clone();
        let q = self.file_queue.count_queue(&input_dir);
        self.queue_count.store(q, Ordering::Relaxed);
    }
}

pub struct WorkerCtx {
    pub serial: String,
    pub adb: AdbClient,
    pub templates: Arc<TemplateBank>,
    pub state: Arc<SharedAppState>,
    pub cfg: AppConfig,
    pub pos_cache: PositionCache,

    // Per-cycle state
    pub cycle_start: Instant,
    pub current_file_path: Option<PathBuf>,
    pub current_original_name: Option<String>,
    pub past_login: bool,
    pub disable_fixevent: bool,
    pub disable_fixout: bool,
    pub watch_gplay: bool,
    pub in_gacha: bool,
    pub in_new_gacha_loop: bool,
    pub in_findhero: bool,
    pub in_newstage: bool,
    pub gq_active: bool,
    pub fixout_cancel_done: bool,
    pub fixout_last_done: Option<Instant>,
    pub gacha_backhome_seen: Option<Instant>,
    pub unlock_hero_seen: Option<Instant>,
    pub last_game_check: Option<Instant>,
    pub restart_play8_pending: Option<(PathBuf, String)>,
    pub restart_play8_count: usize,
}

impl WorkerCtx {
    pub fn log(&self, msg: &str, step: Option<&str>, badge: Option<&str>) {
        self.state.device_log(&self.serial, msg, step, badge);
    }

    pub fn check_abort(&self) -> FlowResult<()> {
        if !self.state.running.load(Ordering::Relaxed) {
            return Err(FlowAbort::Stopped);
        }
        {
            let mut flags = self.state.reset_flags.lock().unwrap();
            if flags.remove(&self.serial).unwrap_or(false) {
                return Err(FlowAbort::Reset("manual reset".to_string()));
            }
        }
        if self.cfg.timeout_enable
            && self.cycle_start.elapsed() > Duration::from_secs(self.cfg.timeout_minutes * 60)
        {
            return Err(FlowAbort::Timeout);
        }
        Ok(())
    }

    pub fn sleep_checked(&self, dur: Duration) -> FlowResult<()> {
        let end = Instant::now() + dur;
        while Instant::now() < end {
            self.check_abort()?;
            let rem = end.saturating_duration_since(Instant::now());
            std::thread::sleep(rem.min(Duration::from_millis(200)));
        }
        Ok(())
    }

    pub fn fast_screencap(&self) -> Option<ScreenFrame> {
        self.adb.capture_screen(&self.serial, self.cfg.screencap_interval)
    }

    pub fn find_img(&mut self, frame: &ScreenFrame, rel_path: &str, threshold: f32) -> Option<(i32, i32)> {
        let tmpl = self.templates.get(rel_path)?;
        self.pos_cache
            .find(frame, &tmpl, rel_path, threshold)
            .map(|(x, y, _)| (x, y))
    }

    pub fn find_img_all(&self, frame: &ScreenFrame, rel_path: &str, threshold: f32) -> Vec<(i32, i32)> {
        let Some(tmpl) = self.templates.get(rel_path) else {
            return Vec::new();
        };
        find_all_matches(frame, &tmpl, threshold)
            .into_iter()
            .map(|(x, y, _)| (x, y))
            .collect()
    }

    #[allow(dead_code)]
    pub fn match_score(&self, frame: &ScreenFrame, rel_path: &str) -> f32 {
        let Some(tmpl) = self.templates.get(rel_path) else {
            return 0.0;
        };
        best_score(frame, &tmpl)
    }

    pub fn find_any(&mut self, frame: &ScreenFrame, names: &[&str], threshold: f32) -> Option<(String, i32, i32)> {
        for &n in names {
            if let Some((x, y)) = self.find_img(frame, n, threshold) {
                return Some((n.to_string(), x, y));
            }
        }
        None
    }

    fn is_game_running_throttled(&mut self) -> bool {
        if let Some(last) = self.last_game_check {
            if last.elapsed() < Duration::from_secs(8) {
                return true;
            }
        }
        self.last_game_check = Some(Instant::now());
        if self.adb.check_game_pid(&self.serial).is_some() {
            return true;
        }
        if self.adb.shell(&self.serial, "echo 1").trim() == "1" {
            return false;
        }
        true
    }

    fn move_current_file_to(&self, dest_dir: &str) {
        if let (Some(fp), Some(orig)) = (&self.current_file_path, &self.current_original_name) {
            if fp.is_file() {
                let final_name = export_final_name(fp, orig, self.cfg.check_coin, None);
                let dest = Path::new(dest_dir).join(&final_name);
                let _ = save_result(fp, &dest);
            }
        }
    }

    pub fn trigger_restart_from_play8(&mut self, reason: &str) -> FlowResult<()> {
        self.restart_play8_count += 1;
        self.adb.force_stop(&self.serial);
        std::thread::sleep(Duration::from_secs(1));
        if let (Some(fp), Some(orig)) = (&self.current_file_path, &self.current_original_name) {
            self.restart_play8_pending = Some((fp.clone(), orig.clone()));
        }
        self.log(
            &format!("Restarting from play8 (attempt {}, {})...", self.restart_play8_count, reason),
            Some("Restart play8"),
            Some("working"),
        );
        Err(FlowAbort::RestartFromPlay8(reason.to_string()))
    }

    pub fn fixout_back_spam_until_cancel(&mut self) -> FlowResult<()> {
        self.log("fixout detected -> Spamming Back until cancel.bmp...", Some("FixOut Back"), None);
        loop {
            self.check_abort()?;
            self.adb.keyevent(&self.serial, "4");
            self.sleep_checked(Duration::from_secs(1))?;
            if let Some(img_bs) = self.fast_screencap() {
                if let Some((xc, yc)) = self.find_img(&img_bs, "cancel.bmp", 0.8) {
                    self.adb.click(&self.serial, xc, yc);
                    self.log(
                        &format!("cancel.bmp found - clicked ({},{}), stop Back spam", xc, yc),
                        Some("FixOut Cancel"),
                        None,
                    );
                    self.sleep_checked(Duration::from_millis(1500))?;
                    self.fixout_cancel_done = true;
                    self.fixout_last_done = Some(Instant::now());
                    return Ok(());
                }
            }
        }
    }

    pub fn click_cancel_until_gone(&mut self, mut x: i32, mut y: i32, step: &str) -> FlowResult<bool> {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut gone_since: Option<Instant> = None;
        self.adb.click(&self.serial, x, y);
        self.sleep_checked(Duration::from_millis(800))?;
        while Instant::now() < deadline {
            self.check_abort()?;
            if let Some(img) = self.fast_screencap() {
                if let Some((nx, ny)) = self.find_img(&img, "cancel.bmp", 0.75) {
                    gone_since = None;
                    x = nx;
                    y = ny;
                    self.adb.click(&self.serial, x, y);
                    self.sleep_checked(Duration::from_millis(800))?;
                    continue;
                } else {
                    match gone_since {
                        None => gone_since = Some(Instant::now()),
                        Some(t) if t.elapsed() >= Duration::from_secs(3) => {
                            self.log("cancel.bmp gone (3s confirmed)", Some(step), None);
                            return Ok(true);
                        }
                        _ => {}
                    }
                }
            }
            self.sleep_checked(Duration::from_millis(300))?;
        }
        Ok(false)
    }

    pub fn run_new_stage_play8(&mut self) -> FlowResult<bool> {
        if self.in_newstage {
            return Ok(false);
        }
        self.in_newstage = true;
        let prev_fixout = self.disable_fixout;
        self.disable_fixout = true;

        let res = (|| -> FlowResult<bool> {
            for ns in 1..=3 {
                let ns_name = format!("new-stageplay8-{}.bmp", ns);
                let nx_name = if ns < 3 {
                    Some(format!("new-stageplay8-{}.bmp", ns + 1))
                } else {
                    None
                };

                self.log(&format!("Searching {}...", ns_name), Some(&format!("NewStage {}", ns)), None);
                let mut skip_to_next = false;
                loop {
                    self.check_abort()?;
                    if let Some(img_ns) = self.fast_screencap() {
                        if (ns == 1 || ns == 2) && self.find_img(&img_ns, "fixclearplay8.bmp", 0.9).is_some() {
                            self.trigger_restart_from_play8(&format!("fixclearplay8 at step {}", ns))?;
                        }
                        if self.find_img(&img_ns, &ns_name, 0.9).is_some() {
                            break;
                        }
                        if let Some(ref nx) = nx_name {
                            if self.find_img(&img_ns, nx, 0.9).is_some() {
                                skip_to_next = true;
                                break;
                            }
                        }
                    }
                    self.sleep_checked(Duration::from_millis(400))?;
                }
                if skip_to_next {
                    continue;
                }

                let mut click_n = 0usize;
                let mut last_click = Instant::now() - Duration::from_secs(5);
                let mut gone_since: Option<Instant> = None;
                loop {
                    self.check_abort()?;
                    if let Some(img_ns) = self.fast_screencap() {
                        if (ns == 1 || ns == 2) && self.find_img(&img_ns, "fixclearplay8.bmp", 0.9).is_some() {
                            self.trigger_restart_from_play8(&format!("fixclearplay8 at step {}", ns))?;
                        }
                        if let Some((x, y)) = self.find_img(&img_ns, &ns_name, 0.9) {
                            gone_since = None;
                            if last_click.elapsed() >= Duration::from_millis(500) {
                                self.adb.click(&self.serial, x, y);
                                last_click = Instant::now();
                                click_n += 1;
                                if click_n >= 150 {
                                    self.trigger_restart_from_play8(&format!("{} clicked 150x", ns_name))?;
                                }
                            }
                        } else {
                            match gone_since {
                                None => gone_since = Some(Instant::now()),
                                Some(t) if t.elapsed() >= Duration::from_secs(1) => break,
                                _ => {}
                            }
                        }
                    }
                    self.sleep_checked(Duration::from_millis(250))?;
                }
            }
            self.log("new-stageplay8 1->2->3 completed!", Some("NewStage Done"), None);
            Ok(true)
        })();

        self.in_newstage = false;
        self.disable_fixout = prev_fixout;
        res
    }

    /// Full `get_screen_capture()` ported from login.py with all floating popup & terminal checks!
    pub fn get_screen_capture(&mut self) -> FlowResult<Option<ScreenFrame>> {
        self.check_abort()?;

        // Check game running every 8s
        if !self.is_game_running_throttled() {
            if self.past_login {
                self.last_game_check = Some(Instant::now());
            } else {
                self.log("Game not running! Relaunching...", Some("Relaunch"), None);
                self.adb.launch_game(&self.serial, 2);
                self.last_game_check = Some(Instant::now());
            }
        }

        let Some(mut img) = self.fast_screencap() else {
            return Ok(None);
        };

        // 1. fixnet floating
        if let Some((x, y)) = self.find_img(&img, "fixnet.bmp", 0.8) {
            self.log("Floating: fixnet.bmp found! Clicking...", Some("Fix Net"), None);
            self.adb.click(&self.serial, x, y);
            self.sleep_checked(Duration::from_secs(1))?;
            let dl = Instant::now() + Duration::from_secs(10);
            while Instant::now() < dl {
                if let Some(im1) = self.fast_screencap() {
                    if let Some((x1, y1)) = self.find_img(&im1, "fixnet1.bmp", 0.8) {
                        self.adb.click(&self.serial, x1, y1);
                        self.sleep_checked(Duration::from_secs(1))?;
                        break;
                    }
                }
                self.sleep_checked(Duration::from_millis(500))?;
            }
            img = match self.fast_screencap() {
                Some(f) => f,
                None => return Ok(None),
            };
        }

        // 2. fixnet1 standalone -> restart from play8 (same file)
        if self.find_img(&img, "fixnet1.bmp", 0.8).is_some() {
            self.sleep_checked(Duration::from_millis(1500))?;
            if let Some(im_re) = self.fast_screencap() {
                if self.find_img(&im_re, "fixnet1.bmp", 0.8).is_some() {
                    self.log("fixnet1 standalone -> restart from play8", Some("Fix Net 1"), None);
                    self.trigger_restart_from_play8("fixnet1")?;
                }
                img = im_re;
            }
        }

        // 3. fixneterror -> login-failed + Reset
        if self.find_img(&img, "fixneterror.bmp", 0.8).is_some() {
            self.sleep_checked(Duration::from_millis(1500))?;
            if let Some(im_re) = self.fast_screencap() {
                if self.find_img(&im_re, "fixneterror.bmp", 0.8).is_some() {
                    self.log("fixneterror -> login-failed", Some("Fix Net Error"), Some("error"));
                    self.adb.force_stop(&self.serial);
                    self.adb.clear_auth(&self.serial);
                    self.move_current_file_to(LOGIN_FAILED_DIR);
                    self.state.fail_count.fetch_add(1, Ordering::Relaxed);
                    return Err(FlowAbort::Reset("fixneterror".to_string()));
                }
                img = im_re;
            }
        }

        // 4. fixtip (only when getquest)
        if self.cfg.getquest {
            let p1 = format!("{}/fixtip1.bmp", self.cfg.getquest_img_dir);
            if self.find_img(&img, &p1, 0.8).is_some() {
                let p2 = format!("{}/fixtip2.bmp", self.cfg.getquest_img_dir);
                if let Some((x2, y2)) = self.find_img(&img, &p2, 0.8) {
                    self.adb.click(&self.serial, x2, y2);
                    self.sleep_checked(Duration::from_millis(1500))?;
                    img = match self.fast_screencap() {
                        Some(f) => f,
                        None => return Ok(None),
                    };
                }
            }
        }

        // 5. backquest3 rescue
        if self.gq_active {
            let p_bq = format!("{}/backquest3.bmp", self.cfg.getquest_img_dir);
            if self.find_img(&img, &p_bq, 0.8).is_some() {
                self.log("backquest3 detected! Back-spam rescue...", Some("Back Rescue"), None);
                loop {
                    self.check_abort()?;
                    self.adb.keyevent(&self.serial, "4");
                    self.sleep_checked(Duration::from_millis(400))?;
                    if let Some(im_b) = self.fast_screencap() {
                        if let Some((xc, yc)) = self.find_img(&im_b, "cancel.bmp", 0.8) {
                            self.click_cancel_until_gone(xc, yc, "Back Rescue")?;
                            break;
                        }
                    }
                }
                let p_fb = format!("{}/fixbackquest1.bmp", self.cfg.getquest_img_dir);
                loop {
                    self.check_abort()?;
                    if let Some(im_fb) = self.fast_screencap() {
                        if let Some((xf, yf)) = self.find_img(&im_fb, &p_fb, 0.8) {
                            self.adb.click(&self.serial, xf, yf);
                            self.sleep_checked(Duration::from_millis(1500))?;
                            break;
                        }
                    }
                    self.sleep_checked(Duration::from_millis(500))?;
                }
                return Err(FlowAbort::RestartFromQuest8);
            }
        }

        // 6. fixdow1 -> relaunch + wait fixdow2
        if self.find_img(&img, "fixdow1.bmp", 0.8).is_some() {
            self.log("Floating: fixdow1 -> relaunching...", Some("Fix Download"), None);
            self.adb.force_stop(&self.serial);
            self.sleep_checked(Duration::from_secs(2))?;
            self.adb.launch_game(&self.serial, 8);
            let dl = Instant::now() + Duration::from_secs(30);
            while Instant::now() < dl {
                if let Some(im2) = self.fast_screencap() {
                    if let Some((xd, yd)) = self.find_img(&im2, "fixdow2.bmp", 0.8) {
                        self.adb.click(&self.serial, xd, yd);
                        self.sleep_checked(Duration::from_secs(2))?;
                        break;
                    }
                }
                self.sleep_checked(Duration::from_millis(500))?;
            }
            img = match self.fast_screencap() {
                Some(f) => f,
                None => return Ok(None),
            };
        }

        // 7. download / download-new / fixgoogle
        if let Some((x, y)) = self.find_img(&img, "download.bmp", 0.8) {
            self.adb.click(&self.serial, x, y);
        }
        if self.find_img(&img, "download-new1.bmp", 0.8).is_some() {
            if let Some((x, y)) = self.find_img(&img, "download-new2.bmp", 0.8) {
                self.adb.click(&self.serial, x, y);
                self.sleep_checked(Duration::from_secs(1))?;
            }
        }
        if let Some((x, y)) = self.find_img(&img, "fixgoogle.bmp", 0.8) {
            self.adb.click(&self.serial, x, y);
        }

        // 8. sell / sellv2 / failed1..3 -> login-failed + SellScreen
        if let Some((hit, _, _)) = self.find_any(
            &img,
            &["sell.bmp", "sellv2.bmp", "failed1.bmp", "failed2.bmp", "failed3.bmp"],
            0.8,
        ) {
            self.log(
                &format!("Floating: {} -> login-failed", hit),
                Some("Failed/Sell"),
                Some("error"),
            );
            self.adb.force_stop(&self.serial);
            self.sleep_checked(Duration::from_secs(1))?;
            self.move_current_file_to(LOGIN_FAILED_DIR);
            self.state.fail_count.fetch_add(1, Ordering::Relaxed);
            return Err(FlowAbort::SellScreen(hit));
        }

        // 9. fixclear1.png / updatenew1.bmp / sell-id -> file-error + Reset
        if self.find_img(&img, "fixclear1.png", 0.8).is_some()
            || self.find_img(&img, "updatenew1.bmp", 0.8).is_some()
            || self.find_img(&img, "sell-id.png", 0.99).is_some()
        {
            self.log("File error popup detected -> file-error", Some("File Error"), Some("error"));
            self.adb.force_stop(&self.serial);
            self.adb.clear_auth(&self.serial);
            self.move_current_file_to(FILE_ERROR_DIR);
            self.state.fail_count.fetch_add(1, Ordering::Relaxed);
            return Err(FlowAbort::Reset("file-error".to_string()));
        }

        // 10. fix0%.png / fixupdate.png -> restart from play8
        if self.find_img(&img, "fix0%.png", 0.8).is_some() {
            self.trigger_restart_from_play8("fix0%")?;
        }
        if self.find_img(&img, "fixupdate.png", 0.8).is_some() {
            self.trigger_restart_from_play8("fixupdate")?;
        }

        // 11. fixlg1 -> fixlg2 / fixlg3
        if self.find_img(&img, "fixlg1.bmp", 0.8).is_some() {
            self.log("Floating: fixlg1 -> loop fixlg2/fixlg3", Some("Fix Lg"), None);
            let mut dl = Instant::now() + Duration::from_secs(60);
            let mut seen_lg3 = false;
            while Instant::now() < dl {
                if let Some(im_lg) = self.fast_screencap() {
                    if let Some((x, y)) = self.find_img(&im_lg, "fixlg3.bmp", 0.8) {
                        self.adb.click(&self.serial, x, y);
                        self.sleep_checked(Duration::from_secs(2))?;
                        seen_lg3 = true;
                        dl = Instant::now() + Duration::from_secs(10);
                        continue;
                    } else if seen_lg3 {
                        break;
                    }
                    if let Some((x, y)) = self.find_img(&im_lg, "fixlg2.bmp", 0.8) {
                        self.adb.click(&self.serial, x, y);
                        self.sleep_checked(Duration::from_secs(2))?;
                        continue;
                    }
                }
                self.sleep_checked(Duration::from_millis(500))?;
            }
            if let Some(f) = self.fast_screencap() {
                img = f;
            }
        }

        // 12. fixloading / fixloading2 -> fixload1 -> fixload2
        if self.find_img(&img, "fixloading.bmp", 0.8).is_some()
            || self.find_img(&img, "fixloading2.bmp", 0.9).is_some()
        {
            self.log("Floating: fixloading -> fixload1/fixload2", Some("Fix Loading"), None);
            let mut dl1 = Instant::now() + Duration::from_secs(20);
            let mut clicked1 = false;
            while Instant::now() < dl1 {
                if let Some(im1) = self.fast_screencap() {
                    if let Some((x, y)) = self.find_img(&im1, "fixload1.bmp", 0.8) {
                        self.adb.click(&self.serial, x, y);
                        self.sleep_checked(Duration::from_secs(2))?;
                        clicked1 = true;
                        dl1 = Instant::now() + Duration::from_secs(10);
                        continue;
                    } else if clicked1 {
                        break;
                    }
                }
                self.sleep_checked(Duration::from_millis(500))?;
            }
            if clicked1 {
                let dl2 = Instant::now() + Duration::from_secs(10);
                while Instant::now() < dl2 {
                    if let Some(im2) = self.fast_screencap() {
                        if let Some((x, y)) = self.find_img(&im2, "fixload2.bmp", 0.8) {
                            self.adb.click(&self.serial, x, y);
                            self.sleep_checked(Duration::from_secs(2))?;
                            break;
                        }
                    }
                    self.sleep_checked(Duration::from_millis(500))?;
                }
            }
            if let Some(f) = self.fast_screencap() {
                img = f;
            }
        }

        // 13. fixevent (persists 5s)
        if !self.disable_fixevent && self.find_img(&img, "fixevent.bmp", 0.8).is_some() {
            let mut persisted = true;
            for _ in 0..5 {
                self.sleep_checked(Duration::from_secs(1))?;
                if let Some(im_c) = self.fast_screencap() {
                    if self.find_img(&im_c, "fixevent.bmp", 0.8).is_none() {
                        persisted = false;
                        break;
                    }
                } else {
                    persisted = false;
                    break;
                }
            }
            if persisted {
                if let Some(im_c) = self.fast_screencap() {
                    if let Some((x, y)) = self.find_img(&im_c, "fixevent.bmp", 0.8) {
                        self.adb.click(&self.serial, x, y);
                        self.sleep_checked(Duration::from_secs(2))?;
                    }
                }
                if let Some(f) = self.fast_screencap() {
                    img = f;
                }
            }
        }

        // 14. fixout floating
        let fixout_ready = self
            .fixout_last_done
            .map(|t| t.elapsed().as_secs_f64() > FIXOUT_COOLDOWN_SECS)
            .unwrap_or(true);
        if !self.in_new_gacha_loop && !self.disable_fixout && fixout_ready {
            if self.find_img(&img, "fixout.bmp", 0.85).is_some() {
                self.sleep_checked(Duration::from_millis(1200))?;
                let still_there = match self.fast_screencap() {
                    Some(im_c) => self.find_img(&im_c, "fixout.bmp", 0.85).is_some(),
                    None => true,
                };
                if still_there {
                    self.fixout_back_spam_until_cancel()?;
                    if let Some(f) = self.fast_screencap() {
                        img = f;
                    } else {
                        return Ok(None);
                    }
                }
            }
        }

        // 15. checkponit-play8 floating
        if !self.in_newstage && self.find_img(&img, "checkponit-play8.bmp", 0.9).is_some() {
            self.log("Floating: checkponit-play8 -> new-stageplay8", Some("NewStage"), None);
            self.run_new_stage_play8()?;
            if let Some(f) = self.fast_screencap() {
                img = f;
            }
        }

        // 16. fix-googleplay floating (before play8)
        if self.watch_gplay && self.find_img(&img, "fix-googleplay.bmp", 0.8).is_some() {
            self.log("Floating: fix-googleplay -> tap top-left x3", Some("FixGooglePlay"), None);
            for _ in 0..3 {
                self.adb.click(&self.serial, GPLAY_TAP_X, GPLAY_TAP_Y);
                self.sleep_checked(Duration::from_millis(600))?;
            }
            if let Some(f) = self.fast_screencap() {
                img = f;
            }
        }

        // 17. ad-rewardfix1 floating (in gacha)
        if self.in_gacha {
            if let Some((x, y)) = self.find_img(&img, "ad-rewardfix1.bmp", 0.8) {
                self.adb.click(&self.serial, x, y);
                self.sleep_checked(Duration::from_millis(1500))?;
                if let Some(f) = self.fast_screencap() {
                    img = f;
                }
            }
        }

        // 18. unlock-hero1 floating (in gacha or findhero)
        if self.in_gacha || self.in_findhero {
            if self.find_img(&img, "unlock-hero1.bmp", 0.8).is_some() {
                match self.unlock_hero_seen {
                    None => self.unlock_hero_seen = Some(Instant::now()),
                    Some(t) if t.elapsed().as_secs_f64() >= UNLOCK_HERO_STUCK_SECS => {
                        self.adb.keyevent(&self.serial, "4");
                        self.log("Floating: unlock-hero1 stuck -> Back", Some("Unlock-Hero"), None);
                        self.sleep_checked(Duration::from_secs(2))?;
                        self.unlock_hero_seen = Some(Instant::now());
                        if let Some(f) = self.fast_screencap() {
                            img = f;
                        }
                    }
                    _ => {}
                }
            } else {
                self.unlock_hero_seen = None;
            }
        }

        // 19. backhome stuck floating (in gacha)
        if self.in_gacha {
            if let Some((xb, yb)) = self.find_img(&img, "backhome.png", 0.8) {
                match self.gacha_backhome_seen {
                    None => self.gacha_backhome_seen = Some(Instant::now()),
                    Some(t) if t.elapsed().as_secs_f64() >= GACHA_BACKHOME_STUCK_SECS => {
                        self.adb.click(&self.serial, xb, yb);
                        self.gacha_backhome_seen = Some(Instant::now());
                        self.sleep_checked(Duration::from_secs(2))?;
                        let dl = Instant::now() + Duration::from_secs(15);
                        while Instant::now() < dl {
                            if let Some(im1) = self.fast_screencap() {
                                if let Some((x1, y1)) = self.find_img(&im1, "backhome1.png", 0.8) {
                                    self.adb.click(&self.serial, x1, y1);
                                    self.sleep_checked(Duration::from_secs(2))?;
                                    continue;
                                }
                            }
                            break;
                        }
                        if let Some(f) = self.fast_screencap() {
                            img = f;
                        }
                    }
                    _ => {}
                }
            } else {
                self.gacha_backhome_seen = None;
            }
        }

        // 20. fixgachanew1 -> fixgachanew2 (in new gacha loop)
        if self.in_new_gacha_loop {
            if let Some((x1, y1)) = self.find_img(&img, "fixgachanew1.bmp", 0.8) {
                self.adb.click(&self.serial, x1, y1);
                self.sleep_checked(Duration::from_secs(2))?;
                let dl = Instant::now() + Duration::from_secs(20);
                while Instant::now() < dl {
                    if let Some(im2) = self.fast_screencap() {
                        if let Some((x2, y2)) = self.find_img(&im2, "fixgachanew2.bmp", 0.8) {
                            self.adb.click(&self.serial, x2, y2);
                            self.sleep_checked(Duration::from_secs(2))?;
                            continue;
                        }
                    }
                    break;
                }
                if let Some(f) = self.fast_screencap() {
                    img = f;
                }
            }
        }

        Ok(Some(img))
    }

    pub fn check_and_click_fixback(
        &mut self,
        mut img: ScreenFrame,
        check_g1: bool,
    ) -> FlowResult<(Option<ScreenFrame>, bool)> {
        if self.in_new_gacha_loop {
            if let Some((xf, yf)) = self.find_img(&img, "fixgachanew1.bmp", 0.8) {
                let (xc, yc) = self.find_img(&img, "fixswap.bmp", 0.8).unwrap_or((xf, yf));
                self.adb.click(&self.serial, xc, yc);
                self.log("fixgachanew1 detected -> ResetGacha", Some("FixGachaNew"), None);
                self.sleep_checked(Duration::from_secs(4))?;
                return Err(FlowAbort::ResetGacha("fixgachanew1".to_string()));
            }
        }
        let mut force_gacha4 = false;
        if !check_g1 {
            return Ok((Some(img), false));
        }

        let mut found_g1 = false;
        let mut clicks = 0usize;
        loop {
            if let Some((x, y)) = self.find_img(&img, "fixback-gacha1.bmp", 0.8) {
                clicks += 1;
                if clicks > 2 {
                    force_gacha4 = true;
                    break;
                }
                self.adb.click(&self.serial, x, y);
                self.sleep_checked(Duration::from_millis(500))?;
                found_g1 = true;
                match self.get_screen_capture()? {
                    Some(next) => img = next,
                    None => return Ok((None, force_gacha4)),
                }
            } else {
                break;
            }
        }

        if found_g1 && !force_gacha4 {
            loop {
                if let Some((x, y)) = self.find_img(&img, "fixback-gacha2.bmp", 0.8) {
                    self.adb.click(&self.serial, x, y);
                    self.sleep_checked(Duration::from_millis(500))?;
                    match self.get_screen_capture()? {
                        Some(next) => img = next,
                        None => return Ok((None, force_gacha4)),
                    }
                } else {
                    break;
                }
            }
        }
        Ok((Some(img), force_gacha4))
    }

    /// Returns Ok("gone"), Ok("stop"), or Ok("timeout")
    pub fn click_img_until_gone(
        &mut self,
        rel_path: &str,
        x: i32,
        y: i32,
        stuck_secs: f64,
        timeout_secs: Option<f64>,
        threshold: f32,
        tag: &str,
        settle_secs: f64,
        gone_secs: f64,
        stop_imgs: &[&str],
    ) -> FlowResult<&'static str> {
        self.adb.click(&self.serial, x, y);
        self.log(&format!("Click {} ({},{})", rel_path, x, y), Some(tag), None);
        self.sleep_checked(Duration::from_secs_f64(settle_secs))?;
        let mut last_click = Instant::now();
        let mut gone_since: Option<Instant> = None;
        let deadline = timeout_secs.map(|s| Instant::now() + Duration::from_secs_f64(s));

        while deadline.map(|d| Instant::now() < d).unwrap_or(true) {
            self.check_abort()?;
            if let Some(img_c) = self.get_screen_capture()? {
                if !stop_imgs.is_empty() && self.find_any(&img_c, stop_imgs, 0.8).is_some() {
                    return Ok("stop");
                }
                if let Some((xc, yc)) = self.find_img(&img_c, rel_path, threshold) {
                    gone_since = None;
                    if last_click.elapsed().as_secs_f64() >= stuck_secs {
                        self.adb.click(&self.serial, xc, yc);
                        last_click = Instant::now();
                        self.sleep_checked(Duration::from_secs_f64(settle_secs))?;
                    }
                } else {
                    if gone_secs <= 0.0 {
                        return Ok("gone");
                    }
                    match gone_since {
                        None => gone_since = Some(Instant::now()),
                        Some(t) if t.elapsed().as_secs_f64() >= gone_secs => return Ok("gone"),
                        _ => {}
                    }
                }
            }
            self.sleep_checked(Duration::from_millis(300))?;
        }
        Ok("timeout")
    }

    pub fn click_next_until_gone(&mut self, x: i32, y: i32, tag: &str) -> FlowResult<&'static str> {
        self.click_img_until_gone("next.bmp", x, y, 5.0, Some(60.0), 0.8, tag, 1.5, 0.0, &[])
    }

    pub fn find_and_click_optional(&mut self, img_name: &str, secs: f64, tag: &str) -> FlowResult<bool> {
        let dl = Instant::now() + Duration::from_secs_f64(secs);
        while Instant::now() < dl {
            self.check_abort()?;
            if let Some(img) = self.get_screen_capture()? {
                if let Some((x, y)) = self.find_img(&img, img_name, 0.8) {
                    self.adb.click(&self.serial, x, y);
                    self.log(&format!("Clicked optional {}", img_name), Some(tag), None);
                    self.sleep_checked(Duration::from_secs(1))?;
                    return Ok(true);
                }
            }
            self.sleep_checked(Duration::from_millis(300))?;
        }
        Ok(false)
    }

    pub fn navigate_home(&mut self) -> FlowResult<bool> {
        let mut clicked = false;
        let dl = Instant::now() + Duration::from_secs(45);
        while Instant::now() < dl {
            self.check_abort()?;
            if let Some(img) = self.get_screen_capture()? {
                if let Some((x, y)) = self.find_img(&img, "backhome.bmp", 0.8) {
                    self.adb.click(&self.serial, x, y);
                    self.log("Clicked backhome.bmp", Some("Back Home"), None);
                    clicked = true;
                    self.sleep_checked(Duration::from_secs(4))?;
                    break;
                }
            }
            self.sleep_checked(Duration::from_secs(1))?;
        }
        if clicked {
            let mut clicked1 = false;
            let dl1 = Instant::now() + Duration::from_secs(30);
            while Instant::now() < dl1 {
                self.check_abort()?;
                if let Some(img) = self.get_screen_capture()? {
                    if let Some((x, y)) = self.find_img(&img, "backhome1.bmp", 0.8) {
                        self.adb.click(&self.serial, x, y);
                        clicked1 = true;
                        self.sleep_checked(Duration::from_secs(2))?;
                        continue;
                    } else if clicked1 {
                        break;
                    }
                }
                self.sleep_checked(Duration::from_secs(1))?;
            }
        }
        Ok(clicked)
    }

    pub fn scan_coin_number(&mut self, timeout_secs: u64) -> FlowResult<Option<String>> {
        self.log("Waiting checkpointcoin.bmp...", Some("Coin Wait"), Some("working"));
        let dl = Instant::now() + Duration::from_secs(timeout_secs);
        let mut found = false;
        while Instant::now() < dl {
            self.check_abort()?;
            if let Some(img) = self.get_screen_capture()? {
                if self.find_img(&img, "checkpointcoin.bmp", 0.8).is_some() {
                    found = true;
                    break;
                }
            }
            self.sleep_checked(Duration::from_secs(1))?;
        }
        if !found {
            return Ok(None);
        }

        for _ in 0..3 {
            self.check_abort()?;
            if let Some(img) = self.get_screen_capture()? {
                let text = read_screen_text(
                    &img,
                    Some(Region { x: 52, y: 10, w: 106, h: 41 }),
                    &self.serial,
                    self.cfg.debug_ocr,
                );
                let digits: String = text.chars().filter(|c| c.is_ascii_digit()).collect();
                if !digits.is_empty() {
                    self.log(&format!("Coins scanned: {}", digits), Some("Coin Match"), None);
                    return Ok(Some(digits));
                }
            }
            self.sleep_checked(Duration::from_secs(1))?;
        }
        Ok(Some("0".to_string()))
    }

    pub fn scan_coin_after_box(&mut self) -> FlowResult<Option<String>> {
        for attempt in 1..=3 {
            if let Some(c) = self.scan_coin_number(20)? {
                return Ok(Some(c));
            }
            if attempt < 3 {
                for _ in 0..3 {
                    self.check_abort()?;
                    self.adb.keyevent(&self.serial, "4");
                    self.sleep_checked(Duration::from_millis(1200))?;
                }
            }
        }
        Ok(None)
    }

    pub fn read_coin_now(&self, img: &ScreenFrame) -> u32 {
        read_coin_from_frame(img, &self.serial, self.cfg.debug_ocr)
    }
}

pub fn spawn_worker(
    serial: String,
    adb: AdbClient,
    templates: Arc<TemplateBank>,
    state: Arc<SharedAppState>,
) {
    std::thread::spawn(move || {
        let cfg_init = state.cfg.lock().unwrap().clone();
        let mut ctx = WorkerCtx {
            serial: serial.clone(),
            adb,
            templates,
            state: Arc::clone(&state),
            pos_cache: PositionCache::new(cfg_init.img_roi_cache, cfg_init.img_roi_pad),
            cfg: cfg_init,
            cycle_start: Instant::now(),
            current_file_path: None,
            current_original_name: None,
            past_login: false,
            disable_fixevent: false,
            disable_fixout: false,
            watch_gplay: false,
            in_gacha: false,
            in_new_gacha_loop: false,
            in_findhero: false,
            in_newstage: false,
            gq_active: false,
            fixout_cancel_done: false,
            fixout_last_done: None,
            gacha_backhome_seen: None,
            unlock_hero_seen: None,
            last_game_check: None,
            restart_play8_pending: None,
            restart_play8_count: 0,
        };

        ctx.log("Worker started", Some("Init"), Some("working"));

        // Startup grace: 15s
        let grace_end = Instant::now() + Duration::from_secs(15);
        while state.running.load(Ordering::Relaxed) && Instant::now() < grace_end {
            if ctx.adb.is_online(&serial) {
                ctx.log("ADB Ready", Some("Ready"), Some("working"));
                break;
            }
            ctx.adb.try_reconnect(&serial);
            std::thread::sleep(Duration::from_secs(2));
        }

        let mut offline_since: Option<Instant> = None;
        let mut push_fails = 0usize;

        while state.running.load(Ordering::Relaxed) {
            // Hot-reload config at start of every cycle
            ctx.cfg = state.cfg.lock().unwrap().clone();
            ctx.pos_cache.enabled = ctx.cfg.img_roi_cache;
            ctx.pos_cache.margin = ctx.cfg.img_roi_pad;
            ctx.adb.set_screencap_limit(ctx.cfg.screencap_max_concurrent);

            // Reset per-cycle flags
            ctx.disable_fixevent = false;
            ctx.disable_fixout = false;
            ctx.watch_gplay = false;
            ctx.in_gacha = false;
            ctx.in_new_gacha_loop = false;
            ctx.in_findhero = false;
            ctx.in_newstage = false;
            ctx.gq_active = false;
            ctx.fixout_cancel_done = false;
            ctx.gacha_backhome_seen = None;
            ctx.unlock_hero_seen = None;
            ctx.current_file_path = None;
            ctx.current_original_name = None;

            // Check online
            if !ctx.adb.is_online(&serial) {
                let since = *offline_since.get_or_insert_with(Instant::now);
                let off_secs = since.elapsed().as_secs();
                ctx.log(
                    &format!("Device OFFLINE ({}s) - reconnecting...", off_secs),
                    Some("Offline"),
                    Some("stuck"),
                );
                ctx.adb.try_reconnect(&serial);
                if ctx.adb.is_online(&serial) {
                    offline_since = None;
                    continue;
                }
                if ctx.cfg.auto_restart_offline && off_secs >= ctx.cfg.offline_restart_after {
                    ctx.log("Restarting MuMu instance...", Some("MuMu Restart"), Some("stuck"));
                    if ctx.adb.restart_mumu_instance(&serial, &ctx.cfg) {
                        offline_since = None;
                        continue;
                    }
                }
                std::thread::sleep(Duration::from_secs(10));
                continue;
            }
            offline_since = None;

            // Ensure root
            if !ctx.adb.is_root(&serial, ctx.cfg.use_su) {
                ctx.log("Enabling root...", Some("Root Enable"), Some("working"));
                ctx.adb.enable_root(&serial, &ctx.cfg);
            }

            // Pick file or resume play8 restart
            let (file_path, original_name, is_restart_p8) =
                if let Some((fp, orig)) = ctx.restart_play8_pending.take() {
                    ctx.past_login = true;
                    (fp, orig, true)
                } else {
                    ctx.restart_play8_count = 0;
                    ctx.past_login = false;
                    match state.file_queue.pick_next(&ctx.cfg.input_dir) {
                        Some((fp, orig)) => (fp, orig, false),
                        None => {
                            state.refresh_queue_count();
                            ctx.log("No files left - waiting...", Some("No Files"), Some("idle"));
                            state.set_device_file(&serial, "-", false);
                            std::thread::sleep(Duration::from_secs(3));
                            continue;
                        }
                    }
                };

            state.refresh_queue_count();
            state.set_device_file(&serial, &original_name, !is_restart_p8);
            ctx.current_file_path = Some(file_path.clone());
            ctx.current_original_name = Some(original_name.clone());
            ctx.cycle_start = Instant::now();

            // Push .dat (unless restarting from play8)
            if !is_restart_p8 {
                ctx.log(&format!("Pushing {}...", original_name), Some("Push"), Some("working"));
                if !ctx.adb.push_dat_to_device(&serial, &file_path, &ctx.cfg.input_dir) {
                    ctx.log("Push FAILED!", Some("Push Fail"), Some("stuck"));
                    state.file_queue.release(&original_name);
                    push_fails += 1;
                    if ctx.cfg.auto_restart_offline && push_fails >= 3 {
                        if ctx.adb.restart_mumu_instance(&serial, &ctx.cfg) {
                            push_fails = 0;
                        }
                    }
                    std::thread::sleep(Duration::from_secs(5));
                    continue;
                }
                push_fails = 0;
                std::thread::sleep(Duration::from_millis(500));
            }

            // Run full cycle
            let cycle_res = run_single_cycle(&mut ctx, &file_path, &original_name);

            // Always release launch slot at cycle end
            ctx.adb.release_launch_slot(&serial);

            match cycle_res {
                Ok(()) => {}
                Err(FlowAbort::Stopped) => {
                    state.file_queue.release(&original_name);
                    break;
                }
                Err(FlowAbort::GachaCoinCollected(msg)) => {
                    ctx.log(&format!("Coin collected: {}", msg), Some("Coin Done"), Some("working"));
                    ctx.adb.force_stop(&serial);
                    state.success_count.fetch_add(1, Ordering::Relaxed);
                }
                Err(FlowAbort::Timeout) => {
                    ctx.log("Cycle Timeout -> moving to timeout/", Some("Timeout"), Some("error"));
                    ctx.adb.force_stop(&serial);
                    state.file_queue.release(&original_name);
                    if file_path.is_file() {
                        let dest = Path::new(TIMEOUT_DIR).join(export_final_name(
                            &file_path,
                            &original_name,
                            ctx.cfg.check_coin,
                            None,
                        ));
                        let _ = save_result(&file_path, &dest);
                    }
                    state.timeout_count.fetch_add(1, Ordering::Relaxed);
                }
                Err(FlowAbort::RestartFromPlay8(reason)) => {
                    ctx.log(
                        &format!("Restarting from play8 ({})", reason),
                        Some("Restart play8"),
                        Some("working"),
                    );
                    ctx.adb.force_stop(&serial);
                }
                Err(FlowAbort::Reset(reason)) => {
                    state.file_queue.release(&original_name);
                    ctx.log(&format!("Reset: {}", reason), Some("Reset"), Some("stuck"));
                    ctx.adb.force_stop(&serial);
                }
                Err(FlowAbort::SellScreen(name)) => {
                    state.file_queue.release(&original_name);
                    ctx.log(&format!("Sell/Failed ({})", name), Some("Failed"), Some("error"));
                    ctx.adb.force_stop(&serial);
                }
                Err(FlowAbort::RestartFromQuest8) | Err(FlowAbort::ResetGacha(_)) => {
                    state.file_queue.release(&original_name);
                    ctx.adb.force_stop(&serial);
                }
            }

            // Lightweight cache trim at end of cycle
            let _ = ctx.adb.shell(&serial, "pm trim-caches 9999999999G");
            state.refresh_queue_count();
            std::thread::sleep(Duration::from_millis(800));
        }

        ctx.log("Worker stopped", Some("Stopped"), Some("idle"));
    });
}

fn run_single_cycle(ctx: &mut WorkerCtx, file_path: &Path, original_name: &str) -> FlowResult<()> {
    // 1. Disable VPN + acquire launch slot + launch PES
    if ctx.cfg.disable_vpn {
        ctx.adb.disable_vpn(&ctx.serial);
    }
    while !ctx.adb.acquire_launch_slot(
        &ctx.serial,
        ctx.cfg.launch_max_concurrent,
        ctx.cfg.launch_slot_max_sec,
    ) {
        ctx.log("Waiting launch queue...", Some("Launch Queue"), Some("working"));
        ctx.sleep_checked(Duration::from_secs(2))?;
    }
    ctx.log("Launching PES...", Some("Launch"), Some("working"));
    ctx.adb.launch_game(&ctx.serial, 0);
    ctx.sleep_checked(Duration::from_millis(500))?;
    ctx.watch_gplay = true;

    // 2. Wait for checkpointlogin (clicking play8 / play8fix)
    ctx.log("Waiting checkpointlogin (clicking play8)...", Some("play8/Check"), Some("working"));
    let mut play8_clicks = 0usize;
    let mut p8_cancel_done = false;
    let mut blue_taps = 0usize;

    loop {
        ctx.check_abort()?;
        let img = ctx.get_screen_capture()?;

        if ctx.fixout_cancel_done {
            ctx.fixout_cancel_done = false;
            p8_cancel_done = true;
            break;
        }

        if let Some(ref frame) = img {
            // 2a. checkpointlogin (guard against title screen false match)
            let mut pts_cp = ctx.find_img(frame, "checkpointlogin.bmp", 0.8);
            if pts_cp.is_some()
                && (ctx.find_img(frame, "play8.bmp", 0.8).is_some()
                    || ctx.find_img(frame, "play8fix.bmp", 0.8).is_some())
            {
                pts_cp = None;
            }
            if let Some((x, y)) = pts_cp {
                if ctx.cfg.login_fast {
                    ctx.log("LOGIN_FAST: checkpointlogin -> login-success", Some("Fast Done"), Some("working"));
                    ctx.adb.force_stop(&ctx.serial);
                    ctx.sleep_checked(Duration::from_millis(500))?;
                    let dest = Path::new(&ctx.cfg.login_success_dir).join(export_final_name(
                        file_path,
                        original_name,
                        ctx.cfg.check_coin,
                        None,
                    ));
                    if file_path.is_file() {
                        let _ = save_result(file_path, &dest);
                    }
                    ctx.state.success_count.fetch_add(1, Ordering::Relaxed);
                    ctx.state.file_queue.release(original_name);
                    return Ok(());
                }
                ctx.adb.click(&ctx.serial, x, y);
                ctx.log("checkpointlogin clicked!", Some("Checkpoint"), Some("working"));
                ctx.sleep_checked(Duration::from_secs(4))?;
                break;
            }

            // 2b. checkponit-play8 (Terms of Use)
            if ctx.find_img(frame, "checkponit-play8.bmp", 0.9).is_some() {
                ctx.run_new_stage_play8()?;
                play8_clicks = 0;
                continue;
            }

            // 2c. fixout
            if ctx.find_img(frame, "fixout.bmp", 0.85).is_some() {
                ctx.fixout_back_spam_until_cancel()?;
                ctx.fixout_cancel_done = false;
                p8_cancel_done = true;
                break;
            }

            // 2d. play8 / play8fix
            if let Some((_, x, y)) = ctx.find_any(frame, &["play8.bmp", "play8fix.bmp"], 0.8) {
                ctx.watch_gplay = false;
                ctx.adb.release_launch_slot(&ctx.serial);

                if let Some((lx, ly)) = ctx.find_img(frame, "fixlg3.bmp", 0.8) {
                    ctx.adb.click(&ctx.serial, lx, ly);
                    ctx.sleep_checked(Duration::from_secs(1))?;
                    continue;
                }
                ctx.adb.click(&ctx.serial, x, y);
                play8_clicks += 1;
                if play8_clicks % 5 == 1 {
                    ctx.log(&format!("Clicked play8 (#{})", play8_clicks), Some("play8"), Some("working"));
                }
                ctx.sleep_checked(Duration::from_secs(1))?;
                continue;
            }

            // 2e. Blue/black solid screen tap rescue
            if play8_clicks == 0 {
                let (_, std) = frame.mean_std();
                if std < 6.0 {
                    let _ = ctx.adb.shell(
                        &ctx.serial,
                        "input swipe 480 270 480 270 50; input tap 480 270; input swipe 300 270 300 270 50; input tap 660 270",
                    );
                    blue_taps += 1;
                    if blue_taps % 10 == 1 {
                        ctx.log(&format!("Solid screen -> tap rescue (#{})", blue_taps), Some("Blue Tap"), None);
                    }
                    ctx.sleep_checked(Duration::from_millis(500))?;
                    continue;
                }
                blue_taps = 0;
            }
        }

        ctx.sleep_checked(Duration::from_secs(if play8_clicks == 0 { 2 } else { 1 }))?;
    }

    ctx.past_login = true;
    ctx.adb.release_launch_slot(&ctx.serial);
    ctx.watch_gplay = false;

    if ctx.cfg.login_fast {
        if p8_cancel_done {
            ctx.adb.force_stop(&ctx.serial);
            ctx.sleep_checked(Duration::from_millis(500))?;
            let dest = Path::new(&ctx.cfg.login_success_dir).join(export_final_name(
                file_path,
                original_name,
                ctx.cfg.check_coin,
                None,
            ));
            if file_path.is_file() {
                let _ = save_result(file_path, &dest);
            }
            ctx.state.success_count.fetch_add(1, Ordering::Relaxed);
            ctx.state.file_queue.release(original_name);
        }
        return Ok(());
    }

    // 3. Event / No-Event sequence
    if !p8_cancel_done {
        if ctx.cfg.event_img {
            for i in 22..=31 {
                let name = format!("play{}.bmp", i);
                let dl = Instant::now() + Duration::from_secs(5);
                while Instant::now() < dl {
                    ctx.check_abort()?;
                    if let Some(img) = ctx.get_screen_capture()? {
                        if let Some((x, y)) = ctx.find_img(&img, &name, 0.8) {
                            ctx.adb.click(&ctx.serial, x, y);
                            ctx.sleep_checked(Duration::from_millis(2500))?;
                            break;
                        }
                    }
                    ctx.sleep_checked(Duration::from_millis(500))?;
                }
            }
        } else {
            let mut skip_cancel = false;
            let dl = Instant::now() + Duration::from_secs(10);
            while Instant::now() < dl {
                ctx.check_abort()?;
                let img = ctx.get_screen_capture()?;
                if ctx.fixout_cancel_done {
                    ctx.fixout_cancel_done = false;
                    skip_cancel = true;
                    break;
                }
                if let Some(ref frame) = img {
                    if ctx.find_img(frame, "play22.bmp", 0.8).is_some() {
                        break;
                    }
                }
                ctx.sleep_checked(Duration::from_millis(500))?;
            }
            if !skip_cancel {
                ctx.log("Spamming Back until cancel.bmp...", Some("Cancel"), None);
                let spam_start = Instant::now();
                while spam_start.elapsed() <= Duration::from_secs(120) {
                    ctx.check_abort()?;
                    if let Some(im_ok) = ctx.fast_screencap() {
                        if let Some((ox, oy)) = ctx.find_img(&im_ok, "fixload1.bmp", 0.8) {
                            ctx.adb.click(&ctx.serial, ox, oy);
                            ctx.sleep_checked(Duration::from_millis(1500))?;
                            continue;
                        }
                    }
                    ctx.adb.keyevent(&ctx.serial, "4");
                    ctx.sleep_checked(Duration::from_secs(1))?;
                    let img = match ctx.get_screen_capture() {
                        Ok(im) => im,
                        Err(FlowAbort::ResetGacha(_)) => continue,
                        Err(e) => return Err(e),
                    };
                    if ctx.fixout_cancel_done {
                        ctx.fixout_cancel_done = false;
                        break;
                    }
                    if let Some(ref frame) = img {
                        if let Some((cx, cy)) = ctx.find_img(frame, "cancel.bmp", 0.7) {
                            ctx.click_cancel_until_gone(cx, cy, "Cancel")?;
                            break;
                        }
                    }
                }
            }
        }
    }

    // 4. Pre-scan coin if needed
    let mut coin_prefix: Option<String> = None;
    let mut coin_low = false;
    let gacha_on = ctx.cfg.do_gacha
        || ctx.cfg.new_gacha
        || ctx.cfg.gacha_free
        || ctx.cfg.gacha_check
        || ctx.cfg.gacha_find;
    let coin_after_box = ctx.cfg.check_coin && ctx.cfg.do_box && !gacha_on;

    if ctx.cfg.check_coin && !coin_after_box {
        coin_prefix = ctx.scan_coin_number(60)?;
        if let Some(ref cp) = coin_prefix {
            if let Ok(v) = cp.parse::<u32>() {
                if v < ctx.cfg.gacha_min_coin {
                    coin_low = true;
                    ctx.log(
                        &format!("Coins {} < {} -> skip gacha", v, ctx.cfg.gacha_min_coin),
                        Some("Low Coin"),
                        None,
                    );
                }
            }
        }
    }

    // 5. GetCode (optional)
    if ctx.cfg.getcode {
        tasks::run_getcode(ctx)?;
    }

    // 6. GetQuest (optional)
    if ctx.cfg.getquest {
        tasks::run_getquest(ctx)?;
        if !ctx.cfg.do_box
            && !ctx.cfg.do_gacha
            && !ctx.cfg.gacha_free
            && !ctx.cfg.check_coin
            && !ctx.cfg.find_hero
            && !ctx.cfg.gacha_check
        {
            ctx.adb.force_stop(&ctx.serial);
            let dest = Path::new(&ctx.cfg.login_success_dir).join(export_final_name(
                file_path,
                original_name,
                ctx.cfg.check_coin,
                None,
            ));
            if file_path.is_file() {
                let _ = save_result(file_path, &dest);
            }
            ctx.state.success_count.fetch_add(1, Ordering::Relaxed);
            ctx.state.file_queue.release(original_name);
            return Ok(());
        }
    }

    // 7. Box (optional)
    if ctx.cfg.do_box {
        tasks::run_box(ctx)?;
    }
    ctx.disable_fixevent = true;

    if coin_after_box {
        coin_prefix = ctx.scan_coin_after_box()?;
    }

    // 8. CheckCoin + FindHero (without gacha)
    if ctx.cfg.check_coin
        && ctx.cfg.find_hero
        && !ctx.cfg.do_gacha
        && !ctx.cfg.new_gacha
        && !ctx.cfg.gacha_find
        && !ctx.cfg.gacha_check
    {
        return tasks::run_find_hero(ctx, file_path, original_name, coin_prefix.as_deref());
    }

    // 9. Standalone CheckCoin
    if ctx.cfg.check_coin
        && !ctx.cfg.gacha_find
        && !ctx.cfg.find_hero
        && !ctx.cfg.gacha_free
        && !ctx.cfg.gacha_check
        && !ctx.cfg.do_gacha
        && !ctx.cfg.new_gacha
    {
        return tasks::run_check_coin(ctx, file_path, original_name, coin_prefix.as_deref());
    }

    // 10. Standalone FindHero
    if ctx.cfg.find_hero
        && !ctx.cfg.gacha_check
        && !ctx.cfg.gacha_find
        && !ctx.cfg.do_gacha
        && !ctx.cfg.new_gacha
    {
        return tasks::run_find_hero(ctx, file_path, original_name, coin_prefix.as_deref());
    }

    // 11. Gacha Free
    if (ctx.cfg.gacha_free || ctx.cfg.gacha_check) && !ctx.cfg.gacha_find {
        if coin_low {
            if ctx.cfg.gacha_check {
                return tasks::run_find_hero(ctx, file_path, original_name, coin_prefix.as_deref());
            } else {
                return tasks::run_check_coin(ctx, file_path, original_name, coin_prefix.as_deref());
            }
        }
        return tasks::run_gacha_free(ctx, file_path, original_name, coin_prefix.as_deref());
    }

    // 12. Low coin skip for paid gacha
    if ctx.cfg.do_gacha && coin_low {
        if ctx.cfg.gacha_find {
            return tasks::run_find_hero(ctx, file_path, original_name, coin_prefix.as_deref());
        } else {
            return tasks::run_check_coin(ctx, file_path, original_name, coin_prefix.as_deref());
        }
    }

    // 13. Main Gacha (DO_GACHA / NEW_GACHA / CUSTOM_GACHA / GACHA500)
    let mut gacha_hero_found: Option<String> = None;
    if (ctx.cfg.do_gacha || ctx.cfg.new_gacha) && !coin_low {
        gacha_hero_found = tasks::run_gacha_main(ctx, file_path, original_name)?;
    }

    // 14. Gacha + Find Hero
    if (ctx.cfg.gacha_find || ctx.cfg.find_hero) && (ctx.cfg.do_gacha || ctx.cfg.new_gacha) && !coin_low {
        return tasks::gacha_find_navigate_then_find_hero(
            ctx,
            file_path,
            original_name,
            coin_prefix.as_deref(),
        );
    }

    // 15. Final coin scan + export
    if ctx.cfg.check_coin && (ctx.cfg.do_gacha || ctx.cfg.new_gacha) {
        ctx.navigate_home()?;
        if let Some(nc) = ctx.scan_coin_number(60)? {
            coin_prefix = Some(nc);
        }
    }

    let clean_orig = export_base_name(file_path, original_name);
    let (dest_dir, mut final_name) = if ctx.cfg.do_gacha {
        if ctx.cfg.noscan {
            (PathBuf::from(FAST_RANDOM_DIR), clean_orig)
        } else if let Some(ref hero) = gacha_hero_found {
            ctx.state.record_hero(hero);
            (PathBuf::from(BACKUP_ID_DIR).join("hero1"), format!("{}+{}", hero, clean_orig))
        } else {
            (PathBuf::from(NO_HERO_DIR), clean_orig)
        }
    } else {
        (PathBuf::from(&ctx.cfg.login_success_dir), clean_orig)
    };

    if ctx.cfg.check_coin {
        final_name = crate::files::carry_coin_tag(&final_name, true, coin_prefix.as_deref());
    } else {
        final_name = crate::files::strip_coin_tag(&final_name);
    }

    let dest = dest_dir.join(&final_name);
    if file_path.is_file() {
        ctx.sleep_checked(Duration::from_secs(1))?;
        let _ = save_result(file_path, &dest);
        ctx.log(
            &format!("Sorted -> {}/{}", dest_dir.display(), final_name),
            Some("Sorted"),
            Some("working"),
        );
    }
    ctx.state.success_count.fetch_add(1, Ordering::Relaxed);
    ctx.state.file_queue.release(original_name);
    Ok(())
}
