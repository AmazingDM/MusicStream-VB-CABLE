mod http;
mod install;
use crate::settings::Settings;
pub use install::cleanup;
use ms_core::i18n::{self as t, tr, Msg};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

pub const REPO: &str = "AmazingDM/MusicStream-VB-CABLE";
const MAX_SIZE: usize = 64 * 1024 * 1024;
const PERIOD: Duration = Duration::from_secs(24 * 3600);

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    body: Option<String>,
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    size: usize,
    digest: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Package {
    pub version: Version,
    pub notes: String,
    path: String,
    size: usize,
    digest: String,
}

fn parse(json: &[u8]) -> Result<Option<Package>, String> {
    parse_after(json, Version::parse(env!("CARGO_PKG_VERSION")).unwrap())
}

fn parse_after(json: &[u8], current: Version) -> Result<Option<Package>, String> {
    let r: Release = serde_json::from_slice(json).map_err(|e| e.to_string())?;
    if r.draft || r.prerelease {
        return Ok(None);
    }
    let ver = Version::parse(r.tag_name.strip_prefix('v').unwrap_or(&r.tag_name))
        .map_err(|e| e.to_string())?;
    if !ver.pre.is_empty() || !ver.build.is_empty() || ver <= current {
        return Ok(None);
    }
    let filename = format!("MusicStream-{ver}-win64.exe");
    let asset = r
        .assets
        .into_iter()
        .find(|a| a.name == filename && (1..=MAX_SIZE).contains(&a.size))
        .ok_or_else(|| tr(Msg::MissingAsset).to_owned())?;
    let digest = asset
        .digest
        .filter(|d| {
            d.len() == 71
                && d.starts_with("sha256:")
                && d[7..].bytes().all(|b| b.is_ascii_hexdigit())
        })
        .ok_or_else(|| tr(Msg::BadDigest).to_owned())?;
    Ok(Some(Package {
        version: ver,
        notes: r.body.unwrap_or_default(),
        path: format!("/{REPO}/releases/download/{}/{filename}", r.tag_name),
        size: asset.size,
        digest,
    }))
}

fn digest(data: &[u8]) -> String {
    use std::fmt::Write;
    let mut text = String::from("sha256:");
    for b in Sha256::digest(data) {
        write!(text, "{b:02x}").unwrap();
    }
    text
}
fn verify(p: &Package, data: &[u8]) -> Result<(), String> {
    if data.len() != p.size || !p.digest.eq_ignore_ascii_case(&digest(data)) {
        return Err(tr(Msg::BadDigest).into());
    }
    Ok(())
}

enum Reply {
    Checked(Option<Package>),
    NoReleases,
    Downloaded(Vec<u8>),
}
fn check() -> Result<Reply, String> {
    check_with(|host, path| {
        http::get(host, path, 2 * 1024 * 1024).map_err(|e| t::windows_error(&e))
    })
}

fn check_with(get: impl Fn(&str, &str) -> Result<(u32, Vec<u8>), String>) -> Result<Reply, String> {
    // GitHub's anonymous REST quota is shared by all clients behind a NAT.
    // The workflow publishes the same release fields as a static asset.
    let response = get("api.github.com", &format!("/repos/{REPO}/releases/latest"));
    let (status, json) = match response {
        Ok((403 | 429, _)) | Err(_) => get(
            "github.com",
            &format!("/{REPO}/releases/latest/download/MusicStream.json"),
        )?,
        other => other?,
    };
    match status {
        404 => Ok(Reply::NoReleases),
        200 => parse(&json).map(Reply::Checked),
        _ => Err(format!("GitHub HTTP {status}")),
    }
}
fn download(p: &Package) -> Result<Reply, String> {
    let (status, data) =
        http::get("github.com", &p.path, p.size).map_err(|e| t::windows_error(&e))?;
    if status != 200 {
        return Err(format!("GitHub HTTP {status}"));
    }
    verify(p, &data)?;
    Ok(Reply::Downloaded(data))
}

pub struct Updater {
    pub status: Msg,
    pub package: Option<Package>,
    pub error: Option<String>,
    worker: Option<Receiver<Result<Reply, String>>>,
    next: Instant,
    verified: Option<Vec<u8>>,
}

impl Updater {
    pub fn new() -> Self {
        Self {
            status: Msg::NotChecked,
            package: None,
            error: None,
            worker: None,
            next: Instant::now() + Duration::from_secs(3),
            verified: None,
        }
    }
    pub fn busy(&self) -> bool {
        self.worker.is_some()
    }
    pub fn ready(&self) -> bool {
        self.verified.is_some() && !self.busy()
    }
    fn start(&mut self, status: Msg, f: impl FnOnce() -> Result<Reply, String> + Send + 'static) {
        let (tx, rx) = mpsc::channel();
        self.status = status;
        self.error = None;
        self.worker = Some(rx);
        thread::spawn(move || {
            let _ = tx.send(f());
        });
    }
    pub fn check(&mut self) {
        if !self.busy() {
            self.next = Instant::now() + PERIOD;
            self.start(Msg::Checking, check);
        }
    }
    pub fn download(&mut self) {
        if !self.busy() && !self.ready() {
            if let Some(p) = self.package.clone() {
                self.start(Msg::Downloading, move || download(&p));
            }
        }
    }
    pub fn tick(&mut self, cfg: &Settings, read_only: bool) -> bool {
        let Some(rx) = &self.worker else {
            if cfg.auto_check && !read_only && Instant::now() >= self.next {
                self.check();
                return true;
            }
            return false;
        };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => Err(tr(Msg::UpdateFailed).into()),
        };
        self.worker = None;
        match result {
            Ok(Reply::Checked(p)) => {
                self.status = if p.is_none() {
                    Msg::UpToDate
                } else {
                    Msg::NewVersion
                };
                // A release can be replaced or withdrawn between two checks.
                let unchanged = self
                    .package
                    .as_ref()
                    .zip(p.as_ref())
                    .is_some_and(|(old, new)| {
                        old.path == new.path && old.size == new.size && old.digest == new.digest
                    });
                if !unchanged {
                    self.verified = None;
                }
                self.package = p;
                if self.ready() {
                    self.status = Msg::ReadyInstall;
                } else if cfg.auto_check && cfg.auto_download && !read_only {
                    self.download();
                }
            }
            Ok(Reply::NoReleases) => {
                self.package = None;
                self.verified = None;
                self.status = Msg::NoRelease;
            }
            Ok(Reply::Downloaded(bytes)) => {
                self.verified = Some(bytes);
                self.status = Msg::ReadyInstall;
            }
            Err(e) => {
                if self.status == Msg::Checking {
                    self.package = None;
                    self.verified = None;
                }
                self.status = Msg::UpdateFailed;
                self.error = Some(e);
            }
        }
        true
    }
    pub fn install(&self) -> Result<(), String> {
        let bytes = self
            .verified
            .as_ref()
            .filter(|_| !self.busy())
            .ok_or_else(|| tr(Msg::BadDigest).to_owned())?;
        install::restart(bytes).map_err(t::io_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn release(tag: &str) -> serde_json::Value {
        serde_json::json!({"tag_name":tag,"draft":false,"prerelease":false,"body":"notes",
            "assets":[{"name":"MusicStream-9.10.0-win64.exe","size":4,"digest":"sha256:9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"}]})
    }
    impl Updater {
        pub(crate) fn sample(ready: bool) -> Self {
            Self {
                package: parse(&serde_json::to_vec(&release("v9.10.0")).unwrap()).unwrap(),
                status: if ready {
                    Msg::ReadyInstall
                } else {
                    Msg::NewVersion
                },
                verified: ready.then(|| b"test".to_vec()),
                ..Self::new()
            }
        }
    }

    #[test]
    #[ignore = "requires the packaged Windows release and its manifest"]
    fn packaged_update() {
        let dir = std::path::PathBuf::from(std::env::var_os("MUSICSTREAM_DIST").unwrap());
        let json = std::fs::read(dir.join("MusicStream.json")).unwrap();
        let package = parse_after(&json, Version::new(0, 5, 0)).unwrap().unwrap();
        let version = env!("CARGO_PKG_VERSION");
        let filename = format!("MusicStream-{version}-win64.exe");
        assert_eq!(package.version.to_string(), version);
        assert_eq!(
            package.path,
            format!("/{REPO}/releases/download/v{version}/{filename}")
        );
        assert!(!package.notes.trim().is_empty());
        verify(&package, &std::fs::read(dir.join(filename)).unwrap()).unwrap();
        assert!(parse(&json).unwrap().is_none());
    }

    #[test]
    fn stable_version_asset_and_digest() {
        let parse_json = |value: serde_json::Value| parse(&serde_json::to_vec(&value).unwrap());
        for tag in ["v0.1.0", env!("CARGO_PKG_VERSION"), "v9.10.0-rc.1"] {
            assert!(parse_json(release(tag)).unwrap().is_none());
        }
        for flag in ["draft", "prerelease"] {
            let mut r = release("v9.10.0");
            r[flag] = true.into();
            assert!(parse_json(r).unwrap().is_none());
        }
        let p = parse_json(release("v9.10.0")).unwrap().unwrap();
        assert!(p.path.ends_with("/v9.10.0/MusicStream-9.10.0-win64.exe"));
        assert!(verify(&p, b"test").is_ok());
        assert!(verify(&p, b"fail").is_err());
        assert!(verify(&p, b"tes").is_err());
        assert!(parse_json(release("v9.10.1")).is_err());
        let mut r = release("v9.10.0");
        r["assets"][0]["digest"] = serde_json::Value::Null;
        assert!(parse_json(r).is_err());
    }
    #[test]
    fn manual_mode_does_not_contact_github_or_reuse_stale_files() {
        let mut u = Updater::new();
        u.next = Instant::now();
        let cfg = Settings {
            auto_check: false,
            ..Settings::default()
        };
        assert!(!u.tick(&cfg, false));
        assert!(!u.tick(&Settings::default(), true));
        assert!(!u.busy());
        let respond = |u: &mut Updater, result| {
            let (tx, rx) = mpsc::channel();
            tx.send(result).unwrap();
            u.worker = Some(rx);
            assert!(u.tick(&cfg, false));
        };
        let p = parse(&serde_json::to_vec(&release("v9.10.0")).unwrap()).unwrap();
        respond(&mut u, Ok(Reply::Checked(p)));
        assert_eq!(u.status, Msg::NewVersion);
        respond(&mut u, Ok(Reply::Downloaded(b"test".to_vec())));
        assert!(u.ready());
        respond(&mut u, Ok(Reply::NoReleases));
        assert!(!u.ready() && u.package.is_none());
        respond(&mut u, Err("offline".to_owned()));
        assert_eq!(u.status, Msg::UpdateFailed);
        assert_eq!(u.error.as_deref(), Some("offline"));
    }
    #[test]
    fn failed_or_changed_recheck_cannot_install_a_cached_executable() {
        let cfg = Settings {
            auto_check: false,
            ..Settings::default()
        };
        let package = parse(&serde_json::to_vec(&release("v9.10.0")).unwrap())
            .unwrap()
            .unwrap();
        let mut changed = package.clone();
        changed.size += 1;
        for result in [
            Err("invalid metadata".into()),
            Ok(Reply::Checked(Some(changed))),
        ] {
            let mut u = Updater::new();
            u.package = Some(package.clone());
            u.verified = Some(b"test".to_vec());
            assert!(u.ready());
            u.status = Msg::Checking;
            let (tx, rx) = mpsc::channel();
            u.worker = Some(rx);
            assert!(!u.ready());
            tx.send(result).unwrap();
            assert!(u.tick(&cfg, false));
            assert!(!u.ready());
            assert_eq!(u.package.is_none(), u.error.is_some());
        }
    }

    #[test]
    fn anonymous_rate_limit_falls_back_to_release_manifest() {
        for code in [403, 429] {
            let reply = check_with(|host, path| {
                if host == "api.github.com" {
                    return Ok((code, vec![]));
                }
                assert_eq!(host, "github.com");
                assert_eq!(
                    path,
                    format!("/{REPO}/releases/latest/download/MusicStream.json")
                );
                Ok((200, serde_json::to_vec(&release("v9.10.0")).unwrap()))
            })
            .unwrap();
            assert!(matches!(reply, Reply::Checked(Some(_))));
        }
        assert!(check_with(|_, _| Ok((403, vec![]))).is_err());
    }
    #[test]
    #[ignore = "uses public GitHub API"]
    fn live_check() {
        let reply = check().unwrap();
        println!(
            "{}",
            match reply {
                Reply::NoReleases => "No stable release",
                Reply::Checked(None) => "No upgrade",
                Reply::Checked(Some(_)) => "Upgrade available",
                _ => unreachable!(),
            }
        );
    }
}
