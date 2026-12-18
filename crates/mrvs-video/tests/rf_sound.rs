//! RF sound (#102): programme audio on the sound carrier through the modulator and back out of
//! the receiver: level, response and distortion, SNR against signal strength (with the FM
//! threshold), buzz from the picture (intercarrier against quasi-split, and off tune), system
//! L's AM, A/V alignment, determinism and a ranged run joined part-way; stereo and dual sound
//! (BTSC, EIAJ, A2): separation, the decoder following the pilot, mono compatibility; NICAM:
//! separation, dual sound, clicks near threshold, fallback to FM and a ranged run.

use std::f64::consts::{SQRT_2, TAU};

use mrvs_core::graph::{Graph, NodeId};
use mrvs_core::module::{ParamValue, Registry, Seeder};
use mrvs_core::signal::audio::DBU_VOLTS;
use mrvs_core::signal::{
    AnalogAudioFormat, AnalogField, AnalogFormat, AudioBlock, AudioClock, ChannelLayout,
    SignalForm, SignalKind,
};
use mrvs_core::standards::ColorSystem;
use mrvs_measure::audio::{Detector as Meter, Weighting, level_dbfs, thd, tone_amplitude};
use mrvs_measure::harness::capture_port;
use mrvs_measure::test_registry;
use mrvs_video::composite::{Encoder, EncoderSpec};
use mrvs_video::generate::render_field;
use mrvs_video::pattern::Pattern;
use mrvs_video::rf::sound::peak_volts;
use mrvs_video::rf::{
    DualOutput, Modulator, ModulatorSpec, Multiplex, Received, Receiver, ReceiverSpec, RfSystem,
    SoundDetector, SoundModulator, SoundSpec, StereoDecoder,
};

const FA: f64 = 48_000.0;

fn seeder() -> Seeder {
    Seeder::new(7, NodeId(1))
}

fn colour_of(system: RfSystem) -> ColorSystem {
    match system {
        RfSystem::M => ColorSystem::NtscM,
        RfSystem::N => ColorSystem::PalN,
        RfSystem::DK | RfSystem::L => ColorSystem::Secam,
        _ => ColorSystem::Pal,
    }
}

/// `pattern` as composite fields `first..first + count` at 27 MHz.
fn composite(system: ColorSystem, pattern: &Pattern, first: u64, count: u64) -> Vec<AnalogField> {
    let component = AnalogFormat::component(system.line_standard(), SignalForm::YPbPr, 2);
    let spec = EncoderSpec {
        system: Some(system),
        ..EncoderSpec::new(SignalForm::Composite)
    };
    let encoder = Encoder::new(component, &spec).unwrap();
    (first..first + count)
        .map(|i| {
            let picture = render_field(pattern, &component, i).unwrap();
            encoder.process(&picture, &seeder()).unwrap()
        })
        .collect()
}

fn grey() -> Pattern {
    Pattern::Flat {
        y: 0.5,
        pb: 0.0,
        pr: 0.0,
    }
}

fn audio_format(system: ColorSystem) -> AnalogAudioFormat {
    AnalogAudioFormat::new(AudioClock::new(
        48_000,
        ChannelLayout::Mono,
        system.line_standard().field_rate(),
    ))
}

/// Blocks `first..first + count` of `signal(t)` (volts at time t in seconds).
fn audio(
    format: AnalogAudioFormat,
    first: u64,
    count: u64,
    signal: impl Fn(f64) -> f64,
) -> Vec<AudioBlock<AnalogAudioFormat>> {
    (first..first + count)
        .map(|k| {
            let s0 = format.clock.first_sample(k);
            let samples = (0..format.clock.block_len(k))
                .map(|n| signal((s0 + n as u64) as f64 / FA) as f32)
                .collect();
            AudioBlock::from_channels(format, k, vec![samples]).unwrap()
        })
        .collect()
}

/// Stereo blocks `first..first + count` of `left(t)` and `right(t)`.
fn audio2(
    system: ColorSystem,
    first: u64,
    count: u64,
    left: impl Fn(f64) -> f64,
    right: impl Fn(f64) -> f64,
) -> Vec<AudioBlock<AnalogAudioFormat>> {
    let format = AnalogAudioFormat::new(AudioClock::new(
        48_000,
        ChannelLayout::Stereo,
        system.line_standard().field_rate(),
    ));
    (first..first + count)
        .map(|k| {
            let s0 = format.clock.first_sample(k);
            let channel = |f: &dyn Fn(f64) -> f64| {
                (0..format.clock.block_len(k))
                    .map(|n| f((s0 + n as u64) as f64 / FA) as f32)
                    .collect()
            };
            AudioBlock::from_channels(format, k, vec![channel(&left), channel(&right)]).unwrap()
        })
        .collect()
}

fn dbu(level: f64) -> f64 {
    SQRT_2 * DBU_VOLTS * libm::pow(10.0, level / 20.0)
}

struct Run {
    system: RfSystem,
    strength: f64,
    detector: SoundDetector,
    fine_tuning_hz: f64,
    video_gain_db: f64,
    multiplex: Multiplex,
    dual: bool,
    decoder: StereoDecoder,
    dual_output: DualOutput,
}

impl Run {
    fn new(system: RfSystem) -> Run {
        Run {
            system,
            strength: 80.0,
            detector: SoundDetector::Intercarrier,
            fine_tuning_hz: 0.0,
            video_gain_db: 0.0,
            multiplex: Multiplex::Mono,
            dual: false,
            decoder: StereoDecoder::None,
            dual_output: DualOutput::A,
        }
    }

    fn receiver_spec(&self) -> ReceiverSpec {
        ReceiverSpec {
            system: Some(self.system),
            fine_tuning_hz: self.fine_tuning_hz,
            sound: Some(SoundSpec {
                detector: self.detector,
                audio_rate: 48_000,
                stereo: self.decoder,
                dual: self.dual_output,
            }),
            noise_figure_db: std::env::var("NF")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(6.0),
            ..ReceiverSpec::default()
        }
    }

    /// The received sound of `fields` carrying `blocks`, as one stream, with the receiver.
    fn go(
        &self,
        fields: &[AnalogField],
        blocks: &[AudioBlock<AnalogAudioFormat>],
    ) -> (Vec<f32>, Vec<u64>, Receiver) {
        let (channels, indices, r) = self.go_channels(fields, blocks);
        (channels.into_iter().next().unwrap(), indices, r)
    }

    /// [`go`](Self::go) with every channel of the received sound.
    fn go_channels(
        &self,
        fields: &[AnalogField],
        blocks: &[AudioBlock<AnalogAudioFormat>],
    ) -> (Vec<Vec<f32>>, Vec<u64>, Receiver) {
        let spec = ModulatorSpec {
            system: Some(self.system),
            strength_dbuv: self.strength,
            video_gain_db: self.video_gain_db,
            ..ModulatorSpec::default()
        };
        let m = Modulator::new(*fields[0].format(), &spec).unwrap();
        let mut sound = SoundModulator::new(
            &m.format(),
            self.system,
            blocks[0].format(),
            self.multiplex,
            self.dual,
        )
        .unwrap();
        for b in blocks {
            sound.push(b).unwrap();
        }
        sound.finish();
        let mut r = Receiver::new(m.format(), &self.receiver_spec()).unwrap();
        let mut out = Vec::new();
        for f in fields {
            assert!(sound.covers(f).unwrap());
            let rf = m.process_with_sound(f, &seeder(), &mut sound).unwrap();
            r.process(&rf, &seeder()).unwrap();
            out.extend(r.take_audio());
        }
        out.extend(r.finish_audio().unwrap());
        let indices = out.iter().map(AudioBlock::block_index).collect();
        let channels = (0..out[0].channel_count())
            .map(|c| out.iter().flat_map(|b| b.channel(c).to_vec()).collect())
            .collect();
        (channels, indices, r)
    }
}

fn db(x: f64) -> f64 {
    20.0 * libm::log10(x)
}

/// The r.m.s. level of `x` in dB below the permitted maximum's sine (the sound's SNR when `x`
/// is what silence came back as).
fn below_peak(x: &[f32]) -> f64 {
    db(peak_volts()) - level_dbfs(x, FA, Weighting::Unweighted, Meter::Rms)
}

/// `count` fields of `pattern` carrying silence, received as `run` sets it; the level of what
/// comes back, past the start, below the permitted maximum.
fn residual(run: &Run, pattern: &Pattern, count: u64) -> f64 {
    let colour = colour_of(run.system);
    let fields = composite(colour, pattern, 0, count);
    let blocks = audio(audio_format(colour), 0, count, |_| 0.0);
    let (out, _, _) = run.go(&fields, &blocks);
    below_peak(&out[out.len() / 3..])
}

/// A 1 kHz tone at line-up level comes back at its level with little distortion, a block per
/// field, on FM (M, I) and AM (L) sound.
#[test]
fn line_up_tone_round_trip() {
    for system in [RfSystem::M, RfSystem::I, RfSystem::L] {
        let colour = colour_of(system);
        let fields = composite(colour, &grey(), 0, 12);
        let blocks = audio(audio_format(colour), 0, 12, |t| {
            dbu(0.0) * libm::sin(TAU * 1000.0 * t)
        });
        let (out, indices, _) = Run::new(system).go(&fields, &blocks);
        assert_eq!(indices, (0..12).collect::<Vec<_>>(), "{system:?}");
        let tail = &out[out.len() / 3..];
        let level = db(tone_amplitude(tail, FA, 1000.0) / dbu(0.0));
        let thd = thd(tail, FA, 1000.0, 5);
        assert!(level.abs() < 0.5, "{system:?}: {level} dB");
        assert!(thd < 0.01, "{system:?}: THD {thd}");
    }
}

/// Pre-emphasis on the way and de-emphasis back: flat from 50 Hz to 15 kHz.
#[test]
fn frequency_response() {
    let freqs = [50.0, 100.0, 1000.0, 5000.0, 10_000.0, 15_000.0];
    for system in [RfSystem::M, RfSystem::G] {
        let colour = colour_of(system);
        let fields = composite(colour, &grey(), 0, 14);
        let blocks = audio(audio_format(colour), 0, 14, |t| {
            freqs
                .iter()
                .map(|f| dbu(-26.0) * libm::sin(TAU * f * t))
                .sum()
        });
        let (out, _, _) = Run::new(system).go(&fields, &blocks);
        // 0.1 s: whole cycles of every tone.
        let w = &out[4800..9600];
        for f in freqs {
            let gain = db(tone_amplitude(w, FA, f) / dbu(-26.0));
            assert!(gain.abs() < 1.0, "{system:?} {f} Hz: {gain} dB");
        }
    }
}

/// Above the FM threshold the receiver's noise gives the SNR the formula predicts; below it,
/// the SNR falls much faster. Intercarrier sound needs a stronger signal (its envelope
/// detector needs the vision carrier above the noise) and is held down by buzz.
#[test]
fn snr_follows_signal_strength() {
    for system in [RfSystem::M, RfSystem::I] {
        for strength in [20.0, 30.0, 40.0, 50.0] {
            let run = Run {
                strength,
                detector: SoundDetector::QuasiSplit,
                ..Run::new(system)
            };
            let snr = residual(&run, &grey(), 10);
            let field = &composite(colour_of(system), &grey(), 0, 1)[0];
            let spec = ModulatorSpec {
                system: Some(system),
                ..ModulatorSpec::default()
            };
            let rf = Modulator::new(*field.format(), &spec).unwrap().format();
            let expected = Receiver::new(rf, &run.receiver_spec())
                .unwrap()
                .expected_sound_snr_db(strength);
            assert!(
                (snr - expected).abs() < 2.0,
                "{system:?} at {strength} dBµV: {snr} dB, expected {expected}"
            );
        }
        let weak = Run {
            strength: 10.0,
            detector: SoundDetector::QuasiSplit,
            ..Run::new(system)
        };
        let (snr, expected) = (residual(&weak, &grey(), 10), 35.0);
        assert!(snr < expected - 6.0, "{system:?} below threshold: {snr} dB");
        let intercarrier = Run {
            strength: 15.0,
            ..Run::new(system)
        };
        assert!(residual(&intercarrier, &grey(), 10) < 20.0, "{system:?}");
    }
}

/// Buzz: silence in, a picture with a bright bar, received intercarrier. It rises off tune and
/// with over-modulation; quasi-split sound has far less.
#[test]
fn buzz_from_the_picture() {
    let system = RfSystem::M;
    let bar = Pattern::PulseBar;
    let tuned = residual(&Run::new(system), &bar, 8);
    let off = residual(
        &Run {
            fine_tuning_hz: 300.0e3,
            ..Run::new(system)
        },
        &bar,
        8,
    );
    let over = residual(
        &Run {
            video_gain_db: 2.0,
            ..Run::new(system)
        },
        &bar,
        8,
    );
    let qss = residual(
        &Run {
            detector: SoundDetector::QuasiSplit,
            ..Run::new(system)
        },
        &bar,
        8,
    );
    assert!((45.0..70.0).contains(&tuned), "on tune: {tuned} dB");
    assert!(off < tuned - 2.0, "off tune: {off} dB against {tuned}");
    assert!(
        over < tuned - 20.0,
        "over-modulated: {over} dB against {tuned}"
    );
    assert!(qss > tuned + 20.0, "quasi-split: {qss} dB against {tuned}");
}

/// A tone that starts with field 6 starts with audio block 6.
#[test]
fn audio_lines_up_with_the_fields() {
    let system = RfSystem::I;
    let colour = colour_of(system);
    let format = audio_format(colour);
    let start = format.clock.first_sample(6) as f64 / FA;
    let fields = composite(colour, &grey(), 0, 10);
    let blocks = audio(format, 0, 10, |t| {
        if t >= start {
            dbu(0.0) * libm::sin(TAU * 1000.0 * (t - start))
        } else {
            0.0
        }
    });
    let (out, _, _) = Run::new(system).go(&fields, &blocks);
    let onset = out
        .iter()
        .position(|v| f64::from(v.abs()) > 0.1 * dbu(0.0))
        .unwrap() as i64;
    let first = format.clock.first_sample(6) as i64;
    // A tenth of the peak comes 16 µs into the sine, plus the filters' rise.
    assert!(
        (onset - first).abs() <= 24,
        "onset {onset}, block 6 at {first}"
    );
}

/// The same seed gives the same sound; a run joined part-way gives the full run's blocks once
/// its filters have filled. (Its FM phase starts afresh, so the noise and buzz, which add to
/// the carrier at another angle, come out differently; on a strong signal received
/// quasi-split there is next to none.)
#[test]
fn deterministic_and_joined_part_way() {
    let system = RfSystem::G;
    let colour = colour_of(system);
    let format = audio_format(colour);
    let tone = |t: f64| dbu(0.0) * libm::sin(TAU * 440.0 * t);
    let run = Run {
        detector: SoundDetector::QuasiSplit,
        ..Run::new(system)
    };
    let fields = composite(colour, &Pattern::EbuBars, 0, 10);
    let blocks = audio(format, 0, 10, tone);
    let (full, _, _) = run.go(&fields, &blocks);
    let (again, _, _) = run.go(&fields, &blocks);
    assert_eq!(full, again);
    let (joined, indices, _) = run.go(&fields[4..], &blocks[4..]);
    assert_eq!(indices, (4..10).collect::<Vec<_>>());
    let from = (format.clock.first_sample(6) - format.clock.first_sample(4)) as usize;
    let at = format.clock.first_sample(6) as usize;
    let worst = joined[from..]
        .iter()
        .zip(&full[at..])
        .map(|(a, b)| f64::from((a - b).abs()))
        .fold(0.0, f64::max);
    assert!(worst < 1e-4 * dbu(0.0), "{worst} V");
}

fn e(id: &str) -> ParamValue {
    ParamValue::Enum(id.into())
}

/// The modules: a test pattern's line-up tone through `signal.rf` comes out of `convert.a2a`'s
/// audio output, and quantised out of `convert.adc`'s, at its level: mono, and stereo (BTSC,
/// the receiver's decoder on auto) on both channels.
#[test]
fn received_by_the_modules() {
    let r: Registry = test_registry();
    for (channels, decoder) in [("mono", "mono"), ("stereo", "auto")] {
        let source = r
            .params_for(
                "input.analog_test_pattern",
                None,
                &[
                    ("standard", e("525")),
                    ("system", e("ntsc_m")),
                    ("form", e("composite")),
                    ("pattern", e("smpte_bars")),
                    ("audio_channels", e(channels)),
                    ("duration_s", ParamValue::Float(10.0 / 59.94 - 0.001)),
                ],
            )
            .unwrap();
        for (receiver, port) in [
            ("convert.a2a", SignalKind::AnalogAudio),
            ("convert.adc", SignalKind::DigitalAudio),
        ] {
            let mut g = Graph::new();
            let src = g.add_node("input.analog_test_pattern", "Source", source.clone());
            let rf = g.add_node(
                "signal.rf",
                "RF",
                r.params_for("signal.rf", None, &[]).unwrap(),
            );
            let rx = g.add_node(
                receiver,
                "Receiver",
                r.params_for(receiver, None, &[("sound_stereo", e(decoder))])
                    .unwrap(),
            );
            g.connect(src, 0, rf, 0).unwrap();
            g.connect(src, 1, rf, 1).unwrap();
            g.connect(rf, 0, rx, 0).unwrap();
            let out = capture_port(&r, g, rx, 1, port, None);
            let sides: Vec<Vec<f32>> = match port {
                SignalKind::AnalogAudio => {
                    let blocks = out.analog_audio();
                    assert_eq!(blocks.len(), 10, "{receiver}");
                    (0..blocks[0].channel_count())
                        .map(|c| blocks.iter().flat_map(|b| b.channel(c).to_vec()).collect())
                        .collect()
                }
                _ => {
                    let blocks = out.digital_audio();
                    assert_eq!(blocks.len(), 10, "{receiver}");
                    // −18 dBFS is 0 dBu: back to volts.
                    let k = (dbu(0.0) / libm::pow(10.0, -18.0 / 20.0)) as f32;
                    (0..blocks[0].channel_count())
                        .map(|c| {
                            blocks
                                .iter()
                                .flat_map(|b| b.channel(c).iter().map(move |v| v * k))
                                .collect()
                        })
                        .collect()
                }
            };
            let want = if channels == "mono" { 1 } else { 2 };
            assert_eq!(sides.len(), want, "{receiver} {channels}");
            for samples in &sides {
                let tail = &samples[samples.len() / 3..];
                let level = db(tone_amplitude(tail, FA, 1000.0) / dbu(0.0));
                assert!(level.abs() < 0.5, "{receiver} {channels}: {level} dB");
            }
        }
    }
}

/// A 1 kHz tone on the left and 400 Hz on the right, through each multiplex and its decoder:
/// the decoder finds the pilot, each tone comes back on its side at its level, and leaks into
/// the other side well down.
#[test]
fn stereo_separation() {
    for (system, multiplex) in [
        (RfSystem::M, Multiplex::Btsc),
        (RfSystem::M, Multiplex::Eiaj),
        (RfSystem::G, Multiplex::A2),
    ] {
        let colour = colour_of(system);
        let count = 40;
        let fields = composite(colour, &grey(), 0, count);
        let blocks = audio2(
            colour,
            0,
            count,
            |t| dbu(-6.0) * libm::sin(TAU * 1000.0 * t),
            |t| dbu(-6.0) * libm::sin(TAU * 400.0 * t),
        );
        let run = Run {
            multiplex,
            decoder: StereoDecoder::Only(multiplex),
            detector: SoundDetector::QuasiSplit,
            ..Run::new(system)
        };
        let (out, _, r) = run.go_channels(&fields, &blocks);
        assert_eq!(r.sound_received(), Some(Received::Stereo), "{multiplex:?}");
        let n = out[0].len();
        let (l, rr) = (&out[0][n / 2..], &out[1][n / 2..]);
        let level = |x: &[f32], f| db(tone_amplitude(x, FA, f) / dbu(-6.0));
        let (ll, lr) = (level(l, 1000.0), level(rr, 1000.0));
        let (rl, rrr) = (level(l, 400.0), level(rr, 400.0));
        eprintln!("{multiplex:?}: L {ll:.2} (into R {lr:.1}), R {rrr:.2} (into L {rl:.1}) dB");
        assert!(
            ll.abs() < 1.0 && rrr.abs() < 1.0,
            "{multiplex:?}: {ll} {rrr} dB"
        );
        assert!(lr < -25.0 && rl < -25.0, "{multiplex:?}: {lr} {rl} dB");
    }
}

/// Two languages on EIAJ and A2: the decoder sees the dual ident, and plays what it is set to.
#[test]
fn dual_sound() {
    for (system, multiplex) in [
        (RfSystem::M, Multiplex::Eiaj),
        (RfSystem::G, Multiplex::A2),
        (RfSystem::I, Multiplex::Nicam),
    ] {
        let colour = colour_of(system);
        let count = 36;
        let fields = composite(colour, &grey(), 0, count);
        let blocks = audio2(
            colour,
            0,
            count,
            |t| dbu(0.0) * libm::sin(TAU * 1000.0 * t),
            |t| dbu(0.0) * libm::sin(TAU * 400.0 * t),
        );
        for (output, want) in [
            (DualOutput::A, [1000.0, 1000.0]),
            (DualOutput::B, [400.0, 400.0]),
            (DualOutput::Both, [1000.0, 400.0]),
        ] {
            let run = Run {
                multiplex,
                dual: true,
                // Auto is BTSC on M: a Japanese set's is EIAJ.
                decoder: if system == RfSystem::M {
                    StereoDecoder::Only(multiplex)
                } else {
                    StereoDecoder::Auto
                },
                dual_output: output,
                detector: SoundDetector::QuasiSplit,
                ..Run::new(system)
            };
            let (out, _, r) = run.go_channels(&fields, &blocks);
            assert_eq!(r.sound_received(), Some(Received::Dual), "{multiplex:?}");
            for (x, f) in out.iter().zip(want) {
                let x = &x[x.len() / 2..];
                let level = db(tone_amplitude(x, FA, f) / dbu(0.0));
                assert!(
                    level.abs() < 1.0,
                    "{multiplex:?} {output:?} {f} Hz: {level} dB"
                );
            }
        }
    }
}

/// A mono set hears a stereo broadcast as (L + R) / 2; a stereo set hears a mono broadcast on
/// both sides, its decoder staying in mono.
#[test]
fn mono_and_stereo_get_along() {
    let colour = colour_of(RfSystem::M);
    let count = 30;
    let fields = composite(colour, &grey(), 0, count);
    let left = |t: f64| dbu(0.0) * libm::sin(TAU * 1000.0 * t);
    let stereo = audio2(colour, 0, count, left, |_| 0.0);
    let run = Run {
        multiplex: Multiplex::Btsc,
        ..Run::new(RfSystem::M)
    };
    let (out, _, _) = run.go(&fields, &stereo);
    let level = db(tone_amplitude(&out[out.len() / 2..], FA, 1000.0) / dbu(0.0));
    assert!((level + 6.02).abs() < 0.5, "mono set: {level} dB");

    let mono = audio(audio_format(colour), 0, count, left);
    let run = Run {
        decoder: StereoDecoder::Auto,
        ..Run::new(RfSystem::M)
    };
    let (out, _, r) = run.go_channels(&fields, &mono);
    assert_eq!(r.sound_received(), Some(Received::Mono));
    for x in &out {
        let level = db(tone_amplitude(&x[x.len() / 2..], FA, 1000.0) / dbu(0.0));
        assert!(level.abs() < 0.5, "stereo set: {level} dB");
    }
}

/// NICAM stereo on I, G and L: each side back at its level, well separated, the decoder playing
/// NICAM with no errors on a good signal, through either detector.
#[test]
fn nicam_stereo() {
    for (system, detector) in [
        (RfSystem::I, SoundDetector::QuasiSplit),
        (RfSystem::G, SoundDetector::QuasiSplit),
        (RfSystem::I, SoundDetector::Intercarrier),
        (RfSystem::L, SoundDetector::Intercarrier),
    ] {
        let colour = colour_of(system);
        let count = 16;
        let fields = composite(colour, &grey(), 0, count);
        let blocks = audio2(
            colour,
            0,
            count,
            |t| dbu(0.0) * libm::sin(TAU * 1000.0 * t),
            |t| dbu(0.0) * libm::sin(TAU * 400.0 * t),
        );
        let run = Run {
            multiplex: Multiplex::Nicam,
            decoder: StereoDecoder::Only(Multiplex::Nicam),
            detector,
            ..Run::new(system)
        };
        let (out, indices, r) = run.go_channels(&fields, &blocks);
        assert_eq!(indices, (0..count).collect::<Vec<_>>());
        let status = r.sound_nicam_status().unwrap();
        eprintln!("{system:?} {detector:?}: {status:?}");
        assert_eq!(r.sound_received(), Some(Received::Stereo), "{system:?}");
        assert_eq!(
            (status.faw_errors, status.parity_errors),
            (0, 0),
            "{system:?}"
        );
        let n = out[0].len();
        let (l, rr) = (&out[0][n / 2..], &out[1][n / 2..]);
        let level = |x: &[f32], f| db(tone_amplitude(x, FA, f) / dbu(0.0));
        let (ll, lr) = (level(l, 1000.0), level(rr, 1000.0));
        let (rl, rrr) = (level(l, 400.0), level(rr, 400.0));
        let distortion = thd(l, FA, 1000.0, 5);
        eprintln!("L {ll:.2} (into R {lr:.1}), R {rrr:.2} (into L {rl:.1}) dB, THD {distortion}");
        assert!(
            ll.abs() < 0.2 && rrr.abs() < 0.2,
            "{system:?}: {ll} {rrr} dB"
        );
        assert!(lr < -80.0 && rl < -80.0, "{system:?}: {lr} {rl} dB");
        assert!(distortion < 0.002, "{system:?}: THD {distortion}");
    }
}

/// Near NICAM's threshold (about 30 dBµV quasi-split on I with a 6 dB noise figure) bit errors
/// get through: parity errors are concealed, but the unprotected LSBs click, more as the signal
/// weakens. A little further down the set falls back to the FM carrier's mono. A NICAM set with
/// no NICAM carrier plays the FM sound.
#[test]
fn nicam_clicks_then_fallback() {
    let system = RfSystem::I;
    let colour = colour_of(system);
    let count = 20;
    let fields = composite(colour, &grey(), 0, count);
    let blocks = audio2(
        colour,
        0,
        count,
        |t| dbu(0.0) * libm::sin(TAU * 1000.0 * t),
        |_| 0.0,
    );
    let level = |x: &[f32]| db(tone_amplitude(x, FA, 1000.0) / dbu(0.0));
    let mut last_clicks = None;
    for (strength, playing) in [(40.0, true), (30.0, true), (29.0, true), (26.0, false)] {
        let run = Run {
            multiplex: Multiplex::Nicam,
            decoder: StereoDecoder::Only(Multiplex::Nicam),
            detector: SoundDetector::QuasiSplit,
            strength,
            ..Run::new(system)
        };
        let (out, _, r) = run.go_channels(&fields, &blocks);
        let status = r.sound_nicam_status().unwrap();
        // The right side is silent: what comes out on it is clicks (or, fallen back, the mono).
        let right = &out[1][out[1].len() / 4..];
        let clicks = right
            .iter()
            .filter(|v| f64::from(v.abs()) > 1e-3 * dbu(0.0))
            .count();
        let rate = status.parity_errors as f64 / (status.frames * 64) as f64;
        eprintln!("{strength} dBµV: parity errors {rate:.1e}, {clicks} clicks, {status:?}");
        assert_eq!(status.playing, playing, "{strength} dBµV");
        if playing {
            assert_eq!(r.sound_received(), Some(Received::Stereo));
            if strength >= 40.0 {
                assert_eq!((status.parity_errors, clicks), (0, 0));
            } else {
                assert!(status.parity_errors > 0 && clicks > 0, "{strength} dBµV");
                assert!(last_clicks.is_some_and(|c| clicks > c), "{strength} dBµV");
            }
            last_clicks = Some(clicks);
        } else {
            assert_eq!(r.sound_received(), Some(Received::Mono));
            assert!(rate > 0.01, "{rate}");
            let l = level(right);
            assert!((l + 6.02).abs() < 0.5, "fallen back: {l} dB");
        }
    }
    // No NICAM carrier: the FM sound on both sides.
    let mono = audio(audio_format(colour), 0, count, |t| {
        dbu(0.0) * libm::sin(TAU * 1000.0 * t)
    });
    let run = Run {
        decoder: StereoDecoder::Auto,
        detector: SoundDetector::QuasiSplit,
        ..Run::new(system)
    };
    let (out, _, r) = run.go_channels(&fields, &mono);
    assert_eq!(r.sound_received(), Some(Received::Mono));
    assert!(!r.sound_nicam_status().unwrap().playing);
    for x in &out {
        let l = level(&x[x.len() / 2..]);
        assert!(l.abs() < 0.5, "no NICAM: {l} dB");
    }
}

/// A ranged run joined part-way decodes NICAM as the full run does, once the decoder has
/// locked (the J.17 filters' start-up long gone).
#[test]
fn nicam_joined_part_way() {
    let system = RfSystem::I;
    let colour = colour_of(system);
    let fields = composite(colour, &Pattern::EbuBars, 0, 12);
    let blocks = audio2(
        colour,
        0,
        12,
        |t| dbu(0.0) * libm::sin(TAU * 440.0 * t),
        |t| dbu(-6.0) * libm::sin(TAU * 1000.0 * t),
    );
    let run = Run {
        multiplex: Multiplex::Nicam,
        decoder: StereoDecoder::Auto,
        detector: SoundDetector::QuasiSplit,
        ..Run::new(system)
    };
    let (full, _, _) = run.go_channels(&fields, &blocks);
    let (joined, indices, r) = run.go_channels(&fields[4..], &blocks[4..]);
    assert_eq!(indices, (4..12).collect::<Vec<_>>());
    assert_eq!(r.sound_received(), Some(Received::Stereo));
    let clock = blocks[0].format().clock;
    let from = (clock.first_sample(7) - clock.first_sample(4)) as usize;
    let at = clock.first_sample(7) as usize;
    for (j, f) in joined.iter().zip(&full) {
        let worst = j[from..]
            .iter()
            .zip(&f[at..])
            .map(|(a, b)| f64::from((a - b).abs()))
            .fold(0.0, f64::max);
        assert!(worst < 1e-4 * dbu(0.0), "{worst} V");
    }
}
