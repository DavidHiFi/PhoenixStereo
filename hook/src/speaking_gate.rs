//! The `raw_pcm` speaking gate: a hold-and-release gain envelope that keeps
//! room tone out of the encoder (and the speaking ring off) while speech
//! passes at full gain.
//!
//! The gate watches the device input, never APM's output. APM can hand room
//! tone back louder than it arrived (auto gain), or unchanged (noise
//! suppression off), so an APM-driven gate opens on silence and stays open.

/// Device peak that opens the gate (about -34 dBFS).
pub const OPEN_PEAK: f32 = 0.02;
/// How long the gate stays open after the last loud frame, so word gaps and
/// breaths do not chop a sentence (400 ms).
pub const HOLD_SAMPLES: u32 = 48_000 * 400 / 1000;
/// Fade-in (5 ms), short enough not to clip a speech onset.
pub const ATTACK_SAMPLES: u32 = 48_000 * 5 / 1000;
/// Fade-out (60 ms), long enough not to click.
pub const RELEASE_SAMPLES: u32 = 48_000 * 60 / 1000;

/// The gain ramp one frame needs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    pub start: f32,
    pub end:   f32,
}

/// The gate's state, carried from frame to frame.
#[derive(Clone, Copy, Debug)]
pub struct RawGate {
    pub gain: f32,
    pub hold: u32,
}

impl RawGate {
    pub const fn new() -> Self {
        Self { gain: 0.0, hold: 0 }
    }

    pub const fn from_parts(gain: f32, hold: u32) -> Self {
        Self { gain, hold }
    }

    /// Advances one frame of `frames` samples per channel, driven by the
    /// device input's peak, and returns the gain at the frame's start and end.
    pub fn step(&mut self, in_peak: f32, frames: u32) -> Step {
        let start = self.gain;
        self.hold = if in_peak >= OPEN_PEAK {
            HOLD_SAMPLES
        } else {
            self.hold.saturating_sub(frames)
        };
        let target = if self.hold > 0 { 1.0 } else { 0.0 };
        let span = if target > start { ATTACK_SAMPLES } else { RELEASE_SAMPLES };
        let step = frames as f32 / span as f32;
        let end = if target > start {
            (start + step).min(1.0)
        } else if target < start {
            (start - step).max(0.0)
        } else {
            start
        };
        self.gain = end;
        Step { start, end }
    }
}

impl Default for RawGate {
    fn default() -> Self {
        Self::new()
    }
}

/// Writes `raw` into `out` with the gain ramped linearly from `step.start` to
/// `step.end`.
pub fn apply_gain_ramp(out: &mut [f32], raw: &[f32], step: Step) {
    if step.start == 1.0 && step.end == 1.0 {
        out.copy_from_slice(raw);
        return;
    }
    if step.start == 0.0 && step.end == 0.0 {
        out.fill(0.0);
        return;
    }
    let n = out.len() as f32;
    for (i, (o, r)) in out.iter_mut().zip(raw).enumerate() {
        *o = r * (step.start + (step.end - step.start) * (i as f32 + 1.0) / n);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: u32 = 480;

    fn run(gate: &mut RawGate, in_peak: f32, frames: usize) -> Vec<Step> {
        (0..frames).map(|_| gate.step(in_peak, FRAME)).collect()
    }

    /// The ring-stuck case: room tone with APM left above the old keep floor
    /// must never open the gate. Driven by the device input it cannot.
    #[test]
    fn room_tone_never_opens() {
        let mut gate = RawGate::new();
        for step in run(&mut gate, 0.008, 600) {
            assert_eq!(step, Step { start: 0.0, end: 0.0 });
        }
        assert_eq!(gate.gain, 0.0);
    }

    #[test]
    fn speech_opens_within_the_attack() {
        let mut gate = RawGate::new();
        let steps = run(&mut gate, 0.2, 3);
        assert_eq!(steps[0].start, 0.0);
        assert!(steps[0].end > 0.0);
        assert_eq!(gate.gain, 1.0);
    }

    #[test]
    fn word_gaps_inside_the_hold_keep_it_open() {
        let mut gate = RawGate::new();
        let _ = run(&mut gate, 0.2, 5);
        // 300 ms of room tone is shorter than the 400 ms hold.
        let steps = run(&mut gate, 0.008, 30);
        assert!(steps.iter().all(|step| step.end == 1.0));
    }

    #[test]
    fn room_tone_after_speech_releases_to_silence() {
        let mut gate = RawGate::new();
        let _ = run(&mut gate, 0.2, 5);
        // Hold (400 ms) plus release (60 ms), with a frame to spare.
        let steps = run(&mut gate, 0.008, 47);
        assert!(steps[..39].iter().all(|step| step.end == 1.0));
        assert!(steps.windows(2).all(|pair| pair[1].end <= pair[0].end));
        assert_eq!(gate.gain, 0.0);
    }

    #[test]
    fn loud_room_tone_spike_does_not_open() {
        let mut gate = RawGate::new();
        let steps = run(&mut gate, 0.011, 100);
        assert!(steps.iter().all(|step| step.end == 0.0));
    }

    #[test]
    fn ramp_copies_raw_at_full_gain_and_silences_at_zero() {
        let raw = [0.5f32, -0.25, 0.125, 0.0];
        let mut out = [9.0f32; 4];
        apply_gain_ramp(&mut out, &raw, Step { start: 1.0, end: 1.0 });
        assert_eq!(out, raw);
        apply_gain_ramp(&mut out, &raw, Step { start: 0.0, end: 0.0 });
        assert_eq!(out, [0.0; 4]);
    }

    #[test]
    fn ramp_moves_between_the_two_gains() {
        let raw = [1.0f32; 4];
        let mut out = [0.0f32; 4];
        apply_gain_ramp(&mut out, &raw, Step { start: 0.0, end: 1.0 });
        assert!(out.windows(2).all(|pair| pair[0] < pair[1]));
        assert!(out[3] <= 1.0);
    }
}
