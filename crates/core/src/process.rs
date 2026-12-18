use crate::i18n::{tr, Msg};
use windows::core::{Result, PWSTR};
use windows::Win32::Foundation::{CloseHandle, E_INVALIDARG, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
};

/// Keep the selected process object for the entire stream. An audio session
/// may outlive its process, and a later PID lookup could refer to a new app.
pub(crate) struct SourceProcess(HANDLE);
impl SourceProcess {
    pub fn open(pid: u32) -> Result<Self> {
        let process = Self(unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                false,
                pid,
            )?
        });
        if process.exited()? {
            return Err(windows::core::Error::new(
                E_INVALIDARG,
                tr(Msg::SourceExited),
            ));
        }
        Ok(process)
    }
    pub fn exited(&self) -> Result<bool> {
        match unsafe { WaitForSingleObject(self.0, 0) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(windows::core::Error::from_win32()),
        }
    }
    pub fn path(&self) -> Result<String> {
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        unsafe {
            QueryFullProcessImageNameW(
                self.0,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )?;
        }
        Ok(String::from_utf16_lossy(&buf[..len as usize]))
    }
}
impl Drop for SourceProcess {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub fn exe_path(pid: u32) -> Option<String> {
    SourceProcess::open(pid).ok()?.path().ok()
}

pub fn exe_name(pid: u32) -> Option<String> {
    let path = exe_path(pid)?;
    Some(path.rsplit(['\\', '/']).next()?.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accepts_live_process_and_rejects_invalid_pid() {
        let me = SourceProcess::open(std::process::id()).unwrap();
        assert!(!me.exited().unwrap());
        assert!(!me.path().unwrap().is_empty());
        assert!(SourceProcess::open(u32::MAX).is_err());
    }
}
