use crate::i18n::{tr, Msg};
use std::collections::HashSet;
use windows::core::{Interface, Result};
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    eRender, IAudioSessionControl, IAudioSessionControl2, IAudioSessionManager2,
    DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::CLSCTX_ALL;

use crate::{device, process};

#[derive(Clone, Debug)]
pub struct AppSession {
    pub pid: u32,
    pub exe: String,
    pub path: String,
    pub peak: f32,
    pub state: String,
}

pub fn state_name(s: windows::Win32::Media::Audio::AudioSessionState) -> &'static str {
    use windows::Win32::Media::Audio::{
        AudioSessionStateActive, AudioSessionStateExpired, AudioSessionStateInactive,
    };
    if s == AudioSessionStateActive {
        "active"
    } else if s == AudioSessionStateInactive {
        "inactive"
    } else if s == AudioSessionStateExpired {
        "expired"
    } else {
        "?"
    }
}

pub fn list() -> Result<Vec<AppSession>> {
    let en = device::enumerator()?;
    let coll = unsafe { en.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)? };
    let count = unsafe { coll.GetCount()? };
    let mut out: Vec<AppSession> = Vec::new();
    let mut seen = HashSet::new();

    for i in 0..count {
        let dev = unsafe { coll.Item(i)? };
        let mgr: IAudioSessionManager2 = match unsafe { dev.Activate(CLSCTX_ALL, None) } {
            Ok(m) => m,
            Err(_) => continue,
        };
        let sessions = match unsafe { mgr.GetSessionEnumerator() } {
            Ok(s) => s,
            Err(_) => continue,
        };
        let n = unsafe { sessions.GetCount() }.unwrap_or(0);
        for j in 0..n {
            let ctl: IAudioSessionControl = match unsafe { sessions.GetSession(j) } {
                Ok(c) => c,
                Err(_) => continue,
            };
            let ctl2: IAudioSessionControl2 = match ctl.cast() {
                Ok(c) => c,
                Err(_) => continue,
            };
            let pid = unsafe { ctl2.GetProcessId() }.unwrap_or(0);
            if pid == 0 || pid == std::process::id() {
                continue;
            }
            let peak = ctl
                .cast::<IAudioMeterInformation>()
                .ok()
                .and_then(|m| unsafe { m.GetPeakValue() }.ok())
                .unwrap_or(0.0);
            let state = state_name(unsafe { ctl.GetState() }.unwrap_or_default()).to_string();
            let Some(path) = process::exe_path(pid) else {
                continue;
            };
            let exe = path
                .rsplit(['\\', '/'])
                .next()
                .filter(|s| !s.is_empty())
                .unwrap_or("?")
                .to_string();
            out.push(AppSession {
                pid,
                exe,
                path,
                peak,
                state,
            });
        }
    }
    out.sort_by(|a, b| {
        (b.state == "active")
            .cmp(&(a.state == "active"))
            .then(b.peak.total_cmp(&a.peak))
    });
    out.retain(|s| s.state != "expired" && seen.insert(s.pid));
    Ok(out)
}

/// 按 pid 或 exe 名子串找正在出声的 App。
pub fn resolve(query: &str) -> Result<u32> {
    let q = query.trim();
    if q.is_empty()
        || q.parse::<u32>() == Ok(0)
        || (q.bytes().all(|c| c.is_ascii_digit()) && !matches!(q.parse::<u32>(), Ok(1..)))
    {
        return Err(windows::core::Error::new(
            windows::Win32::Foundation::E_INVALIDARG,
            tr(Msg::InvalidSource),
        ));
    }
    if let Ok(pid) = q.parse::<u32>() {
        return Ok(pid);
    }
    let needle = q.to_lowercase();
    let all = list()?;
    let mut hits: Vec<&AppSession> = all
        .iter()
        .filter(|s| {
            s.exe.to_lowercase().contains(&needle) || s.path.to_lowercase().contains(&needle)
        })
        .collect();
    hits.sort_by(|a, b| {
        b.peak
            .partial_cmp(&a.peak)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    match hits.first() {
        Some(s) => Ok(s.pid),
        None => Err(windows::core::Error::new(
            windows::Win32::Foundation::E_FAIL,
            crate::i18n::no_session(q),
        )),
    }
}
