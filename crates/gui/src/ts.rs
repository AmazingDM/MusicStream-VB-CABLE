//! Only the four voice-processing keys are owned by MusicStream.
//! Keep the backup next to settings.db for compatibility with the previous GUI.
use crate::model::Notice;
use ms_core::i18n::{tr, Msg};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::{
    ffi::{c_char, c_int, c_void, CStr, CString},
    fs,
    io::Write,
    path::{Path, PathBuf},
    ptr,
    sync::mpsc,
    time::Duration,
};
use windows::Win32::{Foundation::CloseHandle, System::Diagnostics::ToolHelp::*};
type Handle = *mut c_void;
type Result<T> = std::result::Result<T, Notice>;
const KEYS: [&str; 4] = ["agc", "denoise", "vad", "typingSuppression"];
#[link(name = "winsqlite3")]
extern "C" {
    fn sqlite3_open_v2(
        path: *const c_char,
        db: *mut Handle,
        flags: c_int,
        vfs: *const c_char,
    ) -> i32;
    fn sqlite3_close_v2(db: Handle) -> i32;
    fn sqlite3_errmsg(db: Handle) -> *const c_char;
    fn sqlite3_prepare_v2(
        db: Handle,
        sql: *const c_char,
        len: i32,
        stmt: *mut Handle,
        tail: *mut *const c_char,
    ) -> i32;
    fn sqlite3_finalize(stmt: Handle) -> i32;
    fn sqlite3_step(stmt: Handle) -> i32;
    fn sqlite3_column_bytes(stmt: Handle, i: i32) -> i32;
    fn sqlite3_column_text(stmt: Handle, i: i32) -> *const c_char;
    fn sqlite3_bind_text(stmt: Handle, i: i32, data: *const c_char, n: i32, cleanup: Handle)
        -> i32;
    fn sqlite3_changes(db: Handle) -> i32;
}
struct Db(Handle);
impl Drop for Db {
    fn drop(&mut self) {
        unsafe {
            sqlite3_close_v2(self.0);
        }
    }
}
impl Db {
    fn open(path: &Path, flags: i32) -> Result<Self> {
        let p = CString::new(path.to_string_lossy().as_bytes())
            .map_err(|e| Notice::External(e.to_string()))?;
        unsafe {
            let mut db = Self(ptr::null_mut());
            let rc = sqlite3_open_v2(p.as_ptr(), &mut db.0, flags, ptr::null());
            if rc != 0 {
                return Err(Msg::TsOpenError.into());
            }
            Ok(db)
        }
    }
    fn query(&self, sql: &str, arg: Option<&str>) -> Result<String> {
        let mut stmt = ptr::null_mut();
        unsafe {
            let error = || {
                CStr::from_ptr(sqlite3_errmsg(self.0))
                    .to_string_lossy()
                    .into_owned()
            };
            if sqlite3_prepare_v2(
                self.0,
                sql.as_ptr().cast(),
                sql.len() as i32,
                &mut stmt,
                ptr::null_mut(),
            ) != 0
            {
                return Err(Notice::External(error()));
            }
            // SQLITE_STATIC: arg lives until finalize below.
            let rc = if let Some(v) = arg {
                sqlite3_bind_text(stmt, 1, v.as_ptr().cast(), v.len() as i32, ptr::null_mut())
            } else {
                0
            };
            let res = match if rc == 0 { sqlite3_step(stmt) } else { rc } {
                100 => {
                    let p = sqlite3_column_text(stmt, 0);
                    if p.is_null() {
                        Err(Msg::TsEmpty.into())
                    } else {
                        let bytes = std::slice::from_raw_parts(
                            p.cast::<u8>(),
                            sqlite3_column_bytes(stmt, 0) as usize,
                        );
                        std::str::from_utf8(bytes)
                            .map(str::to_owned)
                            .map_err(|_| Notice::Message(Msg::TsEncoding))
                    }
                }
                101 => Ok(String::new()),
                _ => Err(Notice::External(error())),
            };
            sqlite3_finalize(stmt);
            res
        }
    }
    fn read(&self) -> Result<Value> {
        let s = self.query(
            "SELECT value FROM json_blobs WHERE key='audio_settings'",
            None,
        )?;
        serde_json::from_str(&s).map_err(|_| Notice::Message(Msg::TsSetup))
    }
}
fn paths() -> Result<(PathBuf, PathBuf)> {
    let base = PathBuf::from(std::env::var_os("APPDATA").ok_or(Msg::NoAppData)?);
    for name in ["TeamSpeak", "TS3Client"] {
        let dir = base.join(name).join("Default");
        let db = dir.join("settings.db");
        if db.is_file() {
            return Ok((db, dir.join("musicstream-tsmode.json")));
        }
    }
    Err(Msg::TsMissingDb.into())
}
fn running() -> Result<bool> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map_err(Notice::Windows)?;
        let mut p = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if let Err(e) = Process32FirstW(snap, &mut p) {
            let _ = CloseHandle(snap);
            return Err(Notice::Windows(e));
        }
        let mut found = false;
        loop {
            let name = String::from_utf16_lossy(
                &p.szExeFile[..p
                    .szExeFile
                    .iter()
                    .position(|&x| x == 0)
                    .unwrap_or(p.szExeFile.len())],
            )
            .to_lowercase();
            if matches!(
                name.as_str(),
                "teamspeak.exe" | "ts3client_win64.exe" | "ts3client_win32.exe"
            ) {
                found = true;
                break;
            }
            if let Err(e) = Process32NextW(snap, &mut p) {
                if e.code() != windows::Win32::Foundation::ERROR_NO_MORE_FILES.to_hresult() {
                    let _ = CloseHandle(snap);
                    return Err(Notice::Windows(e));
                }
                break;
            }
        }
        let _ = CloseHandle(snap);
        Ok(found)
    }
}
fn visit(
    root: &mut Value,
    mut f: impl FnMut(&str, &mut serde_json::Map<String, Value>),
) -> Result<()> {
    let groups = root
        .pointer_mut("/1/devices")
        .and_then(Value::as_object_mut)
        .ok_or(Msg::TsNoInput)?;
    let mut count = 0;
    for pairs in groups.values_mut().filter_map(Value::as_array_mut) {
        for pair in pairs.iter_mut().filter_map(Value::as_array_mut) {
            let [info, settings] = pair.as_mut_slice() else {
                continue;
            };
            if let (Some(id), Some(map)) = (info["id"].as_str(), settings.as_object_mut()) {
                if !id.is_empty() {
                    f(id, map);
                    count += 1;
                }
            }
        }
    }
    if count == 0 {
        Err(Msg::TsNoMic.into())
    } else {
        Ok(())
    }
}
// Old versions also saved vadLevel, although music mode never changed it.
#[derive(serde::Deserialize)]
struct Backup {
    applied: bool,
    capture: BTreeMap<String, serde_json::Map<String, Value>>,
}
fn read_backup(path: &Path) -> Result<Backup> {
    let bytes = fs::read(path).map_err(Notice::File)?;
    let data: Backup =
        serde_json::from_slice(&bytes).map_err(|_| Notice::Message(Msg::TsBadBackup))?;
    if !data.applied
        || data.capture.is_empty()
        || data.capture.iter().any(|(id, fields)| {
            id.is_empty()
                || fields.iter().any(|(k, v)| {
                    if k == "vadLevel" {
                        !v.is_number()
                    } else {
                        !KEYS.contains(&k.as_str()) || !v.is_boolean()
                    }
                })
        })
    {
        return Err(Msg::TsInvalidBackup.into());
    }
    Ok(data)
}

// The Advanced tab owns this worker. Dropping it wakes the timed wait and
// disconnects the update channel, even if a previous database read is pending.
pub struct StatusWatch {
    _lifetime: mpsc::Sender<()>,
    pub updates: mpsc::Receiver<(Option<bool>, String)>,
}
impl StatusWatch {
    pub fn start() -> Self {
        let (lifetime, stop) = mpsc::channel();
        let (tx, updates) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            while tx.send(status()).is_ok() {
                if !matches!(
                    stop.recv_timeout(Duration::from_secs(2)),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    break;
                }
            }
        });
        Self {
            _lifetime: lifetime,
            updates,
        }
    }
}
fn status() -> (Option<bool>, String) {
    let Ok((db, backup)) = paths() else {
        return (None, tr(Msg::TsNotFound).into());
    };
    let saved = backup.is_file();
    let state = (|| -> Result<String> {
        if saved {
            read_backup(&backup)?;
        }
        let mut root = Db::open(&db, 1)?.read()?;
        let mut disabled = true;
        visit(&mut root, |_, s| {
            disabled &= KEYS.iter().all(|k| s.get(*k) == Some(&Value::Bool(false)))
        })?;
        Ok(match (saved, disabled) {
            (true, true) => tr(Msg::TsOn),
            (true, false) => tr(Msg::TsChanged),
            (false, true) => tr(Msg::TsOff),
            _ => tr(Msg::TsHint),
        }
        .into())
    })();
    match state {
        Ok(msg) => (Some(saved), msg),
        Err(e) => (None, e.text()),
    }
}
pub fn toggle(restore: bool) -> Result<()> {
    if running()? {
        return Err(Msg::TsQuit.into());
    }
    let (db, backup) = paths()?;
    apply(&db, &backup, !restore)
}
fn apply(path: &Path, backup: &Path, on: bool) -> Result<()> {
    let db = Db::open(path, 2)?;
    db.query("BEGIN IMMEDIATE", None)?;
    let mut root = db.read()?;
    if on {
        let mut orig = json!({"capture":{},"applied":true});
        let mut duplicate = false;
        let mut invalid = false;
        visit(&mut root, |id, map| {
            let mut old = json!({});
            for k in KEYS {
                if let Some(v) = map.insert(k.into(), Value::Bool(false)) {
                    invalid |= !v.is_boolean();
                    old[k] = v;
                }
            }
            if !orig["capture"][id].is_null() && orig["capture"][id] != old {
                duplicate = true;
            }
            orig["capture"][id] = old;
        })?;
        if invalid {
            return Err(Msg::TsUnsupported.into());
        }
        if duplicate {
            return Err(Msg::TsDuplicate.into());
        }
        let mut file = fs::File::create_new(backup).map_err(Notice::Backup)?;
        if let Err(e) = file
            .write_all(orig.to_string().as_bytes())
            .and_then(|_| file.sync_all())
        {
            drop(file);
            let _ = fs::remove_file(backup);
            return Err(Notice::File(e));
        }
    } else {
        let orig = read_backup(backup)?;
        let mut matched = std::collections::BTreeSet::new();
        visit(&mut root, |id, map| {
            if let Some(old) = orig.capture.get(id) {
                matched.insert(id.to_owned());
                for k in KEYS {
                    if let Some(v) = old.get(k) {
                        map.insert(k.into(), v.clone());
                    } else {
                        map.remove(k);
                    }
                }
            }
        })?;
        if matched.len() != orig.capture.len() {
            return Err(Msg::TsMismatch.into());
        }
    }
    let commit = (|| -> Result<()> {
        db.query("UPDATE json_blobs SET value=?1,timestamp=strftime('%s','now') WHERE key='audio_settings'",Some(&root.to_string()))?;
        if unsafe { sqlite3_changes(db.0) } != 1 {
            return Err(Msg::TsBadRecord.into());
        }
        db.query("COMMIT", None)?;
        Ok(())
    })();
    if on && commit.is_err() {
        let _ = fs::remove_file(backup);
    }
    commit?;
    if !on {
        fs::remove_file(backup).map_err(Notice::Cleanup)?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip_and_backup_conflict() {
        let dir = std::env::temp_dir().join(format!(
            "ms-ts-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let p = dir.join("settings.db");
        let b = dir.join("backup.json");
        let db = Db::open(&p, 6).unwrap();
        db.query(
            "CREATE TABLE json_blobs(key TEXT UNIQUE,value TEXT,timestamp INTEGER)",
            None,
        )
        .unwrap();
        let orig = json!({"1":{"devices":{"WASAPI":[[{"id":"mic"},{"vad":true,"agc":false,"extra":"话筒"}],[{"id":"usb"},{"denoise":true}]]}}});
        db.query(
            "INSERT INTO json_blobs VALUES('audio_settings',?1,1)",
            Some(&orig.to_string()),
        )
        .unwrap();
        fs::write(&b, "existing").unwrap();
        assert!(apply(&p, &b, true).is_err());
        assert_eq!(db.read().unwrap(), orig);
        assert!(apply(&p, &b, false).is_err());
        for invalid in [
            json!({"capture":{"mic":{"vad":"bad"}},"applied":true}),
            json!({"capture":{"mic":{"agc":false}},"applied":false}),
            json!({"capture":{"mic":{},"missing":{}},"applied":true}),
            json!({"capture":{"mic":{"unrelated":true}},"applied":true}),
        ] {
            fs::write(&b, invalid.to_string()).unwrap();
            assert!(apply(&p, &b, false).is_err());
            assert_eq!(db.read().unwrap(), orig);
            assert!(b.exists());
        }
        fs::remove_file(&b).unwrap();
        db.query("CREATE TRIGGER fail BEFORE UPDATE ON json_blobs BEGIN SELECT RAISE(ABORT,'read only'); END",None).unwrap();
        assert!(apply(&p, &b, true).is_err());
        assert_eq!(db.read().unwrap(), orig);
        assert!(!b.exists());
        db.query("DROP TRIGGER fail", None).unwrap();
        apply(&p, &b, true).unwrap();
        assert_eq!(
            db.read().unwrap()["1"]["devices"]["WASAPI"][0][1]["vad"],
            false
        );
        assert!(apply(&p, &b, true).is_err());
        let mut legacy: Value = serde_json::from_slice(&fs::read(&b).unwrap()).unwrap();
        legacy["capture"]["mic"]["vadLevel"] = json!(-30);
        fs::write(&b, legacy.to_string()).unwrap();
        apply(&p, &b, false).unwrap();
        assert_eq!(db.read().unwrap(), orig);
        drop(db);
        fs::remove_file(p).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
