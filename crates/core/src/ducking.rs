//! Stereo-linked music ducking, clocked by audio frames rather than UI updates.
const HOLD_WINDOWS: usize = 30;
pub const DEFAULT_THRESHOLD_DB: i32 = -36;
pub const MIN_THRESHOLD_DB: i32 = -60;
pub const MAX_THRESHOLD_DB: i32 = 0;

pub fn threshold_power(db: i32) -> f32 {
    10f32.powf(db.clamp(MIN_THRESHOLD_DB, MAX_THRESHOLD_DB) as f32 / 10.)
}

// The audio driver can divide a transition across several render callbacks.
#[derive(Default)]
pub(crate) struct Ramp {
    value: f32,
    target: f32,
    step: f32,
    remaining: usize,
}
impl Ramp {
    pub fn set(&mut self, target: f32, frames: usize) {
        if self.target != target || self.remaining > frames {
            self.target = target;
            self.remaining = frames;
            self.step = (target - self.value) / frames as f32;
        }
    }
    pub fn advance(&mut self) -> f32 {
        if self.remaining > 0 {
            self.remaining -= 1;
            self.value = if self.remaining == 0 {
                self.target
            } else {
                self.value + self.step
            };
        }
        self.value
    }
}

#[derive(Default)]
pub(crate) struct Ducker {
    window: usize,
    power: [f32; 2],
    frames: usize,
    previous_power: f32,
    meter_power: f32,
    hold: usize,
    reduction: Ramp,
}

impl Ducker {
    pub fn new(rate: u32) -> Self {
        Self {
            window: rate as usize / 100,
            ..Self::default()
        }
    }
    pub fn take_meter_power(&mut self) -> f32 {
        std::mem::take(&mut self.meter_power)
    }

    // Measure the louder mic channel after the user's mic gain, before mixing.
    // Two consecutive windows avoid triggering on a single click.
    pub fn advance(&mut self, mic: [f32; 2], depth: f32, threshold: f32) -> f32 {
        // Meter the very same windows even when ducking is disabled so it can be tuned.
        for (sum, sample) in self.power.iter_mut().zip(mic) {
            *sum += sample * sample;
        }
        self.frames += 1;
        if depth == 0. {
            self.previous_power = 0.;
            self.hold = 0;
        }
        if self.frames == self.window {
            let power = self.power[0].max(self.power[1]) / self.window as f32;
            self.meter_power = self.meter_power.max(power);
            if depth != 0. {
                // Re-evaluate both windows with the current threshold on a live edit.
                if power >= threshold && (self.previous_power >= threshold || self.hold > 0) {
                    self.hold = HOLD_WINDOWS;
                } else {
                    self.hold = self.hold.saturating_sub(1);
                }
                self.previous_power = power;
            }
            self.frames = 0;
            self.power = [0.; 2];
        }

        let target = if self.hold > 0 { depth } else { 0. };
        let duration = if self.hold == 0 && depth != 0. {
            self.window * 50
        } else {
            self.window * 7 / 2
        };
        self.reduction.set(target, duration);
        1. - self.reduction.advance().clamp(0., 1.)
    }
    // Input-only WASAPI streams can stop delivering packets during silence.
    pub fn expire_if_idle(&mut self, elapsed: std::time::Duration) {
        let timeout = (HOLD_WINDOWS + 50) as f64 / 100.;
        if elapsed.as_secs_f64() >= timeout {
            *self = Self {
                window: self.window,
                ..Self::default()
            };
        }
    }

    pub fn active(&self) -> bool {
        self.reduction.value > 0.001
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn feed(d: &mut Ducker, ms: usize, sample: f32, depth: f32) -> f32 {
        let threshold = threshold_power(DEFAULT_THRESHOLD_DB);
        let mut gain = 1.;
        for _ in 0..ms * d.window / 10 {
            gain = d.advance([0., sample], depth, threshold);
        }
        gain
    }
    #[test]
    fn quiet_click_attack_hold_and_recovery() {
        let mut d = Ducker::new(48000);
        assert_eq!(feed(&mut d, 100, 0.005, 0.75), 1.);
        d.advance([0., 1.], 0.75, threshold_power(DEFAULT_THRESHOLD_DB));
        assert_eq!(feed(&mut d, 50, 0., 0.75), 1.);
        let attacking = feed(&mut d, 35, 0.04, 0.75);
        assert!((0.25..1.).contains(&attacking));
        assert_eq!(feed(&mut d, 65, 0.04, 0.75), 0.25);
        assert_eq!(feed(&mut d, 250, 0., 0.75), 0.25);
        let releasing = feed(&mut d, 300, 0., 0.75);
        assert!((0.55..0.70).contains(&releasing));
        assert_eq!(feed(&mut d, 300, 0., 0.75), 1.);
        assert!(!d.active());
    }
    #[test]
    fn threshold_change_rechecks_previous_window() {
        let mut d = Ducker::new(48000);
        for db in [-48, -24, -36] {
            for _ in 0..d.window {
                d.advance([0.025, 0.], 0.75, threshold_power(db));
            }
        }
        // Both recent windows are above -36, so lowering the threshold now triggers.
        assert!(d.hold > 0);
        assert!((10. * d.take_meter_power().log10() + 32.04).abs() < 0.02);
        assert_eq!(d.take_meter_power(), 0.);
        let mut d = Ducker::new(48000);
        for (sample, db) in [(0.01, -48), (0.1, -24)] {
            for _ in 0..d.window {
                d.advance([sample, 0.], 0.75, threshold_power(db));
            }
        }
        assert_eq!(d.hold, 0);
    }
    #[test]
    fn high_rate_keeps_detection_hold_and_release_times() {
        let mut a = Ducker::new(48000);
        let mut b = Ducker::new(96000);
        for (ms, level) in [
            (19, 0.1),
            (1, 0.1),
            (20, 0.1),
            (40, 0.1),
            (300, 0.),
            (250, 0.),
            (250, 0.),
        ] {
            assert!((feed(&mut a, ms, level, 0.75) - feed(&mut b, ms, level, 0.75)).abs() < 0.001);
        }
        assert!(!b.active());
    }
    #[test]
    fn preview_expires_without_more_packets() {
        let mut d = Ducker::new(48000);
        feed(&mut d, 80, 0.1, 0.75);
        assert!(d.active());
        d.expire_if_idle(std::time::Duration::from_millis(800));
        assert!(!d.active());
        assert_eq!(d.take_meter_power(), 0.);
    }
    #[test]
    fn disable_mid_release_restores_in_35ms() {
        let mut d = Ducker::new(48000);
        feed(&mut d, 100, 0.1, 0.75);
        assert!(feed(&mut d, 400, 0., 0.75) < 1.);
        assert_eq!(feed(&mut d, 35, 0., 0.), 1.);
    }
    #[test]
    fn live_depth_change_and_bypass() {
        let mut d = Ducker::new(48000);
        assert_eq!(feed(&mut d, 60, 0.1, 0.5), 0.5);
        assert!((feed(&mut d, 40, 0.1, 0.9) - 0.1).abs() < 1e-5);
        assert_eq!(feed(&mut d, 40, 0.1, 0.), 1.);
        assert_eq!(feed(&mut d, 100, 0., 0.75), 1.);
    }
}
