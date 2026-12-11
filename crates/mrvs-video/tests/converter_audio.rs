//! The ADC's and DAC's optional audio (#201): the same samples as the Audio ADC and Audio DAC
//! with the same settings, the ADC's dither from its own stream, the DAC's blocks re-cut to its
//! fields (numbered as the fields, a ranged render's too), and nothing changed or sent when
//! the audio isn't wired.

use mrvs_core::graph::{Graph, NodeId};
use mrvs_core::module::{ParamValue, Registry, Seeder, TimeRange};
use mrvs_core::signal::audio::Alignment;
use mrvs_core::signal::{DigitalAudioFormat, Signal, SignalKind};
use mrvs_measure::harness::{GraphCapture, capture_port};
use mrvs_measure::test_registry;
use mrvs_video::modules::audio_convert::quantise;

const ADC: &str = "convert.adc";
const DAC: &str = "convert.dac";

fn e(id: &str) -> ParamValue {
    ParamValue::Enum(id.into())
}

/// The analog pattern with pink noise on its audio (stereo), and its node.
fn analog_source(r: &Registry, g: &mut Graph, standard: &str) -> NodeId {
    let system = if standard == "625" { "pal" } else { "ntsc_m" };
    let params = [
        ("standard", e(standard)),
        ("system", e(system)),
        ("tone", e("pink")),
        ("duration_s", ParamValue::Float(0.2)),
    ];
    g.add_node(
        "input.analog_test_pattern",
        "Pattern",
        r.params_for("input.analog_test_pattern", None, &params)
            .unwrap(),
    )
}

/// The digital pattern (`raster`) with pink noise on its audio, a block per frame.
fn digital_source(r: &Registry, g: &mut Graph, raster: &str) -> NodeId {
    let params = [
        ("raster", e(raster)),
        ("tone", e("pink")),
        ("audio_bits", e("24")),
        ("duration_s", ParamValue::Float(0.3)),
    ];
    g.add_node(
        "input.test_pattern",
        "Pattern",
        r.params_for("input.test_pattern", None, &params).unwrap(),
    )
}

/// `module` with `params` after `source`'s video and (if `audio`) audio.
fn stage(
    r: &Registry,
    g: &mut Graph,
    source: NodeId,
    module: &str,
    params: &[(&str, ParamValue)],
    audio: bool,
) -> NodeId {
    let node = g.add_node(
        module,
        "Module",
        r.params_for(module, None, params).unwrap(),
    );
    g.connect(source, 0, node, 0).unwrap();
    if audio {
        g.connect(source, 1, node, 1).unwrap();
    }
    node
}

/// `module` (an audio converter) with `params` on `source`'s audio.
fn audio_stage(
    r: &Registry,
    g: &mut Graph,
    source: NodeId,
    module: &str,
    params: &[(&str, ParamValue)],
) -> NodeId {
    let node = g.add_node(module, "Audio", r.params_for(module, None, params).unwrap());
    g.connect(source, 1, node, 0).unwrap();
    node
}

/// Every channel's samples, blocks joined.
fn joined<'a>(blocks: impl IntoIterator<Item = (usize, &'a [f32])>) -> Vec<Vec<f32>> {
    let mut out: Vec<Vec<f32>> = Vec::new();
    for (c, samples) in blocks {
        if out.len() <= c {
            out.resize(c + 1, Vec::new());
        }
        out[c].extend_from_slice(samples);
    }
    out
}

fn analog_samples(cap: &GraphCapture) -> Vec<Vec<f32>> {
    joined(
        cap.analog_audio()
            .into_iter()
            .flat_map(|b| (0..b.channel_count()).map(move |c| (c, b.channel(c)))),
    )
}

/// Without dither the ADC's audio is the Audio ADC's, block for block (a block per field), at
/// each alignment and depth.
#[test]
fn adc_audio_is_the_audio_adcs() {
    let r = test_registry();
    for (alignment, bits) in [("consumer", "20"), ("ebu_r68", "16"), ("smpte_rp155", "24")] {
        let mut g = Graph::new();
        let src = analog_source(&r, &mut g, "625");
        let adc = stage(
            &r,
            &mut g,
            src,
            ADC,
            &[
                ("audio_bits", e(bits)),
                ("audio_dither", ParamValue::Bool(false)),
                ("audio_alignment", e(alignment)),
            ],
            true,
        );
        let got = capture_port(&r, g, adc, 1, SignalKind::DigitalAudio, None);
        let mut g = Graph::new();
        let src = analog_source(&r, &mut g, "625");
        let conv = audio_stage(
            &r,
            &mut g,
            src,
            "convert.audio_adc",
            &[
                ("bits", e(bits)),
                ("dither", ParamValue::Bool(false)),
                ("alignment", e(alignment)),
            ],
        );
        let want = capture_port(&r, g, conv, 0, SignalKind::DigitalAudio, None);
        assert!(want.digital_audio().len() >= 10, "{alignment}");
        assert_eq!(got.digital_audio(), want.digital_audio(), "{alignment}");
    }
}

/// With dither, the ADC quantises as `quantise` does with its own stream of the node's seeder.
#[test]
fn adc_dither_has_its_own_stream() {
    let r = test_registry();
    let mut g = Graph::new();
    let src = analog_source(&r, &mut g, "525");
    let source = capture_port(&r, g, src, 1, SignalKind::AnalogAudio, None);
    let mut g = Graph::new();
    let src = analog_source(&r, &mut g, "525");
    let adc = stage(&r, &mut g, src, ADC, &[], true);
    let seeder = Seeder::new(g.seed(), adc).stream(0x4155);
    let got = capture_port(&r, g, adc, 1, SignalKind::DigitalAudio, None);
    let blocks = source.analog_audio();
    assert_eq!(got.digital_audio().len(), blocks.len());
    for (block, out) in blocks.iter().zip(got.digital_audio()) {
        let format = DigitalAudioFormat::new(block.format().clock, 16);
        let want = quantise(block, format, Alignment::EbuR68, true, &seeder).unwrap();
        assert_eq!(*out, want);
    }
}

/// The DAC's audio is the Audio DAC's, joined and re-cut a block per output field: the blocks
/// numbered as the fields, the last padded with silence to the video's end.
#[test]
fn dac_audio_is_the_audio_dacs_per_field() {
    let r = test_registry();
    for (raster, alignment) in [("576i", "consumer"), ("480i", "ebu_r68")] {
        let params = [("audio_alignment", e(alignment))];
        let mut g = Graph::new();
        let src = digital_source(&r, &mut g, raster);
        let dac = stage(&r, &mut g, src, DAC, &params, true);
        let audio = capture_port(&r, g, dac, 1, SignalKind::AnalogAudio, None);
        let mut g = Graph::new();
        let src = digital_source(&r, &mut g, raster);
        let dac = stage(&r, &mut g, src, DAC, &params, true);
        let video = capture_port(&r, g, dac, 0, SignalKind::AnalogVideo, None);
        let mut g = Graph::new();
        let src = digital_source(&r, &mut g, raster);
        let conv = audio_stage(
            &r,
            &mut g,
            src,
            "convert.audio_dac",
            &[("alignment", e(alignment))],
        );
        let want = capture_port(&r, g, conv, 0, SignalKind::AnalogAudio, None);

        let fields: Vec<u64> = video
            .units
            .iter()
            .filter_map(|u| match &**u {
                Signal::AnalogVideo(f) => Some(f.field_index()),
                _ => None,
            })
            .collect();
        let blocks = audio.analog_audio();
        let indices: Vec<u64> = blocks.iter().map(|b| b.block_index()).collect();
        assert_eq!(indices, fields, "{raster}");
        let clock = blocks[0].format().clock;
        assert_eq!(clock.block_rate, video_rate(&video), "{raster}");
        assert_eq!(
            blocks[0].format().alignment,
            Alignment::from_id(alignment),
            "{raster}"
        );
        let (got, want) = (analog_samples(&audio), analog_samples(&want));
        for (g, w) in got.iter().zip(&want) {
            let common = g.len().min(w.len());
            assert_eq!(g[..common], w[..common], "{raster}");
            assert!(g[common..].iter().all(|v| *v == 0.0), "{raster}: padding");
        }
    }
}

/// The analog video's field rate.
fn video_rate(video: &GraphCapture) -> mrvs_core::Rational {
    let Signal::AnalogVideo(f) = &*video.units[0] else {
        panic!("fields");
    };
    f.format().line_standard.field_rate()
}

/// A ranged render's DAC audio starts at the range's first field, as its video does.
#[test]
fn ranged_dac_audio_starts_with_the_fields() {
    let r = test_registry();
    let range = TimeRange {
        start: 0.12,
        end: Some(0.28),
    };
    let mut g = Graph::new();
    let src = digital_source(&r, &mut g, "576i");
    let dac = stage(&r, &mut g, src, DAC, &[], true);
    let audio = capture_port(&r, g, dac, 1, SignalKind::AnalogAudio, Some(range));
    let mut g = Graph::new();
    let src = digital_source(&r, &mut g, "576i");
    let dac = stage(&r, &mut g, src, DAC, &[], true);
    let video = capture_port(&r, g, dac, 0, SignalKind::AnalogVideo, Some(range));
    let first = video.units.iter().find_map(|u| match &**u {
        Signal::AnalogVideo(f) => Some(f.field_index()),
        _ => None,
    });
    assert!(first.unwrap() > 0);
    let blocks = audio.analog_audio();
    assert_eq!(Some(blocks[0].block_index()), first);
    assert_eq!(
        blocks.len(),
        video
            .units
            .iter()
            .filter(|u| matches!(&***u, Signal::AnalogVideo(_)))
            .count()
    );
}

/// Unwired, the ADC and DAC put out the video they did before #201 and nothing on the audio
/// port; wired, the video is the same.
#[test]
fn audio_leaves_the_video_alone() {
    let r = test_registry();
    let mut runs = Vec::new();
    for audio in [false, true] {
        let mut g = Graph::new();
        let src = analog_source(&r, &mut g, "625");
        let adc = stage(&r, &mut g, src, ADC, &[], audio);
        runs.push(capture_port(&r, g, adc, 0, SignalKind::DigitalVideo, None).units);
        let mut g = Graph::new();
        let src = digital_source(&r, &mut g, "576i");
        let dac = stage(&r, &mut g, src, DAC, &[], audio);
        runs.push(capture_port(&r, g, dac, 0, SignalKind::AnalogVideo, None).units);
    }
    assert_eq!(runs[0], runs[2]);
    assert_eq!(runs[1], runs[3]);
    for units in &runs {
        assert!(
            units
                .iter()
                .all(|u| !matches!(&**u, Signal::AnalogAudio(_) | Signal::DigitalAudio(_)))
        );
    }
}

/// The audio output wired without the input is refused, as are audio blocks cut at another
/// rate than the video's.
#[test]
fn audio_refusals() {
    let r = test_registry();
    for (module, kind) in [
        (ADC, SignalKind::DigitalAudio),
        (DAC, SignalKind::AnalogAudio),
    ] {
        let mut g = Graph::new();
        let src = if module == ADC {
            analog_source(&r, &mut g, "625")
        } else {
            digital_source(&r, &mut g, "576i")
        };
        let node = stage(&r, &mut g, src, module, &[], false);
        let sink = g.add_node(
            "test.capture",
            "Capture",
            r.params_for(
                "test.capture",
                None,
                &[(
                    "kind",
                    e(if kind == SignalKind::DigitalAudio {
                        "digital_audio"
                    } else {
                        "analog_audio"
                    }),
                )],
            )
            .unwrap(),
        );
        g.connect(node, 1, sink, 0).unwrap();
        let err = g.build(&r).expect_err("refused").to_string();
        assert!(err.contains("wire the audio in too"), "{module}: {err}");
    }
    // 525 fields' audio into a 625 picture.
    let mut g = Graph::new();
    let pal = analog_source(&r, &mut g, "625");
    let ntsc = analog_source(&r, &mut g, "525");
    let adc = stage(&r, &mut g, pal, ADC, &[], false);
    g.connect(ntsc, 1, adc, 1).unwrap();
    let sink = g.add_node(
        "test.capture",
        "Capture",
        r.params_for("test.capture", None, &[]).unwrap(),
    );
    g.connect(adc, 0, sink, 0).unwrap();
    let err = g.build(&r).expect_err("refused").to_string();
    assert!(err.contains("must be cut"), "{err}");
}
