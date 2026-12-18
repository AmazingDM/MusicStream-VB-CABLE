//! Blocking WinHTTP calls run only on the update worker.
use std::{
    ffi::c_void,
    ptr::{null, null_mut},
};
use windows::{
    core::{w, Result, HSTRING, PCWSTR},
    Win32::Networking::WinHttp::*,
};

struct Handle(*mut c_void);
impl Handle {
    fn new(raw: *mut c_void) -> Result<Self> {
        if raw.is_null() {
            Err(windows::core::Error::from_win32())
        } else {
            Ok(Self(raw))
        }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

pub fn get(host: &str, path: &str, limit: usize) -> Result<(u32, Vec<u8>)> {
    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("MusicStream"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, 8000, 10000, 10000, 30000)?;
        let connection = Handle::new(WinHttpConnect(session.0, &HSTRING::from(host), 443, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            &HSTRING::from(path),
            PCWSTR::null(),
            PCWSTR::null(),
            null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, null_mut())?;
        let mut status = 0u32;
        let mut len = size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast()),
            &mut len,
            null_mut(),
        )?;
        let mut bytes = Vec::new();
        if status == 200 {
            let mut chunk = [0u8; 32768];
            loop {
                let mut n = 0;
                WinHttpReadData(
                    request.0,
                    chunk.as_mut_ptr().cast(),
                    chunk.len() as u32,
                    &mut n,
                )?;
                if n == 0 {
                    break;
                }
                if bytes.len() + n as usize > limit {
                    return Err(windows::core::Error::from_hresult(
                        windows::Win32::Foundation::E_BOUNDS,
                    ));
                }
                bytes.extend_from_slice(&chunk[..n as usize]);
            }
        }
        Ok((status, bytes))
    }
}
