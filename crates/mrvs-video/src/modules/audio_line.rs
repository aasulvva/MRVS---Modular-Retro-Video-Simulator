//! `signal.audio_line` (#98): the analog audio cable between two machines, the audio counterpart
//! of the video links. A consumer (−10 dBV) or professional (+4 dBu) output into either kind of
//! input, with a trim and the input's clip point; a channel inverted, capacitive crosstalk, the
//! two sides summed to mono (SCART into a mono set, an RF modulator's input) or one taken alone;
//! the coupling's low cut and the cable's high cut; noise, mains hum and a ground loop's buzz.
//!
//! The stages run in that order, and every level is as read at the receiving input, so the meters
//! read the settings back: `snr_db` and `hum_db` are below line-up (0 dBu), the noise in the
//! meters' 22 Hz–22 kHz band. Each stage is skipped when it is neutral, so the default settings
//! copy the blocks. The filters run sample by sample across blocks; the hum's phase counts from
//! the stream's first sample, and the noise is seeded by block and channel.

use std::sync::Arc;

use mrvs_core::module::{
    Category, Context, EnumOption, Macro, Module, ModuleDescriptor, ModuleError, Outputs,
    ParamSpec, ParamValue, Params, PortSpec, Ports, Preset, Unit, hint, levels, row,
};
use mrvs_core::signal::audio::dbu_to_volts;
use mrvs_core::signal::{
    AnalogAudioFormat, AudioBlock, AudioClock, ChannelLayout, Signal, SignalFormat, SignalKind,
};
use mrvs_dsp::clip::soft_clip;
use mrvs_dsp::iir::{Biquad, Cascade, CascadeState, analog::Section};
use mrvs_dsp::noise::{Hum, white_gaussian};

use super::opt;
use super::settings::{choice, float};

pub const TYPE_ID: &str = "signal.audio_line";

/// A consumer output's nominal level, −10 dBV, in dBu.
pub const CONSUMER_DBU: f64 = -7.78;
/// A professional output's nominal level, in dBu.
pub const PRO_DBU: f64 = 4.0;

/// Where the capacitive crosstalk's rise flattens off, in Hz: above the audio band, so it rises
/// 6 dB an octave through it.
const CROSSTALK_CORNER_HZ: f64 = 20_000.0;
/// The frequency the crosstalk is set at, in Hz.
const CROSSTALK_AT_HZ: f64 = 1000.0;
/// The meters' band, in Hz (AES17), which the noise level is read in.
const BAND_HZ: (f64, f64) = (22.0, 22_000.0);
/// How far below the clip point the soft clip starts to bend, in dB.
const KNEE_DB: f64 = 1.0;

const LEVELS: &[EnumOption] = &[
    opt("pro", "Professional (+4 dBu)"),
    opt("consumer", "Consumer (−10 dBV)"),
];

const POLARITIES: &[EnumOption] = &[
    opt("normal", "Normal"),
    opt("left", "Left inverted"),
    opt("right", "Right inverted"),
    opt("both", "Both inverted"),
];

const CHANNELS: &[EnumOption] = &[
    opt("stereo", "As they come"),
    opt("mono_sum", "Mono: left and right summed"),
    opt("left", "Mono: left only"),
    opt("right", "Mono: right only"),
];

const HUM_KINDS: &[EnumOption] = &[
    opt("hum", "Hum (mains, weak harmonics)"),
    opt("buzz", "Buzz (ground loop, harmonics to ~1 kHz)"),
];

const MAINS: &[EnumOption] = &[
    opt("auto", "Auto (50 Hz at 25 and 50 units/s, else 60 Hz)"),
    opt("50", "50 Hz"),
    opt("60", "60 Hz"),
];

fn params() -> Vec<ParamSpec> {
    let mut p = vec![
        choice(
            "send",
            "Send level",
            "The sending machine's output: professional gear sends line-up at +4 dBu, consumer \
             gear at −10 dBV (−7.8 dBu).",
            "Levels",
            LEVELS,
            "pro",
        ),
        choice(
            "receive",
            "Receive level",
            "The receiving input's nominal level. A professional output into a consumer input \
             arrives 11.8 dB hot; the other way round, 11.8 dB quiet.",
            "Levels",
            LEVELS,
            "pro",
        ),
        float(
            "gain_db",
            "Gain",
            "A trim on top of the levels' mismatch: a fader or input gain misset.",
            "Levels",
            (-24.0, 24.0, Unit::Db),
            0.0,
        ),
        float(
            "headroom_db",
            "Headroom",
            "Where the receiving input clips, above line-up (0 dBu); a soft clip. 0: it doesn't.",
            "Levels",
            (0.0, 40.0, Unit::Db),
            0.0,
        ),
        choice(
            "polarity",
            "Polarity",
            "A channel inverted, as a balanced lead with pins 2 and 3 swapped at one end. A mono \
             input is inverted by any of them.",
            "Wiring",
            POLARITIES,
            "normal",
        ),
        float(
            "crosstalk_db",
            "Crosstalk",
            "Separation between the channels at 1 kHz; capacitive, so it worsens 6 dB an octave \
             upwards. Stereo only. 0: none.",
            "Wiring",
            (0.0, 100.0, Unit::Db),
            0.0,
        ),
        choice(
            "channels",
            "Channels",
            "Stereo as it comes, or one mono channel: left and right summed at half each (a \
             centred sound keeps its level), as SCART into a mono set or an RF modulator's \
             input does, or one side alone.",
            "Wiring",
            CHANNELS,
            "stereo",
        ),
        float(
            "low_cut_hz",
            "Low cut",
            "A coupling capacitor or transformer: a first-order high-pass, −3 dB here. 0: none.",
            "Errors",
            (0.0, 200.0, Unit::Hz),
            0.0,
        ),
        float(
            "high_cut_hz",
            "High cut",
            "The sending output's impedance into the cable's capacitance: a first-order \
             low-pass, −3 dB here. 0: none.",
            "Errors",
            (0.0, 40_000.0, Unit::Hz),
            0.0,
        ),
        float(
            "snr_db",
            "Noise",
            "Noise below line-up (0 dBu), unweighted in the 22 Hz–22 kHz band. 0: none.",
            "Errors",
            (0.0, 120.0, Unit::Db),
            0.0,
        ),
        float(
            "hum_db",
            "Hum",
            "Hum below line-up (0 dBu), r.m.s., all harmonics together. 0: none.",
            "Errors",
            (0.0, 120.0, Unit::Db),
            0.0,
        ),
        choice(
            "hum_kind",
            "Hum kind",
            "Hum: the mains frequency with weak harmonics, from a transformer's field. Buzz: a \
             ground loop's rich series of harmonics up to about 1 kHz.",
            "Errors",
            HUM_KINDS,
            "hum",
        ),
        choice(
            "mains",
            "Mains",
            "The mains frequency of the hum.",
            "Errors",
            MAINS,
            "auto",
        ),
    ];
    hint(&mut p, &["gain_db"], |s| {
        s.typical(-12.0, 12.0)
            .looks_like(
                "Louder or quieter by as many dB; too loud, it clips at the input's headroom.",
            )
            .cause("An input gain or fader misset, or a level matched by ear.")
            .guide(&[
                (
                    -12.0,
                    "much too quiet: the noise and hum come up when it is turned up",
                ),
                (-6.0, "noticeably quiet"),
                (0.0, "as sent"),
                (6.0, "noticeably loud: peaks clip on a tight input"),
                (12.0, "much too loud: clips on every peak"),
            ])
    });
    hint(&mut p, &["headroom_db"], |s| {
        s.special(0.0, "no clipping")
            .typical(8.0, 24.0)
            .looks_like(
                "Peaks above it flattened: a harsh, crackling distortion on loud passages, \
                 continuous when the level is well over.",
            )
            .cause(
                "The receiving input's largest signal: professional inputs take +24 dBu or so, \
                 consumer ones a few dB over their nominal −10 dBV.",
            )
            .guide(&[
                (6.0, "clips a little above line-up: loud passages crackle"),
                (
                    12.0,
                    "a consumer input: a hot professional feed clips on peaks",
                ),
                (18.0, "comfortable: only overload reaches it"),
                (24.0, "a professional input: clips only far over"),
            ])
    });
    hint(&mut p, &["polarity"], |s| {
        s.looks_like(
            "Stereo sounds wide and hollow, the centre gone vague; summed to mono, the centre \
             cancels and only the sides are left, thin.",
        )
        .cause("A balanced lead wired with pins 2 and 3 swapped at one end.")
    });
    hint(&mut p, &["crosstalk_db"], |s| {
        s.special(0.0, "none")
            .typical(40.0, 90.0)
            .looks_like(
                "The stereo image narrows; one channel faintly heard in the other, its treble \
                 most of all.",
            )
            .cause(
                "Capacitance between the conductors of a shared cable or connector, as in \
                 SCART and multicore leads.",
            )
            .guide(&[
                (30.0, "the image clearly narrowed"),
                (50.0, "a cheap lead: audible on a hard-panned sound"),
                (70.0, "ordinary: hard to hear"),
                (90.0, "studio wiring: inaudible"),
            ])
    });
    hint(&mut p, &["low_cut_hz"], |s| {
        s.special(0.0, "none")
            .typical(5.0, 50.0)
            .looks_like("Thinner bass, the lowest notes and the hum's fundamental fainter.")
            .cause(
                "A coupling capacitor too small for the input's impedance, or a small line \
                 transformer.",
            )
            .guide(&[
                (5.0, "inaudible"),
                (20.0, "the deepest bass a little lighter"),
                (50.0, "thin bass"),
                (150.0, "tinny: like a small radio"),
            ])
    });
    hint(&mut p, &["high_cut_hz"], |s| {
        s.special(0.0, "none")
            .typical(8000.0, 30_000.0)
            .looks_like("Duller treble: cymbals and sibilants softened, then muffled.")
            .cause(
                "A high-impedance output driving a long cable: its capacitance and the output's \
                 resistance make a low-pass.",
            )
            .guide(&[
                (4000.0, "muffled, like AM radio"),
                (8000.0, "dull: the air gone"),
                (15_000.0, "a little soft at the very top"),
                (30_000.0, "inaudible"),
            ])
    });
    hint(&mut p, &["snr_db"], |s| {
        s.special(0.0, "no noise")
            .typical(60.0, 100.0)
            .looks_like("A steady hiss under the sound, heard in quiet passages.")
            .cause(
                "The sending output's and the receiving input's own noise, and a level set too \
                 low on a long run.",
            )
            .guide(&[
                (40.0, "a loud hiss under everything"),
                (60.0, "a hiss heard in quiet passages"),
                (80.0, "faint, heard only turned up"),
                (100.0, "inaudible"),
            ])
    });
    hint(&mut p, &["hum_db"], |s| {
        s.special(0.0, "no hum")
            .typical(50.0, 100.0)
            .looks_like(
                "A steady low hum at the mains frequency, or with `buzz` a harsh buzz, under \
                 everything and loudest in silence.",
            )
            .cause(
                "A ground loop between machines plugged into different sockets, an unbalanced \
                 lead near a mains transformer, or a broken screen.",
            )
            .guide(&[
                (40.0, "loud: obvious all the time"),
                (60.0, "clear in quiet passages"),
                (80.0, "faint, heard turned up"),
                (100.0, "inaudible"),
            ])
    });
    p
}

fn presets() -> Vec<Preset> {
    let f = ParamValue::Float;
    let e = |id: &str| ParamValue::Enum(id.into());
    vec![
        Preset {
            id: "pro_into_consumer",
            name: "Pro into consumer",
            description: "A +4 dBu output into a −10 dBV input: 11.8 dB too hot, the peaks \
                          clipping on the consumer input.",
            values: vec![
                ("send", e("pro")),
                ("receive", e("consumer")),
                ("headroom_db", f(14.0)),
            ],
        },
        Preset {
            id: "consumer_into_pro",
            name: "Consumer into pro",
            description: "A −10 dBV output into a +4 dBu input: 11.8 dB quiet, so the noise \
                          comes up when it is brought back.",
            values: vec![("send", e("consumer")), ("receive", e("pro"))],
        },
        Preset {
            id: "ground_loop",
            name: "Ground loop",
            description: "Two consumer machines on different sockets joined by an unbalanced \
                          lead: a buzz from the mains under everything.",
            values: vec![
                ("send", e("consumer")),
                ("receive", e("consumer")),
                ("hum_db", f(50.0)),
                ("hum_kind", e("buzz")),
            ],
        },
        Preset {
            id: "scart_mono",
            name: "SCART into a mono set",
            description: "Stereo through SCART into a mono set or an RF modulator's input: left \
                          and right summed, the top end rolled off.",
            values: vec![
                ("send", e("consumer")),
                ("receive", e("consumer")),
                ("channels", e("mono_sum")),
                ("crosstalk_db", f(60.0)),
                ("high_cut_hz", f(15_000.0)),
            ],
        },
        Preset {
            id: "miswired_balanced",
            name: "Miswired balanced lead",
            description: "A balanced lead with pins 2 and 3 swapped on the right channel: \
                          stereo sounds hollow, and a mono sum loses the centre.",
            values: vec![("polarity", e("right"))],
        },
        Preset {
            id: "long_unbalanced",
            name: "Long unbalanced run",
            description: "A high-impedance consumer output driving tens of metres of unbalanced \
                          cable: dull treble and a little hum.",
            values: vec![
                ("send", e("consumer")),
                ("receive", e("consumer")),
                ("high_cut_hz", f(8000.0)),
                ("hum_db", f(70.0)),
                ("hum_kind", e("hum")),
            ],
        },
    ]
}

const QUALITY: &[&str] = &["snr_db", "hum_db", "crosstalk_db"];

fn quality_macro() -> Macro {
    Macro {
        id: "quality",
        name: "Quality",
        description: "The line's noise, hum and crosstalk together, from a clean studio tie \
                      line to a ruined lead.",
        levels: levels([
            ("Studio", "No noise, hum or crosstalk."),
            ("Good", "Inaudible noise and hum."),
            ("Clean", "Faint hiss and hum, heard only turned right up."),
            ("Ordinary", "Faint hiss and hum turned up."),
            (
                "Worn",
                "Hiss and hum in quiet passages; the image a little narrower.",
            ),
            ("Noisy", "A clear hiss and hum in quiet passages."),
            ("Poor", "Hiss and hum under everything; the image narrowed."),
            (
                "Ruined",
                "Loud hiss and hum, the channels bleeding into each other.",
            ),
        ]),
        params: QUALITY,
        values: |p, level| {
            const ROWS: [[f64; 3]; 8] = [
                [0.0, 0.0, 0.0],
                [100.0, 100.0, 90.0],
                [90.0, 90.0, 80.0],
                [80.0, 80.0, 70.0],
                [70.0, 70.0, 60.0],
                [60.0, 60.0, 50.0],
                [50.0, 50.0, 40.0],
                [40.0, 40.0, 30.0],
            ];
            row(p, QUALITY, &ROWS[level])
        },
    }
}

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "Audio Line",
        category: Category::Signal,
        description: "The analog audio cable between two machines: consumer and professional \
                      levels and their mismatch, the input clipping, a channel inverted, \
                      crosstalk, mono summing, the coupling's and the cable's bandwidth, noise, \
                      hum and ground-loop buzz.",
        params: params(),
        presets: presets(),
        macros: vec![quality_macro()],
        factory: |params: &Params| Ok(Box::new(AudioLine::new(Settings::from(params)))),
    }
}

/// Which channels go out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channels {
    Stereo,
    MonoSum,
    Left,
    Right,
}

/// The line's settings, as the parameters give them.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    /// The sending output's nominal level, in dBu.
    pub send_dbu: f64,
    /// The receiving input's nominal level, in dBu.
    pub receive_dbu: f64,
    pub gain_db: f64,
    /// The clip point above line-up, in dB (0: none).
    pub headroom_db: f64,
    /// Inverted, `[left, right]`.
    pub invert: [bool; 2],
    /// Separation at 1 kHz, in dB (0: none).
    pub crosstalk_db: f64,
    pub channels: Channels,
    pub low_cut_hz: f64,
    pub high_cut_hz: f64,
    /// Noise below line-up, in dB (0: none).
    pub snr_db: f64,
    /// Hum below line-up, in dB (0: none).
    pub hum_db: f64,
    /// A ground loop's buzz rather than plain hum.
    pub buzz: bool,
    /// The mains frequency in Hz, or `None` for the block rate's.
    pub mains_hz: Option<f64>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            send_dbu: PRO_DBU,
            receive_dbu: PRO_DBU,
            gain_db: 0.0,
            headroom_db: 0.0,
            invert: [false; 2],
            crosstalk_db: 0.0,
            channels: Channels::Stereo,
            low_cut_hz: 0.0,
            high_cut_hz: 0.0,
            snr_db: 0.0,
            hum_db: 0.0,
            buzz: false,
            mains_hz: None,
        }
    }
}

impl From<&Params> for Settings {
    fn from(p: &Params) -> Self {
        let level = |id| match p.enum_id(id) {
            "consumer" => CONSUMER_DBU,
            _ => PRO_DBU,
        };
        Settings {
            send_dbu: level("send"),
            receive_dbu: level("receive"),
            gain_db: p.f64("gain_db"),
            headroom_db: p.f64("headroom_db"),
            invert: match p.enum_id("polarity") {
                "left" => [true, false],
                "right" => [false, true],
                "both" => [true, true],
                _ => [false, false],
            },
            crosstalk_db: p.f64("crosstalk_db"),
            channels: match p.enum_id("channels") {
                "mono_sum" => Channels::MonoSum,
                "left" => Channels::Left,
                "right" => Channels::Right,
                _ => Channels::Stereo,
            },
            low_cut_hz: p.f64("low_cut_hz"),
            high_cut_hz: p.f64("high_cut_hz"),
            snr_db: p.f64("snr_db"),
            hum_db: p.f64("hum_db"),
            buzz: p.enum_id("hum_kind") == "buzz",
            mains_hz: match p.enum_id("mains") {
                "50" => Some(50.0),
                "60" => Some(60.0),
                _ => None,
            },
        }
    }
}

impl Settings {
    /// The gain from the sending output to the receiving input, in dB.
    pub fn total_gain_db(&self) -> f64 {
        self.send_dbu - self.receive_dbu + self.gain_db
    }
}

/// The mains frequency that goes with a block rate: 50 Hz with 25 and 50 units a second, 60 Hz
/// otherwise.
pub fn mains_for(block_rate: f64) -> f64 {
    let r = libm::round(block_rate);
    if r == 25.0 || r == 50.0 { 50.0 } else { 60.0 }
}

/// The hum's harmonics as `(harmonic, relative amplitude)`: plain hum is the fundamental with
/// weak second and third harmonics; a ground loop's buzz every harmonic up to about 1 kHz, each
/// about 1/k.
pub fn hum_harmonics(mains_hz: f64, buzz: bool) -> Vec<(u32, f64)> {
    if buzz {
        let top = libm::floor(1000.0 / mains_hz).max(1.0) as u32;
        (1..=top).map(|k| (k, 1.0 / f64::from(k))).collect()
    } else {
        vec![(1, 1.0), (2, 0.3), (3, 0.2)]
    }
}

/// A first-order section `H(s) = (b0 + b1·s) / (w + s)`, `w` the corner in rad/s.
fn first_order(b: [f64; 2], corner_hz: f64) -> Section {
    let w = core::f64::consts::TAU * corner_hz;
    Section {
        b: [b[0], b[1], 0.0],
        a: [w, 1.0, 0.0],
    }
}

/// A first-order high-pass at `corner_hz`, pre-warped there so the digital response has the
/// analog one's −3 dB point (the corners are far below Nyquist).
fn high_pass(corner_hz: f64, fs: f64) -> Cascade {
    Cascade::from_analog(&[first_order([0.0, 1.0], corner_hz)], fs, Some(corner_hz))
}

/// A first-order low-pass at `corner_hz` whose magnitude matches the analog one's at dc, fs/4
/// and Nyquist (Vicanek's matched-z method: an impulse-invariant pole and two zeros fitted to
/// the magnitude), so the cable's roll-off holds up to the top of the band, where a bilinear
/// design would fall away towards its zero at Nyquist: within 0.5 dB of the analog curve to
/// 0.75 of Nyquist, at any corner.
fn low_pass(corner_hz: f64, fs: f64) -> Cascade {
    let p = libm::exp(-core::f64::consts::TAU * corner_hz / fs);
    let analog = |f: f64| 1.0 / (1.0 + (f / corner_hz).powi(2));
    // |B|² = B0·cos²(w/2) + B1·sin²(w/2) + B2·sin²(w)
    let b0_2 = (1.0 - p).powi(2);
    let b1_2 = analog(fs / 2.0) * (1.0 + p).powi(2);
    let b2_2 = analog(fs / 4.0) * (1.0 + p * p) - 0.5 * (b0_2 + b1_2);
    let (s0, s1) = (libm::sqrt(b0_2), libm::sqrt(b1_2));
    let w = 0.5 * (s0 + s1);
    let b0 = 0.5 * (w + libm::sqrt((w * w + b2_2).max(0.0)));
    let b = [b0, 0.5 * (s0 - s1), -b2_2 / (4.0 * b0)];
    Cascade::new(vec![Biquad::new(b, [1.0, -p, 0.0])])
}

/// What the line does at one sample rate and layout.
struct Line {
    input: ChannelLayout,
    output: AnalogAudioFormat,
    invert: [bool; 2],
    /// The crosstalk's high-pass and its gain at 1 kHz.
    crosstalk: Option<(Cascade, f64)>,
    channels: Channels,
    gain: Option<f32>,
    /// The clip's limit and knee, in volts.
    clip: Option<(f32, f32)>,
    low_cut: Option<Cascade>,
    high_cut: Option<Cascade>,
    hum: Option<Hum>,
    /// The noise's standard deviation, in volts.
    noise: Option<f32>,
    fs: f64,
}

impl Line {
    fn new(s: &Settings, clock: AudioClock) -> Self {
        let fs = f64::from(clock.sample_rate);
        let stereo = clock.layout == ChannelLayout::Stereo;
        let channels = if stereo { s.channels } else { Channels::Stereo };
        let out_layout = match channels {
            Channels::Stereo => clock.layout,
            _ => ChannelLayout::Mono,
        };
        let invert = if stereo {
            s.invert
        } else {
            [s.invert[0] || s.invert[1], false]
        };
        let crosstalk = (stereo && s.crosstalk_db > 0.0).then(|| {
            let corner = CROSSTALK_CORNER_HZ;
            let section = first_order([0.0, 1.0], corner);
            let at_1k = section.response(CROSSTALK_AT_HZ).norm();
            let k = libm::pow(10.0, -s.crosstalk_db / 20.0) / at_1k;
            (
                Cascade::from_analog(&[section], fs, Some(CROSSTALK_AT_HZ)),
                k,
            )
        });
        let gain_db = s.total_gain_db();
        let gain = (gain_db != 0.0).then(|| libm::pow(10.0, gain_db / 20.0) as f32);
        let clip = (s.headroom_db > 0.0).then(|| {
            let limit = core::f64::consts::SQRT_2 * dbu_to_volts(s.headroom_db);
            let knee = limit * (1.0 - libm::pow(10.0, -KNEE_DB / 20.0));
            (limit as f32, knee as f32)
        });
        let low_cut = (s.low_cut_hz > 0.0).then(|| high_pass(s.low_cut_hz, fs));
        let high_cut = (s.high_cut_hz > 0.0).then(|| low_pass(s.high_cut_hz, fs));
        let hum = (s.hum_db > 0.0).then(|| {
            let mains = s
                .mains_hz
                .unwrap_or_else(|| mains_for(clock.block_rate.to_f64()));
            let harmonics = hum_harmonics(mains, s.buzz);
            let power: f64 = harmonics.iter().map(|(_, a)| a * a / 2.0).sum();
            let scale = dbu_to_volts(-s.hum_db) / libm::sqrt(power);
            Hum {
                mains_hz: mains,
                harmonics: harmonics
                    .into_iter()
                    .map(|(k, a)| (k, (a * scale) as f32))
                    .collect(),
            }
        });
        let noise = (s.snr_db > 0.0).then(|| {
            let nyquist = fs / 2.0;
            let share = (BAND_HZ.1.min(nyquist) - BAND_HZ.0) / nyquist;
            (dbu_to_volts(-s.snr_db) / libm::sqrt(share)) as f32
        });
        Line {
            input: clock.layout,
            output: AnalogAudioFormat::new(AudioClock {
                layout: out_layout,
                ..clock
            }),
            invert,
            crosstalk,
            channels,
            gain,
            clip,
            low_cut,
            high_cut,
            hum,
            noise,
            fs,
        }
    }

    /// Filter states, one per channel the filter sees.
    fn states(&self) -> States {
        let per = |c: &Option<Cascade>, n: usize| {
            c.as_ref()
                .map(|c| (0..n).map(|_| c.state()).collect())
                .unwrap_or_default()
        };
        let out = self.output.clock.channels();
        States {
            crosstalk: per(
                &self.crosstalk.as_ref().map(|(c, _)| c.clone()),
                self.input.channels(),
            ),
            low_cut: per(&self.low_cut, out),
            high_cut: per(&self.high_cut, out),
        }
    }
}

#[derive(Default)]
struct States {
    crosstalk: Vec<CascadeState>,
    low_cut: Vec<CascadeState>,
    high_cut: Vec<CascadeState>,
}

/// The module.
pub struct AudioLine {
    settings: Settings,
    line: Option<Line>,
    states: States,
}

impl AudioLine {
    pub fn new(settings: Settings) -> Self {
        AudioLine {
            settings,
            line: None,
            states: States::default(),
        }
    }

    /// One block through the line (after [`Module::configure`]).
    pub fn run(
        &mut self,
        block: &AudioBlock<AnalogAudioFormat>,
        ctx: &Context,
    ) -> Result<AudioBlock<AnalogAudioFormat>, ModuleError> {
        let line = self.line.as_ref().expect("configured");
        let st = &mut self.states;
        let mut ch: Vec<Vec<f32>> = block.channels().to_vec();
        for (c, invert) in line.invert.iter().enumerate() {
            if *invert {
                ch[c].iter_mut().for_each(|v| *v = -*v);
            }
        }
        if let Some((filter, k)) = &line.crosstalk {
            let leak: Vec<Vec<f32>> = ch
                .iter()
                .zip(&mut st.crosstalk)
                .map(|(x, state)| {
                    x.iter()
                        .map(|v| (k * filter.tick(state, f64::from(*v))) as f32)
                        .collect()
                })
                .collect();
            for (o, l) in ch[0].iter_mut().zip(&leak[1]) {
                *o += l;
            }
            for (o, l) in ch[1].iter_mut().zip(&leak[0]) {
                *o += l;
            }
        }
        match line.channels {
            Channels::Stereo => {}
            Channels::MonoSum => {
                let sum = ch[0]
                    .iter()
                    .zip(&ch[1])
                    .map(|(l, r)| 0.5 * (l + r))
                    .collect();
                ch = vec![sum];
            }
            Channels::Left => ch.truncate(1),
            Channels::Right => {
                ch.swap_remove(0);
            }
        }
        if let Some(g) = line.gain {
            ch.iter_mut().flatten().for_each(|v| *v *= g);
        }
        for (filter, states) in [
            (&line.low_cut, &mut st.low_cut),
            (&line.high_cut, &mut st.high_cut),
        ] {
            if let Some(filter) = filter {
                for (x, state) in ch.iter_mut().zip(states) {
                    x.iter_mut()
                        .for_each(|v| *v = filter.tick(state, f64::from(*v)) as f32);
                }
            }
        }
        if let Some((limit, knee)) = line.clip {
            ch.iter_mut()
                .flatten()
                .for_each(|v| *v = soft_clip(*v, -limit, limit, knee));
        }
        if let Some(hum) = &line.hum {
            for x in &mut ch {
                hum.add(line.fs, block.first_sample(), x);
            }
        }
        if let Some(sigma) = line.noise {
            let mut n = vec![0.0; block.len()];
            for (c, x) in ch.iter_mut().enumerate() {
                let mut rng = ctx.seeder.rng(block.block_index(), c as u32);
                white_gaussian(&mut rng, sigma, &mut n);
                x.iter_mut().zip(&n).for_each(|(v, n)| *v += n);
            }
        }
        Ok(AudioBlock::from_channels(
            line.output,
            block.block_index(),
            ch,
        )?)
    }
}

impl Module for AudioLine {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", SignalKind::AnalogAudio)],
            outputs: vec![PortSpec::new("out", SignalKind::AnalogAudio)],
        }
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::AnalogAudio(input)] = inputs else {
            return Err(ModuleError::InvalidInput("one [ANALOG-AUDIO] input".into()));
        };
        let mut line = Line::new(&self.settings, input.clock);
        line.output = line.output.with_alignment(input.alignment);
        let output = line.output;
        self.states = line.states();
        self.line = Some(line);
        Ok(vec![SignalFormat::AnalogAudio(output)])
    }

    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        let Signal::AnalogAudio(block) = &*input else {
            return Err(ModuleError::InvalidInput(
                "expected an [ANALOG-AUDIO] block".into(),
            ));
        };
        let block = self.run(block, ctx)?;
        out.push(0, Signal::AnalogAudio(block));
        Ok(())
    }
}
