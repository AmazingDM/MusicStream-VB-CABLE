//! Process-wide display language shared by the GUI, CLI and audio workers.
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Globalization::GetUserDefaultUILanguage;

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(from = "String")]
pub enum Language {
    #[serde(rename = "zh-CN")]
    Chinese,
    #[serde(rename = "en-US")]
    English,
    #[default]
    #[serde(rename = "system")]
    System,
}

impl From<String> for Language {
    fn from(tag: String) -> Self {
        Self::parse(&tag).unwrap_or_default()
    }
}

static CHINESE: AtomicBool = AtomicBool::new(true);

impl Language {
    pub const ALL: [Self; 3] = [Self::System, Self::Chinese, Self::English];

    pub fn parse(tag: &str) -> Option<Self> {
        match tag.to_ascii_lowercase().as_str() {
            "system" | "auto" => Some(Self::System),
            "zh" | "zh-cn" | "zh-hans" => Some(Self::Chinese),
            "en" | "en-us" => Some(Self::English),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        tr(match self {
            Self::System => Msg::System,
            Self::Chinese => Msg::Chinese,
            Self::English => Msg::English,
        })
    }

    fn chinese(self, lang_id: u16) -> bool {
        match self {
            Self::System => lang_id & 0x03ff == 0x04,
            Self::Chinese => true,
            Self::English => false,
        }
    }

    pub fn activate(self) -> bool {
        let chinese = self.chinese(unsafe { GetUserDefaultUILanguage() });
        CHINESE.swap(chinese, Ordering::Relaxed) != chinese
    }
}
pub fn is_chinese() -> bool {
    CHINESE.load(Ordering::Relaxed)
}

pub fn lang_id() -> u16 {
    if is_chinese() {
        0x0804
    } else {
        0x0409
    }
}

fn system_message(code: u32) -> Option<String> {
    use windows::{
        core::PWSTR,
        Win32::System::Diagnostics::Debug::{
            FormatMessageW, FORMAT_MESSAGE_FROM_SYSTEM, FORMAT_MESSAGE_IGNORE_INSERTS,
        },
    };
    let mut buf = [0u16; 1024];
    let n = unsafe {
        FormatMessageW(
            FORMAT_MESSAGE_FROM_SYSTEM | FORMAT_MESSAGE_IGNORE_INSERTS,
            None,
            code,
            u32::from(lang_id()),
            PWSTR(buf.as_mut_ptr()),
            buf.len() as u32,
            None,
        )
    } as usize;
    (n > 0).then(|| String::from_utf16_lossy(&buf[..n]).trim().to_owned())
}

pub fn windows_error(e: &windows::core::Error) -> String {
    // Keep the app's own translated COM detail instead of a generic HRESULT.
    let hr = e.code();
    if e.message() == hr.message() {
        if let Some(msg) = system_message(hr.0 as u32) {
            return format!("{msg} (0x{:08X})", hr.0);
        }
    }
    e.to_string()
}
pub fn io_error(e: std::io::Error) -> String {
    io_detail(&e)
}
pub fn io_detail(e: &std::io::Error) -> String {
    if let Some(code) = e.raw_os_error() {
        if let Some(msg) = system_message(code as u32) {
            return format!("{msg} ({code})");
        }
    }
    e.to_string()
}

include!(concat!(env!("OUT_DIR"), "/messages.rs"));

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_and_system_languages() {
        assert!(Language::System.chinese(0x0804));
        assert!(Language::System.chinese(0x0404));
        assert!(!Language::System.chinese(0x0409));
        assert!(!Language::System.chinese(0x0411));
        assert!(!Language::English.chinese(0x0804));
        assert!(Language::Chinese.chinese(0x0409));
        assert_eq!(Language::parse("EN-us"), Some(Language::English));
        assert_eq!(Language::parse("unknown"), None);
    }
}
