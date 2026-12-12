//! The Hi-Fi / AFM audio: stereo (or mono) sound frequency-modulated onto carriers that the
//! rotary heads record with the picture, played back by real FM demodulation, so its faults
//! (threshold clicks, head-switching buzz, mistracking noise, muting) come from the channel
//! rather than being imitated. VHS Hi-Fi records the carriers deep with its own heads; Beta
//! Hi-Fi and 8 mm AFM mix them into the video heads' RF.
//!
//! Each generation's chain: the record level (a trim, or the ALC) → the matrix onto the
//! carriers → the compander's encoder → the deviation limiter (a soft clip at the peak
//! deviation) → up to the carriers' complex baseband → FM → the channel (see below) → the
//! carrier band filter → the quadrature discriminator → the deck's hold over the head switch
//! → down to the audio rate → the compander's decoder → the matrix back.
//!
//! **The channel**, per baseband sample: the carrier's level is the AFM level × (1 − d) for
//! tracking error d (in track widths, slanting down the field as the video's does), × the
//! head's mismatch on head 1, × the clog (the video's own clog chain, so audio and picture
//! clog together), × dropouts, and zero for `switch_transient_us` at each head switch. The
//! head sees its neighbouring track's carrier through the azimuth (`overlap + d` of it): the
//! same audio one field earlier, at the same frequency (VHS, 8 mm: co-channel interference)
//! or at the other head's (Beta: 150 kHz away). The read is late by the deck's timing error
//! (the transport's wow, the tension's ramp down each field and head 1's switch skew), a
//! phase of `(carrier + deviation) × delay`: the skew's step at each switch is a click the
//! deck's hold doesn't wholly cover, so it buzzes at the field rate. Then Gaussian noise at
//! the carrier-to-noise ratio, plus the picture's crosstalk as a further noise level.
//!
//! **The mute flag.** A carrier-level detector (the band-filtered envelope, smoothed, with
//! hysteresis) flags where the carrier is lost, so a deck can fall back to the linear track.
//!
//! **Streaming.** As [`crate::linear_audio::LinearAudio`]: state carries across blocks, the
//! fields, the switches and the transport are functions of the absolute sample, the noise and
//! the dropouts are seeded by generation, block and carrier, and a block that doesn't follow
//! the last one restarts the chain. The output is late by [`HiFiAudio::latency`] samples.
//!
//! Not modelled: the drum's line-to-line jitter, the other carriers of the same track (out of
//! each carrier's band on a real deck), and the picture's crosstalk as a signal (only its
//! level).

mod params;
mod rate;

use std::collections::VecDeque;

use mrvs_core::module::Seeder;
use mrvs_core::signal::audio::DBU_VOLTS;
use mrvs_dsp::agc::Agc;
use mrvs_dsp::clip::soft_clip;
use mrvs_dsp::compander::{Compander, CompanderState};
use mrvs_dsp::detector::DetectorState;
use mrvs_dsp::fm::{FmMap, FmModulator};
use mrvs_dsp::iir::{Biquad, Cascade, CascadeState};
use mrvs_dsp::math::{atan2, sin_cos_turns};
use mrvs_dsp::noise::{DropoutState, Dropouts, gaussian_pair};
use mrvs_dsp::transport::Transport;
use mrvs_dsp::{Fir, FirStream};

pub use self::params::{HiFiCarrier, HiFiNr, HiFiTrack, Matrix};
use self::rate::{Decimator, Upsampler};
use crate::linear_audio::AlcSettings;
use crate::track::generation_tag;
use crate::track::impair::{CLOG_GAIN, CLOG_STREAM, Condition, clog_state, transport};

/// Seeder streams ("HN", "HD"): the carrier noise and the dropouts.
const NOISE_STREAM: u32 = 0x484E;
const DROPOUT_STREAM: u32 = 0x4844;

/// The band the carrier-to-noise ratios are given in, Hz.
pub const CN_BAND_HZ: f64 = 30_000.0;
/// The lowest complex-baseband rate, Hz: the audio rate times a whole number reaching it.
const BASEBAND_MIN_HZ: f64 = 768_000.0;
/// The compander's unit level: the peak of a sine at this many dBu (about 10 dB over the
/// line-up level, the decks' maximum level).
const UNIT_DBU: f64 = 10.0;
/// The decks' maximum level, dBu: a sine peaking at the compander's unit level, which the
/// limiter starts to round off not far above.
pub const MAX_LEVEL_DBU: f64 = UNIT_DBU;
/// The encoded level that swings the carrier to its peak deviation (headroom for the
/// pre-emphasis), and the limiter's knee, a share of the peak deviation.
const FULL_DEVIATION: f64 = 0.5;
const LIMIT_KNEE: f32 = 0.15;
/// The filters' stopbands, dB: the deviation's interpolation, the carrier's band filter, and
/// the decimation (which must clear the FM noise rising to the band's edge).
const UP_ATTEN_DB: f64 = 60.0;
const BAND_ATTEN_DB: f64 = 60.0;
const DOWN_ATTEN_DB: f64 = 90.0;
/// How far past the carrier's band (deviation plus audio) the band filter's stopband starts.
const BAND_TRANSITION_HZ: f64 = 100e3;
/// The DC block after the demodulator, Hz.
const DC_HZ: f64 = 5.0;
/// The mute detector: its smoothing, s, and the carrier power it mutes under and unmutes over,
/// dB re nominal.
const MUTE_TAU_S: f64 = 0.001;
const MUTE_ON_DB: f64 = -16.0;
const MUTE_OFF_DB: f64 = -12.0;
/// A dropout's depth (dB below the carrier) and its ramps, s, as the video's.
const DROPOUT_DB: (f64, f64) = (15.0, 40.0);
const DROPOUT_RAMP_S: f64 = 0.1e-6;
/// The ALC's gain range, dB (as the linear track's).
const ALC_GAIN_DB: (f64, f64) = (-30.0, 10.0);

fn from_db(db: f64) -> f64 {
    libm::pow(10.0, db / 20.0)
}

/// The tape's and the deck's condition as the Hi-Fi audio sees it: what it shares with the
/// video's [`Condition`] (see [`HiFiCondition::from_video`]), and its own levels. The default
/// is a perfect deck at nominal level.
#[derive(Debug, Clone, PartialEq)]
pub struct HiFiCondition {
    /// Tracking error, track widths, at the middle of the field, and its slant to the ends.
    pub tracking: f64,
    pub tracking_slant: f64,
    /// The head switch's gap and timing jump, µs.
    pub switch_transient_us: f64,
    pub switch_skew_us: f64,
    /// The transport's timing error, peak µs, and the tension's ramp down each field, µs.
    pub wow_us: f64,
    pub tension_us: f64,
    /// The share of the time head 1 is clogged.
    pub clog: f64,
    /// Dropouts per second and their mean length, µs.
    pub dropouts_per_s: f64,
    pub dropout_us: f64,
    /// The carriers' recorded level against nominal (a factor: 0.5 is −6 dB of C/N).
    pub afm_level: f64,
    /// The manual record level, dB (ignored with the ALC on), and the ALC, if on.
    pub record_level_db: f64,
    pub alc: Option<AlcSettings>,
    /// The picture's crosstalk into the carriers' band, dB re the carrier in [`CN_BAND_HZ`]
    /// (−∞: none beyond the C/N).
    pub video_crosstalk_db: f64,
}

impl Default for HiFiCondition {
    fn default() -> Self {
        HiFiCondition {
            tracking: 0.0,
            tracking_slant: 0.0,
            switch_transient_us: 0.0,
            switch_skew_us: 0.0,
            wow_us: 0.0,
            tension_us: 0.0,
            clog: 0.0,
            dropouts_per_s: 0.0,
            dropout_us: 10.0,
            afm_level: 1.0,
            record_level_db: 0.0,
            alc: None,
            video_crosstalk_db: f64::NEG_INFINITY,
        }
    }
}

impl HiFiCondition {
    /// The deck's mechanics as the video's condition `c` has them, at nominal levels.
    pub fn from_video(c: &Condition) -> HiFiCondition {
        HiFiCondition {
            tracking: c.tracking,
            tracking_slant: c.tracking_slant,
            switch_transient_us: c.switch_transient_us,
            switch_skew_us: c.switch_skew_us,
            wow_us: c.wow_us,
            tension_us: c.tension_us,
            clog: c.clog,
            dropouts_per_s: c.dropouts_per_s,
            dropout_us: c.dropout_us.max(0.1),
            ..HiFiCondition::default()
        }
    }
}

/// What the record side sends to the carriers over a block: each carrier's deviation from its
/// centre, Hz, per audio sample from `first_sample`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Modulation {
    pub first_sample: u64,
    pub hz: Vec<Vec<f32>>,
}

/// A field's length in baseband samples and where field `f` starts.
#[derive(Debug, Clone, Copy)]
struct Fields {
    len: f64,
}

impl Fields {
    fn start(&self, f: u64) -> u64 {
        libm::round(f as f64 * self.len) as u64
    }

    fn of(&self, j: u64) -> u64 {
        let mut f = libm::floor(j as f64 / self.len) as u64;
        while self.start(f + 1) <= j {
            f += 1;
        }
        while f > 0 && self.start(f) > j {
            f -= 1;
        }
        f
    }
}

/// A one-field delay of complex baseband: the neighbouring track.
struct FieldDelay {
    i: Vec<f32>,
    q: Vec<f32>,
    pos: usize,
}

impl FieldDelay {
    fn new(len: usize) -> FieldDelay {
        FieldDelay {
            i: vec![0.0; len.max(1)],
            q: vec![0.0; len.max(1)],
            pos: 0,
        }
    }

    #[inline]
    fn swap(&mut self, i: f32, q: f32) -> (f32, f32) {
        let out = (self.i[self.pos], self.q[self.pos]);
        self.i[self.pos] = i;
        self.q[self.pos] = q;
        self.pos = (self.pos + 1) % self.i.len();
        out
    }
}

/// One carrier's state across blocks.
struct Path {
    encode: CompanderState,
    decode: CompanderState,
    up: Upsampler,
    modulator: FmModulator,
    neighbour: FieldDelay,
    band_i: FirStream,
    band_q: FirStream,
    /// The last band-filtered sample, for the discriminator.
    prev: (f32, f32),
    /// The deck's hold: the last good demodulated value, Hz.
    held: f32,
    down: Decimator,
    dc: CascadeState,
}

/// A deck's Hi-Fi / AFM audio for one generation (see the module docs).
pub struct HiFiAudio {
    track: HiFiTrack,
    condition: HiFiCondition,
    fs: f64,
    /// The baseband's rate and its factor over the audio rate.
    m: usize,
    fs_bb: f64,
    seeder: Seeder,
    tag: u32,
    compander: Compander,
    up_taps: Vec<f32>,
    band: Vec<Fir>,
    down_taps: Vec<f32>,
    dc: Cascade,
    /// The delays in audio samples: interpolation, band filter (plus the discriminator's one
    /// baseband sample), decimation.
    k: (usize, usize, usize),
    fields: Fields,
    transport: Transport,
    noise_sigma: f32,
    dropouts: Dropouts,
    /// The compander's unit level, volts.
    unit_volts: f64,
    record_gain: f32,
    alc: Option<Agc>,
    alc_state: DetectorState,
    paths: Vec<Path>,
    dropout_state: Option<DropoutState>,
    clog_last: Option<(u64, bool)>,
    /// The mute detector's smoothed carrier power, its state, and the delay aligning it with
    /// the audio.
    mute_level: f64,
    muted: bool,
    mute_delay: VecDeque<bool>,
    next: Option<u64>,
    modulation: Modulation,
    mute: Vec<bool>,
    // Scratch.
    sig: Vec<Vec<f32>>,
    tmp: Vec<f32>,
    gain: Vec<f32>,
    dev_bb: Vec<f32>,
    zi: Vec<f32>,
    zq: Vec<f32>,
    env: Vec<f32>,
    shape: Vec<f32>,
    power: Vec<f64>,
}

impl HiFiAudio {
    /// The track `track` in `condition` at sample rate `fs`, for generation `generation` of a
    /// node seeded by `seeder` (the same seeder and generation the video engine is given).
    pub fn new(
        track: &HiFiTrack,
        condition: &HiFiCondition,
        fs: f64,
        seeder: &Seeder,
        generation: u32,
    ) -> HiFiAudio {
        let tag = generation_tag(generation);
        let m = (BASEBAND_MIN_HZ / fs).ceil().max(4.0) as usize;
        let fs_bb = fs * m as f64;
        let band_hz = track.band_hz.min(0.42 * fs);

        // The deviation's interpolation and the decimation: flat to the band, the stopband
        // where the band's image (or alias) would land.
        let transition = (fs - 2.0 * band_hz).max(0.04 * fs);
        let cutoff = band_hz + transition / 2.0;
        let ki = rate::half_spans(m, 1, UP_ATTEN_DB, transition, fs_bb);
        let kd = rate::half_spans(m, 1, DOWN_ATTEN_DB, transition, fs_bb);
        let up_taps = rate::lowpass(fs_bb, cutoff, 2 * m * ki + 1, UP_ATTEN_DB);
        let down_taps = rate::lowpass(fs_bb, cutoff, 2 * m * kd + 1, DOWN_ATTEN_DB);
        // The carrier band filters: 2·m·k − 1 taps, so with the discriminator's sample the
        // delay is whole audio samples.
        let widest = track
            .carriers
            .iter()
            .map(|c| c.deviation_hz)
            .fold(0.0, f64::max);
        let band_transition = BAND_TRANSITION_HZ.min(0.95 * fs_bb / 2.0 - widest - band_hz);
        let kc = rate::half_spans(m, -1, BAND_ATTEN_DB, band_transition, fs_bb);
        let band = track
            .carriers
            .iter()
            .map(|c| {
                let pass = c.deviation_hz + band_hz;
                Fir::from_taps(rate::lowpass(
                    fs_bb,
                    pass + band_transition / 2.0,
                    2 * m * kc - 1,
                    BAND_ATTEN_DB,
                ))
            })
            .collect();

        // The noise: the C/N (and the picture's crosstalk) over the baseband, per component.
        let n0 = (libm::pow(10.0, -track.cn_db / 10.0)
            + libm::pow(10.0, condition.video_crosstalk_db / 10.0))
            / CN_BAND_HZ;
        let noise_sigma = libm::sqrt(n0 * fs_bb / 2.0) as f32;

        let compander = match track.nr {
            HiFiNr::Hifi => Compander::hifi(fs),
            HiFiNr::EightMm => Compander::afm_8mm(fs),
        };
        let unit_volts = std::f64::consts::SQRT_2 * DBU_VOLTS * from_db(UNIT_DBU);
        let alc = condition.alc.map(|a| {
            Agc::new(
                fs,
                a.attack_s,
                a.release_s,
                unit_volts * from_db(a.target_db),
                ALC_GAIN_DB,
            )
        });
        let record_gain = if alc.is_some() {
            1.0
        } else {
            from_db(condition.record_level_db) as f32
        };
        let alc_state = alc
            .as_ref()
            .map_or_else(DetectorState::default, Agc::unity_state);
        let channels = track.carriers.len();
        HiFiAudio {
            track: track.clone(),
            condition: condition.clone(),
            fs,
            m,
            fs_bb,
            seeder: *seeder,
            tag,
            compander,
            up_taps,
            band,
            down_taps,
            dc: Cascade::new(vec![Biquad::highpass(
                fs,
                DC_HZ,
                std::f64::consts::FRAC_1_SQRT_2,
            )]),
            k: (ki, kc, kd),
            fields: Fields {
                len: fs_bb / track.field_hz,
            },
            transport: transport(seeder, tag),
            noise_sigma,
            dropouts: Dropouts {
                rate_hz: condition.dropouts_per_s,
                mean_len_s: condition.dropout_us * 1e-6,
                depth_db: DROPOUT_DB,
                ramp_s: DROPOUT_RAMP_S,
            },
            unit_volts,
            record_gain,
            alc,
            alc_state,
            paths: Vec::new(),
            dropout_state: None,
            clog_last: None,
            mute_level: 1.0,
            muted: false,
            mute_delay: VecDeque::new(),
            next: None,
            modulation: Modulation::default(),
            mute: Vec::new(),
            sig: vec![Vec::new(); channels],
            tmp: Vec::new(),
            gain: Vec::new(),
            dev_bb: Vec::new(),
            zi: Vec::new(),
            zq: Vec::new(),
            env: Vec::new(),
            shape: Vec::new(),
            power: Vec::new(),
        }
    }

    pub fn track(&self) -> &HiFiTrack {
        &self.track
    }

    /// The transport the timing error follows (the video's for the same generation).
    pub fn transport(&self) -> &Transport {
        &self.transport
    }

    /// How late the output is, samples.
    pub fn latency(&self) -> usize {
        self.k.0 + self.k.1 + self.k.2
    }

    /// The record side's carrier deviations over the last block.
    pub fn modulation(&self) -> &Modulation {
        &self.modulation
    }

    /// Where the carrier was lost over the last block's output, per sample.
    pub fn mute(&self) -> &[bool] {
        &self.mute
    }

    /// The deviation per encoded unit, Hz, of carrier `c`.
    fn hz_per_unit(&self, c: usize) -> f64 {
        self.track.carriers[c].deviation_hz / FULL_DEVIATION
    }

    fn restart(&mut self) {
        let field_len = libm::round(self.fields.len) as usize;
        self.paths = self
            .band
            .iter()
            .map(|band| Path {
                encode: self.compander.state(),
                decode: self.compander.state(),
                up: Upsampler::new(self.m, &self.up_taps),
                modulator: FmModulator::new(self.fs_bb, FmMap::new((0.0, 0.0), (1.0, 1.0))),
                neighbour: FieldDelay::new(field_len),
                band_i: FirStream::new(band),
                band_q: FirStream::new(band),
                prev: (1.0, 0.0),
                held: 0.0,
                down: Decimator::new(self.m, &self.down_taps),
                dc: self.dc.state(),
            })
            .collect();
        self.dropout_state = None;
        self.clog_last = None;
        self.alc_state = self
            .alc
            .as_ref()
            .map_or_else(DetectorState::default, Agc::unity_state);
        self.mute_level = 1.0;
        self.muted = false;
        self.mute_delay = std::iter::repeat_n(false, self.k.2).collect();
    }

    /// Records and plays back block `block_index`, starting at sample `first_sample`: one buffer
    /// per channel ([`HiFiTrack::channels`]), replaced by what the deck plays.
    pub fn process(&mut self, block_index: u64, first_sample: u64, tracks: &mut [Vec<f32>]) {
        assert_eq!(tracks.len(), self.track.channels(), "a buffer per channel");
        let len = tracks.first().map_or(0, Vec::len);
        assert!(
            tracks.iter().all(|t| t.len() == len),
            "channels of one length"
        );
        if self.next != Some(first_sample) {
            self.restart();
        }
        self.next = Some(first_sample + len as u64);

        self.record_level(tracks, len);

        // The matrix onto the carriers, in the compander's units.
        let to_units = (1.0 / self.unit_volts) as f32;
        for (c, sig) in self.sig.iter_mut().enumerate() {
            sig.clear();
            match (self.track.matrix, c) {
                (Matrix::SumDifference, 0) => sig.extend(
                    tracks[0]
                        .iter()
                        .zip(&tracks[1])
                        .map(|(l, r)| 0.5 * (l + r) * to_units),
                ),
                (Matrix::SumDifference, _) => sig.extend(
                    tracks[0]
                        .iter()
                        .zip(&tracks[1])
                        .map(|(l, r)| 0.5 * (l - r) * to_units),
                ),
                _ => sig.extend(tracks[c].iter().map(|x| x * to_units)),
            }
        }

        // Encode, then the deviation and its limiter: the record side's drive.
        self.modulation.first_sample = first_sample;
        self.modulation.hz.resize(self.sig.len(), Vec::new());
        for c in 0..self.sig.len() {
            let path = &mut self.paths[c];
            self.tmp.clear();
            self.tmp.extend_from_slice(&self.sig[c]);
            self.compander
                .encode(&mut path.encode, &self.tmp, &mut self.sig[c]);
            let k = self.hz_per_unit(c) as f32;
            let dev = self.track.carriers[c].deviation_hz as f32;
            let hz = &mut self.modulation.hz[c];
            hz.clear();
            hz.extend(
                self.sig[c]
                    .iter()
                    .map(|e| soft_clip(e * k, -dev, dev, LIMIT_KNEE * dev)),
            );
        }

        // The block's baseband: the dropouts (one envelope for every carrier: a hole in the
        // tape) and the transport's timing error.
        let n_bb = len * self.m;
        let first_bb = first_sample * self.m as u64;
        self.env.clear();
        self.env.resize(n_bb, 1.0);
        if self.dropouts.rate_hz > 0.0 {
            let mut rng = self
                .seeder
                .stream(DROPOUT_STREAM | self.tag)
                .rng(block_index, 0);
            let state = self
                .dropout_state
                .get_or_insert_with(|| self.dropouts.start(&mut rng, self.fs_bb));
            self.dropouts
                .envelope(&mut rng, self.fs_bb, state, &mut self.env);
        }
        self.shape.clear();
        if self.condition.wow_us != 0.0 {
            let wow = self.condition.wow_us * 1e-6;
            self.shape.extend((0..=len).map(|n| {
                (wow * self
                    .transport
                    .shape((first_sample + n as u64) as f64 / self.fs)) as f32
            }));
        }

        self.power.clear();
        self.power.resize(len, f64::INFINITY);
        let mut out = vec![Vec::new(); self.sig.len()];
        for (c, out) in out.iter_mut().enumerate() {
            self.carrier(c, block_index, first_bb, n_bb, len);
            // Decode, in the compander's units.
            let units = (1.0 / self.hz_per_unit(c)) as f32;
            let path = &mut self.paths[c];
            out.resize(len, 0.0);
            path.down.process(&self.dev_bb, out);
            out.iter_mut().for_each(|v| *v *= units);
            self.tmp.clear();
            self.tmp.extend_from_slice(out);
            self.dc.process(&mut path.dc, &self.tmp, out);
            self.tmp.clear();
            self.tmp.extend_from_slice(out);
            self.compander.decode(&mut path.decode, &self.tmp, out);
        }

        // The matrix back, in volts.
        let volts = self.unit_volts as f32;
        match self.track.matrix {
            Matrix::SumDifference => {
                for n in 0..len {
                    let (s, d) = (out[0][n], out[1][n]);
                    tracks[0][n] = (s + d) * volts;
                    tracks[1][n] = (s - d) * volts;
                }
            }
            _ => {
                for (t, o) in tracks.iter_mut().zip(&out) {
                    t.iter_mut().zip(o).for_each(|(t, o)| *t = o * volts);
                }
            }
        }

        // The mute flag, from the weakest carrier.
        let alpha = 1.0 - libm::exp(-1.0 / (MUTE_TAU_S * self.fs));
        let (on, off) = (
            libm::pow(10.0, MUTE_ON_DB / 10.0),
            libm::pow(10.0, MUTE_OFF_DB / 10.0),
        );
        self.mute.clear();
        for &p in &self.power {
            self.mute_level += alpha * (p - self.mute_level);
            if self.muted && self.mute_level > off {
                self.muted = false;
            } else if !self.muted && self.mute_level < on {
                self.muted = true;
            }
            self.mute_delay.push_back(self.muted);
            self.mute.push(self.mute_delay.pop_front().unwrap_or(false));
        }
    }

    /// The record level: the ALC's gain from the loudest channel (linked), or the trim.
    fn record_level(&mut self, tracks: &mut [Vec<f32>], len: usize) {
        if let Some(alc) = &self.alc {
            self.tmp.clear();
            self.tmp.resize(len, 0.0);
            for t in tracks.iter() {
                self.tmp
                    .iter_mut()
                    .zip(t)
                    .for_each(|(m, x)| *m = m.max(x.abs()));
            }
            self.gain.resize(len, 0.0);
            alc.gains(&mut self.alc_state, &self.tmp, &mut self.gain);
            for t in tracks.iter_mut() {
                t.iter_mut().zip(&self.gain).for_each(|(x, g)| *x *= g);
            }
        } else if self.record_gain != 1.0 {
            let g = self.record_gain;
            tracks
                .iter_mut()
                .for_each(|t| t.iter_mut().for_each(|x| *x *= g));
        }
    }

    /// Carrier `c` over the block's `n_bb` baseband samples from `first_bb`: modulated, through
    /// the channel and demodulated, into `dev_bb` (Hz); its band-filtered power per audio
    /// sample goes into `power` (the lowest of the carriers').
    fn carrier(&mut self, c: usize, block_index: u64, first_bb: u64, n_bb: usize, len: usize) {
        let m = self.m;
        let carrier = self.track.carriers[c];
        let cond = &self.condition;
        let path = &mut self.paths[c];

        // Up to baseband and FM.
        self.dev_bb.resize(n_bb, 0.0);
        path.up
            .process(&self.modulation.hz[c], &mut self.dev_bb[..n_bb]);
        self.zi.resize(n_bb, 0.0);
        self.zq.resize(n_bb, 0.0);
        path.modulator
            .modulate_iq(&self.dev_bb, &mut self.zi, &mut self.zq);

        // The channel.
        let mut rng = self
            .seeder
            .stream(NOISE_STREAM | self.tag)
            .rng(block_index, c as u32);
        let clog_stream = self.seeder.stream(CLOG_STREAM | self.tag);
        let afm = cond.afm_level as f32;
        let mismatch = from_db(-self.track.head_mismatch_db) as f32;
        let azimuth = from_db(self.track.azimuth_db);
        let gap = libm::round(cond.switch_transient_us * 1e-6 * self.fs_bb) as u64;
        let (skew, tension) = (cond.switch_skew_us * 1e-6, cond.tension_us * 1e-6);
        let mut field = u64::MAX;
        let (mut start, mut field_len, mut head, mut clog) = (0u64, 1.0f64, 0usize, 1.0f32);
        for j in 0..n_bb {
            let abs = first_bb + j as u64;
            if field == u64::MAX || abs >= start + field_len as u64 {
                field = self.fields.of(abs);
                start = self.fields.start(field);
                field_len = (self.fields.start(field + 1) - start) as f64;
                head = (field % 2) as usize;
                clog = if head == 1
                    && clog_state(
                        cond.clog,
                        self.track.field_hz,
                        &clog_stream,
                        &mut self.clog_last,
                        field,
                    ) {
                    CLOG_GAIN
                } else {
                    1.0
                };
            }
            let into = abs - start;
            let pos = into as f64 / field_len;
            let d = (cond.tracking + cond.tracking_slant * (2.0 * pos - 1.0))
                .abs()
                .min(1.0);
            let mut g = afm * clog * self.env[j];
            if head == 1 {
                g *= mismatch;
            }
            if into < gap {
                g = 0.0;
            }
            let own = g * (1.0 - d) as f32;
            let near = g * ((self.track.overlap + d) * azimuth) as f32;
            // The read's delay: the transport, the tension's ramp, head 1's skew.
            let mut tau = tension * (pos - 0.5);
            if head == 1 {
                tau += skew;
            }
            if !self.shape.is_empty() {
                let n = j / m;
                let frac = (j % m) as f32 / m as f32;
                tau += f64::from(self.shape[n] + (self.shape[n + 1] - self.shape[n]) * frac);
            }
            let hz = carrier.hz[head];
            let theta = -(hz + f64::from(self.dev_bb[j])) * tau;
            let (s, co) = sin_cos_turns(theta.rem_euclid(1.0) as f32);
            let (zi, zq) = (self.zi[j], self.zq[j]);
            let (ni, nq) = path.neighbour.swap(zi, zq);
            // The neighbour's carrier: the other head's frequency.
            let offset = carrier.hz[1 - head] - hz;
            let (ni, nq) = if offset != 0.0 {
                let (os, oc) =
                    sin_cos_turns((abs as f64 * offset / self.fs_bb).rem_euclid(1.0) as f32);
                (ni * oc - nq * os, ni * os + nq * oc)
            } else {
                (ni, nq)
            };
            let ri = own * zi + near * ni;
            let rq = own * zq + near * nq;
            let (wi, wq) = gaussian_pair(&mut rng);
            self.zi[j] = ri * co - rq * s + wi * self.noise_sigma;
            self.zq[j] = ri * s + rq * co + wq * self.noise_sigma;
        }

        // The carrier's band filter, its power, the discriminator and the deck's hold over
        // the switch gap (the gap's core, after the band filter's delay: its skirts leak).
        self.tmp.clear();
        self.tmp.extend_from_slice(&self.zi);
        path.band_i.process(&self.tmp, &mut self.zi);
        self.tmp.clear();
        self.tmp.extend_from_slice(&self.zq);
        path.band_q.process(&self.tmp, &mut self.zq);
        for (n, p) in self.power.iter_mut().enumerate().take(len) {
            let s: f64 = (n * m..(n + 1) * m)
                .map(|j| f64::from(self.zi[j] * self.zi[j] + self.zq[j] * self.zq[j]))
                .sum();
            *p = p.min(s / m as f64);
        }
        let band_delay = (m * self.k.1 - 1) as u64;
        let scale = (self.fs_bb / std::f64::consts::TAU) as f32;
        let mut field = u64::MAX;
        let mut start = 0u64;
        for j in 0..n_bb {
            let (i, q) = (self.zi[j], self.zq[j]);
            let (pi, pq) = path.prev;
            path.prev = (i, q);
            let f = atan2(q * pi - i * pq, i * pi + q * pq) * scale;
            let abs = first_bb + j as u64;
            let hold = gap > 0 && abs > band_delay && {
                let at = abs - band_delay - 1;
                if field == u64::MAX || at < start || at >= self.fields.start(field + 1) {
                    field = self.fields.of(at);
                    start = self.fields.start(field);
                }
                at - start < gap
            };
            if hold {
                self.dev_bb[j] = path.held;
            } else {
                path.held = f;
                self.dev_bb[j] = f;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::track::impair::Impairments;
    use mrvs_core::graph::NodeId;

    #[test]
    fn timing_follows_the_video_transport() {
        let seeder = Seeder::new(3, NodeId(2));
        let audio = HiFiAudio::new(
            &HiFiTrack::vhs(525),
            &HiFiCondition::default(),
            48_000.0,
            &seeder,
            2,
        );
        let video = Impairments::new(
            &Condition::default(),
            14.318e6,
            910,
            525,
            40.0,
            6.5,
            generation_tag(2),
        )
        .transport(&seeder);
        for k in 0..40 {
            let t = f64::from(k) * 0.173;
            assert_eq!(audio.transport().shape(t), video.shape(t), "{t}");
        }
    }

    #[test]
    fn fields_tile_the_samples() {
        let fields = Fields {
            len: 768_000.0 / (60_000.0 / 1001.0),
        };
        for j in [0, 1, 12_811, 12_812, 12_813, 1_000_000, 987_654_321] {
            let f = fields.of(j);
            assert!(fields.start(f) <= j && j < fields.start(f + 1), "{j}");
        }
    }

    #[test]
    fn the_matrices_have_their_channels() {
        assert_eq!(HiFiTrack::vhs(625).channels(), 2);
        assert_eq!(HiFiTrack::beta(525).channels(), 2);
        assert_eq!(HiFiTrack::eight_mm(625, true).channels(), 2);
        assert_eq!(HiFiTrack::eight_mm(625, false).channels(), 1);
    }
}
