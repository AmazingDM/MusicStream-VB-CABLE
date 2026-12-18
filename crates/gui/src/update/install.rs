use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::Duration,
};
use windows::{
    core::HSTRING,
    Win32::Storage::FileSystem::{MoveFileExW, MOVE_FILE_FLAGS},
};

fn previous(exe: &Path, pid: u32) -> PathBuf {
    let mut name = exe.as_os_str().to_owned();
    name.push(format!(".musicstream-old-{pid}"));
    name.into()
}

// Windows allows an executable to be renamed while its image is mapped.
// Neither rename may overwrite another copy started at the same time.
fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    unsafe { MoveFileExW(&HSTRING::from(from), &HSTRING::from(to), MOVE_FILE_FLAGS(0)) }
        .map_err(io::Error::from)
}

fn replace(
    exe: &Path,
    bytes: &[u8],
    launch: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let dir = tempfile::tempdir_in(exe.parent().unwrap())?;
    let staged = dir.path().join("MusicStream.exe");
    fs::write(&staged, bytes)?;
    let old = previous(exe, std::process::id());
    move_new(exe, &old)?;
    let result = match move_new(&staged, exe) {
        Ok(()) => launch(exe).or_else(|e| {
            move_new(exe, &staged)?;
            Err(e)
        }),
        Err(e) => Err(e),
    };
    if let Err(err) = result {
        if let Err(restore) = move_new(&old, exe) {
            return Err(io::Error::other(format!(
                "{err}\n{restore}\n{}",
                old.display()
            )));
        }
        return Err(err);
    }
    Ok(())
}

pub fn restart(bytes: &[u8]) -> io::Result<()> {
    replace(&std::env::current_exe()?, bytes, |exe| {
        Command::new(exe)
            .arg("--updated-from")
            .arg(std::process::id().to_string())
            .spawn()?;
        Ok(())
    })
}

// Only the new process can remove the old image once the parent has exited.
pub fn cleanup() {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--updated-from")) {
        return;
    }
    let Some(pid) = args.next().and_then(|s| s.to_str()?.parse::<u32>().ok()) else {
        return;
    };
    if let Ok(exe) = std::env::current_exe() {
        thread::spawn(move || {
            let file = previous(&exe, pid);
            for _ in 0..50 {
                match fs::remove_file(&file) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => {
                        thread::sleep(Duration::from_millis(100))
                    }
                    _ => break,
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failed_launch_restores_previous_bytes() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("测试 app.exe");
        fs::write(&exe, b"original").unwrap();
        let result = replace(&exe, b"replacement", |p| {
            assert_eq!(fs::read(p)?, b"replacement");
            Err(io::Error::other("launch failed"))
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&exe).unwrap(), b"original");
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 1);
    }

    #[test]
    fn running_image_can_be_replaced() {
        // Run a copy of the test harness, never replace the real test binary.
        if std::env::var_os("MS_REPLACEMENT_TEST").is_some() {
            let path = std::env::current_exe().unwrap();
            let bytes = fs::read(&path).unwrap();
            replace(&path, &bytes, |p| {
                let status = Command::new(p)
                    .arg("--list")
                    .stdout(std::process::Stdio::null())
                    .status()?;
                assert!(status.success());
                Ok(())
            })
            .unwrap();
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let copy = d.path().join("MusicStream 测试.exe");
        fs::copy(std::env::current_exe().unwrap(), &copy).unwrap();
        let output = Command::new(&copy)
            .env("MS_REPLACEMENT_TEST", "1")
            .args([
                "--exact",
                "update::install::tests::running_image_can_be_replaced",
            ])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 2);
    }
}
