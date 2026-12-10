//! Tape transport speed fluctuations: one model for a machine's video time-base error and its
//! audio's wow and flutter.
//!
//! A [`Transport`] is the tape's displacement from where a perfect transport would have it, in
//! seconds of programme: a sum of sinusoids (the capstan's, the servo's, the reels' and the
//! tape path's components) with phases fixed for the whole tape. Video reads it as a timing
//! error ([`Transport::displacement`]); audio plays the recording back at the position it gives,
//! so its pitch follows the speed, `1 + d/dt displacement` ([`Transport::speed`], applied by
//! [`WowFlutter`]).
//!
//! Wow and flutter are set as IEC 60386 weighted peak speed deviation
//! ([`Transport::with_weighted_flutter`]), the figure a deck's specification quotes.

use std::f64::consts::PI;

use crate::resample::{HALF, Interpolator};

/// The flutter weighting's gain at a modulation rate `f_hz`: 0 dB at 4 Hz, where speed
/// fluctuations are most audible, falling either side (a second-order high-pass and a
/// first-order low-pass with its maximum at 4 Hz).
///
/// IEC 60386's table was not to hand: this curve is the standard's shape only, exact at 4 Hz;
/// readings of fluctuations at other rates are approximate.
pub fn flutter_weighting(f_hz: f64) -> f64 {
    // Maximum at 4 Hz: 2/(1 + u⁴) = v²/(1 + v²) with u = 4/F_HP, v = 4/F_LP.
    const F_LP: f64 = 10.0;
    let v2 = (4.0 / F_LP) * (4.0 / F_LP);
    let u4 = 2.0 * (1.0 + v2) / v2 - 1.0;
    let f_hp = 4.0 / libm::sqrt(libm::sqrt(u4));
    let shape = |f: f64| {
        let u = (f / f_hp) * (f / f_hp);
        u / libm::sqrt(1.0 + u * u) / libm::sqrt(1.0 + (f / F_LP) * (f / F_LP))
    };
    shape(f_hz) / shape(4.0)
}

/// A transport's displacement over time (see the module docs).
#[derive(Debug, Clone, PartialEq)]
pub struct Transport {
    /// (Hz, share of the displacement) of each component.
    components: Vec<(f64, f64)>,
    /// Each component's phase at time zero, turns.
    phases: Vec<f64>,
    /// Seconds of displacement per unit of [`Self::shape`].
    scale: f64,
}

impl Transport {
    /// Components `(Hz, share)` with their phases at time zero (turns). The displacement is
    /// [`Self::shape`] times a scale, 1 s until set.
    pub fn new(components: &[(f64, f64)], phases: &[f64]) -> Self {
        assert_eq!(components.len(), phases.len(), "a phase for each component");
        Transport {
            components: components.to_vec(),
            phases: phases.to_vec(),
            scale: 1.0,
        }
    }

    /// Scales the displacement to `seconds` per unit of [`Self::shape`] (so, with shares that
    /// sum to one, to a peak of at most `seconds`).
    pub fn with_scale(mut self, seconds: f64) -> Self {
        self.scale = seconds;
        self
    }

    /// Scales the displacement so the speed's weighted peak deviation is `depth` (a fraction:
    /// 0.001 is 0.1%): the peak the weighted components reach when they line up, which a peak
    /// meter reads over a measurement of a few seconds.
    pub fn with_weighted_flutter(self, depth: f64) -> Self {
        let unit = self.weighted_flutter_per_scale();
        let scale = if unit > 0.0 { depth / unit } else { 0.0 };
        self.with_scale(scale)
    }

    /// The weighted flutter (as [`Self::with_weighted_flutter`] reads it) per second of scale.
    fn weighted_flutter_per_scale(&self) -> f64 {
        self.components
            .iter()
            .map(|&(f, share)| (2.0 * PI * f * share * flutter_weighting(f)).abs())
            .sum()
    }

    /// The weighted flutter it is set to (see [`Self::with_weighted_flutter`]).
    pub fn weighted_flutter(&self) -> f64 {
        self.scale * self.weighted_flutter_per_scale()
    }

    /// The unscaled sum of the components at `time_s`: Σ share · sin(2π(f·t + phase)).
    pub fn shape(&self, time_s: f64) -> f64 {
        self.components
            .iter()
            .zip(&self.phases)
            .map(|((f, share), p)| share * libm::sin(2.0 * PI * (f * time_s + p)))
            .sum()
    }

    /// The displacement at `time_s`, s.
    pub fn displacement(&self, time_s: f64) -> f64 {
        self.scale * self.shape(time_s)
    }

    /// The speed at `time_s`, as a fraction of nominal.
    pub fn speed(&self, time_s: f64) -> f64 {
        let d: f64 = self
            .components
            .iter()
            .zip(&self.phases)
            .map(|((f, share), p)| 2.0 * PI * f * share * libm::cos(2.0 * PI * (f * time_s + p)))
            .sum();
        1.0 + self.scale * d
    }

    /// The largest displacement it can reach, s.
    pub fn max_displacement(&self) -> f64 {
        self.scale.abs() * self.components.iter().map(|c| c.1.abs()).sum::<f64>()
    }
}

/// Plays audio back through a [`Transport`]: each output sample is the input at the position
/// the transport has reached, band-limited, so the pitch follows the speed.
///
/// Streaming: the output is the input delayed by [`Self::latency`] samples plus the
/// displacement, the delay keeping every read behind the newest input, so cutting the input
/// into blocks doesn't change the output. Zeros before the first input.
#[derive(Debug, Clone)]
pub struct WowFlutter {
    transport: Transport,
    fs: f64,
    latency: usize,
    interp: Interpolator,
    history: Vec<f32>,
    work: Vec<f32>,
    /// Samples taken in so far.
    taken: u64,
}

impl WowFlutter {
    pub fn new(fs: f64, transport: Transport) -> Self {
        let latency = HALF + libm::ceil(transport.max_displacement() * fs) as usize + 1;
        WowFlutter {
            transport,
            fs,
            latency,
            interp: Interpolator::new(),
            history: vec![0.0; 2 * latency + HALF],
            work: Vec::new(),
            taken: 0,
        }
    }

    /// Starts the stream at sample `first` (time `first / fs`) rather than zero, so a stream that
    /// begins part-way reads the transport where the whole stream would.
    pub fn starting_at(mut self, first: u64) -> Self {
        self.taken = first;
        self
    }

    pub fn transport(&self) -> &Transport {
        &self.transport
    }

    /// The fixed delay, samples, around which the displacement swings.
    pub fn latency(&self) -> usize {
        self.latency
    }

    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        assert_eq!(input.len(), output.len(), "input and output lengths differ");
        let keep = self.history.len();
        self.work.clear();
        self.work.extend_from_slice(&self.history);
        self.work.extend_from_slice(input);
        for (i, o) in output.iter_mut().enumerate() {
            let t = (self.taken + i as u64) as f64 / self.fs;
            let at =
                (keep + i) as f64 - self.latency as f64 + self.transport.displacement(t) * self.fs;
            *o = self.interp.sample_at(&self.work, at);
        }
        self.taken += input.len() as u64;
        let start = self.work.len() - keep;
        self.history.copy_from_slice(&self.work[start..]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FS: f64 = 48_000.0;

    #[test]
    fn weighting_peaks_at_4_hz() {
        assert!((flutter_weighting(4.0) - 1.0).abs() < 1e-12);
        assert!(flutter_weighting(3.5) < 1.0 && flutter_weighting(4.5) < 1.0);
        assert!(flutter_weighting(0.5) < 0.2 && flutter_weighting(200.0) < 0.1);
    }

    #[test]
    fn speed_is_the_rate_of_the_displacement() {
        let t = Transport::new(&[(0.7, 0.6), (3.1, 0.3), (11.3, 0.1)], &[0.1, 0.5, 0.9])
            .with_weighted_flutter(0.002);
        for k in 0..50 {
            let time = k as f64 * 0.137;
            let h = 1e-5;
            let d = (t.displacement(time + h) - t.displacement(time - h)) / (2.0 * h);
            assert!((t.speed(time) - 1.0 - d).abs() < 1e-7, "{time}");
        }
        assert!((t.weighted_flutter() - 0.002).abs() < 1e-15);
    }

    #[test]
    fn a_single_component_has_its_set_peak_speed() {
        let t = Transport::new(&[(4.0, 1.0)], &[0.0]).with_weighted_flutter(0.001);
        let peak = (0..1000)
            .map(|k| (t.speed(k as f64 / 4000.0) - 1.0).abs())
            .fold(0.0, f64::max);
        assert!((peak - 0.001).abs() < 1e-9, "{peak}");
    }

    #[test]
    fn streams_like_one_block() {
        let t = Transport::new(&[(4.0, 1.0)], &[0.25]).with_weighted_flutter(0.01);
        let input: Vec<f32> = (0..20_000)
            .map(|n| libm::sin(n as f64 * 0.13) as f32)
            .collect();
        let mut whole = vec![0.0; input.len()];
        WowFlutter::new(FS, t.clone()).process(&input, &mut whole);
        let mut w = WowFlutter::new(FS, t.clone());
        let mut parts = vec![0.0; input.len()];
        for (a, b) in [(0, 333), (333, 334), (334, 9000), (9000, 20_000)] {
            w.process(&input[a..b], &mut parts[a..b]);
        }
        assert_eq!(whole, parts);
        // Each sample is the input at the displaced position.
        let ip = Interpolator::new();
        let lat = w.latency() as f64;
        for n in (1000..19_000).step_by(97) {
            let at = n as f64 - lat + t.displacement(n as f64 / FS) * FS;
            assert!((whole[n] - ip.sample_at(&input, at)).abs() < 1e-5, "{n}");
        }
    }

    #[test]
    fn a_late_start_reads_the_transport_where_the_whole_stream_would() {
        let t = Transport::new(&[(4.0, 1.0)], &[0.25]).with_weighted_flutter(0.01);
        let input: Vec<f32> = (0..20_000)
            .map(|n| libm::sin(n as f64 * 0.13) as f32)
            .collect();
        let mut whole = vec![0.0; input.len()];
        WowFlutter::new(FS, t.clone()).process(&input, &mut whole);
        let start = 7000;
        let mut late = vec![0.0; input.len() - start];
        WowFlutter::new(FS, t)
            .starting_at(start as u64)
            .process(&input[start..], &mut late);
        // Equal once the late stream's history has filled.
        for n in 1000..late.len() {
            assert!((late[n] - whole[start + n]).abs() < 1e-6, "{n}");
        }
    }

    #[test]
    fn no_fluctuation_is_a_plain_delay() {
        let t = Transport::new(&[], &[]);
        let input: Vec<f32> = (0..500).map(|n| n as f32).collect();
        let mut out = vec![0.0; 500];
        let mut w = WowFlutter::new(FS, t);
        w.process(&input, &mut out);
        let lat = w.latency();
        assert!(out[..lat - HALF].iter().all(|v| *v == 0.0));
        assert!((out[400] - (400 - lat) as f32).abs() < 1e-3);
    }
}
