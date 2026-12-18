use std::{env, fs, path::PathBuf, process::Command};
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=app.rc");
    let dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    // Draw the five level bars directly into 32-bit Windows icon resources.
    let sizes = [16u32, 32, 48, 64];
    let mut icon = vec![0, 0, 1, 0, sizes.len() as u8, 0];
    let mut data = Vec::new();
    for n in sizes {
        let stride = n.div_ceil(32) * 4;
        let size = 40 + n * n * 4 + stride * n;
        icon.extend([n as u8, n as u8, 0, 0, 1, 0, 32, 0]);
        icon.extend(size.to_le_bytes());
        icon.extend((6 + 16 * sizes.len() as u32 + data.len() as u32).to_le_bytes());
        for v in [40, n, 2 * n, 0x200001, 0, n * n * 4, 0, 0, 0, 0] {
            data.extend(v.to_le_bytes());
        }
        for y in 0..n {
            for x in 0..n {
                let (x, y) = ((x as f32 + 0.5) / n as f32, (y as f32 + 0.5) / n as f32);
                let d = |v: f32| v - v.clamp(0.24, 0.76);
                let inside = d(x) * d(x) + d(y) * d(y) < 0.24 * 0.24;
                let bar = [0.12, 0.23, 0.32, 0.19, 0.10]
                    .iter()
                    .enumerate()
                    .any(|(i, &h)| {
                        (x - 0.5 - (i as f32 - 2.) * 0.155).abs() < 0.047 && (y - 0.5).abs() < h
                    });
                data.extend(if !inside {
                    [0, 0, 0, 0]
                } else if bar {
                    [237, 255, 246, 255]
                } else {
                    [99, 117, 6, 255]
                });
            }
        }
        data.resize(data.len() + (stride * n) as usize, 0);
    }
    icon.extend(data);
    fs::write(dir.join("app.ico"), icon).unwrap();
    let version = env::var("CARGO_PKG_VERSION").unwrap();
    let number = format!(
        "{},{},{},0",
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH")
    );
    let rc = dir.join("musicstream.rc");
    let template = fs::read_to_string("app.rc").unwrap();
    fs::write(
        &rc,
        template
            .replace("@FILE_VERSION@", &number)
            .replace("@VERSION@", &version),
    )
    .unwrap();
    let res = dir.join("app.res");
    let status = Command::new("rc.exe")
        .args(["/nologo", "/i"])
        .arg(&dir)
        .arg("/fo")
        .arg(&res)
        .arg(&rc)
        .status()
        .expect("Windows SDK rc.exe");
    assert!(status.success());
    println!("cargo:rustc-link-arg-bins={}", res.display());
}
