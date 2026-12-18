use crate::i18n::{tr, Msg};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant};

use windows::core::{implement, Interface, Result, HRESULT, PCWSTR};
use windows::Win32::Media::Audio::{
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDIOCLIENT_ACTIVATION_PARAMS, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
};
use windows_core::{imp, PROPVARIANT};

use crate::audio_util;

const VAD_PROCESS_LOOPBACK: &str = "VAD\\Process_Loopback";
const SILENT: u32 = 0x2;

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct Completion {
    // Keep the activation blob alive even if Stop interrupts the wait.
    _params: Box<AUDIOCLIENT_ACTIVATION_PARAMS>,
    tx: mpsc::Sender<Result<IUnknownSender>>,
}

struct IUnknownSender(Option<windows::core::IUnknown>);
unsafe impl Send for IUnknownSender {}

impl IActivateAudioInterfaceCompletionHandler_Impl for Completion_Impl {
    fn ActivateCompleted(
        &self,
        activateoperation: Option<&IActivateAudioInterfaceAsyncOperation>,
    ) -> Result<()> {
        let mut hr = HRESULT(0);
        let mut unk: Option<windows::core::IUnknown> = None;
        if let Some(op) = activateoperation {
            if let Err(e) = unsafe { op.GetActivateResult(&mut hr, &mut unk) } {
                hr = e.code();
            }
        }
        let res = if hr.is_ok() {
            Ok(IUnknownSender(unk))
        } else {
            Err(windows_core::Error::from_hresult(hr))
        };
        let _ = self.tx.send(res);
        Ok(())
    }
}

fn activate_process_loopback(pid: u32, stop: &AtomicBool) -> Result<IAudioClient> {
    let (tx, rx) = mpsc::channel();

    let mut params = Box::new(AUDIOCLIENT_ACTIVATION_PARAMS::default());
    params.ActivationType = AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK;
    params.Anonymous.ProcessLoopbackParams.TargetProcessId = pid;
    params.Anonymous.ProcessLoopbackParams.ProcessLoopbackMode =
        PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE;

    const VT_BLOB: u16 = 65;
    let raw = imp::PROPVARIANT {
        Anonymous: imp::PROPVARIANT_0 {
            Anonymous: imp::PROPVARIANT_0_0 {
                vt: VT_BLOB,
                wReserved1: 0,
                wReserved2: 0,
                wReserved3: 0,
                Anonymous: imp::PROPVARIANT_0_0_0 {
                    blob: imp::BLOB {
                        cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
                        pBlobData: std::ptr::from_mut(&mut *params).cast(),
                    },
                },
            },
        },
    };
    let handler: IActivateAudioInterfaceCompletionHandler = Completion {
        tx,
        _params: params,
    }
    .into();
    // The handler owns the bytes, so PropVariantClear must not free them.
    let prop = std::mem::ManuallyDrop::new(unsafe { PROPVARIANT::from_raw(raw) });

    let path = windows::core::HSTRING::from(VAD_PROCESS_LOOPBACK);
    let iid = IAudioClient::IID;
    let op = unsafe {
        ActivateAudioInterfaceAsync(
            PCWSTR(path.as_ptr()),
            &iid,
            Some(&*prop as *const PROPVARIANT),
            &handler,
        )?
    };

    let deadline = Instant::now() + Duration::from_secs(10);
    let got = loop {
        if stop.load(Ordering::Acquire) {
            return Err(windows::core::Error::from_hresult(
                windows::Win32::Foundation::E_ABORT,
            ));
        }
        match rx.recv_timeout(Duration::from_millis(30)) {
            Ok(result) => break result?,
            Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < deadline => continue,
            Err(_) => {
                return Err(windows::core::Error::new(
                    windows::Win32::Foundation::E_FAIL,
                    tr(Msg::ActivationFailed),
                ))
            }
        }
    };
    drop(op);
    let unk = got.0.ok_or_else(|| {
        windows::core::Error::new(windows::Win32::Foundation::E_FAIL, tr(Msg::NoInterface))
    })?;
    unk.cast::<IAudioClient>()
}

pub struct ProcessCapture {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    pub rate: u32,
    bytes_per_frame: usize,
}

impl ProcessCapture {
    pub fn open(pid: u32) -> Result<Self> {
        let stream = Self::open_until(pid, 48000, &AtomicBool::new(false))?;
        stream.start()?;
        Ok(stream)
    }
    pub(crate) fn open_until(pid: u32, preferred: u32, stop: &AtomicBool) -> Result<Self> {
        let mut last: Option<windows::core::Error> = None;
        for rate in [96_000u32, 48_000, 44_100, 32_000, 16_000]
            .into_iter()
            .filter(|&r| r <= preferred)
        {
            // An unsuccessful Initialize can leave a client unusable for the next format.
            let client = activate_process_loopback(pid, stop)?;
            let wfx = audio_util::wfx_f32(rate, 2);
            let hr = unsafe {
                client.Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    AUDCLNT_STREAMFLAGS_LOOPBACK,
                    2_000_000,
                    0,
                    &wfx.Format,
                    None,
                )
            };
            if hr.is_ok() {
                let capture: IAudioCaptureClient = unsafe { client.GetService()? };
                return Ok(ProcessCapture {
                    client,
                    capture,
                    rate,
                    bytes_per_frame: 8,
                });
            }
            last = hr.err();
        }
        Err(last.unwrap_or_else(|| {
            windows::core::Error::new(windows::Win32::Foundation::E_FAIL, tr(Msg::CaptureInit))
        }))
    }

    pub(crate) fn start(&self) -> Result<()> {
        unsafe { self.client.Start() }
    }

    pub fn drain(&self, out: &mut Vec<f32>) -> Result<()> {
        loop {
            let pending = unsafe { self.capture.GetNextPacketSize()? };
            if pending == 0 {
                return Ok(());
            }
            let mut ptr: *mut u8 = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            unsafe {
                self.capture
                    .GetBuffer(&mut ptr, &mut frames, &mut flags, None, None)?
            };
            if frames > 0 {
                if flags & SILENT != 0 || ptr.is_null() {
                    out.extend(std::iter::repeat_n(0.0f32, frames as usize * 2));
                } else {
                    let bytes = unsafe {
                        std::slice::from_raw_parts(ptr, frames as usize * self.bytes_per_frame)
                    };
                    for c in bytes.as_chunks::<4>().0 {
                        out.push(f32::from_le_bytes([c[0], c[1], c[2], c[3]]));
                    }
                }
            }
            unsafe { self.capture.ReleaseBuffer(frames)? };
        }
    }
}

impl Drop for ProcessCapture {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}
