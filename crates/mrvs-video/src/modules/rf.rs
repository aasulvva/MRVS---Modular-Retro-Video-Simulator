//! `signal.rf`: the RF signal module (SPEC §2.2). A composite or S-Video input is modulated
//! onto a vision carrier ([`Modulator`]) at a signal strength; then the channel ([`Channel`])
//! adds ghosts, another station (on a second input), impulse noise and a level change. An RF
//! input gets the channel only. The receiver is in `convert.a2a` and `convert.adc`.
//!
//! Audio wired to the optional `audio` input (#102) is the programme on the sound carrier
//! ([`SoundModulator`]); each field waits for the audio a little past its end.

use std::collections::VecDeque;
use std::sync::Arc;

use mrvs_core::module::{
    AvPair, Category, Connections, Context, EnumOption, Macro, Module, ModuleDescriptor,
    ModuleError, Outputs, ParamSpec, ParamValue, Params, PortSpec, Ports, Preset, Unit, When,
    check_av_formats, hint, levels, row,
};
use mrvs_core::signal::{ChannelLayout, Signal, SignalForm, SignalFormat, SignalKind};

use super::opt;
use super::settings::{advanced, boolean, choice, float, integer, rf_system, rf_system_param};
use crate::rf::{
    Channel, ChannelSpec, Echo, ImpulseSource, Impulses, Interference, InterfererKind, MAX_ECHOES,
    Modulator, ModulatorSpec, Multiplex, RfSystem, SoundModulator,
};

pub const TYPE_ID: &str = "signal.rf";

/// Each echo's parameter ids: delay, level and phase.
const ECHO_IDS: [[&str; 3]; MAX_ECHOES] = [
    ["ghost1_delay_us", "ghost1_db", "ghost1_phase_deg"],
    ["ghost2_delay_us", "ghost2_db", "ghost2_phase_deg"],
    ["ghost3_delay_us", "ghost3_db", "ghost3_phase_deg"],
    ["ghost4_delay_us", "ghost4_db", "ghost4_phase_deg"],
];
const ECHO_NAMES: [[&str; 3]; MAX_ECHOES] = [
    ["Ghost 1 delay", "Ghost 1 level", "Ghost 1 phase"],
    ["Ghost 2 delay", "Ghost 2 level", "Ghost 2 phase"],
    ["Ghost 3 delay", "Ghost 3 level", "Ghost 3 phase"],
    ["Ghost 4 delay", "Ghost 4 level", "Ghost 4 phase"],
];
/// The echoes' defaults: delay (µs), level (dB), phase (°).
const ECHO_DEFAULTS: [(f64, f64, f64); MAX_ECHOES] = [
    (2.0, -10.0, 0.0),
    (5.0, -16.0, 90.0),
    (12.0, -20.0, 180.0),
    (25.0, -26.0, -90.0),
];

const INTERFERENCE: &[EnumOption] = &[
    opt("none", "None"),
    opt(
        "co_channel",
        "Co-channel: another station on this channel (venetian blinds)",
    ),
    opt(
        "upper_adjacent",
        "Upper adjacent: the channel above (its vision carrier)",
    ),
    opt(
        "lower_adjacent",
        "Lower adjacent: the channel below (its sound carrier)",
    ),
];

const IMPULSE_SOURCES: &[EnumOption] = &[
    opt("ignition", "Ignition (car engines: random clicks)"),
    opt(
        "appliance",
        "Appliance (motors, dimmers: bands near the mains peaks)",
    ),
];

fn params() -> Vec<ParamSpec> {
    const TX: &str = "Transmitter";
    const MODULATOR: &str = "Modulator";
    const GHOSTS: &str = "Ghosting";
    const INTERFERENCE_GROUP: &str = "Interference";
    const CHANNEL: &str = "Channel";
    let d = ModulatorSpec::default();
    let mut p = vec![
        rf_system_param(
            "The transmission system: the sidebands, sound carrier and modulation levels \
             (BT.1701), and the channel spacing for the neighbours. It must have the signal's \
             lines (M 525, the rest 625).",
            TX,
        ),
        float(
            "strength_dbuv",
            "Signal strength",
            "The peak envelope at the receiver's input (75 Ω): 70 dBµV is a clean picture, \
             about 50 snow you notice, 30 a picture deep in snow.",
            TX,
            (0.0, 100.0, Unit::DbMicrovolts),
            d.strength_dbuv,
        ),
        boolean(
            "sound_carrier",
            "Sound carrier",
            "The sound carrier at the system's offset and level.",
            TX,
            d.sound_carrier,
        ),
        advanced(float(
            "sound_level_db",
            "Sound level",
            "The sound carrier's level against the system's.",
            TX,
            (-20.0, 10.0, Unit::Db),
            d.sound_level_db,
        )),
        choice(
            "sound_stereo",
            "Stereo sound",
            "With audio wired in: how two channels go on the sound carrier. Auto sends stereo \
             audio as the system's usual multiplex (BTSC on M, A2 on B, G and D/K, NICAM on I \
             and L, mono on N) and mono audio as mono. EIAJ is Japan's FM-FM stereo on M; \
             NICAM 728 (digital, on a carrier of its own, the FM or AM carrier keeping the mono) \
             also went out on B, G and D/K in some countries.",
            TX,
            STEREO_MODES,
            "auto",
        ),
        boolean(
            "sound_dual",
            "Dual sound",
            "With audio wired in: the two channels are two languages (the left the first, the \
             right the second), as EIAJ, A2 and NICAM carry them, not left and right. Auto picks \
             EIAJ on M for it.",
            TX,
            false,
        ),
        advanced(float(
            "video_gain_db",
            "Video gain",
            "The video level into the modulator. Above 0 the whites over-modulate (negative \
             modulation runs out of carrier: crushed whites) and the sync tips pass 100%.",
            MODULATOR,
            (-6.0, 6.0, Unit::Db),
            d.video_gain_db,
        )),
        advanced(float(
            "chroma_delay_ns",
            "Chroma delay",
            "How much later the modulator's video stage lets the chroma through than the luma \
             (a cheap modulator's filters).",
            MODULATOR,
            (-300.0, 300.0, Unit::Nanoseconds),
            d.chroma_delay_ns,
        )),
        advanced(float(
            "chroma_level_db",
            "Chroma level",
            "The modulator's gain on the chroma band.",
            MODULATOR,
            (-6.0, 6.0, Unit::Db),
            d.chroma_level_db,
        )),
        advanced(float(
            "sound_noise",
            "Sound modulation",
            "Programme-like modulation of the sound carrier (FM, or AM on L), as r.m.s. \
             deviation against a third of the peak, on top of any audio wired in. It shows in \
             the picture only where the sound carrier reaches it (tuned high, an envelope \
             detector).",
            MODULATOR,
            (0.0, 100.0, Unit::Percent),
            d.sound_noise * 100.0,
        )),
        advanced(float(
            "sound_buzz",
            "Sound buzz",
            "The picture leaking into the sound modulator (a cheap modulator's buzz): each \
             line's level deviates the sound carrier, at the field rate and with the picture.",
            MODULATOR,
            (0.0, 100.0, Unit::Percent),
            d.sound_buzz * 100.0,
        )),
        integer(
            "ghosts",
            "Ghosts",
            "How many echoes (multipath: reflections off buildings and hills), up to four.",
            GHOSTS,
            (0, MAX_ECHOES as i64, Unit::None),
            0,
        ),
    ];
    for (k, ((ids, names), (delay, level, phase))) in ECHO_IDS
        .iter()
        .zip(&ECHO_NAMES)
        .zip(ECHO_DEFAULTS)
        .enumerate()
    {
        let first = k == 0;
        let echo = |spec: ParamSpec| if first { spec } else { advanced(spec) };
        p.push(echo(float(
            ids[0],
            names[0],
            "How much later the echo arrives (negative: earlier, a pre-ghost from pickup ahead \
             of a cable feed).",
            GHOSTS,
            (-5.0, 40.0, Unit::Microseconds),
            delay,
        )));
        p.push(echo(float(
            ids[1],
            names[1],
            "The echo's level against the direct signal.",
            GHOSTS,
            (-40.0, 0.0, Unit::Db),
            level,
        )));
        p.push(echo(float(
            ids[2],
            names[2],
            "The echo's carrier phase: 0° a positive ghost, 180° a negative one, ±90° an \
             edge-like one.",
            GHOSTS,
            (-180.0, 180.0, Unit::Degrees),
            phase,
        )));
    }
    p.extend([
        choice(
            "interference",
            "Interference",
            "Another station, received alongside: it adds an `interferer` input for its RF \
             signal (made by its own signal.rf, whose strength sets how strong it is).",
            INTERFERENCE_GROUP,
            INTERFERENCE,
            "none",
        ),
        float(
            "interferer_offset_khz",
            "Interferer offset",
            "The other station's carrier against its nominal place: a co-channel one at 1 kHz \
             makes about 17–20 blinds per field; 10 kHz (a precision offset) makes them fine.",
            INTERFERENCE_GROUP,
            (-50.0, 50.0, Unit::KHz),
            1.0,
        ),
        float(
            "interferer_timing_lines",
            "Interferer timing",
            "How late the other station's fields run: an unsynchronised station's sync and \
             blanking cross the picture.",
            INTERFERENCE_GROUP,
            (0.0, 313.0, Unit::Lines),
            0.0,
        ),
        float(
            "impulse_rate_hz",
            "Impulse noise",
            "Impulses picked up by the antenna, per second (0: none).",
            INTERFERENCE_GROUP,
            (0.0, 2000.0, Unit::Hz),
            0.0,
        ),
        float(
            "impulse_dbuv",
            "Impulse level",
            "The impulses' r.m.s. peak at the receiver's input.",
            INTERFERENCE_GROUP,
            (0.0, 100.0, Unit::DbMicrovolts),
            60.0,
        ),
        advanced(float(
            "impulse_us",
            "Impulse width",
            "Each impulse's width.",
            INTERFERENCE_GROUP,
            (0.05, 5.0, Unit::Microseconds),
            0.3,
        )),
        choice(
            "impulse_source",
            "Impulse source",
            "What makes them: ignition (random), or an appliance (in bands near the mains \
             peaks, still on 625 lines and creeping on 525).",
            INTERFERENCE_GROUP,
            IMPULSE_SOURCES,
            "ignition",
        ),
        float(
            "level_change_db",
            "Level change",
            "Gain (or, negative, loss) on the way, after everything else: a splitter, a long \
             cable, an amplifier.",
            CHANNEL,
            (-60.0, 20.0, Unit::Db),
            0.0,
        ),
    ]);
    p
}

/// Simple mode's scales (#142): the reception, ghosting and electrical noise, 0 pristine to 7
/// ruined, in the value guides' words. Level 1, 0 and 0 are the defaults.
const MODULATOR_MACRO: &[&str] = &[
    "video_gain_db",
    "chroma_delay_ns",
    "chroma_level_db",
    "sound_buzz",
];

fn macros() -> Vec<Macro> {
    const N: f64 = f64::NAN;
    vec![
        Macro {
            id: "reception",
            name: "Reception",
            description: "The signal's strength at the set: from a local transmitter to a fringe \
                          area.",
            levels: levels([
                ("Local", "A strong local signal: clean."),
                (
                    "Roof aerial",
                    "Clean but for faint grain: a good roof aerial.",
                ),
                ("Good", "Light grain."),
                ("Fair", "Grain you notice."),
                ("Weak", "Snow you notice."),
                ("Poor", "Heavy snow, the colour still on."),
                ("Fringe", "Heavy snow, the colour about to go."),
                (
                    "Lost",
                    "Deep in snow, no colour: a fringe area on rabbit ears.",
                ),
            ]),
            params: RECEPTION_MACRO,
            values: |p, level| {
                const ROWS: [f64; 8] = [80.0, 70.0, 63.0, 57.0, 50.0, 45.0, 38.0, 30.0];
                row(p, RECEPTION_MACRO, &ROWS[level..=level])
            },
        },
        Macro {
            id: "ghosting",
            name: "Ghosting",
            description: "Reflections arriving after the direct signal: how many, and how \
                          strong.",
            levels: levels([
                ("None", "No ghosts."),
                ("Faint", "A faint ghost on sharp edges."),
                ("Slight", "A faint ghost about 30 pixels right."),
                ("Visible", "A visible ghost about 30 pixels right."),
                ("Clear", "A clear ghost, and a fainter one further right."),
                ("Strong", "A clear second picture, and another ghost."),
                ("City street", "Three ghosts: a city street."),
                (
                    "Ruined",
                    "Four ghosts, the outlines smeared over a wide area, the colour unstable.",
                ),
            ]),
            params: GHOSTING_MACRO,
            values: |p, level| {
                // Ghosts, then each one's delay and level (only those there are).
                const ROWS: [[f64; 9]; 8] = [
                    [0.0, N, N, N, N, N, N, N, N],
                    [1.0, 2.0, -30.0, N, N, N, N, N, N],
                    [1.0, 2.0, -25.0, N, N, N, N, N, N],
                    [1.0, 2.0, -20.0, N, N, N, N, N, N],
                    [2.0, 2.0, -15.0, 5.0, -24.0, N, N, N, N],
                    [2.0, 2.0, -10.0, 5.0, -18.0, N, N, N, N],
                    [3.0, 2.0, -8.0, 5.0, -14.0, 12.0, -20.0, N, N],
                    [4.0, 2.0, -5.0, 5.0, -10.0, 12.0, -14.0, 25.0, -18.0],
                ];
                row(p, GHOSTING_MACRO, &ROWS[level])
            },
        },
        Macro {
            id: "electrical_noise",
            name: "Electrical noise",
            description: "Impulse noise from cars and appliances near the aerial: how often, and \
                          how strong.",
            levels: levels([
                ("None", "No impulse noise."),
                ("Rare", "A faint speck now and then."),
                ("Occasional", "Faint specks every second or so."),
                ("Passing car", "A couple of specks a field: a passing car."),
                ("Busy", "A sprinkle of dots in every field."),
                ("Noisy", "Dots and dashes in every field."),
                ("Very noisy", "Dozens of dots and dashes a field."),
                (
                    "Ruined",
                    "A hail of dots and dashes: a busy road next to the aerial.",
                ),
            ]),
            params: NOISE_MACRO,
            values: |p, level| {
                const ROWS: [[f64; 2]; 8] = [
                    [0.0, N],
                    [10.0, 60.0],
                    [30.0, 60.0],
                    [100.0, 65.0],
                    [300.0, 70.0],
                    [600.0, 72.0],
                    [1200.0, 76.0],
                    [2000.0, 80.0],
                ];
                row(p, NOISE_MACRO, &ROWS[level])
            },
        },
        Macro {
            id: "modulator",
            name: "Modulator",
            description: "The modulator's quality: over-modulation, the colour's delay and \
                          level, and buzz on the sound. Levels 2 and 4 are the VCR's and the \
                          console's.",
            levels: levels([
                ("Clean", "A transmitter's: right."),
                ("Good", "Practically right; the faintest buzz."),
                (
                    "VCR",
                    "A VCR's RF output: the colour barely late, a faint buzz.",
                ),
                (
                    "Cheap",
                    "Light colours a little washed out, the colour a pixel late.",
                ),
                (
                    "Console",
                    "A console's RF box: light colours washing out, the colour a couple of \
                     pixels right and pale; obvious buzz.",
                ),
                (
                    "Poor",
                    "Whites flattening, the colour late and pale; loud buzz.",
                ),
                (
                    "Bad",
                    "Light colours flattened, colour fringes right of everything.",
                ),
                (
                    "Ruined",
                    "Light colours flattened to white, the colour washed out and well right; a \
                     loud buzz.",
                ),
            ]),
            params: MODULATOR_MACRO,
            values: |p, level| {
                const ROWS: [[f64; 4]; 8] = [
                    [0.0, 0.0, 0.0, 0.0],
                    [0.0, 20.0, -0.5, 2.0],
                    [0.0, 50.0, -1.0, 5.0],
                    [1.0, 80.0, -1.5, 10.0],
                    [2.0, 150.0, -2.0, 30.0],
                    [3.0, 200.0, -3.0, 45.0],
                    [4.0, 250.0, -4.0, 60.0],
                    [5.0, 300.0, -6.0, 80.0],
                ];
                row(p, MODULATOR_MACRO, &ROWS[level])
            },
        },
    ]
}

const RECEPTION_MACRO: &[&str] = &["strength_dbuv"];
const GHOSTING_MACRO: &[&str] = &[
    "ghosts",
    "ghost1_delay_us",
    "ghost1_db",
    "ghost2_delay_us",
    "ghost2_db",
    "ghost3_delay_us",
    "ghost3_db",
    "ghost4_delay_us",
    "ghost4_db",
];
const NOISE_MACRO: &[&str] = &["impulse_rate_hz", "impulse_dbuv"];

fn presets() -> Vec<Preset> {
    let f = ParamValue::Float;
    let preset = |id, name, description, values: [f64; 6]| {
        let [strength, gain, delay, level, buzz, noise] = values;
        Preset {
            id,
            name,
            description,
            values: vec![
                ("strength_dbuv", f(strength)),
                ("video_gain_db", f(gain)),
                ("chroma_delay_ns", f(delay)),
                ("chroma_level_db", f(level)),
                ("sound_buzz", f(buzz)),
                ("sound_noise", f(noise)),
            ],
        }
    };
    vec![
        preset(
            "transmitter",
            "Broadcast transmitter",
            "A TV station received well on a roof aerial: a strong, clean signal.",
            [70.0, 0.0, 0.0, 0.0, 0.0, 30.0],
        ),
        preset(
            "vcr",
            "VCR RF out",
            "A VCR's RF output on channel 36 or 3: a slight colour delay and a touch of buzz.",
            [75.0, 0.0, 50.0, -1.0, 5.0, 0.0],
        ),
        preset(
            "console",
            "Console or computer RF modulator",
            "A games console's or home computer's RF box: over-modulated, its colour late and weak, buzz on the sound.",
            [75.0, 2.0, 150.0, -2.0, 30.0, 0.0],
        ),
        Preset {
            id: "rabbit_ears",
            name: "Rabbit ears in town",
            description: "A set-top aerial among buildings: some snow and two ghosts.",
            values: vec![
                ("strength_dbuv", f(46.0)),
                ("ghosts", ParamValue::Int(2)),
                ("ghost1_delay_us", f(1.5)),
                ("ghost1_db", f(-14.0)),
                ("ghost1_phase_deg", f(30.0)),
                ("ghost2_delay_us", f(8.0)),
                ("ghost2_db", f(-20.0)),
                ("ghost2_phase_deg", f(150.0)),
            ],
        },
        Preset {
            id: "fringe",
            name: "Fringe area",
            description: "Far from the transmitter: deep snow, the colour coming and going.",
            values: vec![("strength_dbuv", f(33.0))],
        },
        Preset {
            id: "ignition",
            name: "Busy road",
            description: "A road outside the window: passing cars' ignitions spatter the picture \
                          with specks.",
            values: vec![
                ("strength_dbuv", f(60.0)),
                ("impulse_rate_hz", f(300.0)),
                ("impulse_dbuv", f(62.0)),
                ("impulse_us", f(0.3)),
                ("impulse_source", ParamValue::Enum("ignition".into())),
            ],
        },
        Preset {
            id: "appliance",
            name: "Hair dryer next door",
            description: "A brushed motor nearby (a hair dryer, a drill): bands of specks at the \
                          mains peaks.",
            values: vec![
                ("strength_dbuv", f(60.0)),
                ("impulse_rate_hz", f(1500.0)),
                ("impulse_dbuv", f(55.0)),
                ("impulse_us", f(0.2)),
                ("impulse_source", ParamValue::Enum("appliance".into())),
            ],
        },
    ]
}

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "RF",
        category: Category::Signal,
        description: "RF: modulates a composite or S-Video signal onto a vision carrier, as a \
                      transmitter or a VCR's or console's RF modulator did (vestigial \
                      sideband, negative or positive modulation, the sound carrier; a cheap \
                      modulator's chroma delay, over-modulation and buzz), at a signal \
                      strength in dBµV. On the way: ghosts, another station on the same or a \
                      neighbouring channel (a second input), impulse noise and a level change. \
                      An RF input gets those only. Audio wired in goes on the sound carrier. \
                      A2A and the ADC receive it (and its sound).",
        params: {
            let mut p = params();
            hints(&mut p);
            p
        },
        presets: presets(),
        macros: macros(),
        factory,
    }
}

const STEREO_MODES: &[EnumOption] = &[
    opt("auto", "Auto (the system's, for stereo audio)"),
    opt("mono", "Mono"),
    opt("btsc", "BTSC / MTS (M: the Americas)"),
    opt("eiaj", "EIAJ FM-FM (M: Japan)"),
    opt("a2", "A2 / Zweikanalton (B, G, D/K)"),
    opt("nicam", "NICAM 728 (I, L; B, G, D/K)"),
];

/// What `params` describe.
fn settings(params: &Params) -> (ModulatorSpec, ChannelSpec) {
    let system = rf_system(params);
    let modulator = ModulatorSpec {
        system,
        strength_dbuv: params.f64("strength_dbuv"),
        sound_carrier: params.bool("sound_carrier"),
        sound_level_db: params.f64("sound_level_db"),
        video_gain_db: params.f64("video_gain_db"),
        chroma_delay_ns: params.f64("chroma_delay_ns"),
        chroma_level_db: params.f64("chroma_level_db"),
        sound_noise: params.f64("sound_noise") / 100.0,
        sound_buzz: params.f64("sound_buzz") / 100.0,
    };
    let count = params.i64("ghosts").clamp(0, MAX_ECHOES as i64) as usize;
    let echoes = ECHO_IDS[..count]
        .iter()
        .map(|[delay, level, phase]| Echo {
            delay_us: params.f64(delay),
            level_db: params.f64(level),
            phase_deg: params.f64(phase),
        })
        .collect();
    let kind = match params.enum_id("interference") {
        "co_channel" => Some(InterfererKind::CoChannel),
        "upper_adjacent" => Some(InterfererKind::UpperAdjacent),
        "lower_adjacent" => Some(InterfererKind::LowerAdjacent),
        _ => None,
    };
    let rate = params.f64("impulse_rate_hz");
    let channel = ChannelSpec {
        system,
        echoes,
        interference: kind.map(|kind| Interference {
            kind,
            offset_hz: params.f64("interferer_offset_khz") * 1.0e3,
            timing_lines: params.f64("interferer_timing_lines"),
        }),
        impulses: (rate > 0.0).then(|| Impulses {
            rate_hz: rate,
            peak_dbuv: params.f64("impulse_dbuv"),
            width_us: params.f64("impulse_us"),
            source: if params.enum_id("impulse_source") == "appliance" {
                ImpulseSource::Appliance
            } else {
                ImpulseSource::Ignition
            },
        }),
        level_change_db: params.f64("level_change_db"),
    };
    (modulator, channel)
}

fn factory(params: &Params) -> Result<Box<dyn Module>, ModuleError> {
    let (spec, channel) = settings(params);
    Ok(Box::new(RfModule {
        spec,
        channel_spec: channel,
        stereo: Multiplex::from_id(params.enum_id("sound_stereo")),
        dual: params.bool("sound_dual"),
        modulator: None,
        channel: None,
        wanted: VecDeque::new(),
        interferers: VecDeque::new(),
        audio_in: false,
        av: AvPair::new(),
        sound: None,
    }))
}

/// The channel's random stream (the modulator's sound noise uses its own).
const CHANNEL_STREAM: u32 = 0x4348;

struct RfModule {
    spec: ModulatorSpec,
    channel_spec: ChannelSpec,
    /// The sound's multiplex (`None`: auto), and whether its two channels are two languages.
    stereo: Option<Multiplex>,
    dual: bool,
    /// `None` on an RF input.
    modulator: Option<Modulator>,
    /// `None` when it leaves the signal as it is.
    channel: Option<Channel>,
    /// Fields waiting for their partner on the other input (with interference), or for their
    /// sound.
    wanted: VecDeque<Arc<Signal>>,
    interferers: VecDeque<Arc<Signal>>,
    /// Whether the audio input is wired.
    audio_in: bool,
    /// Fields and their audio blocks, paired (with programme sound).
    av: AvPair,
    /// The programme sound, when the audio input is wired and there is a sound carrier.
    sound: Option<SoundModulator>,
}

impl RfModule {
    /// The audio input's port: after the interferer's, when there is one.
    fn audio_port(&self) -> usize {
        if self.channel_spec.interference.is_some() {
            2
        } else {
            1
        }
    }

    fn emit(
        &mut self,
        wanted: Arc<Signal>,
        interferer: Option<&Signal>,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        if self.modulator.is_none() && self.channel.is_none() {
            out.push_shared(0, wanted);
            return Ok(());
        }
        let Signal::AnalogVideo(field) = &*wanted else {
            return Err(ModuleError::InvalidInput(
                "expected an [ANALOG-VIDEO] field".into(),
            ));
        };
        let modulated = match (&self.modulator, &mut self.sound) {
            (Some(m), Some(sound)) => Some(m.process_with_sound(field, &ctx.seeder, sound)?),
            (Some(m), None) => Some(m.process(field, &ctx.seeder)?),
            (None, _) => None,
        };
        let other = match interferer {
            Some(Signal::AnalogVideo(f)) => Some(f),
            Some(_) => {
                return Err(ModuleError::InvalidInput(
                    "expected an [ANALOG-VIDEO] interferer field".into(),
                ));
            }
            None => None,
        };
        let result = match (&self.channel, modulated) {
            (Some(c), modulated) => {
                let rf = modulated.as_ref().unwrap_or(field);
                c.process(rf, other, &ctx.seeder.stream(CHANNEL_STREAM))?
            }
            (None, Some(modulated)) => modulated,
            (None, None) => unreachable!("passed through above"),
        };
        out.push(0, Signal::AnalogVideo(result));
        Ok(())
    }

    /// Sends the fields that have what they wait for; at the `end`, all of them (without an
    /// interferer when none is left, with silence after the audio).
    fn pump(&mut self, out: &mut Outputs, ctx: &Context, end: bool) -> Result<(), ModuleError> {
        let with_interferer = self.channel_spec.interference.is_some();
        while let Some(wanted) = self.wanted.front() {
            if with_interferer && self.interferers.is_empty() && !end {
                break;
            }
            if let (Some(sound), Signal::AnalogVideo(field)) = (&self.sound, &**wanted)
                && !sound.covers(field)?
            {
                break;
            }
            let wanted = self.wanted.pop_front().expect("not empty");
            let other = if with_interferer {
                self.interferers.pop_front()
            } else {
                None
            };
            self.emit(wanted, other.as_deref(), out, ctx)?;
        }
        Ok(())
    }
}

impl Module for RfModule {
    fn ports(&self) -> Ports {
        let mut inputs = vec![PortSpec::new("in", SignalKind::AnalogVideo)];
        if self.channel_spec.interference.is_some() {
            inputs.push(PortSpec::new("interferer", SignalKind::AnalogVideo));
        }
        // Appended, so the other ports keep their indices in saved graphs.
        inputs.push(PortSpec::optional("audio", SignalKind::AnalogAudio));
        Ports {
            inputs,
            outputs: vec![PortSpec::new("out", SignalKind::AnalogVideo)],
        }
    }

    fn connect(&mut self, connections: &Connections) {
        self.audio_in = connections.input(self.audio_port());
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let with_interferer = self.channel_spec.interference.is_some();
        let videos = 1 + usize::from(with_interferer);
        let count_ok = inputs.len() == videos + usize::from(self.audio_in);
        let input = match &inputs[..inputs.len().min(videos)] {
            [SignalFormat::AnalogVideo(input)] if count_ok && !with_interferer => *input,
            [
                SignalFormat::AnalogVideo(input),
                SignalFormat::AnalogVideo(_),
            ] if count_ok && with_interferer => *input,
            _ => {
                return Err(ModuleError::InvalidInput(if with_interferer {
                    "two [ANALOG-VIDEO] inputs: the signal (composite, S-Video or RF) and the \
                     interferer (RF); and [ANALOG-AUDIO] on the audio input if wired"
                        .into()
                } else {
                    "one [ANALOG-VIDEO] input (composite, S-Video or RF), and [ANALOG-AUDIO] on \
                     the audio input if wired"
                        .into()
                }));
            }
        };
        let audio = match (self.audio_in, inputs.last()) {
            (true, Some(audio @ SignalFormat::AnalogAudio(a))) => {
                check_av_formats(&inputs[0], audio)?;
                Some(*a)
            }
            (true, _) => {
                return Err(ModuleError::InvalidInput(
                    "[ANALOG-AUDIO] on the audio input".into(),
                ));
            }
            (false, _) => None,
        };
        self.modulator = if input.form == SignalForm::Rf {
            if audio.is_some() {
                return Err(ModuleError::InvalidInput(
                    "the audio goes on the sound carrier the modulator adds: an RF input \
                     already carries its sound, so leave the audio input unwired"
                        .into(),
                ));
            }
            None
        } else {
            Some(Modulator::new(input, &self.spec)?)
        };
        let out = self.modulator.as_ref().map_or(input, Modulator::format);
        self.sound = match (&self.modulator, audio) {
            (Some(m), Some(a)) if self.spec.sound_carrier => {
                let multiplex = match self.stereo {
                    Some(x) => x,
                    None if self.dual && m.system() == RfSystem::M => Multiplex::Eiaj,
                    None if self.dual || a.clock.layout == ChannelLayout::Stereo => {
                        Multiplex::usual_for(m.system(), &out)
                    }
                    None => Multiplex::Mono,
                };
                Some(SoundModulator::new(
                    &out,
                    m.system(),
                    &a,
                    multiplex,
                    self.dual,
                )?)
            }
            _ => None,
        };
        let channel = Channel::new(out, &self.channel_spec)?;
        if with_interferer && let SignalFormat::AnalogVideo(other) = &inputs[1] {
            channel.check_interferer(other)?;
        }
        self.channel = (!channel.is_neutral()).then_some(channel);
        Ok(vec![SignalFormat::AnalogVideo(out)])
    }

    fn process(
        &mut self,
        port: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        let audio_port = self.audio_port();
        match port {
            0 if self.sound.is_some() => self.av.push_video(input)?,
            0 => self.wanted.push_back(input),
            // With no sound carrier the audio has nowhere to go.
            p if p == audio_port => {
                if self.sound.is_some() {
                    self.av.push_audio(input)?;
                }
            }
            _ => self.interferers.push_back(input),
        }
        if let Some(sound) = &mut self.sound {
            while let Some((video, audio)) = self.av.next_pair()? {
                let Signal::AnalogAudio(block) = &*audio else {
                    return Err(ModuleError::InvalidInput(format!(
                        "a {} unit on the audio input",
                        audio.kind()
                    )));
                };
                sound.push(block)?;
                self.wanted.push_back(video);
            }
        }
        self.pump(out, ctx, false)
    }

    /// Fields left without an interferer go out without one, and those past the audio with
    /// silence; spare interferer fields and audio blocks are dropped.
    fn finish(&mut self, out: &mut Outputs, ctx: &Context) -> Result<(), ModuleError> {
        if let Some(sound) = &mut self.sound {
            sound.finish();
            let (video, _) = self.av.take_leftovers();
            self.wanted.extend(video);
        }
        self.pump(out, ctx, true)?;
        self.interferers.clear();
        Ok(())
    }
}

/// The sound carrier's settings with a sound carrier, each echo's with that many echoes, the
/// other station's with interference, the impulses' with impulses; the system is the key mode.
fn hints(p: &mut [ParamSpec]) {
    hint(p, &["rf_system"], |s| s.key());
    hint(p, &["strength_dbuv"], |s| s.typical(30.0, 80.0));
    hint(
        p,
        &[
            "sound_level_db",
            "sound_noise",
            "sound_buzz",
            "sound_stereo",
            "sound_dual",
        ],
        |s| s.only_when(When::Is("sound_carrier", &["true"])),
    );
    let echo = |n: f64| move |s: ParamSpec| s.only_when(When::Above("ghosts", n));
    hint(
        p,
        &["ghost1_delay_us", "ghost1_db", "ghost1_phase_deg"],
        echo(0.0),
    );
    hint(
        p,
        &["ghost2_delay_us", "ghost2_db", "ghost2_phase_deg"],
        echo(1.0),
    );
    hint(
        p,
        &["ghost3_delay_us", "ghost3_db", "ghost3_phase_deg"],
        echo(2.0),
    );
    hint(
        p,
        &["ghost4_delay_us", "ghost4_db", "ghost4_phase_deg"],
        echo(3.0),
    );
    hint(
        p,
        &["ghost1_db", "ghost2_db", "ghost3_db", "ghost4_db"],
        |s| s.typical(-30.0, -6.0),
    );
    hint(
        p,
        &["interferer_offset_khz", "interferer_timing_lines"],
        |s| s.only_when(When::Not(&When::Is("interference", &["none"]))),
    );
    hint(p, &["impulse_dbuv", "impulse_us", "impulse_source"], |s| {
        s.only_when(When::Above("impulse_rate_hz", 0.0))
    });
    hint(p, &["impulse_rate_hz"], |s| s.special(0.0, "none"));
    guide(p);
}

/// The damage parameters' guide: what each looks like, its cause, and what some values look
/// like (received by a TV, or by A2A or the ADC).
fn guide(p: &mut [ParamSpec]) {
    hint(p, &["strength_dbuv"], |s| {
        s.looks_like(
            "The weaker the signal, the more snow: moving grain over the whole picture, then \
             the colour fading out (the colour killer turns it off) and the picture sinking \
             into the snow.",
        )
        .cause(
            "Distance from the transmitter, hills and buildings in the way, a poor or indoor \
             aerial, long or lossy downleads.",
        )
        .guide(&[
            (
                30.0,
                "deep in snow, no colour: a fringe area on rabbit ears",
            ),
            (40.0, "heavy snow, the colour still on"),
            (50.0, "snow you notice"),
            (60.0, "light grain"),
            (70.0, "clean but for faint grain: a good roof aerial"),
        ])
    });
    hint(p, &["video_gain_db"], |s| {
        s.typical(-2.0, 2.0)
            .looks_like(
                "Too low, a flat, grey, dim picture; too high, whites crushed flat (the \
                 carrier runs out) with buzz on the sound, and the sync clipped.",
            )
            .cause("A modulator's video level set wrong, or a source too hot for it.")
            .guide(&[
                (-4.0, "a dim, flat picture"),
                (0.0, "right"),
                (2.0, "light colours washing out: a console's RF box"),
                (5.0, "light colours flattened to white"),
            ])
    });
    hint(p, &["chroma_delay_ns"], |s| {
        s.typical(-50.0, 200.0)
            .looks_like(
                "The colour shifted against the outlines: late (positive) bleeds it to the \
                 right of objects, early to the left.",
            )
            .cause("A cheap modulator's filters delaying the chroma band more than the luma.")
            .guide(&[
                (-150.0, "colour leading the outlines"),
                (50.0, "a VCR's: barely visible"),
                (150.0, "colour a couple of pixels right: a console's RF box"),
                (300.0, "colour fringes to the right of everything"),
            ])
    });
    hint(p, &["chroma_level_db"], |s| {
        s.typical(-3.0, 2.0)
            .looks_like("Paler colour (negative) or stronger, garish colour (positive).")
            .cause("A modulator's response sloping across the band: often down at the colour.")
            .guide(&[
                (-6.0, "washed out"),
                (-2.0, "slightly pale: a console's RF box"),
                (0.0, "right"),
                (4.0, "garish colour"),
            ])
    });
    hint(p, &["sound_noise"], |s| {
        s.typical(0.0, 50.0)
            .looks_like(
                "Nothing on a well-tuned set; tuned high, or on an envelope detector, a fine \
                 pattern over the picture that moves with the sound.",
            )
            .cause("The programme's sound, on its carrier just above the picture's.")
            .guide(&[
                (10.0, "quiet speech"),
                (30.0, "a broadcast's ordinary level"),
                (80.0, "loud music"),
            ])
    });
    hint(p, &["sound_buzz"], |s| {
        s.typical(0.0, 30.0)
            .looks_like(
                "A buzz on the sound at the field rate that changes with the picture (bright \
                 scenes buzz louder); on the picture only where the sound carrier reaches it.",
            )
            .cause("The picture leaking into a cheap modulator's sound oscillator.")
            .guide(&[
                (5.0, "a VCR's faint buzz"),
                (30.0, "a console's RF box: obvious buzz"),
                (80.0, "a loud buzz"),
            ])
    });
    hint(p, &["ghosts"], |s| {
        s.looks_like(
            "Fainter copies of the picture to its right (an echo arriving later), each its own \
             distance and strength: outlines doubled or smeared.",
        )
        .cause(
            "Multipath: the signal also arriving by reflection off buildings, hills or \
             aircraft, or (a pre-ghost) leaking into a cable ahead of the cable feed.",
        )
        .guide(&[
            (1.0, "one ghost"),
            (2.0, "two: a city street"),
            (4.0, "many: outlines smeared over a wide area"),
        ])
    });
    for ids in [
        [
            "ghost1_delay_us",
            "ghost2_delay_us",
            "ghost3_delay_us",
            "ghost4_delay_us",
        ],
        ["ghost1_db", "ghost2_db", "ghost3_db", "ghost4_db"],
        [
            "ghost1_phase_deg",
            "ghost2_phase_deg",
            "ghost3_phase_deg",
            "ghost4_phase_deg",
        ],
    ] {
        hint(p, &ids, |s| {
            s.cause(
                "Where the reflection comes from: each µs of delay is 300 m more path; its \
                 strength and phase are what it bounced off and the aerial's pattern.",
            )
        });
    }
    hint(
        p,
        &[
            "ghost1_delay_us",
            "ghost2_delay_us",
            "ghost3_delay_us",
            "ghost4_delay_us",
        ],
        |s| {
            s.typical(-1.0, 20.0)
                .looks_like(
                    "How far right of the picture the ghost sits: about 14 pixels per µs on a \
                     720-wide picture (left, for a pre-ghost).",
                )
                .guide(&[
                    (-1.0, "a pre-ghost just left of edges"),
                    (0.5, "a smear right of edges"),
                    (2.0, "a ghost about 30 pixels right"),
                    (12.0, "a distinct second picture well to the right"),
                    (35.0, "a ghost most of the way across"),
                ])
        },
    );
    hint(
        p,
        &["ghost1_db", "ghost2_db", "ghost3_db", "ghost4_db"],
        |s| {
            s.looks_like("How strong the ghost is against the picture.")
                .guide(&[
                    (-30.0, "faint, on sharp edges only"),
                    (-20.0, "a visible ghost"),
                    (-10.0, "a clear second picture"),
                    (
                        -3.0,
                        "almost as strong: a double picture, the colour unstable",
                    ),
                ])
        },
    );
    hint(
        p,
        &[
            "ghost1_phase_deg",
            "ghost2_phase_deg",
            "ghost3_phase_deg",
            "ghost4_phase_deg",
        ],
        |s| {
            s.looks_like(
                "The ghost's polarity: like the picture (0°), light and dark swapped (180°), \
                 or an outline of the edges (±90°).",
            )
            .guide(&[
                (-90.0, "an outline of the edges"),
                (0.0, "a positive ghost, like the picture"),
                (90.0, "an outline, the other way round"),
                (180.0, "a negative ghost"),
            ])
        },
    );
    hint(p, &["interference"], |s| {
        s.looks_like(
            "On the same channel: horizontal bars (venetian blinds) drifting through the \
             picture, the other station's picture faintly over it. Next to it: a fine \
             herringbone from the neighbour's carriers.",
        )
        .cause(
            "A distant transmitter on the same channel coming in under lifted conditions \
             (high pressure, summer evenings), or a strong station on the neighbouring channel.",
        )
    });
    hint(p, &["interferer_offset_khz"], |s| {
        s.typical(-20.0, 20.0)
            .looks_like("How far apart the two carriers are: it sets how many blinds and how fine.")
            .cause(
                "Transmitters on a shared channel were offset by a few kHz on purpose, so the \
                 bars are fine and less visible; a precision offset made them finer still.",
            )
            .guide(&[
                (0.0, "in step: no bars, the other picture faint and still"),
                (1.0, "coarse bars (17–20 a field) drifting slowly"),
                (10.0, "fine bars: a precision offset"),
                (30.0, "a fine pattern"),
            ])
    });
    hint(p, &["interferer_timing_lines"], |s| {
        s.looks_like(
            "Where the other station's field starts against ours: its sync and blanking show \
             as a dark bar across the picture, which rolls if the stations aren't locked.",
        )
        .cause("Two stations' fields are never in step unless they share a sync source.")
        .guide(&[
            (0.0, "in step: its blanking hidden in ours"),
            (25.0, "its blanking bar near the top"),
            (150.0, "its blanking bar across the middle"),
        ])
    });
    hint(p, &["impulse_rate_hz"], |s| {
        s.typical(0.0, 500.0)
            .looks_like("Specks and short streaks flashing up all over the picture.")
            .cause(
                "Electrical sparks near the aerial: car and moped ignitions, motors with \
                 brushes, thermostats, electric fences.",
            )
            .guide(&[
                (10.0, "a speck now and then"),
                (100.0, "a couple of specks a field: a passing car"),
                (500.0, "a sprinkle of specks in every field"),
                (2000.0, "dozens of specks a field"),
            ])
    });
    hint(p, &["impulse_dbuv"], |s| {
        s.typical(40.0, 80.0)
            .looks_like("How strong the impulses are against the signal: faint specks to streaks that knock the sync.")
            .cause("How close and how strong the source of the sparks is.")
            .guide(&[
                (40.0, "lost under a 70 dBµV signal"),
                (60.0, "faint dots"),
                (80.0, "clear dots and dashes"),
            ])
    });
    hint(p, &["impulse_us"], |s| {
        s.typical(0.1, 1.0)
            .looks_like("How long each impulse is: dots, dashes or streaks.")
            .cause("The spark's length, and how the receiver's IF rings with it.")
            .guide(&[(0.1, "dots"), (0.3, "short dashes"), (2.0, "streaks")])
    });
    hint(p, &["impulse_source"], |s| {
        s.looks_like(
            "Ignition: specks at random all over. An appliance: bands of specks at the mains \
             peaks, standing still on 625 lines and creeping up or down on 525.",
        )
        .cause(
            "A car's ignition, or a mains appliance with a brushed motor (a hair dryer, a drill).",
        )
    });
    hint(p, &["level_change_db"], |s| {
        s.typical(-20.0, 10.0)
            .looks_like("Like a change of signal strength: a loss adds snow, a gain can overload the tuner.")
            .cause(
                "What lies between the aerial and the set: a splitter (−4 dB a way), a long \
                 cable, an amplifier.",
            )
            .guide(&[
                (-30.0, "a heavy loss: deep snow"),
                (-8.0, "a four-way splitter: more snow on a weak signal"),
                (0.0, "nothing"),
                (15.0, "an amplifier"),
            ])
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rf::RfSystem;
    use mrvs_core::module::{ParamValue, Registry};

    #[test]
    fn parameters_map_to_the_spec() {
        let mut r = Registry::new();
        super::super::register(&mut r).unwrap();
        assert_eq!(r.get(TYPE_ID).unwrap().category, Category::Signal);
        let p = r.params_for(TYPE_ID, None, &[]).unwrap();
        let (spec, channel) = settings(&p);
        assert_eq!(spec, ModulatorSpec::default());
        assert_eq!(channel, ChannelSpec::default());
        let m = r.instantiate(TYPE_ID, &p).unwrap();
        // The optional audio input after the signal's.
        let names: Vec<_> = m
            .ports()
            .inputs
            .iter()
            .map(|p| (p.name, p.optional))
            .collect();
        assert_eq!(names, [("in", false), ("audio", true)]);
        let f = ParamValue::Float;
        let e = |s: &str| ParamValue::Enum(s.into());
        let p = r
            .params_for(
                TYPE_ID,
                None,
                &[
                    ("rf_system", e("i")),
                    ("strength_dbuv", f(40.0)),
                    ("sound_carrier", ParamValue::Bool(false)),
                    ("sound_level_db", f(-6.0)),
                    ("video_gain_db", f(1.5)),
                    ("chroma_delay_ns", f(80.0)),
                    ("chroma_level_db", f(-2.0)),
                    ("sound_noise", f(20.0)),
                    ("sound_buzz", f(10.0)),
                    ("ghosts", ParamValue::Int(2)),
                    ("ghost2_db", f(-12.0)),
                    ("interference", e("lower_adjacent")),
                    ("interferer_offset_khz", f(-3.0)),
                    ("interferer_timing_lines", f(100.0)),
                    ("impulse_rate_hz", f(50.0)),
                    ("impulse_dbuv", f(70.0)),
                    ("impulse_us", f(0.5)),
                    ("impulse_source", e("appliance")),
                    ("level_change_db", f(-20.0)),
                ],
            )
            .unwrap();
        let (spec, channel) = settings(&p);
        assert_eq!(
            spec,
            ModulatorSpec {
                system: Some(RfSystem::I),
                strength_dbuv: 40.0,
                sound_carrier: false,
                sound_level_db: -6.0,
                video_gain_db: 1.5,
                chroma_delay_ns: 80.0,
                chroma_level_db: -2.0,
                sound_noise: 0.2,
                sound_buzz: 0.1,
            }
        );
        assert_eq!(
            channel,
            ChannelSpec {
                system: Some(RfSystem::I),
                echoes: vec![
                    Echo {
                        delay_us: 2.0,
                        level_db: -10.0,
                        phase_deg: 0.0,
                    },
                    Echo {
                        delay_us: 5.0,
                        level_db: -12.0,
                        phase_deg: 90.0,
                    },
                ],
                interference: Some(Interference {
                    kind: InterfererKind::LowerAdjacent,
                    offset_hz: -3000.0,
                    timing_lines: 100.0,
                }),
                impulses: Some(Impulses {
                    rate_hz: 50.0,
                    peak_dbuv: 70.0,
                    width_us: 0.5,
                    source: ImpulseSource::Appliance,
                }),
                level_change_db: -20.0,
            }
        );
        // The interferer input appears with interference.
        let m = r.instantiate(TYPE_ID, &p).unwrap();
        // The interferer keeps port 1; the audio comes after it.
        let names: Vec<_> = m.ports().inputs.iter().map(|p| p.name).collect();
        assert_eq!(names, ["in", "interferer", "audio"]);
        // The presets apply.
        for preset in ["transmitter", "vcr", "console"] {
            assert!(r.params_for(TYPE_ID, Some(preset), &[]).is_ok(), "{preset}");
        }
    }
}
