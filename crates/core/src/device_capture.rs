use windows::core::Result;
use windows::Win32::Media::Audio::{IAudioCaptureClient, IAudioClient, AUDCLNT_SHAREMODE_SHARED};
use windows::Win32::System::Com::{CoTaskMemFree, CLSCTX_ALL};

use crate::audio_util;

const SILENT: u32 = 0x2;

pub struct DeviceCapture {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    pub(crate) conv: audio_util::Converter,
}

impl DeviceCapture {
    pub(crate) fn from_device(dev: &windows::Win32::Media::Audio::IMMDevice) -> Result<Self> {
        let client: IAudioClient = unsafe { dev.Activate(CLSCTX_ALL, None)? };
        let fmt = unsafe { client.GetMixFormat()? };
        let init = unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, 200_000, 0, fmt, None) };
        let conv = unsafe { audio_util::Converter::new(fmt) };
        unsafe { CoTaskMemFree(Some(fmt as *const _ as *const std::ffi::c_void)) };
        init?;
        let conv = conv?;
        let capture: IAudioCaptureClient = unsafe { client.GetService()? };
        Ok(DeviceCapture {
            client,
            capture,
            conv,
        })
    }

    pub(crate) fn start(&self) -> Result<()> {
        unsafe { self.client.Start() }
    }

    pub fn drain(&mut self, out: &mut Vec<f32>) -> Result<()> {
        let bpf = self.conv.frame_bytes();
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
                    self.conv.silence(frames as usize, out);
                } else {
                    let bytes = unsafe { std::slice::from_raw_parts(ptr, frames as usize * bpf) };
                    self.conv.push(bytes, frames as usize, out);
                }
            }
            unsafe { self.capture.ReleaseBuffer(frames)? };
        }
    }
}

impl Drop for DeviceCapture {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}
