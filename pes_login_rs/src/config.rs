use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

pub const CONFIG_FILE: &str = "pes_config.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ExtarEntry {
    Simple(String),
    Named(String, String),
    Multi(Vec<(String, String)>),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    // Event & Box
    pub event_img: bool,
    pub do_box: bool,

    // Gacha modes
    pub do_gacha: bool,
    pub new_gacha: bool,
    pub new_gacha_swipe: bool,
    pub custom_gacha: bool,
    pub gacha_loop_limit: usize,
    pub gacha500: bool,
    pub coin_gacha_threshold: u32,
    pub cp_gacha4_threshold: f32,
    pub one_gacha500: bool,
    pub only_gacha500: bool,
    pub gacha_check: bool,
    pub gacha_find: bool,

    // Gacha Free
    pub gacha_free: bool,
    pub gacha_free_loops: usize,

    // Find Hero
    pub find_hero: bool,
    pub find_img: bool,
    pub find_img_dir: String,
    pub find_img_threshold: f32,
    pub extar_find_threshold: f32,

    // Coin & Scan
    pub check_coin: bool,
    pub gacha_min_coin: u32,
    pub noscan: bool,
    pub skip_animation: bool,
    pub login_fast: bool,

    // GetCode & GetQuest
    pub getcode: bool,
    pub getcode_text: String,
    pub getquest: bool,
    pub getquest_img_dir: String,

    // Paths
    pub img_dir: String,
    pub input_dir: String,
    pub login_success_dir: String,

    // Timeout & Autorun & Scheduler
    pub timeout_enable: bool,
    pub timeout_minutes: u64,
    pub autorun: bool,
    pub move_ls_enable: bool,
    pub move_ls_time: String,

    // Debug
    pub debug_ocr: bool,

    // MuMu & Root
    pub use_mumu_root: bool,
    pub mumu_manager: String,
    pub mumu_index: String,
    pub use_su: bool,
    pub root_toggle_wait: u64,

    // Offline Auto-Restart
    pub auto_restart_offline: bool,
    pub offline_restart_after: u64,
    pub offline_boot_wait: u64,
    pub offline_restart_cooldown: u64,

    // Performance & ADB Throttling
    pub max_active_devices: usize,
    pub screencap_max_concurrent: usize,
    pub screencap_interval: f64,
    pub img_roi_cache: bool,
    pub img_roi_pad: i32,
    pub launch_max_concurrent: usize,
    pub launch_slot_max_sec: u64,
    pub disable_vpn: bool,

    // Lists
    pub hero_list: Vec<String>,
    pub list_find_hero: Vec<String>,
    pub extar_find: HashMap<String, ExtarEntry>,
}

impl Default for AppConfig {
    fn default() -> Self {
        let mut extar_find = HashMap::new();
        extar_find.insert(
            "Lionel Messi".to_string(),
            ExtarEntry::Simple("extarfind1.png".to_string()),
        );
        extar_find.insert(
            "Mbappe".to_string(),
            ExtarEntry::Multi(vec![
                ("extarfind2.png".to_string(), "MbappeW".to_string()),
                ("extarfind3.bmp".to_string(), "MbappeO".to_string()),
            ]),
        );
        extar_find.insert(
            "Johan Cruyff".to_string(),
            ExtarEntry::Simple("extarfind4.bmp".to_string()),
        );
        extar_find.insert(
            "Johan Manzambi".to_string(),
            ExtarEntry::Simple("extarfind5.bmp".to_string()),
        );
        extar_find.insert(
            "Luka Modric".to_string(),
            ExtarEntry::Multi(vec![
                ("extarfind7.bmp".to_string(), "LukaN".to_string()),
                ("extarfind10.bmp".to_string(), "LukaO".to_string()),
            ]),
        );
        extar_find.insert(
            "Rui Costa".to_string(),
            ExtarEntry::Named("extarfind8.bmp".to_string(), "Rui Costa".to_string()),
        );
        extar_find.insert(
            "Diego Costa".to_string(),
            ExtarEntry::Named("extarfind9.bmp".to_string(), "Diego Costa".to_string()),
        );
        extar_find.insert(
            "Yaya Toure".to_string(),
            ExtarEntry::Named("extarfind11.bmp".to_string(), "Yaya toure".to_string()),
        );

        let default_find_heroes = vec![
            "Fabio Cannavaro", "Paolo Maldini", "Daniele De Rossi", "Didier Drogba",
            "Mohamed Salah", "Nico Paz", "Federico Dimarco", "rgson", "Arribas",
            "Aubameyang", "Ramedhan Saifullah", "Chrigor", "Lamine=x2", "Mbappe",
            "Joan Garcia", "Martin Odegaard", "Atep", "Gareth Bale", "Marcelo",
            "Peter Schmeichel", "Leonardo Bonucci", "Ronald Koeman", "Casemiro",
            "Erling Haaland", "Hugo Ekitike", "Declan Rice", "Hidetoshi Nakata",
            "Seigo Narazaki", "Shunsuke Nakamura", "Vitinha", "David Raya",
            "Kvaratskhelia", "Johan Cruyff", "Filippo Inzaghi", "Jordi Alba",
            "Oliver Kahn", "David Beckham", "Rivaldo", "Gianluigi Buffon",
            "Andrea Pirlo", "Gialuca Zambrotta", "Lilian Thuram", "Patrick Vieira",
            "Marcel Desailly", "Luis Suarez", "Schweinsteiger", "Bronckhorst",
            "Rodri", "Marc Cucurella", "Unai Simon", "Dani Olmo", "Ferran Torres",
            "Harry Kane", "Cristian Romero", "Lionel Messi", "Kevin De Bruyne",
            "James Rodriguez", "Nevmar", "Luka Modric", "Manuel Neuer",
            "Cristiano Ronaldo", "Jude Bellingham", "Ayyoub Bouaddi", "Michael Olise",
            "Enzo Fernandez", "Johan Manzambi", "Zlatan", "Ruud Gullit", "Rui Costa",
            "Abbiati", "Massimo Oddo", "Gennaro Gattuso", "Eden Hazard", "Diego Costa",
            "Gary Cahill", "George Best", "Alessandro", "Edwin van der", "Tomas Rosicky",
            "Carles Puyol", "Clarence Seedorf", "Xabi Alonso", "Yaya Toure",
            "Thierry Henry", "Sol Campbell", "Dennis Bergkamp", "David Seaman",
            "Emmanuel Petit",
        ]
        .into_iter()
        .map(String::from)
        .collect();

        Self {
            event_img: false,
            do_box: false,
            do_gacha: false,
            new_gacha: false,
            new_gacha_swipe: false,
            custom_gacha: false,
            gacha_loop_limit: 0,
            gacha500: false,
            coin_gacha_threshold: 800,
            cp_gacha4_threshold: 0.95,
            one_gacha500: false,
            only_gacha500: false,
            gacha_check: false,
            gacha_find: false,
            gacha_free: false,
            gacha_free_loops: 5,
            find_hero: false,
            find_img: true,
            find_img_dir: "find-img".to_string(),
            find_img_threshold: 0.85,
            extar_find_threshold: 0.80,
            check_coin: false,
            gacha_min_coin: 0,
            noscan: true,
            skip_animation: true,
            login_fast: true,
            getcode: false,
            getcode_text: "CONNECT62".to_string(),
            getquest: false,
            getquest_img_dir: "img/getquest".to_string(),
            img_dir: "img".to_string(),
            input_dir: "input-id".to_string(),
            login_success_dir: "login-success".to_string(),
            timeout_enable: true,
            timeout_minutes: 30,
            autorun: true,
            move_ls_enable: true,
            move_ls_time: "09:00".to_string(),
            debug_ocr: false,
            use_mumu_root: true,
            mumu_manager: r"C:\Program Files\Netease\MuMuPlayer\nx_main\MuMuManager.exe".to_string(),
            mumu_index: "1".to_string(),
            use_su: true,
            root_toggle_wait: 3,
            auto_restart_offline: true,
            offline_restart_after: 90,
            offline_boot_wait: 240,
            offline_restart_cooldown: 600,
            max_active_devices: 0,
            screencap_max_concurrent: 8,
            screencap_interval: 0.6,
            img_roi_cache: true,
            img_roi_pad: 40,
            launch_max_concurrent: 0,
            launch_slot_max_sec: 60,
            disable_vpn: true,
            hero_list: vec![
                "Gareth Bale".to_string(),
                "Aubameyang".to_string(),
                "Marcelo".to_string(),
                "Lilian Thuram".to_string(),
                "Patrick Vieira".to_string(),
                "Marcel Desailly".to_string(),
            ],
            list_find_hero: default_find_heroes,
            extar_find,
        }
    }
}

impl AppConfig {
    pub fn load_from_disk() -> Self {
        let p = Path::new(CONFIG_FILE);
        if p.is_file() {
            if let Ok(text) = std::fs::read_to_string(p) {
                if let Ok(cfg) = serde_json::from_str::<AppConfig>(&text) {
                    return cfg;
                }
            }
        }
        let cfg = Self::default();
        let _ = cfg.save_to_disk();
        cfg
    }

    pub fn save_to_disk(&self) -> Result<(), String> {
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(CONFIG_FILE, text).map_err(|e| e.to_string())
    }

    pub fn extar_variants(&self, hero_name: &str) -> Option<Vec<(String, Option<String>)>> {
        if self.extar_find.is_empty() {
            return None;
        }
        let key = hero_name.trim().to_ascii_lowercase();
        for (k, v) in &self.extar_find {
            if k.trim().to_ascii_lowercase() == key {
                let out = match v {
                    ExtarEntry::Simple(f) => {
                        let f = f.trim().to_string();
                        if f.is_empty() { vec![] } else { vec![(f, None)] }
                    }
                    ExtarEntry::Named(f, c) => {
                        let f = f.trim().to_string();
                        let c = c.trim().to_string();
                        if f.is_empty() {
                            vec![]
                        } else {
                            vec![(f, if c.is_empty() { None } else { Some(c) })]
                        }
                    }
                    ExtarEntry::Multi(list) => list
                        .iter()
                        .filter_map(|(f, c)| {
                            let f = f.trim().to_string();
                            let c = c.trim().to_string();
                            if f.is_empty() {
                                None
                            } else {
                                Some((f, if c.is_empty() { None } else { Some(c) }))
                            }
                        })
                        .collect(),
                };
                return if out.is_empty() { None } else { Some(out) };
            }
        }
        None
    }

    pub fn hero_export_name(&self, hero_name: &str) -> String {
        if let Some(vars) = self.extar_variants(hero_name) {
            if vars.len() == 1 {
                if let Some(ref cname) = vars[0].1 {
                    return cname.clone();
                }
            }
        }
        hero_name.to_string()
    }
}
