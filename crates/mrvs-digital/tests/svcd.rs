//! `format.svcd` (#33): every preset within the Super Video CD's rules, as FFmpeg's
//! `-target svcd` streams are; interlace kept and film flagged for pulldown; 16:9; the
//! `[RAW-DIGITAL]` output in the disc's 2324-byte sectors; and the layout against FFmpeg's `svcd`
//! muxer.

mod common;

use common::{ZONE, convert, frames, registry, scratch};
use mrvs_core::Rational;
use mrvs_core::graph::Graph;
use mrvs_core::module::ParamValue;
use mrvs_core::signal::{CodecId, FieldOrder, Frame, RawPacket, Scan, Signal, SignalKind};
use mrvs_digital::dvd::layout::{self, Layout};
use mrvs_digital::formats::dvd::{DvdStandard, VBV_BITS};
use mrvs_digital::formats::svcd::{self, TARGET_MAX_BITRATE};
use mrvs_digital::modules::svcd::{SvcdSettings, TYPE_ID, mpeg_spec, settings};
use mrvs_digital::mpeg::check::{Violation, check};
use mrvs_digital::mpeg::es::{self, PictureType};
use mrvs_digital::mpeg::{Medium, MpegEngine, MpegSpec, Played};
use mrvs_io::{Container, Input, InputOverrides, RawEncoder, VideoTrack, Writer};

const PRESETS: [Option<&str>; 4] = [None, Some("pressed"), Some("burned"), Some("two_discs")];

fn preset(name: Option<&str>, overrides: &[(&str, ParamValue)]) -> SvcdSettings {
    settings(&registry().params_for(TYPE_ID, name, overrides).unwrap())
}

/// Records `frames` through an engine built from `spec`, draining a second pass.
fn record(
    spec: &MpegSpec,
    frames: &[Frame],
    medium: Option<Box<dyn Medium>>,
) -> (MpegEngine, Played) {
    let mut engine = MpegEngine::new(*frames[0].format(), spec, medium).unwrap();
    let mut out = Played::default();
    let mut add = |p: Played| {
        out.frames.extend(p.frames);
        out.packets.extend(p.packets);
    };
    for f in frames {
        add(engine.push(f.clone()).unwrap());
    }
    add(engine.finish().unwrap());
    while let Some(p) = engine.drain().unwrap() {
        add(p);
    }
    (engine, out)
}

fn stream(packets: &[RawPacket]) -> Vec<u8> {
    packets
        .iter()
        .flat_map(|p| p.data.iter().copied())
        .collect()
}

/// Acceptance: every preset, on both standards, gives an MPEG-2 MP@ML stream within the Super
/// Video CD's rules (480-sample raster, rate, aspect, 2.6 Mbit/s, the 1.8 Mbit buffer, GOP
/// length, peak rate), interlaced as its input was, with a picture for every input frame.
#[test]
fn every_preset_is_svcd_compliant() {
    for (raster, standard, lines, order) in [
        ("480i", DvdStandard::Ntsc, 480, FieldOrder::Bff),
        ("576i", DvdStandard::Pal, 576, FieldOrder::Tff),
    ] {
        // 75 pictures: over a shorter clip, lavc's second pass can't fit a long film's
        // 1.5 Mbit/s round the I-pictures.
        let source = frames(raster, &ZONE, 75);
        for name in PRESETS {
            let s = preset(name, &[]);
            let spec = mpeg_spec(&s, source[0].format()).unwrap();
            let (engine, played) = record(&spec, &source, None);
            let what = format!("{name:?} {raster}");
            assert_eq!(played.frames.len(), 75, "{what}");
            assert_eq!(played.packets.len(), 75, "{what}");
            let out = engine.output();
            // A TV player scales the 480 samples to 720.
            assert_eq!(
                (out.width, out.height, out.scan),
                (720, lines, Scan::Interlaced(order)),
                "{what}"
            );
            assert!(played.frames.iter().all(|f| f.format() == &out), "{what}");
            let es = stream(&played.packets);
            let violations = check(&es, &svcd::limits(standard));
            assert!(violations.is_empty(), "{what}: {violations:?}");
            let pics = es::pictures(&es);
            let seq = pics[0].sequence.unwrap();
            assert_eq!(
                (seq.width, seq.height, seq.aspect),
                (480, lines, 2),
                "{what}"
            );
            let x = pics[0].sequence_extension.unwrap();
            assert!(!x.progressive_sequence, "{what}");
            let gop = svcd::usual_gop(standard) as usize;
            assert_eq!(
                pics.iter().filter(|p| p.gop_start).count(),
                75usize.div_ceil(gop),
                "{what}"
            );
            assert_eq!(pics[0].header.coding_type, PictureType::I);
        }
    }
}

/// The reference: MPEG-2 coded with FFmpeg's `-target pal-svcd` / `ntsc-svcd` options passes
/// the same check, and the checker catches what a Super Video CD forbids: MPEG-1, a DVD raster
/// and a DVD's rate.
#[test]
fn ffmpeg_s_svcd_target_passes_and_the_rest_doesnt() {
    for (raster, standard, gop) in [
        ("576i", DvdStandard::Pal, "15"),
        ("480i", DvdStandard::Ntsc, "18"),
    ] {
        let source = frames(raster, &ZONE, 40);
        let spec = mpeg_spec(&preset(None, &[]), source[0].format()).unwrap();
        let encode = |codec, format, options: &[(&str, &str)]| {
            let options: Vec<(String, String)> = options
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            let mut enc = RawEncoder::new(codec, &format, &options).unwrap();
            let mut packets = Vec::new();
            for f in &convert(&source, format) {
                packets.extend(enc.encode(f).unwrap());
            }
            packets.extend(enc.finish().unwrap());
            stream(&packets)
        };
        let target = [
            ("b", "2040000"),
            ("maxrate", "2516000"),
            ("bufsize", "1835008"),
            ("g", gop),
        ];
        let limits = svcd::limits(standard);
        let reference = encode(CodecId::Mpeg2Video, spec.native, &target);
        assert_eq!(check(&reference, &limits), vec![], "{raster}");

        let progressive = |f: mrvs_core::signal::FrameFormat| mrvs_core::signal::FrameFormat {
            scan: Scan::Progressive,
            ..f
        };
        let mpeg1 = encode(CodecId::Mpeg1Video, progressive(spec.native), &target);
        assert!(
            check(&mpeg1, &limits).contains(&Violation::NotMpeg2),
            "{raster}"
        );
        let full = mrvs_digital::formats::dvd::native(
            standard,
            mrvs_digital::formats::dvd::Resolution::Full,
            false,
            mrvs_digital::formats::dvd::Coding::Progressive,
        );
        let d1 = encode(CodecId::Mpeg2Video, full, &target);
        assert!(
            check(&d1, &limits).contains(&Violation::Raster {
                width: 720,
                height: full.height
            }),
            "{raster}"
        );
        let dvd_rate = encode(
            CodecId::Mpeg2Video,
            spec.native,
            &[
                ("b", "6000000"),
                ("maxrate", "9800000"),
                ("bufsize", "1835008"),
                ("g", gop),
            ],
        );
        let v = check(&dvd_rate, &limits);
        assert!(
            v.contains(&Violation::BitRate(9_800_000)),
            "{raster}: {v:?}"
        );
    }
}

/// The stream's fields: the VBR peak in the `bit_rate` field and DVD's 224 KiB buffer.
#[test]
fn the_rate_fields_are_the_target_s() {
    let source = frames("576i", &ZONE, 15);
    let spec = mpeg_spec(&preset(None, &[]), source[0].format()).unwrap();
    let (_, played) = record(&spec, &source, None);
    let pics = es::pictures(&stream(&played.packets));
    let seq = pics[0].sequence.unwrap();
    let x = pics[0].sequence_extension.unwrap();
    let rate = (u64::from(x.bit_rate_ext) << 18 | u64::from(seq.bit_rate)) * 400;
    assert_eq!(rate, TARGET_MAX_BITRATE);
    let vbv = (u64::from(x.vbv_buffer_ext) << 10 | u64::from(seq.vbv_buffer)) * 16384;
    assert_eq!(vbv, VBV_BITS);
}

/// Film on 525: 24 pictures a second flagged for 2:3 pulldown, played out at 29.97 interlaced;
/// wide input is recorded 16:9.
#[test]
fn film_gets_soft_pulldown_and_wide_is_16_9() {
    let source = frames("1080p23.976", &ZONE, 24);
    let spec = mpeg_spec(&preset(None, &[]), source[0].format()).unwrap();
    assert!(spec.pulldown);
    let (engine, played) = record(&spec, &source, None);
    let out = engine.output();
    assert_eq!(
        (out.width, out.scan, out.frame_rate),
        (720, Scan::Interlaced(FieldOrder::Tff), Rational::NTSC_FRAME)
    );
    assert_eq!((played.frames.len(), played.packets.len()), (30, 24));
    // As decoded: the disc's 480 × 480 film frames at 23.976.
    let decoded = mpeg_spec(
        &preset(None, &[("player", ParamValue::Enum("decoded".into()))]),
        source[0].format(),
    )
    .unwrap();
    let (engine, film) = record(&decoded, &source, None);
    let out = engine.output();
    assert_eq!(
        (out.width, out.height, out.frame_rate, film.frames.len()),
        (480, 480, Rational::new(24000, 1001), 24)
    );
    let es = stream(&played.packets);
    assert_eq!(check(&es, &svcd::limits(DvdStandard::Ntsc)), vec![]);
    let pics = es::pictures(&es);
    assert_eq!(pics[0].sequence.unwrap().aspect, 3, "16:9");
    assert_eq!(pics.iter().map(|p| p.fields()).sum::<u32>(), 60);
}

/// The `mpg` port, captured through a graph and written natively, is a Super Video CD's
/// program stream: whole 2324-byte sectors with MPEG-2 pack headers, reading back at 480
/// samples a line with a picture per frame.
#[test]
fn the_raw_output_is_in_svcd_sectors() {
    let r = registry();
    let dir = scratch("svcd-raw");
    let e = |s: &str| ParamValue::Enum(s.into());
    for (raster, lines) in [("480i", 480), ("576i", 576)] {
        let mut g = Graph::new();
        let pattern = g.add_node(
            "input.test_pattern",
            "Pattern",
            r.params_for(
                "input.test_pattern",
                None,
                &[
                    ("raster", e(raster)),
                    ("pattern", e("zone_plate")),
                    ("duration_s", ParamValue::Float(1.0)),
                ],
            )
            .unwrap(),
        );
        let node = g.add_node(TYPE_ID, "SVCD", r.params_for(TYPE_ID, None, &[]).unwrap());
        g.connect(pattern, 0, node, 0).unwrap();
        let units = mrvs_measure::capture_port(&r, g, node, 1, SignalKind::RawDigital, None).units;
        let packets: Vec<RawPacket> = units
            .iter()
            .map(|u| match &**u {
                Signal::RawDigital(p) => p.clone(),
                _ => panic!("a coded picture"),
            })
            .collect();
        assert!(packets.len() >= 25, "{raster}: {}", packets.len());

        let source = frames(raster, &ZONE, 1);
        let spec = mpeg_spec(&preset(None, &[]), source[0].format()).unwrap();
        let probe = MpegEngine::new(*source[0].format(), &spec, None).unwrap();
        let info = probe.stream().clone();
        assert_eq!(Container::for_raw(&info), Some(Container::Svcd));
        let path = dir.join(format!("{lines}.mpg"));
        let mut w = Writer::create(&path, Container::Svcd, VideoTrack::Raw(info), None).unwrap();
        for p in &packets {
            w.write_packet(p).unwrap();
        }
        w.finish().unwrap();

        let mpg = std::fs::read(&path).unwrap();
        assert_eq!(mpg.len() % 2324, 0, "{raster}: whole sectors");
        assert!(
            mpg.chunks(2324).all(|p| p[..4] == [0, 0, 1, 0xBA]),
            "{raster}: a pack each"
        );
        // MPEG-2 pack headers ('01' after the start code).
        assert_eq!(mpg[4] >> 6, 0b01, "{raster}");
        let mut input = Input::open(&path, &InputOverrides::default()).unwrap();
        let f = *input.format();
        assert_eq!((f.width, f.height), (480, lines), "{raster}");
        let mut n = 0;
        while input.next_frame().unwrap().is_some() {
            n += 1;
        }
        assert_eq!(n, packets.len(), "{raster}");
    }
}

/// The track's sectors are FFmpeg's `svcd` muxer's: a recording laid out with empty sectors
/// in the audio's place takes the sectors the muxed `.mpg` does, to within a few.
#[test]
fn the_svcd_layout_matches_the_muxer() {
    for raster in ["576i", "480i"] {
        let source = frames(raster, &ZONE, 75);
        let spec = mpeg_spec(&preset(Some("pristine"), &[]), source[0].format()).unwrap();
        let (engine, played) = record(&spec, &source, None);
        let mut layout = Layout::of(&layout::SVCD, engine.stream().time_base, 0.0);
        for p in &played.packets {
            layout.place(p);
        }
        let path = scratch("svcd-layout").join(format!("{raster}.mpg"));
        let mut w = Writer::create(
            &path,
            Container::Svcd,
            VideoTrack::Raw(engine.stream().clone()),
            None,
        )
        .unwrap();
        for p in &played.packets {
            w.write_packet(p).unwrap();
        }
        w.finish().unwrap();
        let muxed = std::fs::metadata(&path).unwrap().len() / 2324;
        let ours = layout.sectors();
        println!("{raster}: layout {ours} sectors, muxer {muxed}");
        assert!(
            ours.abs_diff(muxed) * 50 <= muxed,
            "{raster}: layout {ours} sectors, muxer {muxed}"
        );
    }
}
