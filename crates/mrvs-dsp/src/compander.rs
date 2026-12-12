//! Companders: the noise reductions (dbx Type I and II, CX, VHS / Beta Hi-Fi, Video8 AFM, BTSC
//! dbx-TV, and Dolby B and C from [`crate::dolby`]), built from one structure.
//!
//! The encoder pre-emphasises the signal (a fixed [`LinearEmphasis`] shelf) and passes it through
//! one or more [`Stage`]s. Each stage has a gain cell driven by a [`LevelDetector`] that reads
//! the cell's input through a sidechain weighting filter; a [`GainLaw`] turns the level into a
//! gain (2:1 around a reference, within limits). The cell is either wideband (the signal times
//! the gain) or spectral (a first-order shelf whose high-frequency gain is the law's gain, as in
//! BTSC's spectral compressor). A stage can instead be a Dolby sliding band
//! ([`SlidingBand`]), which adds a high-passed sidechain to the signal.
//!
//! The decoder runs the stages in reverse with the inverse cells, its detectors reading the
//! cells' *outputs*, which reconstruct the encoder's inputs. The gain at each sample comes only
//! from past samples ([`LevelDetector::tick`] reads the level before the sample) and the cell is
//! linear at that sample, so the decoder solves its loop exactly: encode → decode inverts to
//! rounding, whatever the detector does. [`Mistracking`] (a level and HF error between encoder
//! and decoder, as tape and broadcast chains add) then shows the systems' real failure: the
//! decoder's error is the mistracking times the ratio (a 2 dB level error decodes as 4 dB at
//! 2:1), and it moves with the programme (breathing).
//!
//! The systems' constants are approximations from their published descriptions (ratio, emphasis
//! shape and rough time constants), not the circuits; levels are amplitudes with 1.0 at full
//! scale.

use crate::detector::{DetectorKind, DetectorState, LevelDetector};
use crate::dolby::{SlidingBand, SlidingBandState};
use crate::emphasis::LinearEmphasis;
use crate::iir::{Biquad, BiquadState, Cascade, CascadeState};
use crate::math::{db, from_db};

/// How a stage's gain follows its detector's level: `ratio`:1 around `reference` (unity gain
/// there), the gain held within `min_gain_db`..`max_gain_db`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GainLaw {
    pub ratio: f64,
    pub reference: f64,
    pub min_gain_db: f64,
    pub max_gain_db: f64,
}

impl GainLaw {
    /// The encoder's gain at `level` (the decoder divides by it).
    pub fn gain(&self, level: f64) -> f64 {
        let rel = db(level.max(1e-30) / self.reference);
        from_db(((1.0 / self.ratio - 1.0) * rel).clamp(self.min_gain_db, self.max_gain_db))
    }
}

/// A stage's gain cell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cell {
    /// The signal times the gain.
    Wideband,
    /// The shelf (1 + sτg) / (1 + sτ), τ = 1/(2π·`corner_hz`): flat below the corner, the
    /// gain g above it.
    Spectral { corner_hz: f64 },
}

/// One gain cell with its detector (see the module docs).
#[derive(Debug, Clone, PartialEq)]
pub struct GainStage {
    sidechain: Cascade,
    detector: LevelDetector,
    law: GainLaw,
    cell: Cell,
    /// The spectral cell's K·τ (bilinear transform pre-warped at the corner).
    k_tau: f64,
}

/// The state of a [`GainStage`].
#[derive(Debug, Clone, PartialEq)]
struct GainStageState {
    sidechain: CascadeState,
    detector: DetectorState,
    /// The cell's last input and output.
    x1: f64,
    y1: f64,
}

impl GainStage {
    pub fn new(
        fs: f64,
        sidechain: Cascade,
        detector: LevelDetector,
        law: GainLaw,
        cell: Cell,
    ) -> Self {
        let k_tau = match cell {
            Cell::Wideband => 0.0,
            Cell::Spectral { corner_hz } => {
                assert!(
                    corner_hz > 0.0 && corner_hz < fs / 2.0,
                    "corner must be within (0, fs/2)"
                );
                // K = ω/tan(ω/2fs) with ω = 1/τ, so K·τ = 1/tan(ω/2fs).
                let w = 2.0 * std::f64::consts::PI * corner_hz;
                1.0 / libm::tan(w / (2.0 * fs))
            }
        };
        GainStage {
            sidechain,
            detector,
            law,
            cell,
            k_tau,
        }
    }

    fn state(&self) -> GainStageState {
        GainStageState {
            sidechain: self.sidechain.state(),
            detector: DetectorState::default(),
            x1: 0.0,
            y1: 0.0,
        }
    }

    /// The spectral cell's coefficients (b0, b1, a0, a1) at gain `g`.
    fn shelf(&self, g: f64) -> (f64, f64, f64, f64) {
        let kt = self.k_tau;
        (1.0 + kt * g, 1.0 - kt * g, 1.0 + kt, 1.0 - kt)
    }

    /// Takes the cell's input `x` into the detector and remembers the cell's samples.
    fn advance(&self, st: &mut GainStageState, x: f64, y: f64) {
        st.x1 = x;
        st.y1 = y;
        let s = self.sidechain.tick(&mut st.sidechain, x);
        self.detector.tick(&mut st.detector, s);
    }

    fn encode(&self, st: &mut GainStageState, x: f64) -> f64 {
        let g = self.law.gain(self.detector.level(&st.detector));
        let y = match self.cell {
            Cell::Wideband => x * g,
            Cell::Spectral { .. } => {
                let (b0, b1, a0, a1) = self.shelf(g);
                (b0 * x + b1 * st.x1 - a1 * st.y1) / a0
            }
        };
        self.advance(st, x, y);
        y
    }

    fn decode(&self, st: &mut GainStageState, y: f64) -> f64 {
        let g = self.law.gain(self.detector.level(&st.detector));
        let x = match self.cell {
            Cell::Wideband => y / g,
            Cell::Spectral { .. } => {
                let (b0, b1, a0, a1) = self.shelf(g);
                (a0 * y + a1 * st.y1 - b1 * st.x1) / b0
            }
        };
        self.advance(st, x, y);
        x
    }
}

/// A stage of a [`Compander`]: a gain cell or a sliding band.
#[derive(Debug, Clone, PartialEq)]
pub enum Stage {
    Gain(GainStage),
    SlidingBand(SlidingBand),
}

/// The state of a [`Stage`].
#[derive(Debug, Clone, PartialEq)]
enum StageState {
    Gain(GainStageState),
    SlidingBand(SlidingBandState),
}

impl From<GainStage> for Stage {
    fn from(s: GainStage) -> Self {
        Stage::Gain(s)
    }
}

impl From<SlidingBand> for Stage {
    fn from(s: SlidingBand) -> Self {
        Stage::SlidingBand(s)
    }
}

impl Stage {
    fn state(&self) -> StageState {
        match self {
            Stage::Gain(s) => StageState::Gain(s.state()),
            Stage::SlidingBand(s) => StageState::SlidingBand(s.state()),
        }
    }

    fn encode(&self, st: &mut StageState, x: f64) -> f64 {
        match (self, st) {
            (Stage::Gain(s), StageState::Gain(st)) => s.encode(st, x),
            (Stage::SlidingBand(s), StageState::SlidingBand(st)) => s.encode(st, x),
            _ => unreachable!("a stage's state is made by the stage"),
        }
    }

    fn decode(&self, st: &mut StageState, y: f64) -> f64 {
        match (self, st) {
            (Stage::Gain(s), StageState::Gain(st)) => s.decode(st, y),
            (Stage::SlidingBand(s), StageState::SlidingBand(st)) => s.decode(st, y),
            _ => unreachable!("a stage's state is made by the stage"),
        }
    }
}

/// A level and high-frequency error between encoder and decoder: the decoder's input is scaled
/// by `level_db` and tilted by `hf_db` (a high shelf centred on 6 kHz).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Mistracking {
    pub level_db: f64,
    pub hf_db: f64,
}

/// Where the mistracking's high shelf is centred, Hz.
pub const MISTRACKING_HF_HZ: f64 = 6000.0;

/// A compander (see the module docs).
#[derive(Debug, Clone, PartialEq)]
pub struct Compander {
    pre: Cascade,
    de: Cascade,
    stages: Vec<Stage>,
    mistracking: Option<(f64, Biquad)>,
}

/// The state of one direction (encode or decode) of a [`Compander`].
#[derive(Debug, Clone, PartialEq)]
pub struct CompanderState {
    emphasis: CascadeState,
    stages: Vec<StageState>,
    mistracking: BiquadState,
}

impl Compander {
    /// A compander with `stages` (in encoding order) after an optional fixed pre-emphasis
    /// `(tau_s, hf_gain_db)`.
    pub fn new(fs: f64, emphasis: Option<(f64, f64)>, stages: Vec<Stage>) -> Self {
        let (pre, de) = match emphasis {
            Some((tau, gain_db)) => (
                LinearEmphasis::pre(fs, tau, gain_db).cascade().clone(),
                LinearEmphasis::de(fs, tau, gain_db).cascade().clone(),
            ),
            None => (Cascade::new(Vec::new()), Cascade::new(Vec::new())),
        };
        Compander {
            pre,
            de,
            stages,
            mistracking: None,
        }
    }

    /// The same compander with its decoder mistracked.
    pub fn with_mistracking(mut self, fs: f64, m: Mistracking) -> Self {
        self.mistracking = Some((
            from_db(m.level_db),
            Biquad::high_shelf(
                fs,
                MISTRACKING_HF_HZ,
                std::f64::consts::FRAC_1_SQRT_2,
                m.hf_db,
            ),
        ));
        self
    }

    /// dbx Type I (professional, full band): 2:1 on an r.m.s. detector, a 12 dB HF
    /// pre-emphasis and a sidechain weighted 12 dB more toward high frequencies.
    pub fn dbx_type_i(fs: f64) -> Self {
        let sidechain = Cascade::new(vec![shelf(fs, 100e-6, 12.0)]);
        let stage = GainStage::new(
            fs,
            sidechain,
            LevelDetector::new(fs, DetectorKind::Rms, 0.005, 0.05),
            two_to_one(from_db(-20.0), 40.0),
            Cell::Wideband,
        );
        Compander::new(fs, Some((100e-6, 12.0)), vec![stage.into()])
    }

    /// dbx Type II (cassette, disc, broadcast): Type I with more emphasis and a sidechain that
    /// ignores low frequencies (warps and rumble mistrack less).
    pub fn dbx_type_ii(fs: f64) -> Self {
        let sidechain = Cascade::new(vec![
            shelf(fs, 100e-6, 12.0),
            Biquad::highpass(fs, 200.0, std::f64::consts::FRAC_1_SQRT_2),
        ]);
        let stage = GainStage::new(
            fs,
            sidechain,
            LevelDetector::new(fs, DetectorKind::Rms, 0.005, 0.05),
            two_to_one(from_db(-20.0), 40.0),
            Cell::Wideband,
        );
        Compander::new(fs, Some((100e-6, 15.0)), vec![stage.into()])
    }

    /// CX (LaserDisc, CED): 2:1 above a threshold 40 dB under the reference (gain up to
    /// +20 dB), linear below it, on a syllabic detector; no emphasis, a rumble filter on the
    /// sidechain.
    pub fn cx(fs: f64) -> Self {
        let sidechain = Cascade::new(vec![Biquad::highpass(
            fs,
            50.0,
            std::f64::consts::FRAC_1_SQRT_2,
        )]);
        let stage = GainStage::new(
            fs,
            sidechain,
            LevelDetector::new(fs, DetectorKind::Syllabic, 0.001, 0.03),
            GainLaw {
                ratio: 2.0,
                reference: from_db(-3.0),
                min_gain_db: -20.0,
                max_gain_db: 20.0,
            },
            Cell::Wideband,
        );
        Compander::new(fs, None, vec![stage.into()])
    }

    /// VHS / Beta Hi-Fi: a dbx-like 2:1 with a 75 µs, 12 dB pre-emphasis (a single shelf for
    /// IEC 60774-2's 56/20 µs emphasis and 240/56 µs NR emphasis, approximate), an r.m.s.
    /// detector with IEC 60774-2's 6.5 ms attack (3–10 ms) and 70 ms release, and an
    /// HF-weighted sidechain that ignores the lowest frequencies.
    pub fn hifi(fs: f64) -> Self {
        let sidechain = Cascade::new(vec![
            shelf(fs, 75e-6, 6.0),
            Biquad::highpass(fs, 100.0, std::f64::consts::FRAC_1_SQRT_2),
        ]);
        let stage = GainStage::new(
            fs,
            sidechain,
            LevelDetector::new(fs, DetectorKind::Rms, 0.0065, 0.07),
            two_to_one(from_db(-20.0), 40.0),
            Cell::Wideband,
        );
        Compander::new(fs, Some((75e-6, 12.0)), vec![stage.into()])
    }

    /// Video8 / Hi8 AFM (IEC 60843-1 §6.5.1): 2:1 with a 75/19 µs pre-emphasis (11.9 dB), a
    /// sidechain weighted 75/27 µs (8.9 dB), and a 3 ms attack and 40 ms release. The standard's
    /// 15 ms hold before the release isn't modelled.
    pub fn afm_8mm(fs: f64) -> Self {
        let sidechain = Cascade::new(vec![
            shelf(fs, 75e-6, 8.9),
            Biquad::highpass(fs, 100.0, std::f64::consts::FRAC_1_SQRT_2),
        ]);
        let stage = GainStage::new(
            fs,
            sidechain,
            LevelDetector::new(fs, DetectorKind::Rms, 0.003, 0.04),
            two_to_one(from_db(-20.0), 40.0),
            Cell::Wideband,
        );
        Compander::new(fs, Some((75e-6, 11.9)), vec![stage.into()])
    }

    /// BTSC dbx-TV (the L−R channel of US stereo TV): a fixed 390 µs / 20 µs pre-emphasis, a
    /// wideband 2:1 stage on a band-limited r.m.s. detector, then a spectral compressor whose
    /// HF gain falls as the high frequencies rise.
    pub fn btsc(fs: f64) -> Self {
        let q = std::f64::consts::FRAC_1_SQRT_2;
        let wideband = GainStage::new(
            fs,
            Cascade::new(vec![
                Biquad::highpass(fs, 35.0, q),
                Biquad::lowpass(fs, 8000.0, q),
            ]),
            LevelDetector::new(fs, DetectorKind::Rms, 0.005, 0.05),
            two_to_one(from_db(-20.0), 40.0),
            Cell::Wideband,
        );
        let spectral = GainStage::new(
            fs,
            Cascade::new(vec![
                Biquad::highpass(fs, 3000.0, q),
                Biquad::highpass(fs, 3000.0, q),
            ]),
            LevelDetector::new(fs, DetectorKind::Rms, 0.002, 0.02),
            GainLaw {
                ratio: 2.0,
                reference: from_db(-20.0),
                min_gain_db: -20.0,
                max_gain_db: 10.0,
            },
            Cell::Spectral { corner_hz: 2000.0 },
        );
        Compander::new(
            fs,
            Some((390e-6, db(390.0 / 20.0))),
            vec![wideband.into(), spectral.into()],
        )
    }

    /// A fresh state for either direction.
    pub fn state(&self) -> CompanderState {
        CompanderState {
            emphasis: self.pre.state(),
            stages: self.stages.iter().map(Stage::state).collect(),
            mistracking: BiquadState::default(),
        }
    }

    /// Encodes a block, continuing from `state`.
    pub fn encode(&self, state: &mut CompanderState, input: &[f32], output: &mut [f32]) {
        assert_eq!(input.len(), output.len(), "input and output lengths differ");
        for (x, o) in input.iter().zip(output.iter_mut()) {
            let mut v = self.pre.tick(&mut state.emphasis, f64::from(*x));
            for (stage, st) in self.stages.iter().zip(state.stages.iter_mut()) {
                v = stage.encode(st, v);
            }
            *o = v as f32;
        }
    }

    /// Decodes a block, continuing from `state` (a separate one from the encoder's).
    pub fn decode(&self, state: &mut CompanderState, input: &[f32], output: &mut [f32]) {
        assert_eq!(input.len(), output.len(), "input and output lengths differ");
        for (x, o) in input.iter().zip(output.iter_mut()) {
            let mut v = f64::from(*x);
            if let Some((gain, shelf)) = &self.mistracking {
                v = gain * shelf.tick(&mut state.mistracking, v);
            }
            for (stage, st) in self.stages.iter().zip(state.stages.iter_mut()).rev() {
                v = stage.decode(st, v);
            }
            *o = self.de.tick(&mut state.emphasis, v) as f32;
        }
    }
}

/// The first-order shelf of [`LinearEmphasis::pre`] as one section.
fn shelf(fs: f64, tau_s: f64, hf_gain_db: f64) -> Biquad {
    LinearEmphasis::pre(fs, tau_s, hf_gain_db)
        .cascade()
        .sections[0]
}

/// 2:1 around `reference`, the gain within ±`range_db`.
fn two_to_one(reference: f64, range_db: f64) -> GainLaw {
    GainLaw {
        ratio: 2.0,
        reference,
        min_gain_db: -range_db,
        max_gain_db: range_db,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::response::measure;

    const FS: f64 = 48_000.0;

    fn tone(amp: f64, f: f64, len: usize) -> Vec<f32> {
        (0..len)
            .map(|n| (amp * libm::sin(2.0 * std::f64::consts::PI * f * n as f64 / FS)) as f32)
            .collect()
    }

    /// The level of the last half of `x`, dB (r.m.s. re a full-scale sine).
    fn level_db(x: &[f32]) -> f64 {
        let tail = &x[x.len() / 2..];
        let p = tail.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / tail.len() as f64;
        db(libm::sqrt(2.0 * p))
    }

    fn encoded_db(c: &Compander, amp_db: f64, f: f64) -> f64 {
        let x = tone(from_db(amp_db), f, 24_000);
        let mut y = vec![0.0; x.len()];
        c.encode(&mut c.state(), &x, &mut y);
        level_db(&y)
    }

    #[test]
    fn law_is_two_to_one_within_its_limits() {
        let law = two_to_one(0.1, 20.0);
        assert!((db(law.gain(0.1))).abs() < 1e-12);
        assert!((db(law.gain(0.01)) - 10.0).abs() < 1e-9);
        assert!((db(law.gain(1.0)) + 10.0).abs() < 1e-9);
        assert!((db(law.gain(1e-9)) - 20.0).abs() < 1e-9);
        assert!((db(law.gain(0.0)) - 20.0).abs() < 1e-9);
    }

    #[test]
    fn dbx_compresses_two_to_one() {
        let c = Compander::dbx_type_i(FS);
        let step = encoded_db(&c, -20.0, 1000.0) - encoded_db(&c, -40.0, 1000.0);
        assert!((step - 10.0).abs() < 0.2, "{step}");
    }

    #[test]
    fn cx_is_linear_below_its_threshold() {
        let c = Compander::cx(FS);
        let low = encoded_db(&c, -50.0, 1000.0) - encoded_db(&c, -60.0, 1000.0);
        assert!((low - 10.0).abs() < 0.1, "{low}");
        let high = encoded_db(&c, -10.0, 1000.0) - encoded_db(&c, -20.0, 1000.0);
        assert!((high - 5.0).abs() < 0.2, "{high}");
    }

    #[test]
    fn btsc_spectral_stage_cuts_loud_highs() {
        let c = Compander::btsc(FS);
        // The fixed emphasis lifts 10 kHz over 1 kHz; the spectral stage takes some back as
        // the level rises.
        let tilt = |amp_db| encoded_db(&c, amp_db, 10_000.0) - encoded_db(&c, amp_db, 1000.0);
        assert!(
            tilt(-10.0) < tilt(-50.0) - 3.0,
            "{} {}",
            tilt(-10.0),
            tilt(-50.0)
        );
    }

    #[test]
    fn blocks_do_not_change_the_output() {
        let c = Compander::btsc(FS);
        let x = tone(0.3, 3000.0, 4800);
        let mut whole = vec![0.0; x.len()];
        c.encode(&mut c.state(), &x, &mut whole);
        let mut parts = vec![0.0; x.len()];
        let mut st = c.state();
        for (i, o) in x.chunks(333).zip(parts.chunks_mut(333)) {
            c.encode(&mut st, i, o);
        }
        assert_eq!(whole, parts);
    }

    /// The error a mistracked decoder leaves on a steady tone, dB.
    fn mistracked_db(c: &Compander, m: Mistracking, f: f64) -> f64 {
        let decoder = c.clone().with_mistracking(FS, m);
        let g = measure(FS, f, 24_000, |x, y| {
            let x: Vec<f32> = x.iter().map(|v| v * 0.1).collect();
            let mut e = vec![0.0; x.len()];
            c.encode(&mut c.state(), &x, &mut e);
            decoder.decode(&mut decoder.state(), &e, y);
        });
        db(g.norm() / 0.1)
    }

    #[test]
    fn mistracking_is_multiplied_by_the_ratio() {
        let level = Mistracking {
            level_db: 2.0,
            hf_db: 0.0,
        };
        for c in [Compander::dbx_type_i(FS), Compander::cx(FS)] {
            let e = mistracked_db(&c, level, 1000.0);
            assert!((e - 4.0).abs() < 0.1, "{e}");
        }
        let hf = Mistracking {
            level_db: 0.0,
            hf_db: -3.0,
        };
        let c = Compander::cx(FS);
        let shelf =
            Biquad::high_shelf(FS, MISTRACKING_HF_HZ, std::f64::consts::FRAC_1_SQRT_2, -3.0);
        let loss = crate::response::FrequencyResponse::magnitude_db(&shelf, 10_000.0, FS);
        let e = mistracked_db(&c, hf, 10_000.0);
        assert!((e - 2.0 * loss).abs() < 0.1, "{e} {loss}");
    }
}
