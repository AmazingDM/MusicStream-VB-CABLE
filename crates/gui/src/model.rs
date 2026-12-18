use crate::ts;
use ms_core::i18n::{self as t, tr, Msg};
use ms_core::{
    com::Com,
    device::{self, feedback, DeviceInfo},
    mixer::{self, Controls, Formats, MixRate, Route},
    sessions::{self, AppSession},
};
use std::{
    sync::{atomic::Ordering::*, mpsc, Arc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub use crate::settings::DUCK_OPTIONS;
use crate::settings::{file, Settings};
#[derive(Default)]
struct Catalog {
    apps: Vec<AppSession>,
    outputs: Vec<DeviceInfo>,
    inputs: Vec<DeviceInfo>,
}
fn cable(name: &str) -> bool {
    let n = name.to_lowercase();
    device::cable_output_for(name).is_some() || n.contains("voicemeeter input")
}
fn label(devices: &[DeviceInfo], id: &str) -> String {
    if id == "off" {
        return tr(Msg::Off).into();
    }
    devices
        .iter()
        .find(|d| d.id == id)
        .map(|d| d.display_name().to_owned())
        .unwrap_or_else(|| {
            if id.is_empty() {
                tr(Msg::NoDevice)
            } else {
                tr(Msg::DeviceLost)
            }
            .into()
        })
}
fn find_source(apps: &[AppSession], pid: u32, path: &str, explicit: bool) -> Option<usize> {
    let matches = |s: &AppSession| path.is_empty() || s.path.eq_ignore_ascii_case(path);
    let current = apps.iter().position(|s| s.pid == pid && matches(s));
    if current.is_some_and(|i| explicit || apps[i].state == "active") {
        return current;
    }
    if !path.is_empty() {
        apps.iter()
            .position(|s| matches(s) && s.state == "active")
            .or(current)
            .or_else(|| apps.iter().position(matches))
    } else if pid == 0 {
        (!apps.is_empty()).then_some(0)
    } else {
        current
    }
}
impl Catalog {
    fn scan() -> windows::core::Result<Self> {
        Ok(Self {
            outputs: device::list_render()?,
            inputs: device::list_capture()?,
            apps: sessions::list()?,
        })
    }
    fn defaults(&self, s: &mut Settings) {
        if s.output.is_empty() {
            if let Some(d) = self
                .outputs
                .iter()
                .find(|d| d.name.to_lowercase().contains("cable input"))
                .or_else(|| self.outputs.iter().find(|d| cable(&d.name)))
                .or_else(|| self.outputs.iter().find(|d| d.is_default))
            {
                s.output = d.id.clone();
            }
        }
        if s.monitor.is_empty() {
            s.monitor = self
                .outputs
                .iter()
                .find(|d| d.is_default && d.id != s.output && !cable(&d.name))
                .map(|d| d.id.clone())
                .unwrap_or("off".into());
        }
        if s.mic.is_empty() {
            s.mic = self
                .inputs
                .iter()
                .find(|d| d.is_default && !feedback(&label(&self.outputs, &s.output), &d.name))
                .map(|d| d.id.clone())
                .unwrap_or("off".into());
        }
    }
}
#[derive(Clone, PartialEq)]
enum Activity {
    Stream(Route),
    TestMic(String, MixRate),
}
impl Activity {
    fn status(&self) -> Msg {
        match self {
            Self::Stream(_) => Msg::Streaming,
            Self::TestMic(..) => Msg::Testing,
        }
    }
}
struct Job {
    activity: Activity,
    ctl: Arc<Controls>,
    thread: JoinHandle<Result<(), mixer::AudioError>>,
}
impl Job {
    fn cancel(&self) {
        self.ctl.stop.store(true, Release);
    }
}
#[derive(Debug)]
pub enum Notice {
    Message(Msg),
    Endpoint(Msg),
    ReadSettings(String),
    SaveSettings(String),
    Audio(mixer::AudioError),
    External(String),
    Windows(windows::core::Error),
    File(std::io::Error),
    Backup(std::io::Error),
    Cleanup(std::io::Error),
}

impl From<Msg> for Notice {
    fn from(id: Msg) -> Self {
        Self::Message(id)
    }
}
impl Notice {
    pub fn text(&self) -> String {
        match self {
            Self::Message(id) => tr(*id).into(),
            Self::Endpoint(id) => t::unavailable(tr(*id)),
            Self::ReadSettings(detail) => t::settings_error(file().display(), detail),
            Self::SaveSettings(detail) => t::save_error(detail),
            Self::Audio(err) => err.to_string(),
            Self::External(detail) => detail.clone(),
            Self::Windows(e) => t::windows_error(e),
            Self::File(e) => t::io_detail(e),
            Self::Backup(e) => t::backup_error(t::io_detail(e)),
            Self::Cleanup(e) => t::cleanup_error(t::io_detail(e)),
        }
    }
}
pub struct Model {
    pub cfg: Settings,
    catalog: Catalog,
    pid: u32,
    explicit_pid: bool,
    scan: mpsc::SyncSender<()>,
    updates: mpsc::Receiver<windows::core::Result<Catalog>>,
    job: Option<Job>,
    pub wanted: bool,
    pub testing: bool,
    pub status: Msg,
    pub error: Option<Notice>,
    scan_error: Option<windows::core::Error>,
    pub levels: [[f32; 2]; 3],
    pub counts: [u32; 3],
    pub clip: Option<Instant>,
    pub ducking: bool,
    pub mic_power: f32,
    pub ts: (Option<bool>, String),
    ts_watch: Option<ts::StatusWatch>,
    dirty: Option<Instant>,
    pub settings_read_only: bool,
    pub loaded: bool,
}
impl Model {
    pub fn new() -> Self {
        // Failed reads must not turn a disabled mic back on, or replace the
        // original file on the next slider change.
        let (cfg, error) = match Settings::load(&file()) {
            Ok(cfg) => (cfg, None),
            Err(e) => (
                Settings {
                    mic: "off".into(),
                    ..Settings::default()
                },
                Some(Notice::ReadSettings(e)),
            ),
        };
        cfg.language.activate();
        let (scan, requests) = mpsc::sync_channel(1);
        let (tx, updates) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let _com = match Com::init_mta() {
                Ok(c) => c,
                Err(e) => {
                    let _ = tx.send(Err(e));
                    return;
                }
            };
            loop {
                if tx.send(Catalog::scan()).is_err() {
                    break;
                }
                if matches!(
                    requests.recv_timeout(Duration::from_secs(2)),
                    Err(mpsc::RecvTimeoutError::Disconnected)
                ) {
                    break;
                }
            }
        });
        Self {
            cfg,
            catalog: Catalog::default(),
            pid: 0,
            explicit_pid: false,
            scan,
            updates,
            job: None,
            wanted: false,
            testing: false,
            status: Msg::LoadingDevices,
            settings_read_only: error.is_some(),
            scan_error: None,
            error,
            levels: [[0.; 2]; 3],
            counts: [0; 3],
            clip: None,
            ducking: false,
            mic_power: 0.,
            ts: (None, String::new()),
            ts_watch: None,
            dirty: None,
            loaded: false,
        }
    }
    pub fn display_error(&self) -> String {
        if let Some(e) = &self.scan_error {
            return t::scan_error(t::windows_error(e));
        }
        self.error.as_ref().map(Notice::text).unwrap_or_default()
    }
    pub fn dismiss_error(&mut self) {
        if self.scan_error.take().is_none() {
            self.error = None;
        }
    }
    pub fn request_scan(&self) {
        // One pending request covers a burst of device-change notifications.
        let _ = self.scan.try_send(());
    }
    pub fn choices(&self, i: usize) -> (Vec<String>, Option<usize>) {
        if i == 0 {
            return (
                self.catalog
                    .apps
                    .iter()
                    .map(|a| {
                        format!(
                            "{}{}  ·  PID {}",
                            if a.peak > 0.001 { "♪  " } else { "" },
                            a.exe,
                            a.pid
                        )
                    })
                    .collect(),
                self.catalog.apps.iter().position(|a| a.pid == self.pid),
            );
        }
        let (list, id) = self.devices(i);
        let mut names: Vec<_> = list
            .iter()
            .map(|d| {
                format!(
                    "{}{}",
                    d.display_name(),
                    if d.is_default {
                        tr(Msg::DefaultSuffix)
                    } else {
                        ""
                    }
                )
            })
            .collect();
        if i != 1 {
            names.push(tr(Msg::Off).into());
        }
        (
            names,
            if id == "off" {
                Some(list.len())
            } else {
                list.iter().position(|d| d.id == id)
            },
        )
    }
    fn devices(&self, i: usize) -> (&[DeviceInfo], &str) {
        match i {
            1 => (&self.catalog.outputs, &self.cfg.output),
            2 => (&self.catalog.inputs, &self.cfg.mic),
            _ => (&self.catalog.outputs, &self.cfg.monitor),
        }
    }
    pub fn name(&self, i: usize) -> String {
        if i == 0 {
            return self
                .catalog
                .apps
                .iter()
                .find(|a| a.pid == self.pid)
                .map(|a| a.exe.clone())
                .unwrap_or_else(|| {
                    if self.cfg.source.is_empty() {
                        tr(Msg::PlayFirst).into()
                    } else {
                        t::offline(self.cfg.source.rsplit('\\').next().unwrap_or(""))
                    }
                });
        }
        let (ds, id) = self.devices(i);
        label(ds, id)
    }
    pub fn choose(&mut self, i: usize, index: usize) {
        if i == 0 {
            let Some(s) = self.catalog.apps.get(index) else {
                return;
            };
            self.pid = s.pid;
            self.explicit_pid = true;
            self.cfg.source = s.path.clone();
        } else {
            let id = self
                .devices(i)
                .0
                .get(index)
                .map(|d| d.id.clone())
                .unwrap_or("off".into());
            match i {
                1 => self.cfg.output = id,
                2 => {
                    if self.cfg.mic != id {
                        self.testing = false;
                    }
                    self.cfg.mic = id;
                }
                _ => self.cfg.monitor = id,
            }
        }
        self.error = None;
        self.changed();
        self.sync();
    }
    pub fn hint(&self) -> String {
        let out = self.name(1);
        if feedback(&out, &self.name(2)) || feedback(&self.name(3), &self.name(2)) {
            return tr(Msg::Feedback).into();
        }
        if self.cfg.monitor == self.cfg.output && !self.cfg.output.is_empty() {
            return tr(Msg::DuplicateRoute).into();
        }
        if !self.loaded {
            return tr(Msg::Scanning).into();
        }
        if !self.catalog.outputs.iter().any(|d| d.id == self.cfg.output) {
            return tr(Msg::ChooseOutput).into();
        }
        if let Some(pair) = device::cable_output_for(&out) {
            t::cable_hint(pair)
        } else if cable(&out) {
            tr(Msg::VoiceMeeterHint).into()
        } else {
            tr(Msg::VirtualHint).into()
        }
    }
    pub fn disabled(&self, i: usize) -> bool {
        (i == 1 && self.cfg.mic == "off") || (i == 2 && self.cfg.monitor == "off")
    }
    pub fn changed(&mut self) {
        if !self.settings_read_only {
            self.dirty = Some(Instant::now());
        }
        if let Some(job) = &self.job {
            self.gains(&job.ctl);
        }
    }
    fn gains(&self, c: &Controls) {
        c.set(
            std::array::from_fn(|i| {
                if self.cfg.mute[i] {
                    0.
                } else {
                    self.cfg.volume[i] as f32 / 100.
                }
            }),
            self.cfg.limit,
            self.cfg.duck_to,
            self.cfg.duck_threshold_db,
        );
    }
    fn route(&self) -> Result<Option<Route>, Notice> {
        if !self.loaded {
            return Err(Msg::WaitForDevices.into());
        }
        if feedback(&self.name(1), &self.name(2)) || feedback(&self.name(3), &self.name(2)) {
            return Err(Msg::Feedback.into());
        }
        if !self.cfg.output.is_empty() && self.cfg.monitor == self.cfg.output {
            return Err(Msg::DuplicateRoute.into());
        }
        for i in 1..4 {
            let (list, id) = self.devices(i);
            if !(i > 1 && id == "off" || list.iter().any(|d| d.id == id)) {
                return Err(Notice::Endpoint(
                    [Msg::Output, Msg::Mic, Msg::MonitorShort][i - 1],
                ));
            }
        }
        if self.pid == 0 {
            return if self.cfg.source.is_empty() {
                Err(Msg::ChooseSource.into())
            } else {
                Ok(None)
            };
        }
        let opt = |id: &String| (id != "off").then(|| id.clone());
        Ok(Some(Route {
            rate: self.cfg.mix_rate,
            pid: self.pid,
            source_path: Some(self.cfg.source.clone()),
            output: self.cfg.output.clone(),
            mic: opt(&self.cfg.mic),
            monitor: opt(&self.cfg.monitor),
        }))
    }
    pub fn mic_issue(&self) -> Option<Msg> {
        if !self.loaded {
            Some(Msg::Loading)
        } else if self.disabled(1) {
            Some(Msg::Disabled)
        } else if !self.catalog.inputs.iter().any(|d| d.id == self.cfg.mic) {
            Some(Msg::Disconnected)
        } else if self.cfg.mute[1] {
            Some(Msg::Muted)
        } else if self.cfg.volume[1] == 0 {
            Some(Msg::ZeroVolume)
        } else {
            None
        }
    }
    pub fn flush_settings(&mut self) -> Result<(), String> {
        if !self.settings_read_only {
            self.cfg.save()?;
            self.dirty = None;
        }
        Ok(())
    }
    pub fn audio_idle(&self) -> bool {
        self.job.is_none() && !self.wanted && !self.testing
    }
    pub fn formats(&self) -> Option<Formats> {
        if !self.meter_live() {
            return None;
        }
        self.job.as_ref()?.ctl.formats.get().copied()
    }
    pub fn music_ducked(&self) -> bool {
        // Mic tests use the same detector, but produce no mixed output.
        self.status == Msg::Streaming && self.ducking && !self.cfg.mute[0]
    }
    pub fn meter_live(&self) -> bool {
        self.job
            .as_ref()
            .is_some_and(|j| j.ctl.ready.load(Acquire) && !j.ctl.stop.load(Acquire))
    }
    pub fn toggle_test(&mut self) {
        if self.testing {
            self.stop_test();
        } else if !self.wanted && self.mic_issue().is_none() {
            self.error = None;
            self.testing = true;
            self.sync();
        }
    }
    pub fn stop_test(&mut self) {
        if self.testing {
            self.testing = false;
            self.sync();
        }
    }
    pub fn toggle(&mut self) {
        self.testing = false;
        self.error = None;
        self.wanted = !self.wanted;
        if self.wanted {
            self.changed();
        }
        self.sync();
    }
    fn sync(&mut self) {
        let activity = if self.testing {
            if self.mic_issue().is_some() {
                self.testing = false;
                None
            } else {
                Some(Activity::TestMic(self.cfg.mic.clone(), self.cfg.mix_rate))
            }
        } else if self.wanted {
            match self.route() {
                Ok(r) => r.map(Activity::Stream),
                Err(e) => {
                    self.wanted = false;
                    self.error = Some(e);
                    None
                }
            }
        } else {
            None
        };
        if let Some(j) = &self.job {
            if Some(&j.activity) != activity.as_ref() || j.ctl.stop.load(Acquire) {
                j.cancel();
                self.status = if activity.is_some() {
                    Msg::Switching
                } else {
                    Msg::Stopping
                };
            } else if j.ctl.ready.load(Acquire) {
                self.status = j.activity.status();
            }
            return;
        }
        self.levels = [[0.; 2]; 3];
        self.clip = None;
        self.ducking = false;
        self.mic_power = 0.;
        self.counts = [0; 3];
        let Some(activity) = activity else {
            self.status = if self.wanted {
                Msg::Waiting
            } else {
                Msg::Stopped
            };
            return;
        };
        let ctl = Arc::new(Controls::default());
        self.gains(&ctl);
        let (c, task) = (ctl.clone(), activity.clone());
        self.status = Msg::Starting;
        let thread = thread::spawn(move || match task {
            Activity::Stream(r) => mixer::run(&r, &c),
            Activity::TestMic(id, rate) => mixer::test_mic(&id, rate, &c),
        });
        self.job = Some(Job {
            activity,
            ctl,
            thread,
        });
    }
    fn apply_catalog(&mut self, cat: Catalog) {
        self.scan_error = None;
        self.loaded = true;
        cat.defaults(&mut self.cfg);
        let index = find_source(&cat.apps, self.pid, &self.cfg.source, self.explicit_pid);
        let pid = index.map(|i| cat.apps[i].pid).unwrap_or(0);
        // A paused, explicitly selected instance still belongs to the user.
        // Only fall back to path matching once that PID leaves the list.
        self.explicit_pid &= pid != 0 && self.pid == pid;
        self.pid = pid;
        if self.cfg.source.is_empty() {
            if let Some(i) = index {
                self.cfg.source = cat.apps[i].path.clone();
            }
        }
        self.catalog = cat;
        // Clear only availability notices resolved by this scan.
        let recovered = match self.error {
            Some(Notice::Message(Msg::WaitForDevices)) => true,
            Some(Notice::Message(Msg::PlayFirst)) => !self.catalog.apps.is_empty(),
            Some(Notice::Message(Msg::ChooseSource)) => self.pid != 0,
            Some(Notice::Message(Msg::NoDevices)) => !self.catalog.outputs.is_empty(),
            Some(Notice::Endpoint(Msg::Output)) => {
                self.catalog.outputs.iter().any(|d| d.id == self.cfg.output)
            }
            Some(Notice::Endpoint(Msg::MonitorShort)) => self
                .catalog
                .outputs
                .iter()
                .any(|d| d.id == self.cfg.monitor),
            Some(Notice::Endpoint(Msg::Mic)) => {
                self.catalog.inputs.iter().any(|d| d.id == self.cfg.mic)
            }
            _ => false,
        };
        if recovered {
            self.error = None;
        }
        self.sync();
    }
    pub fn tick(&mut self, advanced_visible: bool) -> bool {
        let mut redraw = false;
        while let Ok(c) = self.updates.try_recv() {
            match c {
                Err(e) => {
                    // An enumeration error is not evidence of device removal.
                    // Keep the last catalog and let WASAPI report actual stream loss.
                    self.scan_error = Some(e);
                }
                Ok(cat) => self.apply_catalog(cat),
            }
            redraw = true;
        }
        if advanced_visible {
            let watch = self.ts_watch.get_or_insert_with(ts::StatusWatch::start);
            while let Ok(status) = watch.updates.try_recv() {
                self.ts = status;
                redraw = true;
            }
        } else {
            self.ts_watch = None;
        }
        if self.job.as_ref().is_some_and(|j| j.thread.is_finished()) {
            let j = self.job.take().unwrap();
            let result = j
                .thread
                .join()
                .unwrap_or(Err(mixer::AudioError::Message(Msg::AudioThreadFailed)));
            if !j.ctl.stop.load(Acquire)
                && self.wanted
                && !self.cfg.source.is_empty()
                && matches!(&j.activity,Activity::Stream(r) if result.is_ok() ||
                    !ms_core::process::exe_path(r.pid).is_some_and(|p| p.eq_ignore_ascii_case(&self.cfg.source)))
            {
                self.pid = 0;
                self.explicit_pid = false;
                self.request_scan();
            } else if !j.ctl.stop.load(Acquire) {
                self.testing = false;
                self.wanted = false;
                self.error = Some(
                    result
                        .err()
                        .map(Notice::Audio)
                        .unwrap_or(Notice::Message(Msg::AudioStopped)),
                );
            }
            self.sync();
            redraw = true;
        }
        if let Some(j) = &self.job {
            if j.ctl.ready.load(Acquire)
                && !j.ctl.stop.load(Acquire)
                && self.status != j.activity.status()
            {
                self.status = j.activity.status();
            }
            self.mic_power = j.ctl.take_mic_power();
            self.ducking = j.ctl.ducking.load(Relaxed);
            let peaks = j.ctl.take_peaks();
            for (l, p) in self.levels.iter_mut().flatten().zip(peaks.iter().flatten()) {
                *l = (*l * 0.80).max(*p);
                if *l < 0.0001 {
                    *l = 0.;
                }
            }
            if j.ctl.limited.swap(false, Relaxed) {
                self.clip = Some(Instant::now());
            }
            self.counts = [
                j.ctl.underruns[0].load(Relaxed),
                j.ctl.underruns[1].load(Relaxed),
                j.ctl.drops.load(Relaxed),
            ];
            redraw = true;
        }
        if self
            .dirty
            .is_some_and(|t| t.elapsed() > Duration::from_millis(400))
        {
            if let Err(e) = self.cfg.save() {
                self.error = Some(Notice::SaveSettings(e));
                redraw = true;
            }
            self.dirty = None;
        }
        redraw
    }
    pub fn reset_ts_status(&mut self) {
        // Discard replies from the previous language or a pre-change read.
        self.ts_watch = None;
        self.ts = (None, tr(Msg::Loading).into());
    }
    pub fn change_ts(&mut self, restore: bool) {
        self.reset_ts_status();
        self.error = ts::toggle(restore).err();
    }
}
impl Drop for Model {
    fn drop(&mut self) {
        if let Some(j) = self.job.take() {
            j.cancel();
            let _ = j.thread.join();
        }
        if self.dirty.is_some() {
            let _ = self.cfg.save();
        }
    }
}
#[cfg(test)]
mod tests;
