//! MMCSS: ask Windows to schedule an audio thread like pro audio software.

use windows::core::PCWSTR;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Threading::{
    AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW,
};

pub struct Mmcss(HANDLE);

impl Mmcss {
    /// `task` is "Audio" or "Pro Audio". Returns None when MMCSS is unavailable,
    /// which only means the thread keeps normal scheduling.
    pub fn join(task: &str) -> Option<Self> {
        let wide: Vec<u16> = task.encode_utf16().chain(std::iter::once(0)).collect();
        let mut index = 0u32;
        match unsafe { AvSetMmThreadCharacteristicsW(PCWSTR(wide.as_ptr()), &mut index) } {
            Ok(handle) if !handle.is_invalid() => Some(Mmcss(handle)),
            _ => None,
        }
    }
}

impl Drop for Mmcss {
    fn drop(&mut self) {
        unsafe {
            let _ = AvRevertMmThreadCharacteristics(self.0);
        }
    }
}
