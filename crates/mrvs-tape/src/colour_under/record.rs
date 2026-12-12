//! The record path: luma to FM, chroma to the colour-under carrier, summed.

use mrvs_core::standards::ColorSystem;
use mrvs_dsp::emphasis::{GainCurve, LinearEmphasis, NonLinearEmphasis};
use mrvs_dsp::fir::{Fir, FirScratch};
use mrvs_dsp::fm::{FmMap, FmModulator};
use mrvs_dsp::math::sin_cos_turns;
use mrvs_video::raster::Raster;

use mrvs_core::standards::ColorSystem as System;

use super::{
    ColourUnderFormat, DeckSettings, Detail, PhaseScheme, RecordedTone, ToneDrive, ToneKind, qam,
};
use crate::track::{Lines, MAX_GAIN, agc_gain, under_turns};

/// Transition widths of the filters, Hz, and their stopband, dB.
pub(super) const LUMA_TRANSITION_HZ: f64 = 1.5e6;
pub(super) const FM_TRANSITION_HZ: f64 = 1.4e6;
pub(super) const CHROMA_TRANSITION_HZ: f64 = 0.4e6;
pub(super) const ATTEN_DB: f64 = 60.0;

/// The record APC's time constant, lines.
const RECORD_APC_LINES: f64 = 20.0;

/// The level-dependent emphasis network of a format.
pub(super) fn emphasis(fs: f64, format: &ColourUnderFormat) -> NonLinearEmphasis {
    let e = &format.luma.emphasis;
    NonLinearEmphasis::new(
        fs,
        e.tau_s,
        e.hf_gain_db,
        GainCurve::new(e.curve.clone()),
        e.release_s,
    )
}

/// The luma FM map in deviation units (0 at the sync tip, 1 at peak white).
pub(super) fn fm_map(format: &ColourUnderFormat) -> FmMap {
    FmMap::new((0.0, format.luma.sync_tip_hz), (1.0, format.luma.white_hz))
}

/// What the chroma path needs on a QAM system.
pub(super) struct Qam {
    pub system: ColorSystem,
    /// The burst's nominal peak (U/V magnitude), V.
    pub burst_v: f64,
    /// The middle of the burst, samples at the RF rate.
    pub burst: std::ops::Range<usize>,
}

impl Qam {
    pub fn new(raster: &Raster) -> Option<Qam> {
        let system = qam(raster.format())?;
        let spec = system.burst()?;
        let b = raster.burst_samples();
        let quarter = (b.end - b.start) / 4;
        Some(Qam {
            system,
            burst_v: spec.amplitude_pp_v / 2.0,
            burst: (b.start + quarter) as usize..(b.end - quarter) as usize,
        })
    }

    /// The burst's mean magnitude over the lines that have one, from U/V at baseband.
    pub fn burst_level(&self, raster: &Raster, lines: &Lines, u: &[f32], v: &[f32]) -> Option<f64> {
        let (mut sum, mut count) = (0.0, 0usize);
        for n in 0..lines.count() {
            let frame_line = raster.frame_line(lines.field.field_in_frame(), n as u32);
            if !raster.has_hsync(frame_line) || raster.active(frame_line).is_none() {
                continue;
            }
            let base = n * lines.spl;
            for i in self.burst.clone() {
                let (a, b) = (u[base + i], v[base + i]);
                sum += f64::from(a.hypot(b));
                count += 1;
            }
        }
        (count > 0).then(|| sum / count as f64)
    }

    /// What the record path turns each line's chroma back by, in turns: the line's own
    /// subcarrier phase shift fsc·τ (its timing offset τ), plus where the record APC has its
    /// reference.
    ///
    /// The APC follows the input's burst *in absolute time* (the burst's deviation on the line
    /// less fsc·τ) with a one-pole loop of [`RECORD_APC_LINES`]. A colour-under deck's output
    /// (crystal chroma, its sync carrying the time-base error) is steady in absolute time, so
    /// it is recorded exactly; a direct-colour source with time-base errors keeps, in its
    /// recorded chroma, what the APC doesn't follow. The PAL swing averages out over each pair
    /// of lines (raw bursts at 180° ± 45°). Lines without a burst hold the reference.
    pub fn record_turns(&self, raster: &Raster, lines: &Lines, u: &[f32], v: &[f32]) -> Vec<f64> {
        let spl_in = f64::from(lines.field.samples_per_line());
        let cycles = self.system.cycles_per_line().expect("a QAM system");
        let shift = |n: usize| cycles * f64::from(lines.field.timing_offsets()[n]) / spl_in;
        let mut previous: Option<(f64, f64)> = None;
        let mut apc: Option<(f64, f64)> = None;
        (0..lines.count())
            .map(|n| {
                let frame_line = raster.frame_line(lines.field.field_in_frame(), n as u32);
                if raster.has_hsync(frame_line) {
                    let base = n * lines.spl;
                    let (mut a, mut b) = (0.0, 0.0);
                    for i in self.burst.clone() {
                        a += f64::from(u[base + i]);
                        b += f64::from(v[base + i]);
                    }
                    let m = a.hypot(b);
                    let k = self.burst.len().max(1) as f64;
                    if m / k > self.burst_v / 8.0 {
                        // The burst in absolute time: turned back by fsc·τ.
                        let (s, c) = libm::sincos(-core::f64::consts::TAU * shift(n));
                        let z = ((a * c - b * s) / m, (a * s + b * c) / m);
                        let pair = previous.map_or(z, |p| ((z.0 + p.0) / 2.0, (z.1 + p.1) / 2.0));
                        previous = Some(z);
                        apc = Some(match apc {
                            Some(s) => (
                                s.0 + (pair.0 - s.0) / RECORD_APC_LINES,
                                s.1 + (pair.1 - s.1) / RECORD_APC_LINES,
                            ),
                            None => pair,
                        });
                    } else {
                        previous = None;
                    }
                }
                // The burst's nominal angle is 180° (on average, on PAL).
                let reference =
                    apc.map_or(0.0, |(x, y)| libm::atan2(-y, -x) / core::f64::consts::TAU);
                shift(n) + reference
            })
            .collect()
    }

    /// The gain that brings a measured burst to nominal, within the loop's range (1 with no
    /// burst to speak of: a colour killer's job, not the ACC's).
    pub fn acc_gain(&self, measured: Option<f64>) -> f64 {
        match measured {
            Some(m) if m > self.burst_v / MAX_GAIN / 4.0 => {
                (self.burst_v / m).clamp(1.0 / MAX_GAIN, MAX_GAIN)
            }
            _ => 1.0,
        }
    }
}

/// SECAM's chroma through the deck's fixed oscillator (MESECAM), both ways.
pub(super) struct SecamPath {
    band: Fir,
    under: Fir,
    lo: (u64, u64),
    /// Volts of SECAM chroma to the tape's level.
    gain: f32,
}

impl SecamPath {
    /// The path for a SECAM raster on a format that records it.
    pub fn new(fs: f64, raster: &Raster, format: &ColourUnderFormat) -> Option<SecamPath> {
        let s = format.chroma.secam.as_ref()?;
        if raster.format().color_system != Some(System::Secam) {
            return None;
        }
        let levels = raster.format().levels;
        let m0_v = mrvs_video::composite::secam::M0 * (levels.white_v - levels.black_v);
        Some(SecamPath {
            band: Fir::bandpass(fs, s.band_hz.0, s.band_hz.1, CHROMA_TRANSITION_HZ, ATTEN_DB),
            under: Fir::bandpass(
                fs,
                s.under_hz.0,
                s.under_hz.1,
                CHROMA_TRANSITION_HZ,
                ATTEN_DB,
            ),
            lo: s.lo_cycles_per_line,
            gain: (s.level / m0_v) as f32,
        })
    }

    /// `x` (a whole field) times twice the oscillator, each line `shift` turns on (its timing
    /// offset at the oscillator's frequency): one sideband keeps `x`'s amplitude.
    fn mix(&self, lines: &Lines, x: &[f32], shift: &dyn Fn(usize) -> f64) -> Vec<f32> {
        let mut out = vec![0.0; x.len()];
        for n in 0..lines.count() {
            let abs = lines.abs(n);
            let base = n * lines.spl;
            let s = shift(n);
            for i in 0..lines.spl {
                let turns = under_turns(self.lo, abs, i, lines.spl) + s;
                let (_, c) = sin_cos_turns(turns.rem_euclid(1.0) as f32);
                out[base + i] = 2.0 * x[base + i] * c;
            }
        }
        out
    }

    /// SECAM chroma (volts) to the colour-under band on the tape.
    pub fn record(&self, lines: &Lines, c: &[f32]) -> Vec<f32> {
        let mut scratch = FirScratch::default();
        let mut a = vec![0.0; c.len()];
        self.band.apply(c, &mut a, &mut scratch);
        let mixed = self.mix(lines, &a, &|_| 0.0);
        self.under.apply(&mixed, &mut a, &mut scratch);
        a.iter_mut().for_each(|v| *v *= self.gain);
        a
    }

    /// The colour-under band of what the head read, at its tape level (the dub output's).
    pub fn under_band(&self, rf: &[f32]) -> Vec<f32> {
        let mut out = vec![0.0; rf.len()];
        self.under.apply(rf, &mut out, &mut FirScratch::default());
        out
    }

    /// What the head read back to SECAM chroma (volts), the oscillator at each sample's actual
    /// time (`offsets`, samples at the RF rate), the colour-under band delayed by `delay`
    /// samples first.
    pub fn play(
        &self,
        lines: &Lines,
        rf: &[f32],
        offsets: &[f64],
        delay: impl Fn(&[f32]) -> Vec<f32>,
    ) -> Vec<f32> {
        let mut scratch = FirScratch::default();
        let mut a = vec![0.0; rf.len()];
        self.under.apply(rf, &mut a, &mut scratch);
        let a = delay(&a);
        let (p, q) = self.lo;
        let cycles = p as f64 / q as f64;
        let spl = lines.spl as f64;
        let mixed = self.mix(lines, &a, &|n| {
            cycles * offsets.get(n).copied().unwrap_or(0.0) / spl
        });
        let mut out = vec![0.0; rf.len()];
        self.band.apply(&mixed, &mut out, &mut scratch);
        out.iter_mut().for_each(|v| *v /= self.gain);
        out
    }
}

/// Turns (u, v) by `turns` from +U towards +V.
#[inline]
pub(super) fn rotate(u: f32, v: f32, (s, c): (f32, f32)) -> (f32, f32) {
    (u * c - v * s, u * s + v * c)
}

/// Mixes the modulated chroma of a whole field down to U and V (V before the PAL switch is
/// taken out) against the exact subcarrier phase, ×2 so the low-pass leaves U and V.
pub(super) fn subcarrier_to_uv(
    system: ColorSystem,
    lines: &Lines,
    c: &[f32],
) -> (Vec<f32>, Vec<f32>) {
    let mut u = vec![0.0; c.len()];
    let mut v = vec![0.0; c.len()];
    for n in 0..lines.count() {
        let abs = lines.abs(n);
        let base = n * lines.spl;
        for i in 0..lines.spl {
            let turns = system
                .subcarrier_phase_at(abs, i as u32, lines.spl as u32)
                .expect("a QAM system");
            let (s, co) = sin_cos_turns(turns as f32);
            let x = 2.0 * c[base + i];
            u[base + i] = x * s;
            v[base + i] = x * co;
        }
    }
    (u, v)
}

/// The detail enhancer at a sample rate: the split, and the envelope's release per sample.
struct Enhancer {
    split: Fir,
    gain: f32,
    knee: f32,
    release: f32,
}

impl Enhancer {
    fn new(fs: f64, d: &Detail) -> Enhancer {
        Enhancer {
            split: Fir::lowpass(fs, d.split_hz, 0.8e6, ATTEN_DB),
            gain: d.gain as f32,
            knee: d.knee as f32,
            release: libm::exp(-1.0 / (d.release_s * fs)) as f32,
        }
    }

    /// Boosts the high frequencies of `x` (deviation units) where their envelope is small.
    fn apply(&self, x: &mut [f32], scratch: &mut FirScratch) {
        let mut low = vec![0.0; x.len()];
        self.split.apply(x, &mut low, scratch);
        let mut envelope = 0.0f32;
        for (v, l) in x.iter_mut().zip(&low) {
            let high = *v - l;
            envelope = high.abs().max(envelope * self.release);
            let r = envelope / self.knee;
            *v += self.gain * high / (1.0 + r * r);
        }
    }
}

pub(super) struct Record {
    raster: Raster,
    luma_lowpass: Fir,
    detail: Option<Enhancer>,
    emphasis: NonLinearEmphasis,
    sub_emphasis: Option<LinearEmphasis>,
    map: FmMap,
    fs: f64,
    clip: (f32, f32),
    fm_highpass: Fir,
    /// Sync tip and peak white of the input, V.
    tip_v: f64,
    white_v: f64,
    chroma: Option<(Qam, Fir)>,
    secam: Option<SecamPath>,
    cycles_per_line: (u64, u64),
    scheme: PhaseScheme,
    burst_level: f64,
    /// The recorded tones, at the deck's levels (none at level 0).
    tones: Vec<RecordedTone>,
}

impl Record {
    pub fn new(
        fs: f64,
        raster: &Raster,
        format: &ColourUnderFormat,
        settings: &DeckSettings,
    ) -> Record {
        let l = &format.luma;
        let levels = raster.format().levels;
        let chroma = Qam::new(raster).map(|q| {
            let lpf = Fir::lowpass(
                fs,
                format.chroma.bandwidth_hz,
                CHROMA_TRANSITION_HZ,
                ATTEN_DB,
            );
            (q, lpf)
        });
        Record {
            raster: raster.clone(),
            luma_lowpass: Fir::lowpass(fs, l.record_lowpass_hz, LUMA_TRANSITION_HZ, ATTEN_DB),
            detail: l.detail.as_ref().map(|d| Enhancer::new(fs, d)),
            emphasis: emphasis(fs, format),
            sub_emphasis: l
                .sub_emphasis
                .map(|(tau, db)| LinearEmphasis::pre(fs, tau, db)),
            map: fm_map(format),
            fs,
            clip: (l.dark_clip as f32, l.white_clip as f32),
            fm_highpass: Fir::highpass(fs, l.fm_highpass_hz, FM_TRANSITION_HZ, ATTEN_DB),
            tip_v: levels.sync_tip_v,
            white_v: levels.white_v,
            chroma,
            secam: SecamPath::new(fs, raster, format),
            cycles_per_line: format.chroma.cycles_per_line,
            scheme: format.chroma.scheme,
            burst_level: format.chroma.burst_level,
            tones: format
                .tones
                .iter()
                .map(|t| RecordedTone {
                    level: t.level
                        * match t.kind {
                            ToneKind::Afm => settings.afm,
                            ToneKind::Atf => settings.atf,
                        },
                    ..t.clone()
                })
                .filter(|t| t.level > 0.0)
                .collect(),
        }
    }

    /// The RF written to the track: Y and C (at the RF rate, whole field) to FM plus
    /// colour-under, plus the format's tones (the AFM tones modulated by `drive`, the deck's
    /// sound, if any).
    pub fn process(
        &self,
        lines: &Lines,
        y: &[f32],
        c: &[f32],
        drive: Option<&ToneDrive>,
    ) -> Vec<f32> {
        let (mut rf, under) = rayon::join(|| self.luma(lines, y), || self.chroma(lines, c));
        if let Some(under) = under {
            rf.iter_mut().zip(&under).for_each(|(r, u)| *r += u);
        }
        for tone in &self.tones {
            add_tone(self.fs, lines, tone, drive, &mut rf);
        }
        rf
    }

    /// The RF written to the track from a dub pair (another deck's Y/688 output): the luma
    /// through the record path, the colour-under band (at its tape level) straight onto the
    /// track, with no Y/C split, chroma low-pass, ACC or APC; plus the format's tones.
    pub fn process_dub(
        &self,
        lines: &Lines,
        y: &[f32],
        under: &[f32],
        drive: Option<&ToneDrive>,
    ) -> Vec<f32> {
        let mut rf = self.luma(lines, y);
        rf.iter_mut().zip(under).for_each(|(r, u)| *r += u);
        for tone in &self.tones {
            add_tone(self.fs, lines, tone, drive, &mut rf);
        }
        rf
    }

    fn luma(&self, lines: &Lines, y: &[f32]) -> Vec<f32> {
        let mut scratch = FirScratch::default();
        let gain = agc_gain(&self.raster, lines, y, self.tip_v);
        let mut a = vec![0.0; y.len()];
        self.luma_lowpass.apply(y, &mut a, &mut scratch);
        let span = self.white_v - self.tip_v;
        for v in &mut a {
            *v = ((f64::from(*v) * gain - self.tip_v) / span) as f32;
        }
        if let Some(d) = &self.detail {
            d.apply(&mut a, &mut scratch);
        }
        let mut b = vec![0.0; y.len()];
        self.emphasis.pre(&a, &mut b);
        if let Some(sub) = &self.sub_emphasis {
            sub.apply(&b, &mut a);
            core::mem::swap(&mut a, &mut b);
        }
        let (lo, hi) = self.clip;
        b.iter_mut().for_each(|v| *v = v.clamp(lo, hi));
        FmModulator::new(self.fs, self.map).modulate(&b, &mut a);
        self.fm_highpass.apply(&a, &mut b, &mut scratch);
        b
    }

    fn chroma(&self, lines: &Lines, c: &[f32]) -> Option<Vec<f32>> {
        if let Some(s) = &self.secam {
            return Some(s.record(lines, c));
        }
        let (q, lpf) = self.chroma.as_ref()?;
        let (u0, v0) = subcarrier_to_uv(q.system, lines, c);
        let mut scratch = FirScratch::default();
        let mut u = vec![0.0; c.len()];
        let mut v = vec![0.0; c.len()];
        lpf.apply(&u0, &mut u, &mut scratch);
        lpf.apply(&v0, &mut v, &mut scratch);
        let gain = q.acc_gain(q.burst_level(&self.raster, lines, &u, &v));
        let k = (gain * self.burst_level / q.burst_v) as f32;
        let deviation = q.record_turns(&self.raster, lines, &u, &v);
        let mut out = u0;
        for (n, taken_out) in deviation.iter().enumerate() {
            let abs = lines.abs(n);
            // The head's phase scheme, less what the record APC takes out.
            let turns = self.scheme.turns(lines.head, n as u64) - taken_out;
            let psi = sin_cos_turns(turns.rem_euclid(1.0) as f32);
            let base = n * lines.spl;
            for i in 0..lines.spl {
                let (a, b) = rotate(u[base + i], v[base + i], psi);
                let (s, co) =
                    sin_cos_turns(under_turns(self.cycles_per_line, abs, i, lines.spl) as f32);
                out[base + i] = k * (a * s + b * co);
            }
        }
        Some(out)
    }
}

/// `tone` added to the field's RF, its phase running on in absolute time: sample `i` of
/// absolute line `abs` is at (abs·spl + i)/`fs`. A tone on one of `drive`'s carriers adds
/// the sound's phase deviation at that time; with none (or silence) it is a plain tone.
fn add_tone(
    fs: f64,
    lines: &Lines,
    tone: &RecordedTone,
    drive: Option<&ToneDrive>,
    rf: &mut [f32],
) {
    let step = tone.freq_hz(lines.field.field_index()) / fs;
    let level = tone.level as f32;
    let drive = tone.carrier.zip(drive).filter(|(c, d)| d.carries(*c));
    let dt = 1.0 / fs;
    for (n, line) in rf.chunks_exact_mut(lines.spl).enumerate() {
        let at = lines.abs(n) * lines.spl as u64;
        let start = (step * at as f64).rem_euclid(1.0);
        match drive {
            None => {
                for (i, r) in line.iter_mut().enumerate() {
                    let turns = (start + step * i as f64).rem_euclid(1.0);
                    *r += level * sin_cos_turns(turns as f32).0;
                }
            }
            Some((c, d)) => {
                for (i, r) in line.iter_mut().enumerate() {
                    let deviation = d.turns(c, (at + i as u64) as f64 * dt);
                    let turns = (start + step * i as f64 + deviation).rem_euclid(1.0);
                    *r += level * sin_cos_turns(turns as f32).0;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use mrvs_core::signal::{AnalogField, AnalogFormat};

    use super::*;
    use crate::colour_under::{RecordedTone, ToneDrive, ToneKind};
    use crate::hifi_audio::Modulation;

    /// An RF rate and line length (625 lines) that the 1.5 MHz tone fits.
    const FS: f64 = 6e6;
    const SPL: usize = 384;
    const CARRIER: f64 = 1.5e6;

    fn tone() -> RecordedTone {
        RecordedTone {
            kind: ToneKind::Afm,
            freqs_hz: vec![CARRIER],
            level: 1.0,
            carrier: Some(0),
        }
    }

    /// A 1 kHz sine at `deviation` Hz on carrier 0, at 48 kHz from sample 0, long enough for
    /// two fields.
    fn drive(deviation: f32) -> ToneDrive {
        let hz = (0..2400)
            .map(|n| deviation * (std::f32::consts::TAU * n as f32 / 48.0).sin())
            .collect();
        let mut d = ToneDrive::new(48_000.0, 0);
        d.push(&Modulation {
            first_sample: 0,
            hz: vec![hz],
        });
        d
    }

    /// The tone (alone) on field `index`.
    fn rf(index: u64, drive: Option<&ToneDrive>) -> Vec<f32> {
        let field = AnalogField::new(AnalogFormat::composite(ColorSystem::Pal, 1), index).unwrap();
        let lines = Lines {
            field: &field,
            spl: SPL,
            head: 0,
        };
        let mut rf = vec![0.0; lines.count() * SPL];
        add_tone(FS, &lines, &tone(), drive, &mut rf);
        rf
    }

    /// |X(f)| of `x` under a Hann window.
    fn level(x: &[f32], f: f64) -> f64 {
        let n = x.len() as f64;
        let (mut re, mut im) = (0.0, 0.0);
        for (i, v) in x.iter().enumerate() {
            let w = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n).cos();
            let a = std::f64::consts::TAU * f * i as f64 / FS;
            re += w * f64::from(*v) * a.cos();
            im -= w * f64::from(*v) * a.sin();
        }
        re.hypot(im)
    }

    #[test]
    fn silence_leaves_the_tone_as_it_was() {
        for index in [0, 1, 7] {
            assert_eq!(rf(index, Some(&drive(0.0))), rf(index, None), "{index}");
        }
    }

    #[test]
    fn the_sound_puts_fm_sidebands_on_the_tone() {
        // β = 0.5: the first sidebands at J1/J0 = 0.258 (−11.8 dB), the second at J2/J0 = 0.033.
        let (plain, driven) = (rf(0, None), rf(0, Some(&drive(500.0))));
        let db = |x: &[f32], k: f64| 20.0 * (level(x, CARRIER + k) / level(x, CARRIER)).log10();
        for k in [-1000.0, 1000.0] {
            let (with, without) = (db(&driven, k), db(&plain, k));
            println!("{k} Hz: {with:.2} dB driven, {without:.1} dB plain");
            assert!((with + 11.76).abs() < 0.3, "{with}");
            assert!(without < -80.0, "{without}");
            assert!((db(&driven, 2.0 * k) + 29.6).abs() < 1.0);
        }
    }

    #[test]
    fn the_modulated_tone_runs_on_across_fields() {
        let d = drive(20_000.0);
        let mut x = rf(0, Some(&d));
        x.extend(rf(1, Some(&d)));
        let mut worst = 0.0f64;
        for (i, v) in x.iter().enumerate() {
            let t = i as f64 / FS;
            let expected = (std::f64::consts::TAU * (CARRIER * t + d.turns(0, t))).sin();
            worst = worst.max((f64::from(*v) - expected).abs());
        }
        assert!(worst < 1e-3, "{worst}");
    }
}
