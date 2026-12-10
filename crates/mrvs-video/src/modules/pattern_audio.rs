//! The pattern sources' `audio` output: a test tone ([`crate::tone`]) in blocks at the pattern's
//! unit rate, `[DIGITAL-AUDIO]` from `input.test_pattern` and `[ANALOG-AUDIO]` volts (line-up
//! 0 dBu) from `input.analog_test_pattern`. Made only when the output is connected.

use mrvs_core::Rational;
use mrvs_core::module::{
    Connections, Context, EnumOption, ModuleError, ParamSpec, ParamValue, Params, Preset, Unit,
    When, hint,
};
use mrvs_core::signal::audio::{
    Alignment, AnalogAudioFormat, AudioBlock, AudioClock, ChannelLayout, DigitalAudioFormat,
};
use mrvs_core::signal::{Signal, SignalFormat};
use rand_core::Rng as _;

use super::opt;
use super::settings::{choice, float};
use crate::tone::{Flash, Span, Tone};

const GROUP: &str = "Audio";

const TONES: &[EnumOption] = &[
    opt("lineup", "Line-up tone"),
    opt("ebu_ident", "EBU stereo ident"),
    opt("glits", "BBC GLITS"),
    opt("sweep", "Log sweep"),
    opt("multitone", "Multitone (octaves)"),
    opt("pink", "Pink noise"),
    opt("white", "White noise"),
    opt("beep", "Sync beep (with the flash)"),
];

const RATES: &[EnumOption] = &[
    opt("48000", "48 kHz"),
    opt("44100", "44.1 kHz"),
    opt("32000", "32 kHz"),
];

const CHANNELS: &[EnumOption] = &[opt("stereo", "Stereo"), opt("mono", "Mono")];

const BITS: &[EnumOption] = &[
    opt("16", "16-bit"),
    opt("20", "20-bit"),
    opt("24", "24-bit"),
];

/// The flash period, shared by the flash pattern and the beep.
pub fn flash_param() -> ParamSpec {
    float(
        "flash_period_s",
        "Flash period",
        "Flash pattern and sync beep: one unit (frame or field) flashes white and beeps at the \
         start of each period. 1 s gives countdown beeps.",
        "Pattern",
        (0.04, 60.0, Unit::Seconds),
        1.0,
    )
}

/// The audio output's parameters (`bits` only for `[DIGITAL-AUDIO]`).
pub fn audio_params(digital: bool) -> Vec<ParamSpec> {
    let mut params = vec![
        choice(
            "tone",
            "Tone",
            "The audio output's test signal. The line-up tone is a steady sine; the EBU ident \
             cuts the left channel for 250 ms every 3 s; GLITS cuts the left once and the right \
             twice for 250 ms in a 4 s cycle; the multitone sounds the octave centres 31.5 Hz to \
             16 kHz at once; the sync beep fills each flashing unit.",
            GROUP,
            TONES,
            "lineup",
        ),
        float(
            "tone_level_dbfs",
            "Tone level",
            "dBFS: a sine's peak against full scale. −18 is the EBU line-up level (0 dBu from \
             the analog source), −20 SMPTE's. Noise and the multitone have the r.m.s. of a sine \
             at this level.",
            GROUP,
            (-60.0, 0.0, Unit::Db),
            -18.0,
        ),
        float(
            "tone_hz",
            "Tone frequency",
            "Line-up, idents and beep: the sine's frequency (1 kHz as the standards have it).",
            GROUP,
            (20.0, 20_000.0, Unit::Hz),
            1000.0,
        ),
        float(
            "sweep_start_hz",
            "Sweep start",
            "Log sweep: where it starts.",
            GROUP,
            (10.0, 24_000.0, Unit::Hz),
            20.0,
        ),
        float(
            "sweep_end_hz",
            "Sweep end",
            "Log sweep: where it ends (kept below half the sample rate).",
            GROUP,
            (10.0, 24_000.0, Unit::Hz),
            20_000.0,
        ),
        float(
            "sweep_period_s",
            "Sweep period",
            "Log sweep: how long one sweep takes before it starts again.",
            GROUP,
            (0.1, 600.0, Unit::Seconds),
            10.0,
        ),
        choice(
            "audio_rate",
            "Audio rate",
            "The sample rate: 48 kHz is video's, 44.1 kHz CD's, 32 kHz NICAM's.",
            GROUP,
            RATES,
            "48000",
        ),
        choice(
            "audio_channels",
            "Audio channels",
            "Stereo, or mono (the left channel's signal).",
            GROUP,
            CHANNELS,
            "stereo",
        ),
    ];
    if digital {
        params.push(choice(
            "audio_bits",
            "Audio bits",
            "Bits per sample the tone is rounded to.",
            GROUP,
            BITS,
            "24",
        ));
    }
    let only =
        |tones: &'static [&'static str]| move |s: ParamSpec| s.only_when(When::Is("tone", tones));
    hint(&mut params, &["tone"], |s| s.key());
    hint(
        &mut params,
        &["tone_hz"],
        only(&["lineup", "ebu_ident", "glits", "beep"]),
    );
    hint(
        &mut params,
        &["sweep_start_hz", "sweep_end_hz", "sweep_period_s"],
        only(&["sweep"]),
    );
    params
}

/// The flash period applies to the flash pattern and the beep.
pub fn flash_hint(params: &mut [ParamSpec]) {
    hint(params, &["flash_period_s"], |s| {
        s.only_when(When::Any(&[
            When::Is("pattern", &["flash"]),
            When::Is("tone", &["beep"]),
        ]))
    });
}

/// Bars and tone, and the flash and beep, for either source; `video` holds each preset's
/// format settings.
pub fn presets(video: [&[(&'static str, &'static str)]; 2]) -> Vec<Preset> {
    let e = |v: &str| ParamValue::Enum(v.into());
    let preset = |id,
                  name,
                  description,
                  values: &[(&'static str, ParamValue)],
                  format: &[(&'static str, &'static str)]| {
        let mut values = values.to_vec();
        values.extend(format.iter().map(|&(k, v)| (k, e(v))));
        Preset {
            id,
            name,
            description,
            values,
        }
    };
    vec![
        preset(
            "ebu_bars_and_tone",
            "EBU bars and tone",
            "EBU 100/0/75/0 bars with the EBU stereo ident at −18 dBFS (0 dBu).",
            &[
                ("pattern", e("ebu_bars")),
                ("tone", e("ebu_ident")),
                ("tone_level_dbfs", ParamValue::Float(-18.0)),
                ("tone_hz", ParamValue::Float(1000.0)),
            ],
            video[0],
        ),
        preset(
            "smpte_bars_and_tone",
            "SMPTE bars and tone",
            "SMPTE colour bars with 1 kHz line-up tone at −20 dBFS (SMPTE RP 155).",
            &[
                ("pattern", e("smpte_bars")),
                ("tone", e("lineup")),
                ("tone_level_dbfs", ParamValue::Float(-20.0)),
                ("tone_hz", ParamValue::Float(1000.0)),
            ],
            video[1],
        ),
        preset(
            "flash_and_beep",
            "Flash and beep",
            "A white unit and a 1 kHz beep of the same length every second, for A/V sync.",
            &[
                ("pattern", e("flash")),
                ("tone", e("beep")),
                ("flash_period_s", ParamValue::Float(1.0)),
                ("tone_hz", ParamValue::Float(1000.0)),
            ],
            &[],
        ),
    ]
}

/// The source's audio output.
pub struct PatternAudio {
    tone: Tone,
    /// A sine's peak, full scale 1.0.
    level: f64,
    rate: u32,
    layout: ChannelLayout,
    /// `[DIGITAL-AUDIO]` bits, or `None` for `[ANALOG-AUDIO]`.
    bits: Option<u8>,
    flash: Flash,
    /// Whether anything takes the audio (output `port`).
    wanted: bool,
    port: usize,
    clock: Option<AudioClock>,
}

impl PatternAudio {
    /// From the source's `params`; the audio is output `port`.
    pub fn new(params: &Params, digital: bool, port: usize) -> PatternAudio {
        let rate = params.enum_id("audio_rate").parse().unwrap_or(48_000);
        let hz = params.f64("tone_hz");
        let nyquist = 0.45 * f64::from(rate);
        let tone = match params.enum_id("tone") {
            "ebu_ident" => Tone::EbuIdent { hz },
            "glits" => Tone::Glits { hz },
            "sweep" => Tone::Sweep {
                start_hz: params.f64("sweep_start_hz").min(nyquist),
                end_hz: params.f64("sweep_end_hz").min(nyquist),
                period_s: params.f64("sweep_period_s"),
            },
            "multitone" => Tone::Multitone,
            "pink" => Tone::Pink,
            "white" => Tone::White,
            "beep" => Tone::Beep { hz },
            _ => Tone::LineUp { hz },
        };
        PatternAudio {
            tone,
            level: libm::pow(10.0, params.f64("tone_level_dbfs") / 20.0),
            rate,
            layout: if params.enum_id("audio_channels") == "mono" {
                ChannelLayout::Mono
            } else {
                ChannelLayout::Stereo
            },
            bits: digital.then(|| params.enum_id("audio_bits").parse().unwrap_or(24)),
            flash: Flash {
                period_s: params.f64("flash_period_s"),
            },
            wanted: false,
            port,
            clock: None,
        }
    }

    pub fn connect(&mut self, connections: &Connections) {
        self.wanted = connections.output(self.port);
    }

    /// The output's format, in blocks at `unit_rate`.
    pub fn configure(&mut self, unit_rate: Rational) -> Result<SignalFormat, ModuleError> {
        let clock = AudioClock::new(self.rate, self.layout, unit_rate);
        clock.validate()?;
        self.clock = Some(clock);
        Ok(match self.bits {
            Some(bits) => SignalFormat::DigitalAudio(DigitalAudioFormat::new(clock, bits)),
            None => SignalFormat::AnalogAudio(AnalogAudioFormat::new(clock)),
        })
    }

    /// Block `k` (the block of unit `k`), if anything takes the audio.
    pub fn block(&self, k: u64, ctx: &Context) -> Result<Option<Signal>, ModuleError> {
        if !self.wanted {
            return Ok(None);
        }
        let clock = self.clock.expect("configured");
        let on = self.flash.is_flash(k, clock.block_rate.to_f64());
        let fs = f64::from(clock.sample_rate);
        let first = clock.first_sample(k);
        let seeds = ctx.seeder.stream(1);
        let fill = |c: usize, out: &mut [f32], scale: f64| {
            let span = Span {
                channel: c,
                first,
                seed: seeds.rng(0, c as u32).next_u64(),
                on,
            };
            self.tone.fill(span, fs, self.level * scale, out);
        };
        Ok(Some(match self.bits {
            Some(bits) => {
                let mut block = AudioBlock::new(DigitalAudioFormat::new(clock, bits), k)?;
                let lsb = block.format().lsb();
                for c in 0..block.channel_count() {
                    let out = block.channel_mut(c);
                    fill(c, out, 1.0);
                    for s in out.iter_mut() {
                        let steps =
                            libm::round(f64::from(*s) / lsb).clamp(-1.0 / lsb, 1.0 / lsb - 1.0);
                        *s = (steps * lsb) as f32;
                    }
                }
                Signal::DigitalAudio(block)
            }
            None => {
                let mut block = AudioBlock::new(AnalogAudioFormat::new(clock), k)?;
                for c in 0..block.channel_count() {
                    fill(
                        c,
                        block.channel_mut(c),
                        Alignment::EbuR68.full_scale_peak_volts(),
                    );
                }
                Signal::AnalogAudio(block)
            }
        }))
    }
}
