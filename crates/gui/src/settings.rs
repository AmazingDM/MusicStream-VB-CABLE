use ms_core::{
    i18n::{self as t, Language, Msg},
    mixer::{self, MixRate},
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

pub const DUCK_OPTIONS: [(u8, Msg); 4] = [
    (100, Msg::NoDuck),
    (50, Msg::Duck50),
    (25, Msg::Duck25),
    (10, Msg::Duck10),
];
#[derive(Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Settings {
    pub language: Language,
    pub mix_rate: MixRate,
    pub source: String,
    pub output: String,
    pub mic: String,
    pub monitor: String,
    pub volume: [u16; 3],
    pub mute: [bool; 3],
    pub limit: bool,
    pub duck_to: u8,
    pub duck_threshold_db: i32,
    pub theme: usize,
    pub tray: bool,
    pub voice_expanded: bool,
    pub auto_check: bool,
    pub auto_download: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::System,
            mix_rate: MixRate::default(),
            source: String::new(),
            output: String::new(),
            mic: String::new(),
            monitor: String::new(),
            volume: [100, 100, 80],
            mute: [false; 3],
            limit: true,
            duck_to: 25,
            duck_threshold_db: mixer::DEFAULT_THRESHOLD_DB,
            theme: 0,
            tray: true,
            voice_expanded: false,
            auto_check: true,
            auto_download: false,
        }
    }
}
pub fn file() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default())
        .join("MusicStream")
        .join("settings.json")
}
impl Settings {
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(t::io_error(e)),
        };
        let mut cfg: Self = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        cfg.volume = cfg.volume.map(|v| v.min(150));
        cfg.theme = cfg.theme.min(2);
        cfg.duck_threshold_db = cfg
            .duck_threshold_db
            .clamp(mixer::MIN_THRESHOLD_DB, mixer::MAX_THRESHOLD_DB);
        cfg.duck_to = DUCK_OPTIONS[cfg.duck_index()].0;
        Ok(cfg)
    }
    pub fn duck_index(&self) -> usize {
        DUCK_OPTIONS
            .iter()
            .position(|(v, _)| *v == self.duck_to)
            .unwrap_or(0)
    }
    pub fn save(&self) -> Result<(), String> {
        use windows::{
            core::HSTRING,
            Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING},
        };
        let dest = file();
        let tmp = dest.with_extension(format!("{}.tmp", std::process::id()));
        fs::create_dir_all(dest.parent().unwrap()).map_err(t::io_error)?;
        fs::write(
            &tmp,
            serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?,
        )
        .map_err(t::io_error)?;
        unsafe {
            MoveFileExW(
                &HSTRING::from(tmp.as_path()),
                &HSTRING::from(dest.as_path()),
                MOVEFILE_REPLACE_EXISTING,
            )
        }
        .map_err(|e| t::windows_error(&e))
    }
}
