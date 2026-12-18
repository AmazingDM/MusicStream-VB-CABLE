//! One-shot 96 kHz sync for the stopped desktop mixer. No writes on startup,
//! stream start, discovery, settings load, or CLI use.
use crate::show_dialog;
use ms_core::{
    com::Com,
    device::{self, DeviceInfo},
    i18n::{self as t, tr, Msg},
};
use windows::{
    core::{interface, w, IUnknown, GUID, HRESULT, HSTRING, PCWSTR},
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_MatchingDeviceId,
        Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, HWND, S_OK, WAIT_OBJECT_0},
        Media::Audio::{
            IAudioClient, IMMDevice, AUDCLNT_SHAREMODE_EXCLUSIVE, WAVEFORMATEX,
            WAVEFORMATEXTENSIBLE,
        },
        System::{
            Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_ALL, STGM_READ},
            Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD},
            SystemInformation::GetSystemDirectoryW,
            Threading::{WaitForSingleObject, INFINITE},
        },
        UI::{
            Shell::{
                ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS,
                SHELLEXECUTEINFOW,
            },
            WindowsAndMessaging::*,
        },
    },
};
use windows_core::IUnknown_Vtbl;

type Result<T> = std::result::Result<T, String>;
const RATE: u32 = 96_000;

// Windows exposes no public WASAPI setter for the shared endpoint format.
// Only use the prefix of the IPolicyConfig vtable for this exact IID.
#[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: IUnknown {
    fn get_mix_format(&self, id: PCWSTR, format: *mut *mut WAVEFORMATEX) -> HRESULT;
    fn get_device_format(
        &self,
        id: PCWSTR,
        default_format: i32,
        format: *mut *mut WAVEFORMATEX,
    ) -> HRESULT;
    fn reset_device_format(&self, id: PCWSTR) -> HRESULT;
    fn set_device_format(
        &self,
        id: PCWSTR,
        format: *const WAVEFORMATEX,
        mix: *const WAVEFORMATEX,
    ) -> HRESULT;
}
const POLICY: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

fn error(e: windows::core::Error) -> String {
    t::windows_error(&e)
}

fn current(policy: &IPolicyConfig, id: &str) -> Result<WAVEFORMATEXTENSIBLE> {
    unsafe {
        let mut ptr = std::ptr::null_mut();
        policy
            .get_device_format(PCWSTR(HSTRING::from(id).as_ptr()), 0, &mut ptr)
            .ok()
            .map_err(error)?;
        if ptr.is_null() {
            return Err(tr(Msg::SyncVerify).into());
        }
        let header = ptr.read_unaligned();
        let format = match (header.wFormatTag, header.cbSize) {
            (0xfffe, 22) => Ok(ptr.cast::<WAVEFORMATEXTENSIBLE>().read_unaligned()),
            (1 | 3, 0) => Ok(WAVEFORMATEXTENSIBLE {
                Format: header,
                ..Default::default()
            }),
            _ => Err(tr(Msg::SyncUnsupported).into()),
        };
        CoTaskMemFree(Some(ptr.cast()));
        format
    }
}
fn client(d: &IMMDevice) -> Result<IAudioClient> {
    unsafe { d.Activate(CLSCTX_ALL, None).map_err(error) }
}
fn shared_rate(d: &IMMDevice) -> Result<u32> {
    unsafe {
        let fmt = client(d)?.GetMixFormat().map_err(error)?;
        let rate = (*fmt).nSamplesPerSec;
        CoTaskMemFree(Some(fmt.cast()));
        Ok(rate)
    }
}
fn endpoint(id: &str) -> Result<IMMDevice> {
    unsafe {
        device::enumerator()
            .map_err(error)?
            .GetDevice(&HSTRING::from(id))
            .map_err(error)
    }
}
fn standard_cable(dev: &IMMDevice) -> bool {
    unsafe {
        dev.OpenPropertyStore(STGM_READ)
            .and_then(|p| p.GetValue(&PKEY_Device_MatchingDeviceId))
            .is_ok_and(|v| v.to_string().eq_ignore_ascii_case("VBAudioVACWDM"))
    }
}
fn at_96k(mut format: WAVEFORMATEXTENSIBLE) -> Result<WAVEFORMATEXTENSIBLE> {
    let h = &mut format.Format;
    h.nSamplesPerSec = RATE;
    h.nAvgBytesPerSec = RATE
        .checked_mul(h.nBlockAlign as u32)
        .ok_or_else(|| tr(Msg::SyncUnsupported).to_owned())?;
    Ok(format)
}
fn same_format(a: &WAVEFORMATEXTENSIBLE, b: &WAVEFORMATEXTENSIBLE) -> bool {
    // Both structures are packed and contain only initialized format bytes.
    let bytes = |f: &WAVEFORMATEXTENSIBLE| unsafe {
        std::ptr::read_unaligned(
            std::ptr::from_ref(f).cast::<[u8; size_of::<WAVEFORMATEXTENSIBLE>()]>(),
        )
    };
    bytes(a) == bytes(b)
}
struct Target {
    id: String,
    name: String,
    before: WAVEFORMATEXTENSIBLE,
    after: WAVEFORMATEXTENSIBLE,
}
impl Target {
    fn inspect(policy: &IPolicyConfig, d: DeviceInfo) -> Result<Self> {
        let before = current(policy, &d.id)?;
        let after = at_96k(before)?;
        let dev = endpoint(&d.id)?;
        if before.Format.nSamplesPerSec != RATE {
            // Shared-mode probing reports only the *current* mixer rate.
            let hr = unsafe {
                client(&dev)?.IsFormatSupported(
                    AUDCLNT_SHAREMODE_EXCLUSIVE,
                    std::ptr::from_ref(&after).cast(),
                    None,
                )
            };
            if hr != S_OK {
                return Err(format!("{} · {hr:?}", tr(Msg::SyncUnsupported)));
            }
        } else if shared_rate(&dev)? != RATE {
            return Err(tr(Msg::SyncVerify).into());
        }
        Ok(Self {
            id: d.id,
            name: d.name,
            before,
            after,
        })
    }
    fn pending(&self) -> bool {
        self.before.Format.nSamplesPerSec != RATE
    }
    fn set(&self, policy: &IPolicyConfig, format: &WAVEFORMATEXTENSIBLE) -> Result<()> {
        unsafe {
            policy
                .set_device_format(
                    PCWSTR(HSTRING::from(self.id.as_str()).as_ptr()),
                    std::ptr::from_ref(format).cast(),
                    std::ptr::null(),
                )
                .ok()
                .map_err(error)
        }
    }
    fn verify(&self, policy: &IPolicyConfig, format: &WAVEFORMATEXTENSIBLE) -> Result<()> {
        let actual = current(policy, &self.id)?;
        if !same_format(&actual, format)
            || shared_rate(&endpoint(&self.id)?)? != format.Format.nSamplesPerSec
        {
            return Err(tr(Msg::SyncVerify).into());
        }
        Ok(())
    }
}

fn internal_rate() -> Result<u32> {
    let mut value = 0u32;
    let mut bytes = 4u32;
    unsafe {
        let status = RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\VB-Audio\\Cable"),
            w!("VBAudioCableWDM_SR"),
            RRF_RT_REG_DWORD,
            None,
            Some(std::ptr::addr_of_mut!(value).cast()),
            Some(&mut bytes),
        );
        // A fresh standard VB-CABLE installation can have no saved override.
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(0);
        }
        status.ok().map_err(error)?;
    }
    Ok(value)
}

// Elevate only a fixed system command. No user path, device name, or setting
// is interpolated. A saved value is not a measurement of the running driver.
fn save_internal(hwnd: HWND) -> Result<()> {
    if internal_rate()? == RATE {
        return Ok(());
    }
    let mut path = [0u16; 260];
    unsafe {
        let len = GetSystemDirectoryW(Some(&mut path)) as usize;
        if len == 0 || len >= path.len() {
            return Err(tr(Msg::SyncWrite).into());
        }
        let exe = HSTRING::from(format!(
            "{}\\reg.exe",
            String::from_utf16_lossy(&path[..len])
        ));
        let args = w!("ADD HKLM\\SOFTWARE\\VB-Audio\\Cable /v VBAudioCableWDM_SR /t REG_DWORD /d 96000 /f /reg:64");
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            hwnd,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(exe.as_ptr()),
            lpParameters: args,
            nShow: SW_HIDE.0,
            ..Default::default()
        };
        ShellExecuteExW(&mut info).map_err(error)?;
        let status = WaitForSingleObject(info.hProcess, INFINITE);
        let _ = CloseHandle(info.hProcess);
        if status != WAIT_OBJECT_0 || internal_rate()? != RATE {
            return Err(tr(Msg::SyncWrite).into());
        }
    }
    Ok(())
}

struct Plan {
    targets: Vec<Target>,
    internal: Option<u32>,
}
impl Plan {
    fn read(policy: &IPolicyConfig, id: &str) -> Result<Self> {
        let primary = device::list_render()
            .map_err(error)?
            .into_iter()
            .find(|d| d.id == id)
            .ok_or_else(|| tr(Msg::ChooseOutput).to_owned())?;
        let cable = standard_cable(&endpoint(id)?);
        let mut devices = vec![primary];
        if cable {
            let mut inputs = device::list_capture()
                .map_err(error)?
                .into_iter()
                .filter(|d| endpoint(&d.id).is_ok_and(|dev| standard_cable(&dev)));
            match (inputs.next(), inputs.next()) {
                (Some(input), None) => devices.push(input),
                _ => return Err(tr(Msg::SyncPair).into()),
            }
        }
        let mut targets = Vec::new();
        for d in devices {
            let name = d.name.clone();
            targets.push(Target::inspect(policy, d).map_err(|e| format!("{name} · {e}"))?);
        }
        let internal = if cable {
            Some(internal_rate().map_err(|e| format!("{} · {e}", tr(Msg::SyncCable)))?)
        } else {
            None
        };
        Ok(Self { targets, internal })
    }
    fn save_cable(&self) -> bool {
        self.internal.is_some_and(|r| r != RATE)
    }
    fn pending(&self) -> bool {
        self.save_cable() || self.targets.iter().any(Target::pending)
    }
    fn prompt(&self) -> String {
        let mut lines = vec![
            tr(if self.pending() {
                Msg::SyncQuestion
            } else {
                Msg::SyncMatched
            })
            .to_owned(),
            String::new(),
        ];
        let mut line = |name: &str, rate: u32| {
            if rate == 0 {
                lines.push(format!("{name}    {} → 96 kHz", tr(Msg::SyncUnset)));
                return;
            }
            let suffix = if rate == RATE { "" } else { " → 96 kHz" };
            lines.push(format!("{name}    {} kHz{suffix}", rate as f64 / 1000.));
        };
        for d in &self.targets {
            line(&d.name, d.before.Format.nSamplesPerSec);
        }
        if let Some(rate) = self.internal {
            line(tr(Msg::SyncCable), rate);
        }
        if self.save_cable() {
            lines.push(String::new());
            lines.push(tr(Msg::SyncAdmin).into());
        }
        if self.pending() {
            lines.push(String::new());
            lines.push(tr(Msg::SyncChoices).into());
        }
        lines.join("\n")
    }

    fn apply(&self, policy: &IPolicyConfig, hwnd: HWND) -> Result<()> {
        // A user can change devices in Windows while the prompt is open.
        for d in &self.targets {
            if !same_format(&current(policy, &d.id)?, &d.before) {
                return Err(tr(Msg::SyncChanged).into());
            }
        }
        if let Some(previous) = self.internal {
            if internal_rate()? != previous {
                return Err(tr(Msg::SyncChanged).into());
            }
        }
        self.execute(
            |d, f| d.set(policy, f),
            |d, f| d.verify(policy, f),
            || save_internal(hwnd),
        )
    }

    fn execute(
        &self,
        mut write: impl FnMut(&Target, &WAVEFORMATEXTENSIBLE) -> Result<()>,
        verify: impl Fn(&Target, &WAVEFORMATEXTENSIBLE) -> Result<()>,
        save: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let mut written = Vec::new();
        let result = (|| {
            for d in self.targets.iter().filter(|d| d.pending()) {
                write(d, &d.after).map_err(|e| format!("{} · {e}", d.name))?;
                written.push(d);
            }
            for d in &self.targets {
                verify(d, &d.after).map_err(|e| format!("{} · {e}", d.name))?;
            }
            if self.save_cable() {
                save()?;
            }
            Ok(())
        })();
        result.map_err(|mut err: String| {
            for d in written.into_iter().rev() {
                if let Err(e) = write(d, &d.before).and_then(|_| verify(d, &d.before)) {
                    err.push_str(&format!("\n{} · {} · {e}", tr(Msg::SyncCheck), d.name));
                }
            }
            err
        })
    }
}

fn prepare(id: &str) -> Result<(Com, IPolicyConfig, Plan)> {
    let com = Com::init_mta().map_err(error)?;
    let policy = unsafe { CoCreateInstance(&POLICY, None, CLSCTX_ALL) }.map_err(error)?;
    let plan = Plan::read(&policy, id)?;
    Ok((com, policy, plan))
}

pub fn confirm_96k(hwnd: HWND, id: &str) -> bool {
    let title = tr(Msg::SyncTitle);
    let dialog = |body: &str, style| unsafe { show_dialog(hwnd, body, title, style) };
    let (_com, policy, plan) = match prepare(id) {
        Ok(values) => values,
        Err(e) => {
            return dialog(
                &t::sync_unavailable(e),
                MB_YESNO | MB_DEFBUTTON2 | MB_ICONWARNING,
            ) == IDYES
        }
    };
    confirm(&plan, dialog, || plan.apply(&policy, hwnd))
}

fn confirm(
    plan: &Plan,
    dialog: impl Fn(&str, MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT,
    apply: impl FnOnce() -> Result<()>,
) -> bool {
    if !plan.pending() {
        return dialog(&plan.prompt(), MB_OKCANCEL | MB_ICONINFORMATION) == IDOK;
    }
    match dialog(
        &plan.prompt(),
        MB_YESNOCANCEL | MB_DEFBUTTON2 | MB_ICONQUESTION,
    ) {
        IDYES => match apply() {
            Ok(()) => {
                let mut text = tr(Msg::SyncDone).to_owned();
                if plan.save_cable() {
                    text.push_str("\n\n");
                    text.push_str(tr(Msg::SyncSaved));
                }
                dialog(&text, MB_OK | MB_ICONINFORMATION);
                true
            }
            Err(e) => {
                dialog(
                    &format!("{}\n\n{e}", tr(Msg::SyncFailed)),
                    MB_OK | MB_ICONERROR,
                );
                false
            }
        },
        IDNO => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn target(name: &str, rate: u32) -> Target {
        let before = ms_core::audio_util::wfx_pcm16(rate, 2);
        Target {
            id: name.into(),
            name: name.into(),
            before,
            after: at_96k(before).unwrap(),
        }
    }

    #[test]
    fn only_explicit_yes_can_write() {
        let plan = Plan {
            targets: vec![target("main", 48000)],
            internal: None,
        };
        for (reply, accept) in [
            (IDNO, true),
            (IDCANCEL, false),
            (MESSAGEBOX_RESULT(0), false),
        ] {
            assert_eq!(
                confirm(
                    &plan,
                    |text, style| {
                        assert!(text.contains("main    48 kHz → 96 kHz"));
                        assert!(style.contains(MB_DEFBUTTON2));
                        reply
                    },
                    || panic!("unexpected write")
                ),
                accept
            );
        }
        let called = std::cell::Cell::new(false);
        assert!(confirm(
            &plan,
            |_, _| IDYES,
            || {
                called.set(true);
                Ok(())
            }
        ));
        assert!(called.get());
        assert!(!confirm(&plan, |_, _| IDYES, || Err("failed".into())));
    }
    #[test]
    fn already_matched_does_not_write_or_elevate() {
        let plan = Plan {
            targets: vec![target("play", RATE), target("record", RATE)],
            internal: Some(RATE),
        };
        assert!(!plan.pending());
        assert!(confirm(&plan, |_, _| IDOK, || panic!("not needed")));
        assert!(!confirm(&plan, |_, _| IDCANCEL, || panic!("not needed")));
    }
    #[test]
    fn changes_only_requested_formats_and_preserves_layout() {
        let plan = Plan {
            targets: vec![target("play", 44100), target("record", RATE)],
            internal: Some(RATE),
        };
        let mut writes = vec![];
        plan.execute(
            |d, f| {
                let h = f.Format;
                writes.push((
                    d.name.clone(),
                    h.nSamplesPerSec,
                    h.nAvgBytesPerSec,
                    h.nChannels,
                    h.wBitsPerSample,
                ));
                Ok(())
            },
            |_, _| Ok(()),
            || panic!("unexpected UAC"),
        )
        .unwrap();
        assert_eq!(writes, vec![("play".to_owned(), RATE, 384000, 2, 16)]);
    }
    #[test]
    fn failed_second_endpoint_or_verification_or_uac_rolls_back() {
        let plan = Plan {
            targets: vec![target("play", 48000), target("record", 44100)],
            internal: Some(48000),
        };
        for failure in ["write", "verify", "uac"] {
            let mut writes = vec![];
            let result = plan.execute(
                |d, f| {
                    if failure == "write" && d.name == "record" {
                        return Err("write".into());
                    }
                    writes.push((d.name.clone(), f.Format.nSamplesPerSec));
                    Ok(())
                },
                |_, f| {
                    if failure == "verify" && f.Format.nSamplesPerSec == RATE {
                        Err("verify".into())
                    } else {
                        Ok(())
                    }
                },
                || {
                    assert_eq!(failure, "uac");
                    Err("uac".into())
                },
            );
            assert!(result.unwrap_err().contains(failure));
            let mut expected = vec![("play".to_owned(), RATE)];
            if failure != "write" {
                expected.extend([("record".into(), RATE), ("record".into(), 44100)]);
            }
            expected.push(("play".to_owned(), 48000));
            assert_eq!(writes, expected);
        }
    }
    #[test]
    fn cable_only_and_rollback_warning() {
        let mut plan = Plan {
            targets: vec![target("play", RATE), target("record", RATE)],
            internal: Some(0),
        };
        assert!(plan.pending());
        assert!(plan.prompt().contains(tr(Msg::SyncAdmin)));
        let saved = std::cell::Cell::new(false);
        plan.execute(
            |_, _| panic!(),
            |_, _| Ok(()),
            || {
                saved.set(true);
                Ok(())
            },
        )
        .unwrap();
        assert!(saved.get());
        plan.targets[0] = target("play", 48000);
        let err = plan
            .execute(
                |_, f| {
                    if f.Format.nSamplesPerSec == 48000 {
                        Err("restore".into())
                    } else {
                        Ok(())
                    }
                },
                |_, _| Ok(()),
                || Err("uac".into()),
            )
            .unwrap_err();
        assert!(err.contains("play") && err.contains("restore") && err.contains("uac"));
    }

    #[test]
    #[ignore = "Read-only check of the saved desktop device on Windows"]
    fn inspect_selected_route() {
        let file = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap())
            .join("MusicStream/settings.json");
        let settings: crate::settings::Settings =
            serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
        let (_com, policy, plan) = prepare(&settings.output).unwrap();
        println!("{}", plan.prompt());
        for d in &plan.targets {
            d.verify(&policy, &d.before).unwrap();
            let hr = unsafe {
                client(&endpoint(&d.id).unwrap())
                    .unwrap()
                    .IsFormatSupported(
                        AUDCLNT_SHAREMODE_EXCLUSIVE,
                        std::ptr::from_ref(&d.after).cast(),
                        None,
                    )
            };
            println!("{} · 96 kHz probe {hr:?}", d.name);
        }
    }
}
