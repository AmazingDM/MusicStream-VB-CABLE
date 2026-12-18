//! The main WASAPI endpoint pulls exactly its missing frames. All other
//! clocks push variable packets and independently track their queue depth.
use crate::mixer::AudioError;
use rubato::{
    audioadapter_buffers::direct::InterleavedSlice, Async, FixedAsync, Resampler, Resizable,
    SincInterpolationParameters, Slip,
};

type Result<T> = std::result::Result<T, AudioError>;
fn failure(err: impl std::fmt::Display) -> AudioError {
    AudioError::Resample(err.to_string())
}

const SINC_LEN: usize = 256;
fn sinc(input: u32, output: u32, max: usize, fixed: FixedAsync) -> Result<Async<f32>> {
    Async::new_sinc(
        output as f64 / input as f64,
        1.001,
        &SincInterpolationParameters {
            sinc_len: SINC_LEN,
            ..Default::default()
        },
        max,
        2,
        fixed,
    )
    .map_err(failure)
}
fn convert(engine: &mut dyn Resampler<f32>, input: &[f32], output: &mut [f32]) -> Result<usize> {
    let src = InterleavedSlice::new(input, 2, input.len() / 2).map_err(failure)?;
    let frames = output.len() / 2;
    let mut dst = InterleavedSlice::new_mut(output, 2, frames).map_err(failure)?;
    let (_, written) = engine
        .process_into_buffer(&src, &mut dst, None)
        .map_err(failure)?;
    Ok(written)
}

pub(crate) struct Primary(Option<Async<f32>>);
impl Primary {
    pub fn new(rate: u32, device: u32, max: usize) -> Result<Self> {
        Ok(Self(if rate == device {
            None
        } else {
            Some(sinc(rate, device, max, FixedAsync::Output)?)
        }))
    }
    pub fn max_input(&self, frames: usize) -> usize {
        self.0.as_ref().map_or(frames, Resampler::input_frames_max)
    }
    pub fn needed(&mut self, frames: usize) -> Result<usize> {
        if let Some(e) = &mut self.0 {
            e.set_chunk_size(frames).map_err(failure)?;
            Ok(e.input_frames_next())
        } else {
            Ok(frames)
        }
    }
    pub fn render<'a>(
        &mut self,
        input: &'a mut [f32],
        dst: &'a mut [f32],
    ) -> Result<&'a mut [f32]> {
        if let Some(e) = &mut self.0 {
            let n = convert(e, input, dst)?;
            Ok(&mut dst[..2 * n])
        } else {
            Ok(input)
        }
    }
}

// Average one second of post-consumption queue depth. A 1 ms error is
// corrected over ~10 s, with a dead band and bounded slew for scheduler jitter.
#[derive(Default)]
struct Drift {
    elapsed: usize,
    weighted: f64,
    ppm: f64,
}
impl Drift {
    fn update(&mut self, rate: usize, frames: usize, remaining: usize) -> Option<f64> {
        self.elapsed += frames;
        self.weighted += frames as f64 * remaining as f64;
        if self.elapsed < rate {
            return None;
        }
        let error_ms = 10. - self.weighted / self.elapsed as f64 * 1000. / rate as f64;
        self.elapsed = 0;
        self.weighted = 0.;
        let goal = if error_ms.abs() < 0.5 {
            0.
        } else {
            (error_ms * 100.).clamp(-200., 200.)
        };
        let delta = (goal - self.ppm).clamp(-50., 50.);
        if delta == 0. {
            return None;
        }
        self.ppm += delta;
        Some(1. + self.ppm * 1e-6)
    }
}

pub(crate) struct Follower {
    engine: Box<dyn Resampler<f32>>,
    same: bool,
    output: Vec<f32>,
    rate: usize,
    drift: Drift,
    capture_pending: bool,
}
impl Follower {
    pub fn new(input: u32, output: u32) -> Result<Self> {
        // For matched clocks Slip preserves samples exactly except for a
        // crossfaded one-frame correction when enough error accumulates.
        let max = (input as usize / 50).max(4);
        let same = input == output;
        let engine: Box<dyn Resampler<f32>> = if same {
            Box::new(Slip::new(max, 2, FixedAsync::Input).map_err(failure)?)
        } else {
            Box::new(sinc(input, output, max, FixedAsync::Input)?)
        };
        let buffer = vec![0.; engine.output_frames_max() * 2];
        Ok(Self {
            engine,
            same,
            output: buffer,
            rate: output as usize,
            drift: Drift::default(),
            capture_pending: false,
        })
    }
    pub fn process(&mut self, data: &[f32], dst: &mut Vec<f32>) -> Result<()> {
        dst.clear();
        if self.same && self.drift.ppm == 0. {
            dst.extend_from_slice(data);
            return Ok(());
        }
        for part in data.chunks(self.engine.input_frames_max() * 2) {
            if self.same && part.len() < 8 {
                dst.extend_from_slice(part);
                continue;
            }
            self.engine
                .as_resizable()
                .unwrap()
                .set_chunk_size(part.len() / 2)
                .map_err(failure)?;
            let n = convert(self.engine.as_mut(), part, &mut self.output)?;
            dst.extend_from_slice(&self.output[..n * 2]);
        }
        Ok(())
    }
    // WASAPI may stop delivering packets instead of supplying silence.
    // Finish the FIR only when the queue cannot cover the next request.
    // An empty poll on a still-buffered stream must preserve phase.
    pub fn capture(&mut self, data: &[f32], starved: bool, dst: &mut Vec<f32>) -> Result<()> {
        if !data.is_empty() {
            self.capture_pending = true;
            return self.process(data, dst);
        }
        dst.clear();
        if starved && self.capture_pending {
            if !self.same {
                self.process(&[0.; 2 * SINC_LEN], dst)?;
            }
            self.reset();
        }
        Ok(())
    }
    fn reset(&mut self) {
        self.capture_pending = false;
        self.engine.reset();
        self.drift = Drift::default();
    }
    pub fn track(&mut self, consumed: usize, remaining: usize) -> Result<()> {
        if let Some(ratio) = self.drift.update(self.rate, consumed, remaining) {
            self.engine
                .as_adjustable()
                .unwrap()
                .set_resample_ratio_relative(ratio, true)
                .map_err(failure)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_supplies_exact_wasapi_requests() {
        for (mix, device) in [
            (48000, 96000),
            (96000, 48000),
            (96000, 44100),
            (48000, 48000),
            (48000, 192000),
        ] {
            let mut p = Primary::new(mix, device, 1920).unwrap();
            let mut input = vec![0.25; p.max_input(1920) * 2];
            let mut output = vec![0.; 3840];
            let (mut total_in, mut total_out) = (0, 0);
            for size in [1, 2, 33, 127, 1, 1920, 941, 960, 479, 480, 3, 1, 1, 1, 441] {
                let n = p.needed(size).unwrap();
                let samples = p.render(&mut input[..n * 2], &mut output).unwrap();
                assert_eq!(samples.len(), size * 2);
                if total_in > 512 {
                    assert!(samples.iter().all(|x| (x - 0.25).abs() < 0.001));
                }
                total_in += n;
                total_out += size;
            }
            assert!(total_in.abs_diff(total_out * mix as usize / device as usize) <= 130);
        }
    }

    fn resampled(input: &[f32], from: u32, to: u32, packet: usize) -> Vec<f32> {
        let mut r = Follower::new(from, to).unwrap();
        let mut out = Vec::new();
        let mut buf = Vec::new();
        for part in input.chunks(packet * 2) {
            r.process(part, &mut buf).unwrap();
            out.extend_from_slice(&buf);
        }
        out
    }
    #[test]
    fn sinc_keeps_phase_across_uneven_packets_and_silence() {
        let data: Vec<_> = (0..4410)
            .flat_map(|i| [if i < 2000 { (i as f32 * 0.3).sin() } else { 0. }, 0.])
            .collect();
        for rate in [48000, 96000] {
            let a = resampled(&data, 44100, rate, 441);
            let b = resampled(&data, 44100, rate, 73);
            assert!(a.len().abs_diff(b.len()) <= 2);
            assert!(a.iter().zip(&b).all(|(x, y)| (x - y).abs() < 0.0001));
            assert!(a.iter().skip(1).step_by(2).all(|&x| x == 0.));
            assert!(a.iter().rev().take(1024).all(|&x| x == 0.));
        }
        assert_eq!(resampled(&data, 96000, 96000, 17), data);
    }
    #[test]
    fn short_burst_tail_is_played_once_before_idle() {
        let mut cv = Follower::new(16000, 96000).unwrap();
        let mut audio = Vec::new();
        cv.capture(&[0.5; 160], true, &mut audio).unwrap();
        cv.capture(&[], false, &mut audio).unwrap();
        assert!(audio.is_empty());
        cv.capture(&[], true, &mut audio).unwrap();
        assert!(audio.iter().any(|v| *v > 0.45));
        cv.capture(&[], true, &mut audio).unwrap();
        assert!(audio.is_empty());
        cv.capture(&[0.; 640], false, &mut audio).unwrap();
        assert!(audio.iter().all(|v| *v == 0.));
    }
    #[test]
    fn downsampling_preserves_treble_and_rejects_ultrasonic_alias() {
        for hz in [1000., 20000., 32000.] {
            let tone: Vec<_> = (0..9600)
                .flat_map(|i| {
                    [
                        ((i as f64 * std::f64::consts::TAU * hz / 96000.).sin()) as f32,
                        0.,
                    ]
                })
                .collect();
            let data = resampled(&tone, 96000, 48000, 960);
            let peak = data[1024..].iter().map(|x| x.abs()).fold(0f32, f32::max);
            if hz > 24000. {
                assert!(peak < 0.0001, "{peak}");
            } else {
                assert!((0.99..1.01).contains(&peak), "{peak}");
            }
        }
    }
    #[test]
    fn independent_outputs_follow_their_own_clocks() {
        let mut main = Primary::new(96000, 48000, 960).unwrap();
        let mut monitor = Follower::new(96000, 44100).unwrap();
        let mut mon = Vec::new();
        let mut out = [0.; 1920];
        let mix = vec![0.25; main.max_input(960) * 2];
        let mut mixed = mix.clone();
        let mut written = 0;
        let mut total = 0;
        for n in [480, 960, 1, 67, 441, 480, 24, 960] {
            let count = main.needed(n).unwrap() * 2;
            assert_eq!(
                main.render(&mut mixed[..count], &mut out).unwrap().len(),
                n * 2
            );
            monitor.process(&mix[..count], &mut mon).unwrap();
            written += mon.len() / 2;
            total += n;
        }
        assert!(written.abs_diff(total * 44100 / 48000) < 3);
        // A non-zero correction must survive chunk changes without carrying
        // old filter history through an input outage.
        monitor.track(44100, 0).unwrap();
        assert!(monitor.drift.ppm > 0.);
        monitor.process(&mix[..1920], &mut mon).unwrap();
        monitor.reset();
        monitor.process(&[0.; 1920], &mut mon).unwrap();
        assert!(!mon.is_empty() && mon.iter().all(|&v| v == 0.));
    }

    #[test]
    fn opposite_clock_errors_settle_without_drops() {
        for direction in [-1i32, 1] {
            let mut follower = Follower::new(48000, 48000).unwrap();
            let mut buf = Vec::new();
            let input = [0.5; 962];
            let mut queue = 480;
            // One extra or missing frame per 200 ms, approximately 104 ppm.
            for tick in 0..12000 {
                let frames = 480 + if tick % 20 == 0 { direction } else { 0 };
                follower
                    .process(&input[..frames as usize * 2], &mut buf)
                    .unwrap();
                queue += buf.len() / 2;
                assert!(queue >= 480);
                queue -= 480;
                follower.track(480, queue).unwrap();
                assert!((340..620).contains(&queue));
            }
            assert!((follower.drift.ppm + direction as f64 * 104.).abs() < 10.);
        }
    }
}
