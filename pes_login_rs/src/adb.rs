use crate::config::AppConfig;
use crate::vision::ScreenFrame;
use std::collections::HashMap;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const CREATE_NO_WINDOW: u32 = 0x08000000;
pub const GAME_PKG: &str = "jp.konami.pesam";
pub const REMOTE_AUTH_DIR: &str = "/data/data/jp.konami.pesam/files/SaveData/AUTH";
pub const REMOTE_DAT_FILE: &str = "/data/data/jp.konami.pesam/files/SaveData/AUTH/online_user_id_data.dat";

const VPN_PACKAGES: &[&str] = &[
    "com.wireguard.android",
    "com.cloudflare.onedotonedotone",
    "com.v2ray.ang",
    "com.github.kr328.clash",
    "com.github.shadowsocks",
    "net.openvpn.openvpn",
    "de.blinkt.openvpn",
];

struct DynamicGateInner {
    limit: usize,
    active: usize,
}

pub struct DynamicGate {
    inner: Mutex<DynamicGateInner>,
    cv: Condvar,
}

impl DynamicGate {
    pub fn new(limit: usize) -> Self {
        Self {
            inner: Mutex::new(DynamicGateInner { limit, active: 0 }),
            cv: Condvar::new(),
        }
    }

    pub fn set_limit(&self, limit: usize) {
        let mut g = self.inner.lock().unwrap();
        if g.limit != limit {
            g.limit = limit;
            self.cv.notify_all();
        }
    }

    pub fn acquire(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut g = self.inner.lock().unwrap();
        if g.limit == 0 {
            return false;
        }
        while g.active >= g.limit {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (ng, _) = self.cv.wait_timeout(g, deadline - now).unwrap();
            g = ng;
            if g.limit == 0 {
                return false;
            }
        }
        g.active += 1;
        true
    }

    pub fn release(&self) {
        let mut g = self.inner.lock().unwrap();
        if g.active > 0 {
            g.active -= 1;
        }
        self.cv.notify_one();
    }
}

#[derive(Clone)]
pub struct AdbClient {
    pub adb_path: String,
    screencap_gate: Arc<DynamicGate>,
    last_screencap: Arc<Mutex<HashMap<String, Instant>>>,
    last_launch: Arc<Mutex<HashMap<String, Instant>>>,
    global_launch_lock: Arc<Mutex<Instant>>,
    activity_cache: Arc<Mutex<HashMap<String, String>>>,
    serial_to_mumu: Arc<Mutex<HashMap<String, String>>>,
    mumu_restart_lock: Arc<Mutex<Option<Instant>>>,
    mumu_last_restart: Arc<Mutex<HashMap<String, Instant>>>,
    launch_slots: Arc<Mutex<HashMap<String, Instant>>>,
}

impl AdbClient {
    pub fn find() -> Option<Self> {
        let candidates = [
            r"adb\adb.exe",
            r"adb\adb",
            "adb.exe",
            "adb",
            r"C:\Program Files\Netease\MuMuPlayer\nx_main\adb.exe",
            r"C:\Program Files\Netease\MuMuPlayerGlobal-12.0\shell\adb.exe",
            r"C:\Program Files\Netease\MuMu Player 12\shell\adb.exe",
            r"C:\Program Files\Netease\MuMuPlayer-12.0\shell\adb.exe",
            r"D:\Program Files\Netease\MuMuPlayerGlobal-12.0\shell\adb.exe",
            r"D:\Program Files\Netease\MuMu Player 12\shell\adb.exe",
        ];
        for c in candidates {
            let ok = Command::new(c)
                .arg("version")
                .creation_flags(CREATE_NO_WINDOW)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if ok {
                return Some(Self {
                    adb_path: c.to_string(),
                    screencap_gate: Arc::new(DynamicGate::new(8)),
                    last_screencap: Arc::new(Mutex::new(HashMap::new())),
                    last_launch: Arc::new(Mutex::new(HashMap::new())),
                    global_launch_lock: Arc::new(Mutex::new(Instant::now() - Duration::from_secs(10))),
                    activity_cache: Arc::new(Mutex::new(HashMap::new())),
                    serial_to_mumu: Arc::new(Mutex::new(HashMap::new())),
                    mumu_restart_lock: Arc::new(Mutex::new(None)),
                    mumu_last_restart: Arc::new(Mutex::new(HashMap::new())),
                    launch_slots: Arc::new(Mutex::new(HashMap::new())),
                });
            }
        }
        None
    }

    pub fn set_screencap_limit(&self, limit: usize) {
        self.screencap_gate.set_limit(limit);
    }

    pub fn run(&self, args: &[&str]) -> Option<Vec<u8>> {
        let out = Command::new(&self.adb_path)
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        if out.status.success() {
            Some(out.stdout)
        } else {
            None
        }
    }

    pub fn shell(&self, dev: &str, cmd: &str) -> String {
        Command::new(&self.adb_path)
            .args(["-s", dev, "shell", cmd])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map(|o| {
                let mut s = String::from_utf8_lossy(&o.stdout).to_string();
                if s.trim().is_empty() {
                    s = String::from_utf8_lossy(&o.stderr).to_string();
                }
                s
            })
            .unwrap_or_default()
    }

    pub fn connect_known_ports(&self) {
        let ports: Vec<u16> = (5555..=5755).step_by(2).collect();
        let chunk_size = (ports.len() + 15) / 16;
        let mut handles = Vec::new();
        for chunk in ports.chunks(chunk_size.max(1)) {
            let chunk_vec = chunk.to_vec();
            let adb_path = self.adb_path.clone();
            handles.push(std::thread::spawn(move || {
                for port in chunk_vec {
                    let addr = format!("127.0.0.1:{}", port);
                    let _ = Command::new(&adb_path)
                        .args(["connect", &addr])
                        .creation_flags(CREATE_NO_WINDOW)
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
            }));
        }
        for h in handles {
            let _ = h.join();
        }
    }

    pub fn device_boot_id(&self, serial: &str) -> Option<String> {
        let out = self.shell(serial, "cat /proc/sys/kernel/random/boot_id");
        let v = out.trim();
        if v.len() >= 16 && !v.contains(' ') && !v.to_ascii_lowercase().contains("no such") {
            Some(v.to_string())
        } else {
            None
        }
    }

    pub fn list_devices(&self) -> Vec<String> {
        let out = self.run(&["devices"]).unwrap_or_default();
        let text = String::from_utf8_lossy(&out);
        let mut raw_list = Vec::new();
        for ln in text.lines().skip(1) {
            let parts: Vec<&str> = ln.split_whitespace().collect();
            if parts.len() >= 2 && parts[1] == "device" {
                raw_list.push(parts[0].to_string());
            }
        }

        // Normalize emulator-XXXX -> 127.0.0.1:(XXXX+1)
        let mut port_map: HashMap<String, String> = HashMap::new();
        for serial in raw_list {
            let port_opt = if let Some(rest) = serial.strip_prefix("127.0.0.1:") {
                rest.parse::<u16>().ok()
            } else if let Some(rest) = serial.strip_prefix("emulator-") {
                rest.parse::<u16>().ok().map(|p| p + 1)
            } else {
                None
            };
            if let Some(p) = port_opt {
                let key = format!("port:{}", p);
                if !port_map.contains_key(&key) || serial.starts_with("127.0.0.1:") {
                    port_map.insert(key, serial);
                }
            } else {
                port_map.insert(serial.clone(), serial);
            }
        }

        let mut final_list = Vec::new();
        for serial in port_map.into_values() {
            if let Some(rest) = serial.strip_prefix("emulator-") {
                if let Ok(p) = rest.parse::<u16>() {
                    let ip_serial = format!("127.0.0.1:{}", p + 1);
                    let _ = Command::new(&self.adb_path)
                        .args(["connect", &ip_serial])
                        .creation_flags(CREATE_NO_WINDOW)
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                    final_list.push(ip_serial);
                    continue;
                }
            }
            final_list.push(serial);
        }

        // Dedup by boot_id (prefer 55xx port)
        if final_list.len() > 1 {
            let is_55xx = |s: &str| -> bool {
                s.split(':')
                    .nth(1)
                    .and_then(|p| p.parse::<u16>().ok())
                    .map(|p| (5555..=5755).contains(&p))
                    .unwrap_or(false)
            };
            let mut chosen: HashMap<String, usize> = HashMap::new();
            let mut deduped: Vec<String> = Vec::new();
            for s in final_list {
                if let Some(bid) = self.device_boot_id(&s) {
                    if let Some(&idx) = chosen.get(&bid) {
                        if is_55xx(&s) && !is_55xx(&deduped[idx]) {
                            deduped[idx] = s;
                        }
                    } else {
                        chosen.insert(bid, deduped.len());
                        deduped.push(s);
                    }
                } else {
                    deduped.push(s);
                }
            }
            final_list = deduped;
        }

        final_list.sort();
        final_list
    }

    pub fn is_online(&self, dev: &str) -> bool {
        Command::new(&self.adb_path)
            .args(["-s", dev, "get-state"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "device")
            .unwrap_or(false)
    }

    pub fn try_reconnect(&self, serial: &str) {
        let _ = Command::new(&self.adb_path)
            .arg("start-server")
            .creation_flags(CREATE_NO_WINDOW)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        for _ in 0..2 {
            if let Ok(out) = Command::new(&self.adb_path)
                .args(["connect", serial])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
            {
                let s = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
                if s.contains("connected") && !s.contains("cannot") {
                    return;
                }
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    pub fn capture_screen(&self, dev: &str, min_interval_sec: f64) -> Option<ScreenFrame> {
        // Per-device throttle outside global gate
        if min_interval_sec > 0.0 {
            let now = Instant::now();
            let wait_dur = {
                let mut map = self.last_screencap.lock().unwrap();
                let wait = if let Some(&last) = map.get(dev) {
                    let elapsed = now.duration_since(last).as_secs_f64();
                    if elapsed < min_interval_sec {
                        Some(Duration::from_secs_f64(min_interval_sec - elapsed))
                    } else {
                        None
                    }
                } else {
                    None
                };
                map.insert(dev.to_string(), now + wait.unwrap_or(Duration::ZERO));
                wait
            };
            if let Some(d) = wait_dur {
                std::thread::sleep(d);
            }
        }

        let held = self.screencap_gate.acquire(Duration::from_secs(20));
        let res = self.capture_screen_io(dev);
        if held {
            self.screencap_gate.release();
        }
        res
    }

    fn capture_screen_io(&self, dev: &str) -> Option<ScreenFrame> {
        if let Some(raw) = self.run(&["-s", dev, "exec-out", "screencap"]) {
            if raw.len() > 16 {
                let w = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) as usize;
                let h = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]) as usize;
                if w > 0 && h > 0 && w <= 4096 && h <= 4096 {
                    let body = w * h * 4;
                    if raw.len() >= 16 + body {
                        // Android 11+ screencap header is 16 bytes; older is 12 bytes
                        if let Some(f) = ScreenFrame::from_rgba(w, h, &raw[16..16 + body]) {
                            return Some(f);
                        }
                    } else if raw.len() >= 12 + body {
                        if let Some(f) = ScreenFrame::from_rgba(w, h, &raw[12..12 + body]) {
                            return Some(f);
                        }
                    }
                }
            }
            if let Some(f) = ScreenFrame::from_encoded_bytes(&raw) {
                return Some(f);
            }
        }
        let png = self.run(&["-s", dev, "exec-out", "screencap", "-p"])?;
        ScreenFrame::from_encoded_bytes(&png)
    }

    pub fn click(&self, dev: &str, x: i32, y: i32) {
        self.swipe(dev, x, y, x, y, 100);
    }

    pub fn swipe(&self, dev: &str, x1: i32, y1: i32, x2: i32, y2: i32, duration_ms: u32) {
        let s1 = x1.to_string();
        let s2 = y1.to_string();
        let s3 = x2.to_string();
        let s4 = y2.to_string();
        let sd = duration_ms.to_string();
        let _ = Command::new(&self.adb_path)
            .args(["-s", dev, "shell", "input", "swipe", &s1, &s2, &s3, &s4, &sd])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }

    pub fn draganddrop(&self, dev: &str, x1: i32, y1: i32, x2: i32, y2: i32, duration_ms: u32) {
        let cmd = format!("input draganddrop {} {} {} {} {}", x1, y1, x2, y2, duration_ms);
        let _ = self.shell(dev, &cmd);
    }

    pub fn keyevent(&self, dev: &str, code: &str) {
        let _ = Command::new(&self.adb_path)
            .args(["-s", dev, "shell", "input", "keyevent", code])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }

    pub fn input_text(&self, dev: &str, text: &str) {
        let escaped = text.replace('\'', "");
        let _ = self.shell(dev, &format!("input text '{}'", escaped));
    }

    pub fn force_stop(&self, dev: &str) {
        let _ = self.shell(dev, &format!("am force-stop {}", GAME_PKG));
    }

    pub fn clear_auth(&self, dev: &str) {
        let _ = self.shell(
            dev,
            &format!("su -c 'rm -f {} && rm -rf {}/*'", REMOTE_DAT_FILE, REMOTE_AUTH_DIR),
        );
    }

    pub fn check_game_pid(&self, dev: &str) -> Option<String> {
        let out = self.shell(dev, &format!("pidof {}", GAME_PKG));
        let pid = out.split_whitespace().next().unwrap_or("");
        if !pid.is_empty() && pid.chars().all(|c| c.is_ascii_digit()) {
            Some(pid.to_string())
        } else {
            None
        }
    }

    fn resolve_pes_activity(&self, dev: &str) -> Option<String> {
        if let Some(cached) = self.activity_cache.lock().unwrap().get(dev) {
            return Some(cached.clone());
        }
        let out = self.shell(dev, &format!("cmd package resolve-activity --brief {}", GAME_PKG));
        for ln in out.lines() {
            let s = ln.trim();
            if s.contains('/') && !s.starts_with("priority=") {
                self.activity_cache.lock().unwrap().insert(dev.to_string(), s.to_string());
                return Some(s.to_string());
            }
        }
        None
    }

    pub fn launch_game(&self, dev: &str, settle_secs: u64) {
        // Per-device 5s cooldown
        let wait_dev = {
            let map = self.last_launch.lock().unwrap();
            map.get(dev).and_then(|&last| {
                let elapsed = last.elapsed();
                if elapsed < Duration::from_secs(5) {
                    Some(Duration::from_secs(5) - elapsed)
                } else {
                    None
                }
            })
        };
        if let Some(d) = wait_dev {
            std::thread::sleep(d);
        }

        // Global 1.5s gap
        {
            let mut last_global = self.global_launch_lock.lock().unwrap();
            let gap = Duration::from_millis(1500);
            if last_global.elapsed() < gap {
                std::thread::sleep(gap - last_global.elapsed());
            }
            let _ = self.shell(
                dev,
                &format!(
                    "am start -a android.intent.action.MAIN -c android.intent.category.LAUNCHER -p {}",
                    GAME_PKG
                ),
            );
            *last_global = Instant::now();
        }

        let mut started = false;
        for _ in 0..4 {
            std::thread::sleep(Duration::from_millis(500));
            if self.check_game_pid(dev).is_some() {
                started = true;
                break;
            }
        }
        if !started {
            if let Some(comp) = self.resolve_pes_activity(dev) {
                let _ = self.shell(dev, &format!("am start -n {}", comp));
                std::thread::sleep(Duration::from_millis(1000));
            }
            if self.check_game_pid(dev).is_none() {
                let _ = self.shell(
                    dev,
                    &format!("monkey -p {} -c android.intent.category.LAUNCHER 1", GAME_PKG),
                );
                std::thread::sleep(Duration::from_millis(500));
            }
        }

        self.last_launch.lock().unwrap().insert(dev.to_string(), Instant::now());
        if settle_secs > 0 {
            std::thread::sleep(Duration::from_secs(settle_secs));
        }
    }

    pub fn acquire_launch_slot(&self, serial: &str, max_n: usize, max_sec: u64) -> bool {
        if max_n == 0 {
            return true;
        }
        let mut slots = self.launch_slots.lock().unwrap();
        let now = Instant::now();
        let max_dur = Duration::from_secs(max_sec.max(10));
        slots.retain(|_, t| now.duration_since(*t) <= max_dur);
        slots.remove(serial);
        if slots.len() < max_n {
            slots.insert(serial.to_string(), now);
            true
        } else {
            false
        }
    }

    pub fn release_launch_slot(&self, serial: &str) {
        self.launch_slots.lock().unwrap().remove(serial);
    }

    pub fn disable_vpn(&self, dev: &str) {
        let mut parts: Vec<String> = Vec::new();
        for p in VPN_PACKAGES {
            parts.push(format!("am force-stop {}", p));
            parts.push(format!("pm enable {} >/dev/null 2>&1", p));
        }
        parts.push("settings delete secure always_on_vpn_app".to_string());
        parts.push("settings put secure always_on_vpn_lockdown 0".to_string());
        parts.push("settings put global http_proxy :0".to_string());
        parts.push("settings delete global global_http_proxy_host".to_string());
        parts.push("settings delete global global_http_proxy_port".to_string());
        let cmd = parts.join("; ");
        let _ = self.shell(dev, &cmd);
    }

    pub fn push_dat_to_device(&self, dev: &str, local_path: &Path, input_dir: &str) -> bool {
        let safe_id: String = dev
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect();
        let tmp_local = Path::new(input_dir).join(format!("_push_{}.dat", safe_id));
        let tmp_remote = "/data/local/tmp/online_user_id_data.dat";

        // 1. Force stop
        self.force_stop(dev);
        std::thread::sleep(Duration::from_millis(200));

        // 2. Clear auth dir
        let _ = self.shell(
            dev,
            &format!(
                "su -c 'rm -rf {}/* && mkdir -p {} && chmod 777 {}'",
                REMOTE_AUTH_DIR, REMOTE_AUTH_DIR, REMOTE_AUTH_DIR
            ),
        );
        std::thread::sleep(Duration::from_millis(100));

        // 3. Copy to temp and push
        if std::fs::copy(local_path, &tmp_local).is_err() {
            return false;
        }
        let push_ok = Command::new(&self.adb_path)
            .args([
                "-s",
                dev,
                "push",
                tmp_local.to_string_lossy().as_ref(),
                tmp_remote,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        let _ = std::fs::remove_file(&tmp_local);
        if !push_ok {
            return false;
        }

        // 4. Move to game AUTH dir + chmod 666 + sync
        let _ = self.shell(
            dev,
            &format!(
                "su -c 'cp {} {} && chmod 666 {} && rm -f {} && sync'",
                tmp_remote, REMOTE_DAT_FILE, REMOTE_DAT_FILE, tmp_remote
            ),
        );

        // 5. Verify
        std::thread::sleep(Duration::from_millis(200));
        let check = self.shell(dev, &format!("su -c 'ls -l {}'", REMOTE_DAT_FILE));
        !check.trim().is_empty() && !check.contains("No such")
    }

    pub fn is_root(&self, dev: &str, use_su: bool) -> bool {
        let cmd = if use_su { "su -c 'id'" } else { "id" };
        self.shell(dev, cmd).contains("uid=0")
    }

    pub fn find_mumu_manager(cfg: &AppConfig) -> Option<String> {
        if !cfg.mumu_manager.is_empty() && Path::new(&cfg.mumu_manager).is_file() {
            return Some(cfg.mumu_manager.clone());
        }
        let bases = [
            r"C:\Program Files\Netease",
            r"C:\Program Files (x86)\Netease",
            r"D:\Program Files\Netease",
            r"E:\Program Files\Netease",
        ];
        let subs = [
            r"MuMuPlayer\nx_main\MuMuManager.exe",
            r"MuMuPlayerGlobal-12.0\nx_main\MuMuManager.exe",
            r"MuMuPlayer-12.0\nx_main\MuMuManager.exe",
            r"MuMuPlayerGlobal-12.0\shell\MuMuManager.exe",
            r"MuMu Player 12\shell\MuMuManager.exe",
            r"MuMuPlayer\shell\MuMuManager.exe",
        ];
        for b in bases {
            for s in subs {
                let p = PathBuf::from(b).join(s);
                if p.is_file() {
                    return Some(p.to_string_lossy().to_string());
                }
            }
        }
        None
    }

    fn run_mumu(&self, cfg: &AppConfig, args: &[&str]) -> Option<String> {
        let exe = Self::find_mumu_manager(cfg)?;
        let out = Command::new(exe)
            .args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .ok()?;
        Some(String::from_utf8_lossy(&out.stdout).to_string())
    }

    pub fn refresh_serial_index_map(&self, cfg: &AppConfig) {
        let Some(raw) = self.run_mumu(cfg, &["info", "-v", "all"]) else {
            return;
        };
        let Ok(val) = serde_json::from_str::<serde_json::Value>(raw.trim()) else {
            return;
        };
        let mut idx_ep: Vec<(String, String)> = Vec::new();
        if let Some(obj) = val.as_object() {
            if obj.contains_key("index") && obj.contains_key("adb_port") {
                if obj.get("is_android_started").and_then(|v| v.as_bool()).unwrap_or(false) {
                    if let Some(port) = obj.get("adb_port").and_then(|v| v.as_u64()) {
                        let idx = obj.get("index").map(|v| v.to_string().trim_matches('"').to_string()).unwrap_or_else(|| "0".to_string());
                        let ip = obj.get("adb_host_ip").and_then(|v| v.as_str()).unwrap_or("127.0.0.1");
                        idx_ep.push((idx, format!("{}:{}", ip, port)));
                    }
                }
            } else {
                for (k, v) in obj {
                    if let Some(inf) = v.as_object() {
                        if inf.get("is_android_started").and_then(|b| b.as_bool()).unwrap_or(false) {
                            if let Some(port) = inf.get("adb_port").and_then(|p| p.as_u64()) {
                                let idx = inf.get("index").map(|x| x.to_string().trim_matches('"').to_string()).unwrap_or_else(|| k.clone());
                                let ip = inf.get("adb_host_ip").and_then(|x| x.as_str()).unwrap_or("127.0.0.1");
                                idx_ep.push((idx, format!("{}:{}", ip, port)));
                            }
                        }
                    }
                }
            }
        }

        let mut map = self.serial_to_mumu.lock().unwrap();
        for (idx, ep) in &idx_ep {
            map.insert(ep.clone(), idx.clone());
        }
        drop(map);

        // Also match by boot_id for 55xx serials
        let serials = self.list_devices();
        let mut boot_to_idx: HashMap<String, String> = HashMap::new();
        for (idx, ep) in &idx_ep {
            self.try_reconnect(ep);
            if let Some(bid) = self.device_boot_id(ep) {
                boot_to_idx.insert(bid, idx.clone());
            }
        }
        let mut map = self.serial_to_mumu.lock().unwrap();
        for s in serials {
            if !map.contains_key(&s) {
                if let Some(bid) = self.device_boot_id(&s) {
                    if let Some(idx) = boot_to_idx.get(&bid) {
                        map.insert(s, idx.clone());
                    }
                }
            }
        }
    }

    pub fn mumu_index_for(&self, serial: &str, cfg: &AppConfig) -> Option<String> {
        if let Some(idx) = self.serial_to_mumu.lock().unwrap().get(serial) {
            return Some(idx.clone());
        }
        self.refresh_serial_index_map(cfg);
        self.serial_to_mumu.lock().unwrap().get(serial).cloned()
    }

    pub fn enable_root(&self, dev: &str, cfg: &AppConfig) {
        if cfg.use_mumu_root {
            let idx = self
                .mumu_index_for(dev, cfg)
                .unwrap_or_else(|| cfg.mumu_index.clone());
            let _ = self.run_mumu(cfg, &["setting", "-v", &idx, "-k", "root_permission", "-val", "true"]);
            std::thread::sleep(Duration::from_secs(1));
        } else {
            let _ = self.run(&["-s", dev, "root"]);
            let _ = self.run(&["-s", dev, "wait-for-device"]);
            std::thread::sleep(Duration::from_secs(cfg.root_toggle_wait));
        }
    }

    pub fn restart_mumu_instance(&self, serial: &str, cfg: &AppConfig) -> bool {
        {
            let map = self.mumu_last_restart.lock().unwrap();
            if let Some(&last) = map.get(serial) {
                if last.elapsed() < Duration::from_secs(cfg.offline_restart_cooldown) {
                    return false;
                }
            }
        }
        let Some(idx) = self.mumu_index_for(serial, cfg) else {
            return false;
        };
        {
            let mut last_boot = self.mumu_restart_lock.lock().unwrap();
            if let Some(prev) = *last_boot {
                let gap = Duration::from_secs(30);
                if prev.elapsed() < gap {
                    std::thread::sleep(gap - prev.elapsed());
                }
            }
            self.mumu_last_restart.lock().unwrap().insert(serial.to_string(), Instant::now());
            *last_boot = Some(Instant::now());

            let _ = self.run_mumu(cfg, &["control", "-v", &idx, "shutdown"]);
            std::thread::sleep(Duration::from_secs(10));
            let _ = self.run_mumu(cfg, &["control", "-v", &idx, "launch"]);
        }

        let deadline = Instant::now() + Duration::from_secs(cfg.offline_boot_wait);
        while Instant::now() < deadline {
            self.try_reconnect(serial);
            if self.is_online(serial) {
                let boot = self.shell(serial, "getprop sys.boot_completed");
                if boot.trim() == "1" {
                    if cfg.use_mumu_root {
                        let _ = self.run_mumu(cfg, &["setting", "-v", &idx, "-k", "root_permission", "-val", "true"]);
                        std::thread::sleep(Duration::from_secs(2));
                    }
                    return true;
                }
            }
            std::thread::sleep(Duration::from_secs(3));
        }
        false
    }
}
