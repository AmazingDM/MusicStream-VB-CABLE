//! One MTA worker owns all WASAPI clients. The primary render clock drives the graph.
//! No mutex, cross-thread COM handles or periodic allocation in the mixing path.
pub use crate::audio_util::MixRate;
pub use crate::ducking::{
    threshold_power, DEFAULT_THRESHOLD_DB, MAX_THRESHOLD_DB, MIN_THRESHOLD_DB,
};
use crate::ducking::{Ducker, Ramp};
use crate::i18n::{tr, Msg};
use crate::{
    com::Com,
    device,
    device_capture::DeviceCapture,
    mm::Mmcss,
    process_capture::ProcessCapture,
    resample::{Follower, Primary},
    sink::Sink,
};
use std::sync::OnceLock;
use std::{
    collections::VecDeque,
    sync::atomic::{AtomicBool, AtomicU32, AtomicU8, Ordering::*},
};
use windows::core::Result;
#[cfg(test)]
const BLOCK: usize = 480;
// A fixed 20 ms target starves devices with a 20 ms (or longer) period.
fn target(period: usize, capacity: usize, rate: u32) -> usize {
    (2 * period.max(rate as usize / 100)).min(capacity)
}
#[cfg(test)]
const LIMIT: usize = BLOCK * 8;

#[derive(Clone, Debug, PartialEq)]
pub struct Route {
    pub rate: MixRate,
    pub pid: u32,
    pub source_path: Option<String>,
    pub output: String,
    pub mic: Option<String>,
    pub monitor: Option<String>,
}
#[derive(Clone, Copy, Debug)]
pub struct MicFormat {
    pub rate: u32,
    pub channels: u16,
    pub bits: u16,
    pub float: bool,
}
impl From<&DeviceCapture> for MicFormat {
    fn from(m: &DeviceCapture) -> Self {
        let c = &m.conv;
        Self {
            rate: c.in_rate,
            channels: c.in_channels,
            bits: c.valid_bits,
            float: c.in_float,
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Formats {
    pub mix: MixRate,
    pub music: Option<u32>,
    pub mic: Option<MicFormat>,
    pub output: Option<u32>,
    pub monitor: Option<u32>,
}
impl Formats {
    pub fn rows(self) -> Vec<(&'static str, String)> {
        let mix = self.mix as u32;
        let path = |from: u32, to: u32| {
            let khz = |hz: u32| format!("{} kHz", hz as f64 / 1000.);
            if from == to {
                khz(from)
            } else {
                format!("{} → {}", khz(from), khz(to))
            }
        };
        let mut rows = vec![(
            tr(Msg::MixRate),
            format!("{} · Float32 · 2 ch", self.mix.label()),
        )];
        if let Some(rate) = self.music {
            rows.push((tr(Msg::AppCapture), path(rate, mix)));
        }
        if let Some(m) = self.mic {
            rows.push((
                tr(Msg::Mic),
                format!(
                    "{} · {}{} · {} ch",
                    path(m.rate, mix),
                    if m.float { "Float" } else { "PCM" },
                    m.bits,
                    m.channels
                ),
            ));
        }
        if let Some(rate) = self.output {
            rows.push((tr(Msg::SharedOutput), path(mix, rate)));
        }
        if let Some(rate) = self.monitor {
            rows.push((tr(Msg::SharedMonitor), path(mix, rate)));
        }
        rows
    }
}
#[derive(Default)]
pub struct Controls {
    pub formats: OnceLock<Formats>,
    pub stop: AtomicBool,
    pub ready: AtomicBool,
    gain: [AtomicU32; 3],
    pub limiter: AtomicBool,
    duck_reduction: AtomicU8,
    threshold_power: AtomicU32,
    mic_power: AtomicU32,
    pub ducking: AtomicBool,
    peaks: [[AtomicU32; 2]; 3],
    pub underruns: [AtomicU32; 2],
    pub drops: AtomicU32,
    pub limited: AtomicBool,
}
impl Controls {
    pub fn set(&self, gains: [f32; 3], limit: bool, duck_to: u8, threshold_db: i32) {
        for (a, g) in self.gain.iter().zip(gains) {
            a.store(g.clamp(0., 2.).to_bits(), Relaxed);
        }
        self.limiter.store(limit, Relaxed);
        self.threshold_power
            .store(threshold_power(threshold_db).to_bits(), Relaxed);
        self.duck_reduction
            .store(100u8.saturating_sub(duck_to), Relaxed);
    }
    pub fn take_mic_power(&self) -> f32 {
        f32::from_bits(self.mic_power.swap(0, Relaxed))
    }
    pub fn take_peaks(&self) -> [[f32; 2]; 3] {
        std::array::from_fn(|i| {
            std::array::from_fn(|j| f32::from_bits(self.peaks[i][j].swap(0, Relaxed)))
        })
    }
}
struct Queue {
    data: VecDeque<f32>,
    reserve: usize,
    last: [f32; 2],
    fade_from: [f32; 2],
    fade: usize,
    fade_len: usize,
    primed: bool,
}
impl Queue {
    fn new(rate: u32) -> Self {
        let reserve = rate as usize / 100;
        Self {
            data: VecDeque::with_capacity(reserve * 16),
            reserve,
            last: [0.; 2],
            fade_from: [0.; 2],
            fade: 0,
            fade_len: (rate as usize / 1000).max(1),
            primed: false,
        }
    }
    fn frames(&self) -> usize {
        self.data.len() / 2
    }
    fn feed(&mut self, input: &[f32], ctl: &Controls) {
        if input.is_empty() {
            return;
        }
        if !self.primed {
            self.data.resize(self.reserve * 2, 0.);
            self.primed = true;
        }
        self.push(input, ctl);
    }
    fn push(&mut self, input: &[f32], ctl: &Controls) {
        let cap = self.reserve * 16;
        let n = (self.data.len() + input.len()).saturating_sub(cap);
        if n > 0 {
            ctl.drops.fetch_add(1, Relaxed);
            self.data.drain(..n.min(self.data.len()));
            self.fade_from = self.last;
            self.fade = self.fade_len;
        }
        self.data.extend(&input[input.len().saturating_sub(cap)..]);
    }
    fn frame(&mut self) -> [f32; 2] {
        let mut pair = if let Some(l) = self.data.pop_front() {
            [l, self.data.pop_front().unwrap()]
        } else {
            if self.primed {
                self.primed = false;
                self.fade_from = self.last;
                self.fade = self.fade_len;
            }
            [0.; 2]
        };
        // Bridge a discarded region or a dry input over one millisecond.
        if self.fade > 0 {
            self.fade -= 1;
            let old_weight = self.fade as f32 / self.fade_len as f32;
            for (v, start) in pair.iter_mut().zip(self.fade_from) {
                *v += (start - *v) * old_weight;
            }
        }
        self.last = pair;
        pair
    }
}

fn release_coefficient(rate: u32) -> f32 {
    -(-1. / (0.05 * rate as f32)).exp_m1()
}
struct Mix {
    ducker: Ducker,
    gain: [Ramp; 3],
    attenuation: [f32; 2],
    ramp_frames: usize,
    release: f32,
}
impl Mix {
    fn new(rate: u32) -> Self {
        Self {
            ducker: Ducker::new(rate),
            gain: Default::default(),
            attenuation: [1.; 2],
            ramp_frames: rate as usize / 200,
            release: release_coefficient(rate),
        }
    }
    fn render(
        &mut self,
        music: &mut Queue,
        mic: &mut Queue,
        main: &mut [f32],
        monitor: &mut [f32],
        ctl: &Controls,
        listening: bool,
    ) {
        let mut peaks = [[0f32; 2]; 3];
        let target: [f32; 3] = std::array::from_fn(|i| f32::from_bits(ctl.gain[i].load(Relaxed)));
        let limit = ctl.limiter.load(Relaxed);
        let threshold = f32::from_bits(ctl.threshold_power.load(Relaxed));
        let depth = if target[1] > 0. {
            f32::from(ctl.duck_reduction.load(Relaxed)) / 100.
        } else {
            0.
        };
        let mut limited = false;
        // A short linear gain ramp avoids clicks. Link both channels to preserve stereo position.
        for (ramp, value) in self.gain.iter_mut().zip(target) {
            ramp.set(value, self.ramp_frames);
        }
        for (out, mon) in main
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .zip(monitor.as_chunks_mut::<2>().0)
        {
            let [music_level, mic_level, monitor_level] = self.gain.each_mut().map(Ramp::advance);
            let voice = mic.frame().map(|x| x * mic_level);
            let song = music.frame();
            let music_gain = music_level * self.ducker.advance(voice, depth, threshold);
            for ch in 0..2 {
                let a = song[ch] * music_gain;
                let b = voice[ch];
                peaks[0][ch] = peaks[0][ch].max(a.abs());
                peaks[1][ch] = peaks[1][ch].max(b.abs());
                out[ch] = a + b;
            }
            limited |= protect(out, &mut self.attenuation[0], limit, self.release);
            for ch in 0..2 {
                mon[ch] = if listening {
                    out[ch] * monitor_level
                } else {
                    0.
                };
            }
            limited |= protect(mon, &mut self.attenuation[1], limit, self.release);
            for ch in 0..2 {
                peaks[2][ch] = peaks[2][ch].max(mon[ch].abs());
            }
        }
        for (p, channels) in ctl.peaks.iter().zip(peaks) {
            for (a, v) in p.iter().zip(channels) {
                a.fetch_max(v.to_bits(), Relaxed);
            }
        }
        ctl.mic_power
            .fetch_max(self.ducker.take_meter_power().to_bits(), Relaxed);
        ctl.ducking
            .store(self.ducker.active() && target[0] > 0., Relaxed);
        if limited {
            ctl.limited.store(true, Relaxed);
        }
    }
}
fn protect(frame: &mut [f32], attenuation: &mut f32, limit: bool, release: f32) -> bool {
    let peak = frame[0].abs().max(frame[1].abs());
    let scale = if limit {
        let next = *attenuation + (1. - *attenuation) * release;
        // f32 eventually rounds the increment to zero just below unity.
        let recovered = if next == *attenuation { 1. } else { next };
        (1. / peak.max(1.)).min(recovered)
    } else {
        1.
    };
    *attenuation = scale;
    for v in frame {
        *v = (*v * scale).clamp(-1., 1.);
    }
    peak > 1.
}
// Resolve labels when reporting a failure, not on every audio callback.
// A user can change languages while an error is still on screen.
#[derive(Debug)]
pub enum AudioError {
    Resample(String),
    Message(Msg),
    Device(device::DeviceError),
    Windows(Msg, windows::core::Error),
}
impl std::fmt::Display for AudioError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Resample(e) => write!(f, "{} · {e}", tr(Msg::ResampleError)),
            Self::Message(id) => f.write_str(tr(*id)),
            Self::Device(err) => std::fmt::Display::fmt(err, f),
            Self::Windows(id, err) => {
                write!(f, "{} · {}", tr(*id), crate::i18n::windows_error(err))
            }
        }
    }
}

fn context<T>(res: Result<T>, label: Msg) -> std::result::Result<T, AudioError> {
    res.map_err(|e| AudioError::Windows(label, e))
}
/// Input-only calibration. No process capture, rendering client or recording.
pub fn test_mic(id: &str, rate: MixRate, ctl: &Controls) -> std::result::Result<(), AudioError> {
    let _com = context(Com::init_mta(), Msg::AudioInit)?;
    let dev = device::find(false, id).map_err(AudioError::Device)?;
    if ctl.stop.load(Acquire) {
        return Ok(());
    }
    let mut mic = context(DeviceCapture::from_device(&dev), Msg::MicUnavailable)?;
    let mut detector = Ducker::new(rate as u32);
    let mut cv = Follower::new(mic.conv.in_rate, rate as u32)?;
    let mut raw = Vec::with_capacity(mic.conv.in_rate as usize / 10);
    let mut samples = Vec::with_capacity(rate as usize / 10);
    let _ = ctl.formats.set(Formats {
        mix: rate,
        mic: Some((&mic).into()),
        music: None,
        output: None,
        monitor: None,
    });
    context(mic.start(), Msg::MicUnavailable)?;
    let mut last_packet = std::time::Instant::now();
    ctl.ready.store(true, Release);
    while !ctl.stop.load(Acquire) {
        raw.clear();
        context(mic.drain(&mut raw), Msg::MicTestInterrupted)?;
        cv.capture(
            &raw,
            last_packet.elapsed() >= std::time::Duration::from_millis(50),
            &mut samples,
        )?;
        if raw.is_empty() {
            detector.expire_if_idle(last_packet.elapsed());
        } else {
            last_packet = std::time::Instant::now();
        }
        test_mic_block(&mut detector, &samples, ctl);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Ok(())
}

fn test_mic_block(detector: &mut Ducker, samples: &[f32], ctl: &Controls) {
    let gain = f32::from_bits(ctl.gain[1].load(Relaxed));
    let depth = f32::from(ctl.duck_reduction.load(Relaxed)) / 100.;
    let threshold = f32::from_bits(ctl.threshold_power.load(Relaxed));
    for &[l, r] in samples.as_chunks::<2>().0 {
        detector.advance([l * gain, r * gain], depth, threshold);
    }
    ctl.mic_power
        .fetch_max(detector.take_meter_power().to_bits(), Relaxed);
    ctl.ducking.store(detector.active(), Relaxed);
}

// Overshoots introduced after mixing need stereo-linked gain at the
// endpoint clock. Do not feed one endpoint's gain back into the other.
struct OutputProtection {
    gain: f32,
    release: f32,
}
impl OutputProtection {
    fn new(rate: u32) -> Self {
        Self {
            gain: 1.,
            release: release_coefficient(rate),
        }
    }
    fn apply(&mut self, samples: &mut [f32], ctl: &Controls) {
        let limit = ctl.limiter.load(Relaxed);
        let mut limited = false;
        for pair in samples.as_chunks_mut::<2>().0 {
            if self.gain < 1. || pair[0].abs() > 1. || pair[1].abs() > 1. {
                limited |= protect(pair, &mut self.gain, limit, self.release);
            }
        }
        if limited {
            ctl.limited.store(true, Relaxed);
        }
    }
}

pub fn run(route: &Route, ctl: &Controls) -> std::result::Result<(), AudioError> {
    let _com = context(Com::init_mta(), Msg::AudioInit)?;
    let source = context(
        crate::process::SourceProcess::open(route.pid),
        Msg::SourceUnavailable,
    )?;
    if let Some(expected) = &route.source_path {
        if !context(source.path(), Msg::SourcePathError)?.eq_ignore_ascii_case(expected) {
            return Err(AudioError::Message(Msg::SourceChanged));
        }
    }
    let resolve = |render, q: &str| device::find(render, q).map_err(AudioError::Device);
    let output = resolve(true, &route.output)?;
    let monitor = route
        .monitor
        .as_deref()
        .map(|q| resolve(true, q))
        .transpose()?;
    let mic = route
        .mic
        .as_deref()
        .map(|q| resolve(false, q))
        .transpose()?;
    device::validate_devices(&output, monitor.as_ref(), mic.as_ref())
        .map_err(AudioError::Message)?;
    if ctl.stop.load(Acquire) {
        return Ok(());
    }
    let sink = context(Sink::from_device(&output), Msg::NoOutput)?;
    let monitor = context(
        monitor.as_ref().map(Sink::from_device).transpose(),
        Msg::NoMonitor,
    )?;
    // Activation can take seconds. Never queue live microphone data during that wait.
    let capture = context(
        ProcessCapture::open_until(route.pid, route.rate as u32, &ctl.stop),
        Msg::CaptureFailed,
    )?;
    if ctl.stop.load(Acquire) || context(source.exited(), Msg::CheckSource)? {
        return Ok(());
    }
    let mut mic = context(
        mic.as_ref().map(DeviceCapture::from_device).transpose(),
        Msg::MicUnavailable,
    )?;
    let rate = route.rate as u32;
    let main_target = target(sink.period, sink.capacity() as usize, sink.rate);
    let mut primary = Primary::new(rate, sink.rate, main_target)?;
    let max_frames = primary.max_input(main_target);
    let mon_rate = monitor.as_ref().map_or(rate, |s| s.rate);
    let mon_target = monitor.as_ref().map_or(0, |s| {
        let tick = (sink.period * s.rate as usize).div_ceil(sink.rate as usize);
        target(s.period.max(tick), s.capacity() as usize, s.rate)
    });
    let mut music_cv = Follower::new(capture.rate, rate)?;
    let mut mic_cv = mic
        .as_ref()
        .map(|m| Follower::new(m.conv.in_rate, rate))
        .transpose()?;
    let mut mon_cv = monitor
        .as_ref()
        .map(|s| Follower::new(rate, s.rate))
        .transpose()?;
    let mut mix = Mix::new(rate);
    let mut main_guard = OutputProtection::new(sink.rate);
    let mut mon_guard = OutputProtection::new(mon_rate);
    let (mut music, mut voice, mut listen) =
        (Queue::new(rate), Queue::new(rate), Queue::new(mon_rate));
    let mut raw = Vec::with_capacity(
        capture.rate.max(mic.as_ref().map_or(0, |m| m.conv.in_rate)) as usize / 2,
    );
    let mut converted = Vec::with_capacity(rate.max(mon_rate) as usize / 2);
    let mut out = vec![0.; max_frames * 2];
    let mut mon = vec![0.; max_frames * 2];
    let mut device_buf = vec![0.; main_target.max(mon_target) * 2];
    let _ = ctl.formats.set(Formats {
        mix: route.rate,
        music: Some(capture.rate),
        mic: mic.as_ref().map(MicFormat::from),
        output: Some(sink.rate),
        monitor: monitor.as_ref().map(|s| s.rate),
    });
    let _mm = Mmcss::join("Pro Audio");
    if ctl.stop.load(Acquire) {
        return Ok(());
    }
    context(
        sink.write_exact(&device_buf[..main_target * 2]),
        Msg::PrimeOutput,
    )?;
    if let Some(s) = &monitor {
        context(
            s.write_exact(&device_buf[..mon_target * 2]),
            Msg::PrimeMonitor,
        )?;
    }
    // Construct filter banks before starting capture. Otherwise startup time
    // becomes a permanent offset between the microphone and the music.
    context(capture.start(), Msg::CaptureFailed)?;
    if let Some(m) = &mic {
        context(m.start(), Msg::MicUnavailable)?;
    }
    if let Some(s) = &monitor {
        context(s.start(), Msg::OpenMonitor)?;
    }
    context(sink.start(), Msg::OpenOutput)?;
    ctl.ready.store(true, Release);
    while !ctl.stop.load(Acquire) {
        context(sink.wait(), Msg::WaitOutput)?;
        if ctl.stop.load(Acquire) || context(source.exited(), Msg::CheckSource)? {
            break;
        }
        let queued = context(sink.queued(), Msg::OutputLost)?;
        if queued == 0 {
            ctl.underruns[0].fetch_add(1, Relaxed);
        }
        let missing = main_target.saturating_sub(queued);
        let frames = if missing > 0 {
            primary.needed(missing)?
        } else {
            0
        };
        raw.clear();
        context(capture.drain(&mut raw), Msg::CaptureInterrupted)?;
        music_cv.capture(&raw, music.frames() < frames, &mut converted)?;
        music.feed(&converted, ctl);
        if let (Some(m), Some(cv)) = (&mut mic, &mut mic_cv) {
            raw.clear();
            context(m.drain(&mut raw), Msg::MicLost)?;
            cv.capture(&raw, voice.frames() < frames, &mut converted)?;
            voice.feed(&converted, ctl);
        }
        let count = frames * 2;
        if missing > 0 {
            mix.render(
                &mut music,
                &mut voice,
                &mut out[..count],
                &mut mon[..count],
                ctl,
                monitor.is_some(),
            );
            let data = primary.render(&mut out[..count], &mut device_buf)?;
            main_guard.apply(data, ctl);
            context(sink.write_exact(data), Msg::WriteOutput)?;
            if music.primed {
                music_cv.track(frames, music.frames())?;
            }
            if let Some(cv) = &mut mic_cv {
                if voice.primed {
                    cv.track(frames, voice.frames())?;
                }
            }
        }
        if let (Some(s), Some(cv)) = (&monitor, &mut mon_cv) {
            cv.process(&mon[..count], &mut converted)?;
            listen.feed(&converted, ctl);
            let used = context(s.queued(), Msg::MonitorLost)?;
            if used == 0 {
                ctl.underruns[1].fetch_add(1, Relaxed);
            }
            let n = mon_target.saturating_sub(used).min(listen.frames());
            let data = &mut device_buf[..n * 2];
            for pair in data.as_chunks_mut::<2>().0 {
                *pair = listen.frame();
            }
            mon_guard.apply(data, ctl);
            context(s.write_exact(data), Msg::WriteMonitor)?;
            cv.track(n, listen.frames())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn short_buffers_reach_full_gain_and_silence_in_five_ms() {
        let ctl = Controls::default();
        let mut mix = Mix::new(48000);
        let (mut a, mut b) = (Queue::new(48000), Queue::new(48000));
        let mut out = [0.; 96];
        let mut monitor = out;
        for gain in [1., 0.] {
            ctl.set([0., gain, 1.], true, 25, DEFAULT_THRESHOLD_DB);
            for _ in 0..5 {
                b.push(&[0.5; 96], &ctl);
                mix.render(&mut a, &mut b, &mut out, &mut monitor, &ctl, true);
            }
            assert_eq!(out[95], gain * 0.5);
            assert_eq!(monitor[95], gain * 0.5);
        }
    }
    #[test]
    fn ramp_mute_limit_and_peak_reset() {
        let c = Controls::default();
        c.set([1., 1., 0.5], true, 100, DEFAULT_THRESHOLD_DB);
        let (mut a, mut b) = (Queue::new(48000), Queue::new(48000));
        let mut mix = Mix::new(48000);
        let mut x = [0.; 960];
        let mut y = x;
        a.push(&[0.9; 960], &c);
        b.push(&[0.8; 960], &c);
        mix.render(&mut a, &mut b, &mut x, &mut y, &c, true);
        assert!(x.iter().all(|v| v.abs() <= 1.));
        assert!(c.limited.load(Relaxed));
        assert!((y[959] - 0.5).abs() < 0.001);
        assert!(c.take_peaks()[0][0] > 0.8);
        assert_eq!(c.take_peaks(), [[0.; 2]; 3]);
        c.set([0., 0., 1.], true, 100, DEFAULT_THRESHOLD_DB);
        a.push(&[0.9; 960], &c);
        mix.render(&mut a, &mut b, &mut x, &mut y, &c, true);
        assert_eq!(x[959], 0.);
        assert_eq!(y[959], 0.);
    }
    #[test]
    fn duck_only_music_and_follow_live_gain() {
        let c = Controls::default();
        let mut mix = Mix::new(48000);
        // Isolate music on L and mic on R; deliberately use non-window-sized packets.
        let (mut a, mut b) = (Queue::new(48000), Queue::new(48000));
        let mut run = |gain, voice, percent, blocks| {
            c.set([gain, voice, 0.5], true, percent, DEFAULT_THRESHOLD_DB);
            let mut x = [0.; 512];
            let mut y = x;
            for _ in 0..blocks {
                a.push(&[0.4, 0.].repeat(256), &c);
                b.push(&[0., 0.2].repeat(256), &c);
                mix.render(&mut a, &mut b, &mut x, &mut y, &c, true);
            }
            [x[510], x[511], y[510], y[511]]
        };
        assert_eq!(run(1., 1., 25, 16), [0.1, 0.2, 0.05, 0.1]);
        assert!(c.ducking.load(Relaxed));
        assert_eq!(run(0.5, 1., 25, 4), [0.05, 0.2, 0.025, 0.1]);
        assert_eq!(run(0.5, 0., 25, 10), [0.2, 0., 0.1, 0.]);
        assert!(!c.ducking.load(Relaxed));
        assert_eq!(run(1., 1., 100, 16), [0.4, 0.2, 0.2, 0.1]);
    }
    #[test]
    fn live_threshold_changes_only_music_and_preserves_release() {
        let c = Controls::default();
        let mut mix = Mix::new(48000);
        let (mut music, mut mic) = (Queue::new(48000), Queue::new(48000));
        let input = [0.4, 0.].repeat(BLOCK);
        let voice = [0., 0.01].repeat(BLOCK); // -40 dBFS on R
        let mut run = |db, blocks| {
            c.set([1., 1., 1.], true, 25, db);
            let mut out = [0.; BLOCK * 2];
            let mut mon = out;
            for _ in 0..blocks {
                music.push(&input, &c);
                mic.push(&voice, &c);
                mix.render(&mut music, &mut mic, &mut out, &mut mon, &c, true);
            }
            assert_eq!(out, mon);
            assert_eq!(out[BLOCK * 2 - 1], 0.01);
            out[BLOCK * 2 - 2]
        };
        assert_eq!(run(DEFAULT_THRESHOLD_DB, 10), 0.4);
        assert!((10. * c.take_mic_power().log10() + 40.).abs() < 0.01);
        assert_eq!(run(-41, 10), 0.1);
        assert_eq!(run(-39, 20), 0.1);
        assert_eq!(run(-39, 65), 0.4);
        assert_eq!(run(MIN_THRESHOLD_DB, 10), 0.1);
        assert_eq!(run(MAX_THRESHOLD_DB, 85), 0.4);
    }
    #[test]
    fn preview_uses_the_same_window_gain_and_threshold_as_streaming() {
        let ctl = Controls::default();
        ctl.set([1., 0.5, 1.], true, 25, -36);
        let mut detector = Ducker::new(48000);
        let mut mix = Mix::new(48000);
        let (mut music, mut voice) = (Queue::new(48000), Queue::new(48000));
        let mut main = [0.; BLOCK * 2];
        let mut monitor = main;
        // Prime the gain ramp before comparing meters.
        mix.render(&mut music, &mut voice, &mut main, &mut monitor, &ctl, false);
        let _ = ctl.take_mic_power();
        let data = [0.001, 0.04].repeat(BLOCK);
        for _ in 0..8 {
            test_mic_block(&mut detector, &data[..312], &ctl);
            test_mic_block(&mut detector, &data[312..], &ctl);
            let measured = ctl.take_mic_power();
            voice.push(&data, &ctl);
            mix.render(&mut music, &mut voice, &mut main, &mut monitor, &ctl, false);
            assert_eq!(measured, ctl.take_mic_power());
            assert!((10. * measured.log10() + 33.98).abs() < 0.01);
            assert_eq!(detector.active(), mix.ducker.active());
        }
        assert!(detector.active());
        ctl.set([1., 0.5, 1.], true, 25, -30);
        for _ in 0..85 {
            test_mic_block(&mut detector, &data, &ctl);
        }
        assert!(!detector.active());
        assert!(ctl.take_mic_power() > 0.);
        assert_eq!(ctl.take_mic_power(), 0.);
    }
    #[test]
    fn post_resample_overshoot_preserves_stereo_and_recovers() {
        let ctl = Controls::default();
        ctl.limiter.store(true, Relaxed);
        for rate in [44100, 48000, 96000] {
            let mut output = OutputProtection::new(rate);
            let mut peak = [-1.25, 0.5];
            output.apply(&mut peak, &ctl);
            assert_eq!(peak, [-1., 0.4]);
            assert!(ctl.limited.swap(false, Relaxed));
            let mut quiet = vec![0.25; 2 * rate as usize];
            output.apply(&mut quiet, &ctl);
            assert!(quiet[0] < 0.21);
            assert_eq!(quiet.last(), Some(&0.25));
        }
        ctl.limiter.store(false, Relaxed);
        let mut peak = [-1.25, 0.5];
        OutputProtection::new(48000).apply(&mut peak, &ctl);
        assert_eq!(peak, [-1., 0.5]);
    }
    #[test]
    fn overflow_fade_tracks_the_new_waveform() {
        let mut q = Queue::new(48000);
        let ctl = Controls::default();
        let data = [1., -1., -1., 1.].repeat(LIMIT / 2 + 1);
        q.push(&data, &ctl);
        for i in 1..=48 {
            let [l, r] = q.frame();
            assert!((l.abs() - i as f32 / 48.).abs() < 0.00001);
            assert_eq!(l, -r);
        }
    }
    #[test]
    fn high_rate_keeps_timing_and_stereo_link() {
        for rate in [48000, 96000] {
            let mut mix = Mix::new(rate);
            assert_eq!(mix.ramp_frames, rate as usize / 200);
            let mut q = Queue::new(rate);
            let ctl = Controls::default();
            let block = rate as usize / 100;
            q.feed(&vec![0.25; block * 2], &ctl);
            for _ in 0..block {
                assert_eq!(q.frame(), [0.; 2]);
            }
            for _ in 0..block {
                assert_eq!(q.frame(), [0.25; 2]);
            }
            for _ in 0..rate / 1000 {
                q.frame();
            }
            assert_eq!(q.last, [0.; 2]);
            assert!(!q.primed);
            let mut frame = [2., 0.5];
            assert!(protect(
                &mut frame,
                &mut mix.attenuation[0],
                true,
                mix.release
            ));
            assert_eq!(frame, [1., 0.25]);
            for _ in 0..rate / 20 {
                protect(&mut [0.; 2], &mut mix.attenuation[0], true, mix.release);
            }
            assert!((mix.attenuation[0] - 0.81606).abs() < 0.0003);
        }
    }
    #[test]
    fn queue_covers_device_period_and_capacity() {
        assert_eq!(target(480, 5760, 96000), 1920);
        assert_eq!(target(240, 2880, 48000), 960);
        assert_eq!(target(960, 2880, 48000), 1920);
        assert_eq!(target(1440, 2400, 48000), 2400);
    }
    #[test]
    fn bound_and_zero_fill() {
        let c = Controls::default();
        let mut q = Queue::new(48000);
        q.push(&[0.2, 0.3], &c);
        q.push(&vec![1.; LIMIT * 2 + 2], &c);
        assert_eq!(q.data.len(), LIMIT * 2);
        assert!(q.frame()[0] < 1.);
        for _ in 1..48 {
            q.frame();
        }
        assert_eq!(q.frame(), [1.; 2]);
        assert_eq!(c.drops.load(Relaxed), 1);
        q.data.clear();
        assert_eq!(q.frame(), [0.; 2]);
    }
}
