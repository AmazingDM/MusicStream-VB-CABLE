use crate::i18n::{tr, Msg};
use windows::core::Result;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use windows::Win32::Media::Audio::{
    IAudioClient, IAudioRenderClient, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
};
use windows::Win32::System::Com::CLSCTX_ALL;

use crate::{audio_util, device};

struct Event(HANDLE);
impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub struct Sink {
    client: IAudioClient,
    render: IAudioRenderClient,
    buffer_frames: u32,
    pub period: usize,
    pub rate: u32,
    event: Event,
}

impl Sink {
    pub fn open(query: &str) -> Result<Self> {
        let info = device::find(true, query).map_err(|e| {
            windows::core::Error::new(windows::Win32::Foundation::E_FAIL, e.to_string())
        })?;
        Self::from_device(&info)
    }
    pub(crate) fn from_device(info: &windows::Win32::Media::Audio::IMMDevice) -> Result<Self> {
        let client: IAudioClient = unsafe { info.Activate(CLSCTX_ALL, None)? };
        // Match the shared engine clock; Windows can still map the stereo channels.
        let fmt = unsafe { client.GetMixFormat()? };
        let rate = unsafe { (*fmt).nSamplesPerSec };
        unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(fmt.cast())) };
        let wfx = audio_util::wfx_f32(rate, audio_util::CHANNELS);
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK
                    | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                    | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                // 60ms of device buffer: enough headroom to ride out the jitter
                // of a loaded machine without underrunning.
                600_000,
                0,
                &wfx.Format,
                None,
            )?;
        }
        let mut period = 0;
        unsafe {
            client.GetDevicePeriod(Some(&mut period), None)?;
        }
        let period = (period as usize * rate as usize).div_ceil(10_000_000);
        let buffer_frames = unsafe { client.GetBufferSize()? };
        let render: IAudioRenderClient = unsafe { client.GetService()? };
        let event = Event(unsafe { CreateEventW(None, false, false, None)? });
        unsafe {
            client.SetEventHandle(event.0)?;
        }
        Ok(Sink {
            client,
            render,
            buffer_frames,
            rate,
            period,
            event,
        })
    }
    pub fn start(&self) -> Result<()> {
        unsafe { self.client.Start() }
    }
    pub fn wait(&self) -> Result<()> {
        match unsafe { WaitForSingleObject(self.event.0, 150) } {
            WAIT_OBJECT_0 => Ok(()),
            WAIT_TIMEOUT => Err(windows::core::Error::new(
                windows::Win32::Foundation::E_FAIL,
                tr(Msg::DeviceTimeout),
            )),
            _ => Err(windows::core::Error::from_win32()),
        }
    }
    pub fn queued(&self) -> Result<usize> {
        unsafe { self.client.GetCurrentPadding().map(|n| n as usize) }
    }
    /// Write all of `data`; the caller has already checked the available space.
    pub fn write_exact(&self, data: &[f32]) -> Result<()> {
        let frames = (data.len() / 2) as u32;
        if frames == 0 {
            return Ok(());
        }
        unsafe {
            let buf = self.render.GetBuffer(frames)?;
            let dst = std::slice::from_raw_parts_mut(buf as *mut f32, frames as usize * 2);
            dst.copy_from_slice(&data[..frames as usize * 2]);
            self.render.ReleaseBuffer(frames, 0)?;
        }
        Ok(())
    }

    pub fn capacity(&self) -> u32 {
        self.buffer_frames
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}
