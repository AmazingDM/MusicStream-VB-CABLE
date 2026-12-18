use crate::i18n::{tr, Msg};
use windows::core::Result;
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::{
    eCapture, eConsole, eRender, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL, STGM_READ};
use windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY;

#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub index: usize,
    pub flow: &'static str,
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub state: String,
}

impl DeviceInfo {
    /// Keep the pre-i18n sentinel values stable in JSON and endpoint matching.
    pub fn display_name(&self) -> &str {
        match self.name.as_str() {
            "<unknown>" => tr(Msg::UnknownDevice),
            "<unnamed>" => tr(Msg::UnnamedDevice),
            name => name,
        }
    }
}

pub fn enumerator() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

pub(crate) fn name_of(device: &IMMDevice) -> String {
    unsafe {
        let store = match device.OpenPropertyStore(STGM_READ) {
            Ok(s) => s,
            Err(_) => return "<unknown>".into(),
        };
        let key: PROPERTYKEY = PKEY_Device_FriendlyName;
        match store.GetValue(&key) {
            Ok(v) => {
                let s = v.to_string();
                if s.is_empty() {
                    "<unnamed>".into()
                } else {
                    s
                }
            }
            Err(_) => "<unnamed>".into(),
        }
    }
}

pub fn id_of(device: &IMMDevice) -> String {
    unsafe {
        match device.GetId() {
            Ok(pw) => {
                let id = pw.to_string().unwrap_or_default();
                windows::Win32::System::Com::CoTaskMemFree(Some(pw.0.cast()));
                id
            }
            Err(_) => String::new(),
        }
    }
}

pub fn list_render() -> Result<Vec<DeviceInfo>> {
    list(true)
}

pub fn list_capture() -> Result<Vec<DeviceInfo>> {
    list(false)
}

fn list(render: bool) -> Result<Vec<DeviceInfo>> {
    let en = enumerator()?;
    let flow = if render { eRender } else { eCapture };
    let default_id = unsafe {
        en.GetDefaultAudioEndpoint(flow, eConsole)
            .map(|d| id_of(&d))
            .unwrap_or_default()
    };
    let coll = unsafe { en.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE)? };
    let count = unsafe { coll.GetCount()? };
    let mut out = Vec::new();
    for i in 0..count {
        let dev = unsafe { coll.Item(i)? };
        let id = id_of(&dev);
        if id.is_empty() {
            continue;
        }
        out.push(DeviceInfo {
            index: i as usize,
            flow: if render { "render" } else { "capture" },
            name: name_of(&dev),
            is_default: !default_id.is_empty() && id == default_id,
            state: "active".into(),
            id,
        });
    }
    Ok(out)
}

#[derive(Debug)]
pub enum DeviceError {
    NotFound(String),
    Ambiguous(Vec<String>),
    Com(windows::core::Error),
}

impl std::fmt::Display for DeviceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DeviceError::NotFound(q) => f.write_str(&crate::i18n::missing_device(q)),
            DeviceError::Ambiguous(v) => f.write_str(&crate::i18n::ambiguous(v.join(" | "))),
            DeviceError::Com(e) => {
                f.write_str(&crate::i18n::com_error(crate::i18n::windows_error(e)))
            }
        }
    }
}

/// query 支持：`default`、索引 `0`、完整 endpoint id、或名称子串（不区分大小写）。
pub fn find(render: bool, query: &str) -> std::result::Result<IMMDevice, DeviceError> {
    let q = query.trim();
    if q.is_empty() {
        return Err(DeviceError::NotFound("<empty>".into()));
    }
    let en = enumerator().map_err(DeviceError::Com)?;
    let flow = if render { eRender } else { eCapture };
    if q.eq_ignore_ascii_case("default") {
        return unsafe { en.GetDefaultAudioEndpoint(flow, eConsole) }.map_err(DeviceError::Com);
    }
    let all = list(render).map_err(DeviceError::Com)?;
    let selected = select(&all, q)?;
    unsafe { en.GetDevice(&windows::core::HSTRING::from(selected.id.as_str())) }
        .map_err(DeviceError::Com)
}

fn select<'a>(
    devices: &'a [DeviceInfo],
    query: &str,
) -> std::result::Result<&'a DeviceInfo, DeviceError> {
    if let Some(device) = devices.iter().find(|d| d.id.eq_ignore_ascii_case(query)) {
        return Ok(device);
    }
    // An out-of-range index must not resolve to a device with digits in its name.
    if query.bytes().all(|c| c.is_ascii_digit()) {
        return query
            .parse::<usize>()
            .ok()
            .and_then(|idx| devices.iter().find(|d| d.index == idx))
            .ok_or_else(|| DeviceError::NotFound(query.into()));
    }
    let needle = query.to_lowercase();
    let hits: Vec<_> = devices
        .iter()
        .filter(|d| d.name.to_lowercase().contains(&needle))
        .collect();
    match hits.as_slice() {
        [] => Err(DeviceError::NotFound(query.into())),
        [one] => Ok(*one),
        _ => Err(DeviceError::Ambiguous(
            hits.iter()
                .map(|d| format!("[{}] {}", d.index, d.name))
                .collect(),
        )),
    }
}

const CABLE_NAMES: [&str; 5] = ["cable", "cable-a", "cable-b", "cable-c", "cable-d"];
pub fn cable_output_for(render: &str) -> Option<String> {
    let name = render.to_ascii_lowercase();
    CABLE_NAMES
        .iter()
        .find(|c| name.contains(&format!("{c} in")))
        .map(|c| format!("{} Output", c.to_ascii_uppercase()))
}

// Keep route checks identical for endpoint IDs, CLI aliases and the UI.
pub fn feedback(out: &str, mic: &str) -> bool {
    let out = out.to_lowercase();
    let mic = mic.to_lowercase();
    if out.contains("voicemeeter input") && mic.contains("voicemeeter output") {
        return true;
    }
    cable_output_for(&out).is_some_and(|name| mic.contains(&name.to_ascii_lowercase()))
}
pub(crate) fn validate_devices(
    output: &IMMDevice,
    monitor: Option<&IMMDevice>,
    mic: Option<&IMMDevice>,
) -> std::result::Result<(), Msg> {
    if monitor.is_some_and(|d| id_of(d) == id_of(output)) {
        return Err(Msg::SameDevice);
    }
    if let Some(d) = mic {
        let name = name_of(d);
        for sink in std::iter::once(output).chain(monitor) {
            if feedback(&name_of(sink), &name) {
                return Err(Msg::FeedbackError);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_index_never_uses_substring_matching() {
        let devices = [DeviceInfo {
            index: 2,
            id: "endpoint".into(),
            name: "CABLE In 16ch".into(),
            flow: "render",
            is_default: false,
            state: "active".into(),
        }];
        assert!(matches!(
            select(&devices, "16"),
            Err(DeviceError::NotFound(_))
        ));
        for q in ["2", "endpoint", "16ch"] {
            assert_eq!(select(&devices, q).unwrap().id, "endpoint");
        }
    }
    #[test]
    fn virtual_cable_pairs() {
        assert_eq!(
            cable_output_for("CABLE In 16ch").as_deref(),
            Some("CABLE Output")
        );
        assert_eq!(
            cable_output_for("CABLE-B Input").as_deref(),
            Some("CABLE-B Output")
        );
        assert!(!feedback("CABLE-A Input", "CABLE-B Output"));
        assert!(feedback("CABLE-A Input", "CABLE-A Output"));
    }
}
