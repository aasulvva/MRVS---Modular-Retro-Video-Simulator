//! `format.hdv` (#32): every system and rate within HDV's rules (MP@H-14, the raster, 16:9,
//! constant 25 or 19.7 Mbit/s, GOP N and M), film flagged for pulldown on 59.94, the deck's
//! output, and the `[RAW-VIDEO]` output muxed as a transport stream that reads back; on tape,
//! an uncorrected burst breaking the picture up until the next I-picture.

mod common;

use common::{ZONE, frames, registry, scratch};
use mrvs_core::Rational;
use mrvs_core::graph::Graph;
use mrvs_core::graph::NodeId;
use mrvs_core::module::{ParamValue, Seeder};
use mrvs_core::signal::{FieldOrder, Frame, RawPacket, Scan, Signal, SignalKind};
use mrvs_digital::dv::tape::{SECTOR_BLOCKS, TapeSpec};
use mrvs_digital::formats::hdv::HdvSystem;
use mrvs_digital::hdv::tape::{CORRECTABLE, TapeFormat, TapeMedium, tracks_of_slot};
use mrvs_digital::hdv::ts::TsLayout;
use mrvs_digital::modules::hdv::{HdvSettings, TYPE_ID, mpeg_spec, settings};
use mrvs_digital::mpeg::check::check;
use mrvs_digital::mpeg::es::{self, MP_AT_H14, MP_AT_HL, PictureType};
use mrvs_digital::mpeg::{MpegEngine, MpegSpec, Played, PlayerOutput};
use mrvs_io::{Container, Input, InputOverrides, VideoTrack, Writer};

fn preset(overrides: &[(&str, ParamValue)]) -> HdvSettings {
    settings(&registry().params_for(TYPE_ID, None, overrides).unwrap())
}

fn system(id: &str) -> HdvSettings {
    preset(&[("system", ParamValue::Enum(id.into()))])
}

/// Records `frames` through an engine built from `spec` on a clean tape.
fn record(spec: &MpegSpec, frames: &[Frame]) -> (MpegEngine, Played) {
    record_on(spec, frames, None)
}

/// Records `frames` through an engine built from `spec`, playing back from `tape`.
fn record_on(spec: &MpegSpec, frames: &[Frame], tape: Option<TapeMedium>) -> (MpegEngine, Played) {
    let tape = tape.map(|t| Box::new(t) as Box<dyn mrvs_digital::mpeg::Medium>);
    let mut engine = MpegEngine::new(*frames[0].format(), spec, tape).unwrap();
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

/// Acceptance: each system at each rate gives an MPEG-2 MP@H-14 stream within HDV's rules, at
/// its constant rate, in GOPs of N pictures with two B-pictures between references, and the
/// deck sends what it should.
#[test]
fn every_system_and_rate_is_hdv_compliant() {
    let i = |o| Scan::Interlaced(o);
    // (input raster, system, coded (w, h, scan, rate), N, deck's output (w, scan, rate))
    let cases = [
        (
            "1080i50",
            "auto",
            (1440, 1080, i(FieldOrder::Tff), Rational::integer(25)),
            15,
            (1920, i(FieldOrder::Tff), Rational::integer(25)),
        ),
        (
            "1080i59.94",
            "auto",
            (1440, 1080, i(FieldOrder::Tff), Rational::NTSC_FRAME),
            15,
            (1920, i(FieldOrder::Tff), Rational::NTSC_FRAME),
        ),
        (
            "1080p25",
            "auto",
            (1440, 1080, Scan::Progressive, Rational::integer(25)),
            15,
            (1920, i(FieldOrder::Tff), Rational::integer(25)),
        ),
        (
            "1080p23.976",
            "auto",
            (1440, 1080, Scan::Progressive, Rational::new(24000, 1001)),
            12,
            (1920, i(FieldOrder::Tff), Rational::NTSC_FRAME),
        ),
        (
            "720p50",
            "auto",
            (1280, 720, Scan::Progressive, Rational::integer(50)),
            12,
            (1280, Scan::Progressive, Rational::integer(50)),
        ),
        (
            "720p59.94",
            "auto",
            (1280, 720, Scan::Progressive, Rational::new(60000, 1001)),
            12,
            (1280, Scan::Progressive, Rational::new(60000, 1001)),
        ),
        (
            "1080p25",
            "720",
            (1280, 720, Scan::Progressive, Rational::integer(25)),
            6,
            (1280, Scan::Progressive, Rational::integer(25)),
        ),
        (
            "1080p23.976",
            "720",
            (1280, 720, Scan::Progressive, Rational::new(24000, 1001)),
            6,
            (1280, Scan::Progressive, Rational::new(24000, 1001)),
        ),
    ];
    for (raster, id, coded, n, shown) in cases {
        let what = format!("{raster} on {id}");
        let source = frames(raster, &ZONE, 30);
        let spec = mpeg_spec(&system(id), source[0].format());
        let native = spec.native;
        assert_eq!(
            (native.width, native.height, native.scan, native.frame_rate),
            coded,
            "{what}"
        );
        assert_eq!(spec.gop.length, n, "{what}");
        let (engine, played) = record(&spec, &source);
        assert_eq!(played.packets.len(), 30, "{what}");
        let out = engine.output();
        assert_eq!((out.width, out.scan, out.frame_rate), shown, "{what}");
        assert!(played.frames.iter().all(|f| f.format() == &out), "{what}");

        let hdv = if native.height == 720 {
            HdvSystem::Hdv720
        } else {
            HdvSystem::Hdv1080
        };
        let es = stream(&played.packets);
        let violations = check(&es, &hdv.limits(native.frame_rate));
        assert!(violations.is_empty(), "{what}: {violations:?}");
        let pics = es::pictures(&es);
        let x = pics[0].sequence_extension.unwrap();
        // High-1440, but High for 720p at 59.94 (over High-1440's sample rate).
        let level = if native.frame_rate == Rational::new(60000, 1001) {
            MP_AT_HL
        } else {
            MP_AT_H14
        };
        assert_eq!(x.profile_level, level, "{what}");
        // HDV 1080 is an interlaced sequence even at 25p and 30p, whose pictures are then
        // flagged progressive (PsF), as film's are; HDV 720 is a progressive one.
        assert_eq!(x.progressive_sequence, hdv == HdvSystem::Hdv720, "{what}");
        let flagged = pics
            .iter()
            .all(|p| p.extension.is_some_and(|e| e.progressive_frame));
        assert_eq!(
            flagged,
            native.scan == Scan::Progressive,
            "{what}: progressive_frame"
        );
        if spec.psf {
            assert!(
                pics.iter().all(|p| p
                    .extension
                    .is_some_and(|e| e.top_field_first && !e.repeat_first_field)),
                "{what}: PsF, top field first"
            );
        }
        assert_eq!(pics[0].sequence.unwrap().aspect, 3, "{what}: 16:9");
        assert_eq!(
            pics.iter().filter(|p| p.gop_start).count(),
            30usize.div_ceil(n as usize),
            "{what}"
        );
        // M = 3: B-pictures in pairs between references (FFmpeg ends a GOP with a single one
        // where N doesn't leave room for a pair).
        let types: Vec<PictureType> = pics.iter().map(|p| p.header.coding_type).collect();
        assert_eq!(types[0], PictureType::I, "{what}");
        let runs: Vec<usize> = types
            .split(|t| *t != PictureType::B)
            .map(<[_]>::len)
            .filter(|&l| l > 0)
            .collect();
        assert!(
            runs.iter().all(|&l| l <= 2) && runs.contains(&2),
            "{what}: {types:?}"
        );

        // Constant rate: the pictures' bits are the rate times the time they span, give or
        // take what the VBV buffer holds.
        let fields: u32 = pics.iter().map(|p| p.fields()).sum();
        let frame_rate = if spec.pulldown {
            Rational::NTSC_FRAME
        } else {
            native.frame_rate
        };
        let seconds = f64::from(fields) / 2.0 / frame_rate.to_f64();
        let bits = es.len() as f64 * 8.0;
        let want = hdv.bitrate() as f64 * seconds;
        assert!(
            (bits - want).abs() <= spec.rate.vbv_bits as f64,
            "{what}: {bits} bits in {seconds} s"
        );
        assert!(bits > want * 0.75, "{what}: {bits} bits in {seconds} s");
    }
}

/// The `m2t` port, captured through a graph and muxed, is a transport stream of 188-byte
/// packets that reads back at 1440 × 1080 with a picture per frame.
#[test]
fn the_raw_output_muxes_as_a_transport_stream() {
    let r = registry();
    let e = |s: &str| ParamValue::Enum(s.into());
    let mut g = Graph::new();
    let pattern = g.add_node(
        "input.test_pattern",
        "Pattern",
        r.params_for(
            "input.test_pattern",
            None,
            &[
                ("raster", e("1080i50")),
                ("pattern", e("zone_plate")),
                ("duration_s", ParamValue::Float(1.0)),
            ],
        )
        .unwrap(),
    );
    let node = g.add_node(TYPE_ID, "HDV", r.params_for(TYPE_ID, None, &[]).unwrap());
    g.connect(pattern, 0, node, 0).unwrap();
    let units = mrvs_measure::capture_port(&r, g, node, 1, SignalKind::RawVideo, None).units;
    let packets: Vec<RawPacket> = units
        .iter()
        .map(|u| match &**u {
            Signal::RawVideo(p) => p.clone(),
            _ => panic!("a coded picture"),
        })
        .collect();
    assert_eq!(packets.len(), 25);

    let source = frames("1080i50", &ZONE, 1);
    let probe = MpegEngine::new(
        *source[0].format(),
        &mpeg_spec(&preset(&[]), source[0].format()),
        None,
    )
    .unwrap();
    let info = probe.stream().clone();
    assert_eq!(Container::for_raw(&info), Some(Container::MpegTs));
    let path = scratch("hdv-raw").join("1080i50.m2t");
    let mut w = Writer::create(&path, Container::MpegTs, VideoTrack::Raw(info), None).unwrap();
    for p in &packets {
        w.write_packet(p).unwrap();
    }
    w.finish().unwrap();

    let ts = std::fs::read(&path).unwrap();
    assert_eq!(ts.len() % 188, 0, "whole packets");
    assert!(ts.chunks(188).all(|p| p[0] == 0x47), "a sync byte each");
    let mut input = Input::open(&path, &InputOverrides::default()).unwrap();
    let f = *input.format();
    assert_eq!((f.width, f.height), (1440, 1080));
    let mut n = 0;
    while input.next_frame().unwrap().is_some() {
        n += 1;
    }
    assert_eq!(n, 25);
}

/// Film on HDV 1080 at 59.94, both ways: Sony's 24A codes 24 pictures a second flagged for
/// 2:3; Canon's 24F codes the 2:3 into 30 interlaced pictures a second, none flagged. Through
/// the deck both are 59.94i; as decoded, 24A gives the film frames and 24F the fields.
#[test]
fn film_is_flagged_or_in_the_fields() {
    let source = frames("1080p23.976", &ZONE, 24);
    let e = |s: &str| ParamValue::Enum(s.into());
    for (film, pictures, flagged) in [("flags", 24, true), ("fields", 30, false)] {
        for (player, shown) in [
            ("tv", Rational::NTSC_FRAME),
            (
                "decoded",
                if flagged {
                    Rational::new(24000, 1001)
                } else {
                    Rational::NTSC_FRAME
                },
            ),
        ] {
            let what = format!("{film}, {player}");
            let spec = mpeg_spec(
                &preset(&[("film", e(film)), ("player", e(player))]),
                source[0].format(),
            );
            assert_eq!(spec.pulldown, flagged, "{what}");
            let (engine, played) = record(&spec, &source);
            assert_eq!(played.packets.len(), pictures, "{what}");
            assert_eq!(engine.output().frame_rate, shown, "{what}");
            let es = stream(&played.packets);
            let violations = check(&es, &HdvSystem::Hdv1080.limits(spec.native.frame_rate));
            assert!(violations.is_empty(), "{what}: {violations:?}");
            let pics = es::pictures(&es);
            assert!(!pics[0].sequence_extension.unwrap().progressive_sequence);
            assert!(
                pics.iter()
                    .all(|p| p.extension.is_some_and(|x| x.progressive_frame == flagged)),
                "{what}"
            );
            // Either way, a second of film is 60 fields.
            let fields: u32 = pics.iter().map(|p| p.fields()).sum();
            assert_eq!(fields, 60, "{what}");
        }
    }
}

/// A perfect tape at 1080/50i, with sync blocks `erase` (track, blocks) erased.
fn tape(spec: &MpegSpec, erase: &[(u64, std::ops::Range<usize>)]) -> TapeMedium {
    let format = TapeFormat::new(spec.native.frame_rate);
    let seeder = Seeder::new(1, NodeId(1));
    // The engine's time base: the probe's.
    let time_base = MpegEngine::new(spec.native, spec, None)
        .unwrap()
        .stream()
        .time_base;
    let mut t = TapeMedium::new(format, TapeSpec::default(), time_base, &seeder);
    for (track, blocks) in erase {
        t.erase(*track, blocks.clone());
    }
    t
}

/// The tracks each coded picture (in coded order) is recorded on, with its display index and
/// type.
fn tracks(
    packets: &[RawPacket],
    time_base: mrvs_core::Rational,
) -> Vec<(i64, PictureType, std::ops::Range<u64>)> {
    let mut ts = TsLayout::new(time_base);
    packets
        .iter()
        .map(|p| {
            let slots = ts.place(p);
            let first = tracks_of_slot(slots[0].1).start;
            let last = tracks_of_slot(slots[slots.len() - 1].1).end;
            let t = es::pictures(&p.data)[0].header.coding_type;
            (p.pts.unwrap(), t, first..last)
        })
        .collect()
}

/// Acceptance (#32): an uncorrected burst in a P-picture early in a GOP breaks the picture up
/// until the next I-picture, not for one frame: every picture from the B-pictures before it to
/// the last before the next I-picture differs from a clean playback (well over 0.3 s at
/// 1080/50i), and everything before and after is untouched. A burst the 16-track outer code
/// can fill leaves no trace.
#[test]
fn a_dropout_breaks_up_the_picture_until_the_next_i_picture() {
    let source = frames("1080i50", &ZONE, 40);
    let mut s = preset(&[]);
    s.player = PlayerOutput::Progressive;
    let spec = mpeg_spec(&s, source[0].format());
    assert_eq!(spec.gop.length, 15);
    let (engine, clean) = record_on(&spec, &source, Some(tape(&spec, &[])));
    let time_base = engine.stream().time_base;
    assert_eq!(clean.frames.len(), 40);
    // The pictures in display order: their type and tracks.
    let mut shown = tracks(&clean.packets, time_base);
    shown.sort_by_key(|p| p.0);
    let i: Vec<usize> = (0..40).filter(|&k| shown[k].1 == PictureType::I).collect();
    // The second GOP's first P-picture, three after its I-picture.
    let (gop, next) = (i[1], i[2]);
    let (_, kind, on) = &shown[gop + 3];
    assert_eq!(*kind, PictureType::P);
    assert!(on.end - on.start >= 3, "the P-picture spans {on:?}");
    let hit = on.start + 1;

    // A track and a half lost in one ECC block: more than its 176 erasures.
    let erase = [(hit, 0..SECTOR_BLOCKS), (hit + 1, 0..SECTOR_BLOCKS / 2)];
    let (_, damaged) = record_on(&spec, &source, Some(tape(&spec, &erase)));
    assert_eq!(damaged.frames.len(), 40);
    let same = |a: &Frame, b: &Frame| (0..3).all(|p| a.plane(p).data() == b.plane(p).data());
    let differs: Vec<usize> = (0..40)
        .filter(|&k| !same(&clean.frames[k], &damaged.frames[k]))
        .collect();
    // From the B-pictures shown before the P-picture (predicted from it) to the last
    // B-pictures before the next I-picture.
    assert_eq!(differs, (gop + 1..next).collect::<Vec<_>>());
    let seconds = differs.len() as f64 / 25.0;
    assert!(seconds >= 0.3, "{seconds} s");

    // As much as the outer code fills, spread over the block: nothing lost.
    let (_, corrected) = record_on(
        &spec,
        &source,
        Some(tape(
            &spec,
            &[
                (hit, 0..SECTOR_BLOCKS),
                (hit + 1, 0..CORRECTABLE - SECTOR_BLOCKS),
            ],
        )),
    );
    assert!((0..40).all(|k| same(&clean.frames[k], &corrected.frames[k])));
}
