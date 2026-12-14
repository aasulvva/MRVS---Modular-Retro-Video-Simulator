//! The decks' sound (#99, #100): the `audio` ports of `format.vhs` and its kin against the
//! engine, silence recorded when nothing is wired in, generations, timing, the video left
//! alone, and the Hi-Fi / AFM decks (stereo, 8 mm's sound, dubbing, the output switch).

mod common;

use std::sync::Arc;

use mrvs_core::graph::{Graph, NodeId};
use mrvs_core::module::{
    CancelToken, Connections, Context, Outputs, ParamValue, Registry, Seeder, Setup,
};
use mrvs_core::signal::audio::DBU_VOLTS;
use mrvs_core::signal::{
    Alignment, AnalogAudioFormat, AnalogFormat, AudioBlock, AudioClock, ChannelLayout, Signal,
    SignalFormat, SignalKind,
};
use mrvs_core::standards::ColorSystem;
use mrvs_measure::audio::{Detector, Weighting, av_offset, frequency_response, level_dbfs};
use mrvs_measure::harness::{capture_graph, capture_port};
use mrvs_tape::colour_under::Speed;
use mrvs_tape::formats::vhs::vhs;
use mrvs_tape::linear_audio::{AudioCondition, Layout, LinearAudio, LinearTrack};

use common::*;

const FREQS: [f64; 4] = [125.0, 1000.0, 4000.0, 8000.0];

fn ctx() -> Context {
    Context {
        id: NodeId(4),
        node: 0,
        label: "Deck".into(),
        cancel: CancelToken::new(),
        seeder: Seeder::new(11, NodeId(4)),
    }
}

fn vhs_speed(lines: u32, id: &str) -> Speed {
    vhs(lines, None, false)
        .expect("VHS")
        .speeds
        .into_iter()
        .find(|s| s.id == id)
        .expect("speed")
}

/// A clean deck (no flutter, dropouts or timing errors; the ALC off, so the record level is
/// 0 dB and the chain is the engine's default) plus `extra`.
fn clean(extra: &[(&'static str, ParamValue)]) -> Vec<(&'static str, ParamValue)> {
    let mut p = deck(&[
        ("audio_flutter", ParamValue::Float(0.0)),
        ("audio_alc", ParamValue::Bool(false)),
    ]);
    p.extend(extra.iter().cloned());
    p
}

/// Plays `input` (a buffer per channel at `rate` Hz) through `module` with `params`, the audio
/// wired in (no video fields: the audio doesn't wait for them). Returns the audio out.
fn play(
    r: &Registry,
    module: &str,
    params: &[(&str, ParamValue)],
    video: AnalogFormat,
    rate: u32,
    input: &[Vec<f32>],
) -> Vec<Vec<f32>> {
    let p = r.params_for(module, None, params).unwrap();
    let mut m = r.instantiate(module, &p).unwrap();
    m.setup(&Setup::default());
    m.connect(&Connections {
        inputs: vec![true, true],
        outputs: vec![true, true],
    });
    let video = SignalFormat::AnalogVideo(video);
    let layout = match input.len() {
        1 => ChannelLayout::Mono,
        _ => ChannelLayout::Stereo,
    };
    let audio = AnalogAudioFormat::new(AudioClock::new(rate, layout, video.unit_rate()));
    let formats = m
        .configure(&[video, SignalFormat::AnalogAudio(audio)])
        .unwrap();
    let SignalFormat::AnalogAudio(out_format) = formats[1] else {
        panic!("{formats:?}");
    };
    assert_eq!(out_format.clock.sample_rate, rate);
    let ctx = ctx();
    let mut out = Outputs::default();
    let mut played: Vec<Vec<f32>> = Vec::new();
    let take = |out: &mut Outputs, played: &mut Vec<Vec<f32>>| {
        for (port, s) in out.take() {
            let Signal::AnalogAudio(b) = &*s else {
                panic!("port {port}: {}", s.kind());
            };
            assert_eq!(port, 1);
            played.resize(b.channel_count(), Vec::new());
            for (c, ch) in played.iter_mut().enumerate() {
                ch.extend_from_slice(b.channel(c));
            }
        }
    };
    let len = input[0].len();
    let mut k = 0;
    while audio.clock.first_sample(k) < len as u64 {
        let first = audio.clock.first_sample(k) as usize;
        let n = audio.clock.block_len(k);
        let channels = input
            .iter()
            .map(|x| {
                (first..first + n)
                    .map(|i| x.get(i).copied().unwrap_or(0.0))
                    .collect()
            })
            .collect();
        let block = AudioBlock::from_channels(audio, k, channels).unwrap();
        m.process(1, Signal::AnalogAudio(block).into(), &mut out, &ctx)
            .unwrap();
        take(&mut out, &mut played);
        k += 1;
    }
    m.finish(&mut out, &ctx).unwrap();
    take(&mut out, &mut played);
    assert_eq!(played[0].len() as u64, audio.clock.first_sample(k));
    played
}

/// A sum of sines at `FREQS`, each at `dbu`, `seconds` long at `fs`.
fn tones(fs: f64, dbu: f64, seconds: f64) -> Vec<f32> {
    let a = std::f64::consts::SQRT_2 * DBU_VOLTS * 10f64.powf(dbu / 20.0);
    (0..(seconds * fs) as usize)
        .map(|n| {
            FREQS
                .iter()
                .map(|f| a * (std::f64::consts::TAU * f * n as f64 / fs).sin())
                .sum::<f64>() as f32
        })
        .collect()
}

/// The gain at `FREQS` from `x` to `y`, dB, after the first 0.2 s.
fn response(x: &[f32], y: &[f32], fs: f64) -> Vec<f64> {
    let skip = (0.2 * fs) as usize;
    let n = x.len().min(y.len());
    frequency_response(&x[skip..n], &y[skip..n], fs, &FREQS)
        .into_iter()
        .map(|p| p.1)
        .collect()
}

fn ntsc() -> AnalogFormat {
    AnalogFormat::composite(ColorSystem::NtscM, 2)
}

fn pal() -> AnalogFormat {
    AnalogFormat::composite(ColorSystem::Pal, 2)
}

#[test]
fn a_tone_through_the_deck_matches_the_engine() {
    let r = registry();
    let x = tones(48_000.0, -20.0, 1.5);
    let y = play(
        &r,
        VHS,
        &clean(&[]),
        ntsc(),
        48_000,
        std::slice::from_ref(&x),
    );
    assert_eq!(y.len(), 1, "VHS's mono track");
    let deck = response(&x, &y[0], 48_000.0);

    let track = LinearTrack::vhs(525, &vhs_speed(525, "sp"), Layout::Mono);
    let mut engine = LinearAudio::new(
        &track,
        &AudioCondition::default(),
        48_000.0,
        &ctx().seeder,
        0,
    );
    let latency = engine.latency();
    let mut buf = vec![x.iter().copied().chain(vec![0.0; latency]).collect()];
    engine.process(0, 0, &mut buf);
    let alone = response(&x, &buf[0][latency..], 48_000.0);
    println!("deck {deck:.2?}, engine {alone:.2?}");
    for (d, e) in deck.iter().zip(&alone) {
        assert!((d - e).abs() < 0.1, "{deck:?} {alone:?}");
    }
    assert!(deck[1].abs() < 1.0, "1 kHz: {}", deck[1]);
}

#[test]
fn channels_fit_the_track() {
    let r = registry();
    let x = tones(48_000.0, -20.0, 0.8);
    let silent = vec![0.0; x.len()];
    // Stereo onto the mono track: half of each.
    let y = play(&r, VHS, &clean(&[]), pal(), 48_000, &[x.clone(), silent]);
    assert_eq!(y.len(), 1);
    let g = response(&x, &y[0], 48_000.0)[1];
    assert!((g + 6.0).abs() < 1.0, "{g}");
    // Mono onto the stereo track: both tracks.
    let stereo = clean(&[("audio_track", e("stereo"))]);
    let y = play(
        &r,
        BETAMAX,
        &stereo,
        pal(),
        48_000,
        std::slice::from_ref(&x),
    );
    assert_eq!(y.len(), 2);
    for ch in &y {
        let g = response(&x, ch, 48_000.0)[1];
        assert!(g.abs() < 1.0, "{g}");
    }
}

#[test]
fn an_unwired_input_plays_the_hiss() {
    let r = registry();
    // 25 PAL fields (blocks of 960 samples), half a second.
    let mut g = Graph::new();
    let source = g.add_node(
        PATTERN,
        "Pattern",
        r.params_for(
            PATTERN,
            None,
            &[
                ("standard", e("625")),
                ("system", e("pal")),
                ("duration_s", ParamValue::Float(0.49)),
            ],
        )
        .unwrap(),
    );
    let deck = g.add_node(VHS, "VHS", r.params_for(VHS, None, &clean(&[])).unwrap());
    g.connect(source, 0, deck, 0).unwrap();
    let captured = capture_port(&r, g, deck, 1, SignalKind::AnalogAudio, None);
    let blocks = captured.analog_audio();
    assert_eq!(blocks.len(), 25);
    assert!(
        blocks
            .iter()
            .enumerate()
            .all(|(k, b)| b.block_index() == k as u64
                && b.len() == 960
                && b.clock().layout == ChannelLayout::Mono)
    );
    let hiss: Vec<f32> = blocks.iter().flat_map(|b| b.channel(0).to_vec()).collect();
    let level = level_dbfs(
        &hiss[2400..],
        48_000.0,
        Weighting::Unweighted,
        Detector::Rms,
    );
    let track = LinearTrack::vhs(625, &vhs_speed(625, "sp"), Layout::Mono);
    let mol = 20.0 * (std::f64::consts::SQRT_2 * DBU_VOLTS).log10() + track.mol_db;
    let snr = mol - level;
    println!("PAL SP hiss: SNR {snr:.1} dB (set {:.1})", track.snr_db());
    assert!((snr - track.snr_db()).abs() < 1.5, "{snr}");
}

#[test]
fn generations_add_hiss_and_lose_the_top() {
    let r = registry();
    let at = |generations: i64| {
        let p = clean(&[
            ("speed", e("lp")),
            ("generations", ParamValue::Int(generations)),
        ]);
        let x = tones(48_000.0, -20.0, 1.5);
        let y = play(&r, VHS, &p, pal(), 48_000, std::slice::from_ref(&x));
        let gain = response(&x, &y[0], 48_000.0);
        let silent = play(&r, VHS, &p, pal(), 48_000, &[vec![0.0; 72_000]]);
        let hiss = level_dbfs(
            &silent[0][4800..],
            48_000.0,
            Weighting::Unweighted,
            Detector::Rms,
        );
        (gain, hiss)
    };
    let (one, hiss_one) = at(1);
    let (three, hiss_three) = at(3);
    println!("1 gen {one:.2?} {hiss_one:.1} dB; 3 gens {three:.2?} {hiss_three:.1} dB");
    assert!(three[3] < one[3] - 2.0, "8 kHz: {} vs {}", three[3], one[3]);
    // Each copy's top-end loss filters the earlier copies' hiss (mostly treble), so three
    // copies add less than the 4.8 dB three equal hisses would.
    assert!(hiss_three > hiss_one + 1.0, "{hiss_three} vs {hiss_one}");
}

#[test]
fn the_sound_stays_with_the_picture() {
    // Beeps at 1 s and 2 s: through three generations at 48 and 44.1 kHz they come out on time.
    for rate in [48_000u32, 44_100] {
        let fs = f64::from(rate);
        let mut x = vec![0.0f32; (3.0 * fs) as usize];
        for t in [1.0, 2.0] {
            let start = (t * fs) as usize;
            for n in 0..(0.02 * fs) as usize {
                let a = 0.5 * (std::f64::consts::TAU * 1000.0 * n as f64 / fs).sin();
                x[start + n] = a as f32;
            }
        }
        let p = clean(&[("generations", ParamValue::Int(3))]);
        let y = play(&registry(), UMATIC, &p, ntsc(), rate, &[x]);
        let offset = av_offset(&y[0], fs, &[1.0, 2.0], 1000.0, 0.02, 0.05).expect("beeps");
        println!("{rate} Hz: {:.3} ms", offset * 1e3);
        assert!(offset.abs() < 3e-4, "{offset}");
    }
}

#[test]
fn audio_leaves_the_video_alone() {
    // The same picture with the source's tone wired into the deck and without.
    let r = registry();
    let video = |wired: bool| {
        let mut g = Graph::new();
        let source = g.add_node(
            PATTERN,
            "Pattern",
            r.params_for(
                PATTERN,
                None,
                &[
                    ("standard", e("625")),
                    ("system", e("pal")),
                    ("duration_s", ParamValue::Float(0.07)),
                ],
            )
            .unwrap(),
        );
        let deck = g.add_node(VHS, "VHS", r.params_for(VHS, None, &[]).unwrap());
        g.connect(source, 0, deck, 0).unwrap();
        if wired {
            g.connect(source, 1, deck, 1).unwrap();
        }
        let fields: Vec<_> = capture_graph(&r, g, deck, SignalKind::AnalogVideo, None)
            .units
            .iter()
            .map(|u| match &**u {
                Signal::AnalogVideo(f) => f.clone(),
                _ => panic!("an analog field"),
            })
            .collect();
        assert_eq!(fields.len(), 4);
        checksum(&fields)
    };
    assert_eq!(video(true), video(false));
}

/// Audio re-cut by the analog standards converter (#199) pairs with its fields on a deck: PAL
/// with tone, converted to NTSC, recorded with its sound.
#[test]
fn a_converted_chain_records_its_audio() {
    let r = registry();
    let mut g = Graph::new();
    let source = g.add_node(
        PATTERN,
        "Pattern",
        r.params_for(
            PATTERN,
            None,
            &[
                ("standard", e("625")),
                ("system", e("pal")),
                ("tone", e("lineup")),
                ("duration_s", ParamValue::Float(0.1)),
            ],
        )
        .unwrap(),
    );
    let converter = "convert.standards_converter";
    let c = g.add_node(
        converter,
        "Converter",
        r.params_for(converter, None, &[]).unwrap(),
    );
    let deck = g.add_node(VHS, "VHS", r.params_for(VHS, None, &clean(&[])).unwrap());
    g.connect(source, 0, c, 0).unwrap();
    g.connect(source, 1, c, 1).unwrap();
    g.connect(c, 0, deck, 0).unwrap();
    g.connect(c, 1, deck, 1).unwrap();
    let captured = capture_port(&r, g, deck, 1, SignalKind::AnalogAudio, None);
    let blocks = captured.analog_audio();
    let indices: Vec<u64> = blocks.iter().map(|b| b.block_index()).collect();
    // The deck pairs each field with its block by index, so the blocks run on from 0 with the
    // converted fields (whole NTSC frames: eight fields from 0.1 s of PAL).
    assert_eq!(indices, (0..8).collect::<Vec<_>>());
    assert!(
        blocks
            .iter()
            .all(|b| b.clock().block_rate == mrvs_core::Rational::NTSC_FIELD)
    );
}

/// What `module` (default settings but `set`) says when audio tagged `alignment` is wired in,
/// and the alignment its audio output carries on.
fn alignment_notices(
    module: &str,
    set: &[(&str, ParamValue)],
    alignment: Option<Alignment>,
) -> Vec<String> {
    configured_with_audio(module, set, alignment).notices()
}

/// `module` (default settings but `set`), configured with stereo audio tagged `alignment`.
fn configured_with_audio(
    module: &str,
    set: &[(&str, ParamValue)],
    alignment: Option<Alignment>,
) -> Box<dyn mrvs_core::module::Module> {
    let r = registry();
    let mut p = r.params_for(module, None, &[]).unwrap();
    for (id, v) in set {
        p.set(id, v.clone()).unwrap();
    }
    let mut m = r.instantiate(module, &p).unwrap();
    m.setup(&Setup::default());
    m.connect(&Connections {
        inputs: vec![true, true],
        outputs: vec![true, true],
    });
    let video = SignalFormat::AnalogVideo(pal());
    let audio = AnalogAudioFormat::new(AudioClock::new(
        48_000,
        ChannelLayout::Stereo,
        video.unit_rate(),
    ))
    .with_alignment(alignment);
    let formats = m
        .configure(&[video, SignalFormat::AnalogAudio(audio)])
        .unwrap();
    let SignalFormat::AnalogAudio(out) = formats[1] else {
        panic!("{formats:?}");
    };
    assert_eq!(out.alignment, alignment, "{module}");
    m
}

/// A deck marks its tracks' maximum output levels (#228): at the audio input, shifted by the
/// record level, for each track recorded with the ALC off, and at the output for the track
/// that plays.
#[test]
fn a_deck_marks_its_maximum_output_levels() {
    use mrvs_core::module::PortRef;
    let dbu = |peak: f64| 20.0 * (peak / std::f64::consts::SQRT_2 / DBU_VOLTS).log10();
    let marks = |module: &str, set: &[(&str, ParamValue)]| {
        configured_with_audio(module, set, None)
            .audio_limits()
            .into_iter()
            .map(|l| (l.port, (dbu(l.peak) * 10.0).round() / 10.0, l.name))
            .collect::<Vec<_>>()
    };
    let hot = [
        ("audio_alc", ParamValue::Bool(false)),
        ("audio_level", ParamValue::Float(3.0)),
    ];
    let vhs = marks("format.vhs", &hot);
    assert_eq!(vhs.len(), 2, "{vhs:?}");
    assert_eq!((vhs[0].0, vhs[0].1), (PortRef::Input(1), 3.0), "{vhs:?}");
    assert!(
        vhs[0].2.contains("VHS") && vhs[0].2.contains("MOL"),
        "{vhs:?}"
    );
    assert_eq!((vhs[1].0, vhs[1].1), (PortRef::Output(1), 6.0), "{vhs:?}");
    let alc = marks("format.vhs", &[("audio_alc", ParamValue::Bool(true))]);
    assert!(alc.len() == 1 && alc[0].0 == PortRef::Output(1), "{alc:?}");
    let hifi = marks("format.vhs", &[("hifi", ParamValue::Bool(true))]);
    let out: Vec<_> = hifi.iter().filter(|m| m.0 == PortRef::Output(1)).collect();
    assert!(
        out.len() == 1 && out[0].1 == 10.0 && out[0].2.contains("Hi-Fi"),
        "{hifi:?}"
    );
}

/// A consumer deck at a manual record level fed by a DAC at a broadcast alignment says its full
/// scale lands far over the linear track's maximum output level (#202), counting the record
/// level; with the ALC on (the default: it compresses, not clips), a consumer-aligned DAC, audio
/// from no DAC, a record level that brings full scale under the maximum, or a U-matic (a
/// broadcast machine), it says nothing.
#[test]
fn a_broadcast_dac_into_a_consumer_deck_gets_a_notice() {
    let manual = [("audio_alc", ParamValue::Bool(false))];
    let ebu = alignment_notices("format.vhs", &manual, Some(Alignment::EbuR68));
    assert_eq!(ebu.len(), 1, "{ebu:?}");
    assert!(
        ebu[0].contains("+18 dBu") && ebu[0].contains("12 dB over"),
        "{}",
        ebu[0]
    );
    let hotter = [
        ("audio_alc", ParamValue::Bool(false)),
        ("audio_level", ParamValue::Float(3.0)),
    ];
    let ebu = alignment_notices("format.vhs", &hotter, Some(Alignment::EbuR68));
    assert!(
        ebu.len() == 1 && ebu[0].contains("+21 dBu") && ebu[0].contains("15 dB over"),
        "{ebu:?}"
    );
    let smpte = alignment_notices("format.betamax", &manual, Some(Alignment::SmpteRp155));
    assert_eq!(smpte.len(), 1, "{smpte:?}");
    let trimmed = [
        ("audio_alc", ParamValue::Bool(false)),
        ("audio_level", ParamValue::Float(-14.0)),
    ];
    for (module, set, alignment) in [
        ("format.vhs", &[][..], Some(Alignment::EbuR68)),
        ("format.betamax", &[][..], Some(Alignment::SmpteRp155)),
        ("format.vhs", &manual[..], Some(Alignment::Consumer)),
        ("format.vhs", &manual[..], None),
        ("format.vhs", &trimmed[..], Some(Alignment::EbuR68)),
        ("format.umatic", &[][..], Some(Alignment::EbuR68)),
    ] {
        let n = alignment_notices(module, set, alignment);
        assert!(n.is_empty(), "{module} {set:?} {alignment:?}: {n:?}");
    }
}

/// A stereo test: the tones on the left, silence on the right.
fn left_only(fs: f64, seconds: f64) -> Vec<Vec<f32>> {
    let x = tones(fs, -20.0, seconds);
    let silent = vec![0.0; x.len()];
    vec![x, silent]
}

#[test]
fn a_hifi_deck_plays_stereo_flat_through_a_dub() {
    let r = registry();
    let input = left_only(48_000.0, 0.8);
    for (module, extra) in [
        (VHS, vec![("hifi", ParamValue::Bool(true))]),
        (SVHS, vec![]),
        (BETAMAX, vec![("hifi", ParamValue::Bool(true))]),
        (ED_BETA, vec![]),
    ] {
        let mut params = clean(&extra);
        params.push(("generations", ParamValue::Int(2)));
        let y = play(&r, module, &params, pal(), 48_000, &input);
        assert_eq!(y.len(), 2, "{module}");
        let left = response(&input[0], &y[0], 48_000.0);
        let leak = response(&input[0], &y[1], 48_000.0);
        println!("{module}: L {left:.2?} dB, R {leak:.1?} dB");
        assert!(left.iter().all(|g| g.abs() < 1.0), "{module}: {left:?}");
        assert!(leak.iter().all(|g| *g < -40.0), "{module}: {leak:?}");
    }
}

#[test]
fn the_output_switch_plays_the_linear_track() {
    // Normal: the mono linear track (from L+R, so the left at −6 dB) on both channels, with its
    // narrower band.
    let r = registry();
    let input = left_only(48_000.0, 0.8);
    let params = clean(&[
        ("hifi", ParamValue::Bool(true)),
        ("audio_output", e("normal")),
    ]);
    let y = play(&r, VHS, &params, pal(), 48_000, &input);
    assert_eq!(y.len(), 2);
    let (l, r) = (
        response(&input[0], &y[0], 48_000.0),
        response(&input[0], &y[1], 48_000.0),
    );
    assert!(
        (l[1] + 6.0).abs() < 1.0 && (r[1] + 6.0).abs() < 1.0,
        "{l:?} {r:?}"
    );
}

#[test]
fn eight_mm_records_afm_sound() {
    let r = registry();
    let input = left_only(48_000.0, 0.8);
    let params = |extra: &[(&'static str, ParamValue)]| {
        let mut p = deck(&[("audio_alc", ParamValue::Bool(false))]);
        p.extend(extra.iter().cloned());
        p
    };
    // Video8: mono AFM by default (L+R, so the left at −6 dB); Hi8: stereo.
    let y = play(&r, VIDEO8, &params(&[]), pal(), 48_000, &input);
    assert_eq!(y.len(), 1);
    let g = response(&input[0], &y[0], 48_000.0);
    assert!(g.iter().all(|g| (g + 6.0).abs() < 1.0), "Video8: {g:?}");
    let y = play(&r, HI8, &params(&[]), pal(), 48_000, &input);
    assert_eq!(y.len(), 2);
    let l = response(&input[0], &y[0], 48_000.0);
    let leak = response(&input[0], &y[1], 48_000.0);
    assert!(l.iter().all(|g| g.abs() < 1.0), "Hi8: {l:?}");
    assert!(leak.iter().all(|g| *g < -30.0), "Hi8 R: {leak:?}");
    // Far off track the carrier is lost and, with no linear track, the sound mutes.
    let y = play(
        &r,
        VIDEO8,
        &params(&[("tracking", ParamValue::Float(0.95))]),
        pal(),
        48_000,
        &input,
    );
    let level = level_dbfs(
        &y[0][9600..],
        48_000.0,
        Weighting::Unweighted,
        Detector::Rms,
    );
    assert!(level < -80.0, "muted: {level} dBFS");
}

/// The pattern's fields and its tone's blocks, 625 lines, `seconds` long.
fn pattern_units(r: &Registry, seconds: f64) -> (Vec<Arc<Signal>>, Vec<Arc<Signal>>) {
    let graph = || {
        let mut g = Graph::new();
        let source = g.add_node(
            PATTERN,
            "Pattern",
            r.params_for(
                PATTERN,
                None,
                &[
                    ("standard", e("625")),
                    ("system", e("pal")),
                    ("duration_s", ParamValue::Float(seconds)),
                ],
            )
            .unwrap(),
        );
        (g, source)
    };
    let (g, source) = graph();
    let video = capture_port(r, g, source, 0, SignalKind::AnalogVideo, None).units;
    let (g, source) = graph();
    let audio = capture_port(r, g, source, 1, SignalKind::AnalogAudio, None).units;
    (video, audio)
}

/// How the deck's two inputs interleave.
#[derive(Debug, Clone, Copy)]
enum Order {
    AudioFirst,
    VideoFirst,
    Interleaved,
}

/// The checksum of the picture `module` (with `params`) records from `video`, with `audio`
/// wired in (`None`: not wired) arriving in `order`.
fn picture(
    r: &Registry,
    module: &str,
    params: &[(&str, ParamValue)],
    video: &[Arc<Signal>],
    audio: Option<&[Arc<Signal>]>,
    order: Order,
) -> u64 {
    let p = r.params_for(module, None, params).unwrap();
    let mut m = r.instantiate(module, &p).unwrap();
    m.setup(&Setup::default());
    m.connect(&Connections {
        inputs: vec![true, audio.is_some()],
        outputs: vec![true, true],
    });
    let mut formats = vec![video[0].format().unwrap()];
    formats.extend(audio.map(|a| a[0].format().unwrap()));
    m.configure(&formats).unwrap();
    let ctx = ctx();
    let mut out = Outputs::default();
    let mut fields = Vec::new();
    let mut take = |out: &mut Outputs| {
        for (port, s) in out.take() {
            if let (0, Signal::AnalogVideo(f)) = (port, &*s) {
                fields.push(f.clone());
            }
        }
    };
    let audio = audio.unwrap_or_default();
    let mut units: Vec<(usize, &Arc<Signal>)> = match order {
        Order::AudioFirst => audio
            .iter()
            .map(|a| (1, a))
            .chain(video.iter().map(|v| (0, v)))
            .collect(),
        Order::VideoFirst => video
            .iter()
            .map(|v| (0, v))
            .chain(audio.iter().map(|a| (1, a)))
            .collect(),
        Order::Interleaved => Vec::new(),
    };
    if units.is_empty() {
        for k in 0..video.len().max(audio.len()) {
            units.extend(video.get(k).map(|v| (0, v)));
            units.extend(audio.get(k).map(|a| (1, a)));
        }
    }
    for (port, unit) in units {
        m.process(port, unit.clone(), &mut out, &ctx).unwrap();
        take(&mut out);
    }
    m.finish(&mut out, &ctx).unwrap();
    take(&mut out);
    assert_eq!(fields.len(), video.len());
    checksum(&fields)
}

/// On the decks whose AFM tones sit in the picture's RF (Video8, Hi8's stereo pair, Beta Hi-Fi,
/// and VHS Hi-Fi's residue), the sound wired in modulates them, so the picture changes with it;
/// however the two inputs' units interleave (through a dub), the picture is the same.
#[test]
fn the_sound_reaches_the_afm_tones_in_any_order() {
    let r = registry();
    let (video, audio) = pattern_units(&r, 0.1);
    let b = ParamValue::Bool;
    let cases: [(&str, Vec<(&str, ParamValue)>); 4] = [
        (VIDEO8, vec![("generations", ParamValue::Int(2))]),
        (HI8, vec![("afm_stereo", b(true))]),
        (BETAMAX, vec![("hifi", b(true))]),
        (VHS, vec![("hifi", b(true))]),
    ];
    for (module, params) in cases {
        let silent = picture(&r, module, &params, &video, None, Order::Interleaved);
        let wired = picture(
            &r,
            module,
            &params,
            &video,
            Some(&audio),
            Order::Interleaved,
        );
        assert_ne!(silent, wired, "{module}: the sound reaches the picture");
        if module == VIDEO8 || module == HI8 {
            for order in [Order::AudioFirst, Order::VideoFirst] {
                let other = picture(&r, module, &params, &video, Some(&audio), order);
                assert_eq!(other, wired, "{module}: {order:?}");
            }
        }
    }
}

/// `audio` (stereo) with its right channel replaced by `right` times its left.
fn remix(audio: &[Arc<Signal>], right: f32) -> Vec<Arc<Signal>> {
    audio
        .iter()
        .map(|s| {
            let Signal::AnalogAudio(block) = &**s else {
                panic!("analog audio");
            };
            let mut block = block.clone();
            let channels = block.channels_mut();
            assert_eq!(channels.len(), 2, "a stereo source");
            channels[1] = channels[0].iter().map(|v| right * v).collect();
            Arc::new(Signal::AnalogAudio(block))
        })
        .collect()
}

/// With AFM stereo, the L−R carrier (1.7 MHz) is in the picture's RF too: a difference-only
/// sound (R = −L, nothing for the 1.5 MHz carrier) changes the picture, which it doesn't with
/// stereo off, where only L+R is recorded.
#[test]
fn eight_mm_stereo_records_l_minus_r_in_the_picture() {
    let r = registry();
    let (video, audio) = pattern_units(&r, 0.1);
    let difference = remix(&audio, -1.0);
    for stereo in [true, false] {
        let params = [("afm_stereo", ParamValue::Bool(stereo))];
        let silent = picture(&r, HI8, &params, &video, None, Order::Interleaved);
        let wired = picture(
            &r,
            HI8,
            &params,
            &video,
            Some(&difference),
            Order::Interleaved,
        );
        assert_eq!(silent != wired, stereo, "stereo {stereo}");
    }
}
