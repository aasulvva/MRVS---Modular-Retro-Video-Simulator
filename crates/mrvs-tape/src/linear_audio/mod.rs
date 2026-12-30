//! The linear (longitudinal) audio track: what a deck's stationary audio head records along the
//! tape's edge and plays back, run beside the video engine and on the same transport.
//!
//! Each track's chain: the record level (a manual trim, or the automatic level control's gain,
//! one for all tracks so a stereo image holds) → noise reduction's encoder → record equalisation → saturation (the
//! maximum output level at 3% third harmonic) → the head's losses (gap, spacing and azimuth, as
//! wavelengths: the speed sets the top end) and the neighbouring track's crosstalk → wow and
//! flutter → hiss → the tape's flaws and edge damage, read through the head's lift off the
//! tape (a spacing loss, so the treble goes and the bass stays; see [`dropout`](self::dropout))
//! → playback equalisation and the electronics' band → the control track's buzz → noise
//! reduction's decoder.
//!
//! **Coupling to the video.** The wow and flutter read the same [`Transport`] shape and phases
//! as the video's time-base error for the same generation, so the two fluctuate together. Their
//! amplitudes stay apart: the audio's is a weighted flutter (the capstan moves the tape past a
//! stationary head), the video's a timing error in µs (the drum and the tension).
//!
//! **Streaming.** State carries across blocks; the transport and the buzz are functions of the
//! absolute sample, and the noise is seeded by generation, block and track, so a render is
//! repeatable. A block that doesn't follow the last one restarts the chain. The output is late by [`LinearAudio::latency`] samples.

mod channel;
mod dropout;
pub mod params;

use mrvs_core::module::Seeder;
use mrvs_core::signal::audio::DBU_VOLTS;
use mrvs_dsp::Fir;
use mrvs_dsp::agc::Agc;
use mrvs_dsp::compander::Compander;
use mrvs_dsp::detector::DetectorState;
use mrvs_dsp::dolby::DOLBY_LEVEL;
use mrvs_dsp::eq::TapeEq;
use mrvs_dsp::iir::{Biquad, Cascade};
use mrvs_dsp::noise::Hum;
use mrvs_dsp::response::FrequencyResponse;
use mrvs_dsp::tape::{Saturation, SpacingLoss};
use mrvs_dsp::transport::{Transport, WowFlutter};

use self::channel::{Channel, Nr, Shared, in_place};
use self::dropout::{EdgeLift, LiftState};
pub use self::params::{AudioHead, Layout, LinearTrack, NoiseReduction, SnrRef};
use crate::track::generation_tag;
use crate::track::impair::transport;

/// Seeder streams ("LH", "LD"): the hiss and the tape's flaws.
const HISS_STREAM: u32 = 0x4C48;
const DROPOUT_STREAM: u32 = 0x4C44;

/// The head-loss filter's length, taps (smooths the curve over about 700 Hz at 48 kHz).
const LOSS_TAPS: usize = 255;
/// The lowest a loss curve goes, dB (the gap's and the azimuth's nulls).
const LOSS_FLOOR_DB: f64 = -80.0;
/// The control track's buzz: harmonics of the frame rate, falling as 1/k.
const BUZZ_HARMONICS: u32 = 40;
/// The spacing loss's filters' length, taps (long enough for a deep lift's bass at EP).
const SPACING_TAPS: usize = 127;
/// The measurement band the hiss is set over, Hz (AES17's).
const NOISE_BAND_HZ: (f64, f64) = (22.0, 22_000.0);
/// The automatic level control's gain range, dB. A consumer deck's ALC is a fixed-gain amp
/// ahead of a limiter: the amp's gain brings a line input at its nominal level (about −8 dBu)
/// up to the target, louder sources are cut (down to +20 dBu), and quieter ones are recorded
/// low. So silence breathes up by at most the amp's gain, and a dub's ALC lifts the last copy's
/// hiss by no more than that (a wider lift compounds over generations into a roar).
const ALC_GAIN_DB: (f64, f64) = (-30.0, 10.0);

/// An automatic level control: its time constants and the peak level it holds, dB re the
/// track's maximum output level.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AlcSettings {
    pub attack_s: f64,
    pub release_s: f64,
    pub target_db: f64,
}

impl AlcSettings {
    /// A consumer deck's ALC: a 10 ms attack, a 2 s release, peaks 4 dB under the maximum
    /// output level.
    pub const TYPICAL: AlcSettings = AlcSettings {
        attack_s: 0.010,
        release_s: 2.0,
        target_db: -4.0,
    };
}

impl Default for AlcSettings {
    fn default() -> Self {
        AlcSettings::TYPICAL
    }
}

/// The tape's and the deck's condition, as the audio track sees it. The default is a perfect
/// deck: no flutter, no azimuth error, no dropouts, the format's noise reduction on.
#[derive(Debug, Clone, PartialEq)]
pub struct AudioCondition {
    /// Weighted peak flutter (a fraction: 0.003 is 0.3%).
    pub flutter: f64,
    /// The playback head's azimuth error against the recording, arc minutes.
    pub azimuth_arcmin: f64,
    /// Flaws at the tape's edge per metre of tape: each lifts it off the audio head for a
    /// moment (see the [`dropout`](self::dropout) module).
    pub edge_flaws_per_m: f64,
    /// Edge damage (the tape module's multiple): a slow, uneven lift off the head.
    pub edge_damage: f64,
    /// Whether the track's noise reduction is used (both ways).
    pub nr: bool,
    /// The manual record level, dB (a trim ahead of the record chain; ignored with ALC on).
    pub record_level_db: f64,
    /// The automatic level control, if on.
    pub alc: Option<AlcSettings>,
}

impl Default for AudioCondition {
    fn default() -> Self {
        AudioCondition {
            flutter: 0.0,
            azimuth_arcmin: 0.0,
            edge_flaws_per_m: 0.0,
            edge_damage: 0.0,
            nr: true,
            record_level_db: 0.0,
            alc: None,
        }
    }
}

/// The ALC's detector at the start of a recording: settled on the target, so the gain starts
/// at unity and a quiet opening breathes up over the release time rather than opening on the
/// full lift.
fn rest(alc: Option<&Agc>) -> DetectorState {
    alc.map_or_else(DetectorState::default, Agc::unity_state)
}

/// The line-up level's peak, volts: a sine at 0 dBu.
fn line_up_peak() -> f64 {
    std::f64::consts::SQRT_2 * DBU_VOLTS
}

fn from_db(db: f64) -> f64 {
    libm::pow(10.0, db / 20.0)
}

/// `sin(πx)/(πx)`.
fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-12 {
        1.0
    } else {
        let px = std::f64::consts::PI * x;
        libm::sin(px) / px
    }
}

/// The losses of `head` reading a track `width_um` wide at `v` (µm/s) with azimuth error
/// `tan_az`, at `f` Hz: gap × spacing × azimuth.
fn head_loss(head: &AudioHead, v_um_s: f64, width_um: f64, tan_az: f64, f: f64) -> f64 {
    let wavelength = v_um_s / f.max(1.0);
    let gap = sinc(head.gap_um / wavelength);
    let spacing = libm::exp(-2.0 * std::f64::consts::PI * head.spacing_um / wavelength);
    let azimuth = sinc(width_um * tan_az / wavelength);
    (gap * spacing * azimuth).abs().max(from_db(LOSS_FLOOR_DB))
}

/// A deck's linear audio track (see the module docs).
pub struct LinearAudio {
    track: LinearTrack,
    shared: Shared,
    nr: Option<Nr>,
    saturation: Saturation,
    crosstalk: f32,
    lift: EdgeLift,
    lift_state: Option<LiftState>,
    lift_um: Vec<f32>,
    buzz: Hum,
    seeder: Seeder,
    tag: u32,
    channels: Vec<Channel>,
    /// The sample the next block should start at.
    next: Option<u64>,
    /// The wow and flutter's fixed delay, samples.
    wow_latency: usize,
    tmp: Vec<f32>,
    env: Vec<f32>,
    /// The record level's trim (a factor; 1: none) and the automatic level control.
    record_gain: f32,
    alc: Option<Agc>,
    /// The ALC's detector, one per deck (linked tracks).
    alc_state: DetectorState,
    gain: Vec<f32>,
}

impl LinearAudio {
    /// The track `track` in `condition` at sample rate `fs`, for generation `generation` of a
    /// node seeded by `seeder` (the same seeder and generation the video engine is given).
    pub fn new(
        track: &LinearTrack,
        condition: &AudioCondition,
        fs: f64,
        seeder: &Seeder,
        generation: u32,
    ) -> LinearAudio {
        let tag = generation_tag(generation);
        let v = track.tape_mm_s * 1e3;
        let width_um = track.track_mm * 1e3;
        let tan_az = libm::tan((condition.azimuth_arcmin / 60.0).to_radians());
        let loss = Fir::from_response(fs, LOSS_TAPS, 60.0, |f| {
            head_loss(&track.head, v, width_um, tan_az, f)
        });
        let q = std::f64::consts::FRAC_1_SQRT_2;
        let band = Cascade::new(vec![
            Biquad::highpass(fs, track.band_hz.0, q),
            Biquad::lowpass(fs, track.band_hz.1.min(0.45 * fs), q),
        ]);
        let record = TapeEq::record(fs, track.time_constants);
        let playback = TapeEq::playback(fs, track.time_constants);

        // The hiss: the head reads the tape's noise through its gap and spacing (not the
        // azimuth: noise has no phase across the track to lose); set so that after playback
        // it is the track's signal-to-noise ratio under a sine at the maximum output level.
        let mol_peak = line_up_peak() * from_db(track.mol_db);
        let noise_shape = |f: f64| head_loss(&track.head, v, width_um, 0.0, f);
        let hiss_spectrum: Vec<(f64, f64)> = (0..=48)
            .map(|k| {
                let f = 10.0 * libm::pow(2.0, f64::from(k) / 4.0);
                (f, 20.0 * libm::log10(noise_shape(f)))
            })
            .take_while(|p| p.0 < fs / 2.0)
            .collect();
        let gain = {
            const N: usize = 4096;
            let (mut total, mut passed) = (0.0, 0.0);
            for k in 1..N {
                let f = k as f64 * fs / (2.0 * N as f64);
                let s = noise_shape(f).powi(2);
                total += s;
                if (NOISE_BAND_HZ.0..=NOISE_BAND_HZ.1).contains(&f) {
                    passed +=
                        s * playback.response(f, fs).norm_sqr() * band.response(f, fs).norm_sqr();
                }
            }
            libm::sqrt(passed / total)
        };
        let hiss_rms = mol_peak / std::f64::consts::SQRT_2 * from_db(-track.snr_db());
        let hiss_sigma = (hiss_rms / gain) as f32;

        let nr = match (condition.nr, track.nr) {
            (false, _) | (_, NoiseReduction::None) => None,
            (true, NoiseReduction::DolbyB) => Some(Compander::dolby_b(fs)),
            (true, NoiseReduction::DolbyC) => Some(Compander::dolby_c(fs)),
        }
        .map(|compander| Nr {
            compander,
            // Dolby level at the line-up level.
            scale: (DOLBY_LEVEL / line_up_peak()) as f32,
        });

        // The buzz: harmonics k at 1/k, scaled to the set's r.m.s.
        let buzz_rms = line_up_peak() / std::f64::consts::SQRT_2 * from_db(track.buzz_db);
        let unit: f64 = (1..=BUZZ_HARMONICS)
            .map(|k| 0.5 / f64::from(k * k))
            .sum::<f64>()
            .sqrt();
        let buzz = Hum {
            mains_hz: track.frame_hz,
            harmonics: (1..=BUZZ_HARMONICS)
                .map(|k| (k, (buzz_rms / unit / f64::from(k)) as f32))
                .collect(),
        };

        let alc = condition.alc.map(|a| {
            Agc::new(
                fs,
                a.attack_s,
                a.release_s,
                mol_peak * from_db(a.target_db),
                ALC_GAIN_DB,
            )
        });
        let record_gain = if alc.is_some() {
            1.0
        } else {
            from_db(condition.record_level_db) as f32
        };

        let lift = EdgeLift::new(
            fs,
            track.tape_mm_s,
            condition.edge_flaws_per_m,
            condition.edge_damage,
        );
        let spacing = lift.active().then(|| {
            SpacingLoss::new(
                fs,
                v,
                track.band_hz.1.min(0.45 * fs),
                lift.max_um(),
                SPACING_TAPS,
            )
        });

        let transport = transport(seeder, tag).with_weighted_flutter(condition.flutter);
        let wow_latency = WowFlutter::new(fs, transport.clone()).latency();
        LinearAudio {
            track: track.clone(),
            shared: Shared {
                fs,
                record,
                playback,
                loss,
                band,
                hiss_sigma,
                hiss_spectrum,
                transport,
                spacing,
            },
            nr,
            saturation: Saturation::new(mol_peak),
            crosstalk: from_db(track.crosstalk_db) as f32,
            lift,
            lift_state: None,
            lift_um: Vec::new(),
            buzz,
            seeder: *seeder,
            tag,
            channels: Vec::new(),
            next: None,
            wow_latency,
            tmp: Vec::new(),
            env: Vec::new(),
            record_gain,
            alc,
            alc_state: rest(alc.as_ref()),
            gain: Vec::new(),
        }
    }

    pub fn track(&self) -> &LinearTrack {
        &self.track
    }

    /// The transport the wow and flutter follow.
    pub fn transport(&self) -> &Transport {
        &self.shared.transport
    }

    /// How late the output is, samples.
    pub fn latency(&self) -> usize {
        self.shared.loss.delay()
            + self.wow_latency
            + self.shared.spacing.as_ref().map_or(0, SpacingLoss::delay)
    }

    /// Records and plays back block `block_index`, starting at sample `first_sample`: one buffer
    /// per track, replaced by what the deck plays.
    pub fn process(&mut self, block_index: u64, first_sample: u64, tracks: &mut [Vec<f32>]) {
        assert_eq!(tracks.len(), self.track.tracks, "a buffer for each track");
        let len = tracks.first().map_or(0, Vec::len);
        assert!(
            tracks.iter().all(|t| t.len() == len),
            "tracks of one length"
        );
        if self.next != Some(first_sample) {
            self.channels = (0..self.track.tracks)
                .map(|_| Channel::new(&self.shared, self.nr.as_ref(), first_sample))
                .collect();
            self.alc_state = rest(self.alc.as_ref());
            self.lift_state = None;
        }
        self.next = Some(first_sample + len as u64);
        let fs = self.shared.fs;
        let tmp = &mut self.tmp;

        // The record level: the ALC's gain, from the loudest track (linked), or the trim.
        if let Some(alc) = &self.alc {
            tmp.clear();
            tmp.resize(len, 0.0);
            for t in tracks.iter() {
                tmp.iter_mut().zip(t).for_each(|(m, x)| *m = m.max(x.abs()));
            }
            self.gain.resize(len, 0.0);
            alc.gains(&mut self.alc_state, tmp, &mut self.gain);
            for t in tracks.iter_mut() {
                t.iter_mut().zip(&self.gain).for_each(|(x, g)| *x *= g);
            }
        } else if self.record_gain != 1.0 {
            let g = self.record_gain;
            tracks
                .iter_mut()
                .for_each(|t| t.iter_mut().for_each(|x| *x *= g));
        }

        // Record: noise reduction, equalisation, saturation; then the head's losses.
        for (buf, ch) in tracks.iter_mut().zip(&mut self.channels) {
            if let (Some(nr), Some(st)) = (&self.nr, &mut ch.encode) {
                buf.iter_mut().for_each(|v| *v *= nr.scale);
                in_place(buf, tmp, |i, o| nr.compander.encode(st, i, o));
                buf.iter_mut().for_each(|v| *v /= nr.scale);
            }
            in_place(buf, tmp, |i, o| {
                self.shared.record.process(&mut ch.record, i, o)
            });
            self.saturation.apply(buf);
            in_place(buf, tmp, |i, o| ch.loss.process(i, o));
        }
        // Each head reads a little of its neighbour.
        if let [a, b] = tracks {
            for (x, y) in a.iter_mut().zip(b.iter_mut()) {
                let (xa, xb) = (*x, *y);
                *x = xa + self.crosstalk * xb;
                *y = xb + self.crosstalk * xa;
            }
        }
        // The head's lift off the tape, the same for every track (a flaw spans them all).
        if self.shared.spacing.is_some() {
            let mut rng = self
                .seeder
                .stream(DROPOUT_STREAM | self.tag)
                .rng(block_index, 0);
            let state = self
                .lift_state
                .get_or_insert_with(|| self.lift.start(&mut rng));
            self.lift_um.resize(len, 0.0);
            self.env.resize(len, 1.0);
            self.lift
                .fill(&mut rng, state, &mut self.lift_um, &mut self.env);
        }
        // Play back: the head reads the tape's hiss through the same lift as the signal.
        for (c, (buf, ch)) in tracks.iter_mut().zip(&mut self.channels).enumerate() {
            in_place(buf, tmp, |i, o| ch.wow.process(i, o));
            let mut rng = self
                .seeder
                .stream(HISS_STREAM | self.tag)
                .rng(block_index, c as u32);
            ch.hiss.add(&mut rng, buf);
            if let (Some(spacing), Some(st)) = (&self.shared.spacing, &mut ch.spacing) {
                in_place(buf, tmp, |i, o| spacing.process(st, i, &self.lift_um, o));
                buf.iter_mut().zip(&self.env).for_each(|(v, g)| *v *= g);
            }
            in_place(buf, tmp, |i, o| {
                self.shared.playback.process(&mut ch.playback, i, o);
            });
            in_place(buf, tmp, |i, o| {
                self.shared.band.process(&mut ch.band, i, o)
            });
            self.buzz.add(fs, first_sample, buf);
            if let (Some(nr), Some(st)) = (&self.nr, &mut ch.decode) {
                buf.iter_mut().for_each(|v| *v *= nr.scale);
                in_place(buf, tmp, |i, o| nr.compander.decode(st, i, o));
                buf.iter_mut().for_each(|v| *v /= nr.scale);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::track::impair::{Condition, Impairments};
    use mrvs_core::graph::NodeId;

    #[test]
    fn audio_follows_the_video_transport() {
        let seeder = Seeder::new(3, NodeId(2));
        let speed = crate::formats::vhs::vhs(525, None, false)
            .expect("VHS")
            .speeds[0]
            .clone();
        let track = LinearTrack::vhs(525, &speed, Layout::Mono);
        let condition = AudioCondition {
            flutter: 0.003,
            ..AudioCondition::default()
        };
        let video = |generation| {
            Impairments::new(
                &Condition::default(),
                14.318e6,
                910,
                525,
                40.0,
                6.5,
                generation_tag(generation),
            )
            .transport(&seeder)
        };
        let audio = LinearAudio::new(&track, &condition, 48_000.0, &seeder, 2);
        let times = (0..40).map(|k| f64::from(k) * 0.173);
        for t in times.clone() {
            assert_eq!(audio.transport().shape(t), video(2).shape(t), "{t}");
        }
        // Another generation's deck has its own phases.
        assert!(
            times
                .clone()
                .any(|t| audio.transport().shape(t) != video(1).shape(t))
        );
        assert!((audio.transport().weighted_flutter() - 0.003).abs() < 1e-12);
    }
}
