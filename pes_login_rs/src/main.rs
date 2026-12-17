#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod adb;
mod config;
mod files;
mod ocr;
mod tasks;
mod vision;
mod worker;

use adb::AdbClient;
use config::AppConfig;
use eframe::egui;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use vision::TemplateBank;
use worker::{DeviceUiState, SharedAppState};

#[derive(PartialEq, Eq)]
enum ActiveTab {
    Dashboard,
    Config,
    Heroes,
}

struct PesLoginApp {
    state: Arc<SharedAppState>,
    adb: Arc<std::sync::Mutex<Option<AdbClient>>>,
    templates: Arc<TemplateBank>,
    cfg_edit: AppConfig,
    heroes_find_text: String,
    heroes_gacha_text: String,
    tab: ActiveTab,
    auto_scroll: bool,
    save_msg: String,
    autorun_pending: bool,
    last_queue_poll: Instant,
    last_move_ls_date: String,
}

impl PesLoginApp {
    fn new() -> Self {
        // Locate working directory containing `img/`
        if let Ok(exe) = std::env::current_exe() {
            let mut cur = exe.parent();
            while let Some(dir) = cur {
                if dir.join("img").is_dir() {
                    let _ = std::env::set_current_dir(dir);
                    break;
                }
                cur = dir.parent();
            }
        }

        let cfg = AppConfig::load_from_disk();
        let cfg_edit = cfg.clone();
        let heroes_find_text = cfg.list_find_hero.join("\n");
        let heroes_gacha_text = cfg.hero_list.join("\n");
        let autorun_pending = cfg.autorun;
        let img_dir = PathBuf::from(&cfg.img_dir);
        let state = SharedAppState::new(cfg.clone());
        let state_init = Arc::clone(&state);

        let adb_slot = Arc::new(std::sync::Mutex::new(None));
        let adb_init = Arc::clone(&adb_slot);
        let cfg_init = cfg.clone();

        std::thread::spawn(move || {
            if let Some(a) = AdbClient::find() {
                a.set_screencap_limit(cfg_init.screencap_max_concurrent);
                state_init.log(format!("ADB ready: {}", a.adb_path));
                if let Some(tess) = ocr::find_tesseract_exe() {
                    state_init.log(format!("Tesseract OCR ready: {}", tess));
                } else {
                    state_init.log("WARN: tesseract.exe not found (OCR disabled until installed)");
                }
                state_init.log("Scanning MuMu ADB ports (5555..5755)...");
                a.connect_known_ports();
                let devs = a.list_devices();
                a.refresh_serial_index_map(&cfg_init);
                {
                    let mut g = state_init.devices.lock().unwrap();
                    g.clear();
                    for d in &devs {
                        g.push(DeviceUiState {
                            device_id: d.clone(),
                            step: "Ready".to_string(),
                            status: "Ready".to_string(),
                            badge: "idle".to_string(),
                            current_file: "-".to_string(),
                            iter: 0,
                        });
                    }
                }
                state_init.log(format!(
                    "Detected {} emulator(s): {}",
                    devs.len(),
                    devs.join(", ")
                ));
                *adb_init.lock().unwrap() = Some(a);
            } else {
                state_init.log("ERROR: adb.exe not found! Put adb.exe in ./adb/ or install MuMu.");
            }
        });

        Self {
            state,
            adb: adb_slot,
            templates: Arc::new(TemplateBank::new(img_dir)),
            cfg_edit,
            heroes_find_text,
            heroes_gacha_text,
            tab: ActiveTab::Dashboard,
            auto_scroll: true,
            save_msg: String::new(),
            autorun_pending,
            last_queue_poll: Instant::now(),
            last_move_ls_date: String::new(),
        }
    }

    fn scan_devices(&mut self) {
        let adb_opt = self.adb.lock().unwrap().clone();
        let Some(adb) = adb_opt else {
            self.state.log("ADB not ready yet...");
            return;
        };
        let st = Arc::clone(&self.state);
        let cfg = self.cfg_edit.clone();
        std::thread::spawn(move || {
            st.log("Scanning MuMu ports...");
            adb.connect_known_ports();
            let devs = adb.list_devices();
            adb.refresh_serial_index_map(&cfg);
            {
                let mut g = st.devices.lock().unwrap();
                g.clear();
                for d in &devs {
                    g.push(DeviceUiState {
                        device_id: d.clone(),
                        step: "Ready".to_string(),
                        status: "Ready".to_string(),
                        badge: "idle".to_string(),
                        current_file: "-".to_string(),
                        iter: 0,
                    });
                }
            }
            st.log(format!("Detected {} emulator(s): {}", devs.len(), devs.join(", ")));
        });
    }

    fn sync_cfg_to_state(&mut self) {
        self.cfg_edit.list_find_hero = self
            .heroes_find_text
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
        self.cfg_edit.hero_list = self
            .heroes_gacha_text
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
        *self.state.cfg.lock().unwrap() = self.cfg_edit.clone();
    }

    fn start_all(&mut self) {
        if self.state.running.load(Ordering::Relaxed) {
            return;
        }
        let Some(adb) = self.adb.lock().unwrap().clone() else {
            self.state.log("Cannot start: ADB not found");
            return;
        };
        let mut devs: Vec<String> = {
            let cur: Vec<String> = self
                .state
                .devices
                .lock()
                .unwrap()
                .iter()
                .map(|d| d.device_id.clone())
                .collect();
            if cur.is_empty() {
                adb.list_devices()
            } else {
                cur
            }
        };
        if devs.is_empty() {
            self.state.log("No emulators connected!");
            return;
        }

        self.sync_cfg_to_state();
        let max_active = self.cfg_edit.max_active_devices;
        if max_active > 0 && devs.len() > max_active {
            devs.truncate(max_active);
        }

        self.state.running.store(true, Ordering::Relaxed);
        let state = Arc::clone(&self.state);
        let templates = Arc::clone(&self.templates);

        std::thread::spawn(move || {
            for (idx, d) in devs.into_iter().enumerate() {
                if !state.running.load(Ordering::Relaxed) {
                    break;
                }
                if idx > 0 {
                    std::thread::sleep(Duration::from_millis(1200));
                }
                worker::spawn_worker(d, adb.clone(), Arc::clone(&templates), Arc::clone(&state));
            }
        });
    }

    fn stop_all(&mut self) {
        self.state.running.store(false, Ordering::Relaxed);
        self.state.log("Stopping all workers...");
    }

    fn check_scheduled_move_ls(&mut self) {
        if !self.cfg_edit.move_ls_enable {
            return;
        }
        let now = chrono::Local::now();
        let today = now.format("%Y-%m-%d").to_string();
        let hhmm = now.format("%H:%M").to_string();
        if hhmm == self.cfg_edit.move_ls_time.trim() && self.last_move_ls_date != today {
            self.last_move_ls_date = today;
            let moved = files::move_login_success_to_input(
                &self.cfg_edit.login_success_dir,
                &self.cfg_edit.input_dir,
            );
            self.state.refresh_queue_count();
            self.state.log(format!(
                "Scheduled Move ({}): moved {} file(s) from {} -> {}",
                hhmm, moved, self.cfg_edit.login_success_dir, self.cfg_edit.input_dir
            ));
        }
    }
}

impl Drop for PesLoginApp {
    fn drop(&mut self) {
        self.stop_all();
    }
}

impl eframe::App for PesLoginApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.request_repaint_after(Duration::from_millis(250));

        // Handle AUTORUN once ADB discovery finishes
        if self.autorun_pending && self.adb.lock().unwrap().is_some() {
            self.autorun_pending = false;
            if !self.state.devices.lock().unwrap().is_empty() {
                self.start_all();
            }
        }

        if self.last_queue_poll.elapsed() >= Duration::from_secs(3) {
            self.last_queue_poll = Instant::now();
            self.state.refresh_queue_count();
            self.check_scheduled_move_ls();
        }

        let is_running = self.state.running.load(Ordering::Relaxed);

        egui::TopBottomPanel::top("top_bar").show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.heading(
                    egui::RichText::new("PES Login Bot (Rust)")
                        .strong()
                        .color(egui::Color32::from_rgb(100, 210, 255)),
                );
                ui.separator();

                if !is_running {
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new("▶ START").strong().color(egui::Color32::WHITE),
                            )
                            .fill(egui::Color32::from_rgb(30, 150, 70)),
                        )
                        .clicked()
                    {
                        self.start_all();
                    }
                } else if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("■ STOP").strong().color(egui::Color32::WHITE),
                        )
                        .fill(egui::Color32::from_rgb(190, 45, 45)),
                    )
                    .clicked()
                {
                    self.stop_all();
                }

                if ui.add_enabled(!is_running, egui::Button::new("🔄 Scan ADB")).clicked() {
                    self.scan_devices();
                }

                ui.separator();
                ui.selectable_value(&mut self.tab, ActiveTab::Dashboard, "📊 Dashboard");
                ui.selectable_value(&mut self.tab, ActiveTab::Config, "⚙ Config");
                ui.selectable_value(&mut self.tab, ActiveTab::Heroes, "⭐ Heroes");

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let ok = self.state.success_count.load(Ordering::Relaxed);
                    let hero = self.state.hero_count.load(Ordering::Relaxed);
                    let to = self.state.timeout_count.load(Ordering::Relaxed);
                    let fl = self.state.fail_count.load(Ordering::Relaxed);
                    let q = self.state.queue_count.load(Ordering::Relaxed);
                    ui.label(egui::RichText::new(format!("✗ Fail: {}", fl)).color(egui::Color32::from_rgb(240, 95, 95)));
                    ui.label(egui::RichText::new(format!("⏱ TO: {}", to)).color(egui::Color32::from_rgb(230, 140, 80)));
                    ui.label(egui::RichText::new(format!("⭐ Hero: {}", hero)).color(egui::Color32::from_rgb(255, 215, 70)));
                    ui.label(egui::RichText::new(format!("✓ OK: {}", ok)).color(egui::Color32::from_rgb(80, 220, 120)));
                    ui.label(egui::RichText::new(format!("Queue: {}", q)).color(egui::Color32::LIGHT_GRAY));
                });
            });
            ui.add_space(6.0);
        });

        egui::TopBottomPanel::bottom("log_panel")
            .resizable(true)
            .default_height(190.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Live Logs").strong());
                    ui.checkbox(&mut self.auto_scroll, "Auto-scroll");
                    if ui.button("Clear").clicked() {
                        self.state.logs.lock().unwrap().clear();
                    }
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .stick_to_bottom(self.auto_scroll)
                    .show(ui, |ui| {
                        let logs = self.state.logs.lock().unwrap();
                        for ln in logs.iter() {
                            ui.label(egui::RichText::new(ln).monospace().size(11.5));
                        }
                    });
            });

        egui::CentralPanel::default().show(ctx, |ui| match self.tab {
            ActiveTab::Dashboard => {
                egui::SidePanel::right("heroes_panel")
                    .resizable(true)
                    .default_width(210.0)
                    .show_inside(ui, |ui| {
                        ui.heading("🏆 Heroes Found");
                        ui.separator();
                        let heroes = self.state.heroes_found.lock().unwrap().clone();
                        if heroes.is_empty() {
                            ui.label(egui::RichText::new("No heroes yet...").color(egui::Color32::GRAY));
                        } else {
                            let mut items: Vec<(String, usize)> = heroes.into_iter().collect();
                            items.sort_by(|a, b| b.1.cmp(&a.1));
                            egui::ScrollArea::vertical().show(ui, |ui| {
                                for (name, cnt) in items {
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(&name)
                                                .color(egui::Color32::from_rgb(255, 220, 100))
                                                .strong(),
                                        );
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            ui.monospace(format!("x{}", cnt));
                                        });
                                    });
                                }
                            });
                        }
                    });

                ui.heading("Emulators");
                ui.separator();
                let devs = self.state.devices.lock().unwrap().clone();
                let mut reset_req: Option<String> = None;

                egui::ScrollArea::vertical().show(ui, |ui| {
                    egui::Grid::new("devices_grid")
                        .num_columns(7)
                        .striped(true)
                        .spacing([12.0, 6.0])
                        .show(ui, |ui| {
                            ui.strong("#");
                            ui.strong("Device");
                            ui.strong("Step");
                            ui.strong("Status");
                            ui.strong("Iter");
                            ui.strong("Current .dat");
                            ui.strong("Action");
                            ui.end_row();

                            for (idx, d) in devs.iter().enumerate() {
                                let color = match d.badge.as_str() {
                                    "working" => egui::Color32::from_rgb(90, 190, 255),
                                    "stuck" => egui::Color32::from_rgb(245, 190, 65),
                                    "error" => egui::Color32::from_rgb(240, 95, 95),
                                    _ => egui::Color32::GRAY,
                                };
                                ui.label(format!("{}", idx + 1));
                                ui.monospace(&d.device_id);
                                ui.label(egui::RichText::new(&d.step).color(color).strong());
                                ui.label(&d.status);
                                ui.monospace(format!("{}", d.iter));
                                ui.label(&d.current_file);
                                if ui.small_button("↺ Reset").clicked() {
                                    reset_req = Some(d.device_id.clone());
                                }
                                ui.end_row();
                            }
                        });
                });

                if let Some(serial) = reset_req {
                    self.state.trigger_manual_reset(&serial);
                }
            }

            ActiveTab::Config => {
                ui.horizontal(|ui| {
                    ui.heading("⚙ Configuration (pes_config.json)");
                    if ui.button("💾 Save Config").clicked() {
                        self.sync_cfg_to_state();
                        match self.cfg_edit.save_to_disk() {
                            Ok(_) => {
                                self.save_msg = "Saved pes_config.json ✓".to_string();
                                self.state.log("Saved pes_config.json");
                            }
                            Err(e) => self.save_msg = format!("Save error: {}", e),
                        }
                    }
                    if ui.button("📦 Move login-success → input-id").clicked() {
                        let moved = files::move_login_success_to_input(
                            &self.cfg_edit.login_success_dir,
                            &self.cfg_edit.input_dir,
                        );
                        self.state.refresh_queue_count();
                        self.save_msg = format!("Moved {} file(s) → input-id", moved);
                        self.state.log(&self.save_msg);
                    }
                    if !self.save_msg.is_empty() {
                        ui.label(egui::RichText::new(&self.save_msg).color(egui::Color32::from_rgb(80, 220, 120)));
                    }
                });
                ui.separator();

                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.columns(2, |cols| {
                        cols[0].strong("Core Modes");
                        cols[0].checkbox(&mut self.cfg_edit.login_fast, "⚡ LOGIN_FAST (เจอ checkpointlogin จบรอบเลย)");
                        cols[0].checkbox(&mut self.cfg_edit.event_img, "🎪 EVENT_IMG (กด play22..play31)");
                        cols[0].checkbox(&mut self.cfg_edit.do_box, "📦 DO_BOX (เปิดกล่อง box1..box4)");
                        cols[0].checkbox(&mut self.cfg_edit.getcode, "🎁 GETCODE (กรอกโค้ดก่อน Box)");
                        cols[0].horizontal(|ui| {
                            ui.label("GETCODE_TEXT:");
                            ui.add(egui::TextEdit::singleline(&mut self.cfg_edit.getcode_text).desired_width(130.0));
                        });
                        cols[0].checkbox(&mut self.cfg_edit.getquest, "📋 GETQUEST (เก็บเควสก่อน Box)");
                        cols[0].separator();

                        cols[0].strong("Gacha Modes");
                        cols[0].checkbox(&mut self.cfg_edit.do_gacha, "🎲 DO_GACHA (สุ่มกาชา)");
                        cols[0].checkbox(&mut self.cfg_edit.new_gacha, "🆕 NEW_GACHA (new-gacha1)");
                        cols[0].checkbox(&mut self.cfg_edit.new_gacha_swipe, "👉 NEW_GACHA_SWIPE");
                        cols[0].checkbox(&mut self.cfg_edit.custom_gacha, "🔁 CUSTOM_GACHA (loopgacha1)");
                        cols[0].horizontal(|ui| {
                            ui.label("GACHA_LOOP_LIMIT (0=unlimited):");
                            ui.add(egui::DragValue::new(&mut self.cfg_edit.gacha_loop_limit).range(0..=200));
                        });
                        cols[0].checkbox(&mut self.cfg_edit.gacha500, "💎 GACHA500");
                        cols[0].checkbox(&mut self.cfg_edit.one_gacha500, "1️⃣ ONE_GACHA500");
                        cols[0].checkbox(&mut self.cfg_edit.only_gacha500, "🎯 ONLY_GACHA500");
                        cols[0].horizontal(|ui| {
                            ui.label("COIN_GACHA_THRESHOLD:");
                            ui.add(egui::DragValue::new(&mut self.cfg_edit.coin_gacha_threshold).range(0..=10000));
                        });
                        cols[0].checkbox(&mut self.cfg_edit.gacha_free, "🆓 GACHA_FREE");
                        cols[0].horizontal(|ui| {
                            ui.label("GACHA_FREE_LOOPS:");
                            ui.add(egui::DragValue::new(&mut self.cfg_edit.gacha_free_loops).range(1..=50));
                        });
                        cols[0].checkbox(&mut self.cfg_edit.gacha_check, "🔎 GACHA_CHECK (Free + Find)");
                        cols[0].checkbox(&mut self.cfg_edit.gacha_find, "🔎 GACHA_FIND (Paid + Find)");

                        cols[1].strong("Find Hero & Coin");
                        cols[1].checkbox(&mut self.cfg_edit.find_hero, "🔍 FIND_HERO (fin1..fin13)");
                        cols[1].checkbox(&mut self.cfg_edit.find_img, "🖼 FIND_IMG (สแกนรูปจาก img/find-img)");
                        cols[1].checkbox(&mut self.cfg_edit.check_coin, "🪙 CHECK_COIN (สแกนเหรียญ OCR)");
                        cols[1].horizontal(|ui| {
                            ui.label("GACHA_MIN_COIN:");
                            ui.add(egui::DragValue::new(&mut self.cfg_edit.gacha_min_coin).range(0..=5000));
                        });
                        cols[1].checkbox(&mut self.cfg_edit.noscan, "⏩ NOSCAN (ข้าม OCR → fast-random)");
                        cols[1].checkbox(&mut self.cfg_edit.skip_animation, "⚡ SKIPANIMATION");
                        cols[1].checkbox(&mut self.cfg_edit.debug_ocr, "🐛 DEBUG_OCR (เซฟรูปลง debug-ocr/)");
                        cols[1].separator();

                        cols[1].strong("System, MuMu & Performance");
                        cols[1].checkbox(&mut self.cfg_edit.autorun, "🚀 AUTORUN on launch");
                        cols[1].checkbox(&mut self.cfg_edit.timeout_enable, "⏱ TIMEOUT_ENABLE");
                        cols[1].horizontal(|ui| {
                            ui.label("TIMEOUT_MINUTES:");
                            ui.add(egui::DragValue::new(&mut self.cfg_edit.timeout_minutes).range(1..=180));
                        });
                        cols[1].checkbox(&mut self.cfg_edit.move_ls_enable, "📅 Daily Move login-success → input-id");
                        cols[1].horizontal(|ui| {
                            ui.label("MOVE_LS_TIME (HH:MM):");
                            ui.add(egui::TextEdit::singleline(&mut self.cfg_edit.move_ls_time).desired_width(70.0));
                        });
                        cols[1].checkbox(&mut self.cfg_edit.use_mumu_root, "🔧 USE_MUMU_ROOT");
                        cols[1].checkbox(&mut self.cfg_edit.auto_restart_offline, "🔄 AUTO_RESTART_OFFLINE");
                        cols[1].checkbox(&mut self.cfg_edit.disable_vpn, "🛡 DISABLE_VPN");
                        cols[1].checkbox(&mut self.cfg_edit.img_roi_cache, "🧠 IMG_ROI_CACHE");
                        cols[1].horizontal(|ui| {
                            ui.label("SCREENCAP_MAX_CONCURRENT:");
                            ui.add(egui::DragValue::new(&mut self.cfg_edit.screencap_max_concurrent).range(0..=64));
                        });
                        cols[1].horizontal(|ui| {
                            ui.label("MAX_ACTIVE_DEVICES (0=all):");
                            ui.add(egui::DragValue::new(&mut self.cfg_edit.max_active_devices).range(0..=100));
                        });
                    });
                });
            }

            ActiveTab::Heroes => {
                ui.horizontal(|ui| {
                    ui.heading("⭐ Hero Target Lists");
                    if ui.button("💾 Save Lists").clicked() {
                        self.sync_cfg_to_state();
                        match self.cfg_edit.save_to_disk() {
                            Ok(_) => self.save_msg = "Saved hero lists ✓".to_string(),
                            Err(e) => self.save_msg = format!("Save error: {}", e),
                        }
                    }
                    if !self.save_msg.is_empty() {
                        ui.label(egui::RichText::new(&self.save_msg).color(egui::Color32::from_rgb(80, 220, 120)));
                    }
                });
                ui.separator();
                ui.columns(2, |cols| {
                    cols[0].strong("list_find_hero (Find Hero & Gacha Free) — 1 per line");
                    egui::ScrollArea::vertical().id_salt("find_h").show(&mut cols[0], |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.heroes_find_text)
                                .desired_width(f32::INFINITY)
                                .desired_rows(20),
                        );
                    });
                    cols[1].strong("hero_list (Normal Gacha) — 1 per line");
                    egui::ScrollArea::vertical().id_salt("gacha_h").show(&mut cols[1], |ui| {
                        ui.add(
                            egui::TextEdit::multiline(&mut self.heroes_gacha_text)
                                .desired_width(f32::INFINITY)
                                .desired_rows(20),
                        );
                    });
                });
            }
        });
    }
}

fn install_thai_font(ctx: &egui::Context) {
    let candidates = [
        r"C:\Windows\Fonts\tahoma.ttf",
        r"C:\Windows\Fonts\leelawui.ttf",
        r"C:\Windows\Fonts\LeelawUI.ttf",
    ];
    for p in candidates {
        if let Ok(bytes) = std::fs::read(p) {
            let mut fonts = egui::FontDefinitions::default();
            fonts
                .font_data
                .insert("thai".to_owned(), egui::FontData::from_owned(bytes));
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .push("thai".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("thai".to_owned());
            ctx.set_fonts(fonts);
            break;
        }
    }
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        let _ = std::fs::write("pes_login_crash.log", format!("PANIC: {}\n", info));
    }));
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 680.0])
            .with_title("PES Login Bot (Rust v0.1.0)"),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    if let Err(e) = eframe::run_native(
        "PES Login Bot (Rust)",
        opts,
        Box::new(|cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            install_thai_font(&cc.egui_ctx);
            Ok(Box::new(PesLoginApp::new()))
        }),
    ) {
        let _ = std::fs::write("pes_login_crash.log", format!("EFRAME ERROR: {:?}\n", e));
    }
}
