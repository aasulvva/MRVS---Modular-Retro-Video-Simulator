//! The MPEG engine and `format.dvd` (#22): every preset within the DVD-Video Book's rules, the
//! checker catching what isn't, the `[RAW-VIDEO]` output as `.vob` and `.m2v`, film's soft
//! pulldown, two passes, the rasters, and MPEG-2's artefacts growing as the rate falls.

mod common;

use std::ops::Range;

use common::{ZONE, convert, frames, psnr, registry, scratch};
use mrvs_core::Rational;
use mrvs_core::graph::Graph;
use mrvs_core::module::ParamValue;
use mrvs_core::signal::{CodecId, FieldOrder, Frame, RawPacket, Scan, Signal, SignalKind};
use mrvs_digital::formats::dvd::DvdStandard;
use mrvs_digital::modules::dvd::{DVD, DvdSettings, mpeg_spec, settings};
use mrvs_digital::mpeg::check::{Violation, check};
use mrvs_digital::mpeg::es::{self, PictureType};
use mrvs_digital::mpeg::{Medium, MpegEngine, MpegSpec, Played, PlayerOutput, pulldown};
use mrvs_io::{Container, Input, InputOverrides, RawEncoder, VideoTrack, Writer};
use mrvs_measure::coding::{blockiness, ringing};
use mrvs_video::digital::{Converter, RateMode, Spec};
use mrvs_video::pattern::Pattern;

const PRESETS: [&str; 7] = [
    "hollywood",
    "xp_recorder",
    "sp_recorder",
    "lp_recorder",
    "ep_recorder",
    "slp_recorder",
    "budget",
];

fn preset(name: Option<&str>, overrides: &[(&str, ParamValue)]) -> DvdSettings {
    settings(&registry().params_for(DVD, name, overrides).unwrap())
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

fn bits_per_second(packets: &[RawPacket], seconds: f64) -> f64 {
    packets.iter().map(|p| p.data.len() * 8).sum::<usize>() as f64 / seconds
}

/// Acceptance: every preset, on both standards, gives a stream within the DVD-Video rules
/// (raster, frame rate, aspect, MP@ML 4:2:0, VBV buffer, bit_rate field, GOP length, closed
/// GOPs, peak rate), and a picture for every input frame.
#[test]
fn every_preset_is_dvd_compliant() {
    for (raster, standard) in [("480i", DvdStandard::Ntsc), ("576i", DvdStandard::Pal)] {
        let source = frames(raster, &ZONE, 30);
        for name in PRESETS {
            let s = preset(Some(name), &[]);
            let spec = mpeg_spec(&s, source[0].format()).unwrap();
            let (engine, played) = record(&spec, &source, None);
            assert_eq!(played.frames.len(), 30, "{name} {raster}");
            assert_eq!(played.packets.len(), 30, "{name} {raster}");
            assert!(
                played.frames.iter().all(|f| f.format() == &engine.output()),
                "{name} {raster}"
            );
            let es = stream(&played.packets);
            let violations = check(&es, &standard.limits());
            assert!(violations.is_empty(), "{name} {raster}: {violations:?}");
            let pics = es::pictures(&es);
            let seq = pics[0].sequence.unwrap();
            let width = s.resolution.width();
            assert_eq!(
                (seq.width, seq.height),
                (width, s.resolution.height(standard)),
                "{name}"
            );
            assert_eq!(seq.aspect, 2, "{name}: 4:3");
            assert_eq!(
                u64::from(seq.bit_rate) * 400,
                s.rate.max_bitrate,
                "{name}: bit_rate is the peak"
            );
            assert_eq!(seq.vbv_buffer, 112, "{name}");
            assert!(pics.iter().all(|p| p.gop_header.unwrap().closed), "{name}");
            let gop = standard.usual_gop() as usize;
            assert_eq!(
                pics.iter().filter(|p| p.gop_start).count(),
                30usize.div_ceil(gop)
            );
            assert_eq!(pics[0].header.coding_type, PictureType::I);
            assert_eq!(pics[1].header.coding_type, PictureType::P, "{name}: M = 3");
            assert_eq!(pics[2].header.coding_type, PictureType::B, "{name}");
        }
    }
}

/// The checker catches a GOP too long for DVD and a rate above 9.8 Mbit/s.
#[test]
fn the_checker_catches_what_dvd_forbids() {
    let source = frames("576i", &ZONE, 40);
    let s = preset(None, &[]);
    let spec = mpeg_spec(&s, source[0].format()).unwrap();
    let native = convert(&source, spec.native);
    let encode = |options: &[(&str, &str)]| {
        let options: Vec<(String, String)> = options
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let mut enc = RawEncoder::new(CodecId::Mpeg2Video, &spec.native, &options).unwrap();
        let mut packets = Vec::new();
        for f in &native {
            packets.extend(enc.encode(f).unwrap());
        }
        packets.extend(enc.finish().unwrap());
        stream(&packets)
    };
    let limits = DvdStandard::Pal.limits();
    let long = encode(&[
        ("b", "6M"),
        ("maxrate", "9.8M"),
        ("bufsize", "1835008"),
        ("g", "30"),
        ("bf", "2"),
        ("sc_threshold", "1000000000"),
        ("flags", "+cgop"),
    ]);
    let v = check(&long, &limits);
    assert!(
        matches!(v[..], [Violation::GopLength { gop: 0, fields }] if fields > 30),
        "{v:?}"
    );
    let fast = encode(&[
        ("b", "15M"),
        ("maxrate", "15M"),
        ("minrate", "15M"),
        ("bufsize", "1835008"),
        ("g", "12"),
        ("bf", "2"),
        ("sc_threshold", "1000000000"),
        ("flags", "+cgop"),
    ]);
    let v = check(&fast, &limits);
    assert!(v.contains(&Violation::BitRate(15_000_000)), "{v:?}");
    assert!(
        v.iter().any(|v| matches!(v, Violation::Peak { .. })),
        "{v:?}"
    );
}

/// The `vob` port, captured through a graph and written as `.vob` and `.m2v`, reads back with
/// its raster, rate, field order and aspect ratio, a picture per frame.
#[test]
fn the_raw_output_is_a_vob_and_an_m2v() {
    let r = registry();
    let dir = scratch("dvd-raw");
    let e = |s: &str| ParamValue::Enum(s.into());
    for (raster, aspect, lines, wide) in [("480i", "4_3", 480, false), ("576i", "16_9", 576, true)]
    {
        let build = || {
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
                        ("duration_s", ParamValue::Float(0.6)),
                    ],
                )
                .unwrap(),
            );
            let dvd = g.add_node(
                DVD,
                "DVD",
                r.params_for(DVD, None, &[("aspect", e(aspect))]).unwrap(),
            );
            g.connect(pattern, 0, dvd, 0).unwrap();
            (g, dvd)
        };
        let (g, dvd) = build();
        let units = mrvs_measure::capture_port(&r, g, dvd, 1, SignalKind::RawVideo, None).units;
        let packets: Vec<RawPacket> = units
            .iter()
            .map(|u| match &**u {
                Signal::RawVideo(p) => p.clone(),
                _ => panic!("a coded picture"),
            })
            .collect();
        let (g, dvd) = build();
        let pictures =
            mrvs_measure::capture_port(&r, g, dvd, 0, SignalKind::DigitalVideo, None).units;
        assert_eq!(pictures.len(), packets.len(), "{raster}");
        assert!(packets.len() >= 14, "{raster}: {}", packets.len());

        let source = frames(raster, &ZONE, 1);
        let s = preset(None, &[("aspect", e(aspect))]);
        let probe = MpegEngine::new(
            *source[0].format(),
            &mpeg_spec(&s, source[0].format()).unwrap(),
            None,
        )
        .unwrap();
        let order = source[0].format().scan;
        for container in [Container::Vob, Container::M2v] {
            let path = dir.join(format!("{lines}.{}", container.extension()));
            let mut w = Writer::create(
                &path,
                container,
                VideoTrack::Raw(probe.stream().clone()),
                None,
            )
            .unwrap();
            for p in &packets {
                w.write_packet(p).unwrap();
            }
            w.finish().unwrap();
            let mut input = Input::open(&path, &InputOverrides::default()).unwrap();
            let f = *input.format();
            let what = format!("{raster} {container:?}");
            assert_eq!((f.width, f.height), (720, lines), "{what}");
            assert_eq!(f.scan, order, "{what}");
            let dar = f.par.to_f64() * 704.0 / f64::from(lines);
            assert_eq!(dar > 1.6, wide, "{what}: PAR {}", f.par);
            let mut n = 0;
            while input.next_frame().unwrap().is_some() {
                n += 1;
            }
            assert_eq!(n, packets.len(), "{what}");
        }
        let vob = std::fs::read(dir.join(format!("{lines}.vob"))).unwrap();
        assert_eq!(vob.len() % 2048, 0, "{raster}: whole sectors");
        assert!(
            vob.chunks(2048).all(|p| p[..4] == [0, 0, 1, 0xBA]),
            "{raster}: a pack per sector"
        );
    }
}

/// Film on 525: 24 pictures a second flagged for 2:3 pulldown, and the interlaced player's
/// output is exactly the 2:3 of the decoded film frames.
#[test]
fn film_gets_soft_pulldown() {
    let source = frames("1080p23.976", &ZONE, 24);
    let s = preset(None, &[]);
    let spec = mpeg_spec(&s, source[0].format()).unwrap();
    assert!(spec.pulldown);
    let (engine, played) = record(&spec, &source, None);
    let out = engine.output();
    assert_eq!(
        (out.scan, out.frame_rate),
        (Scan::Interlaced(FieldOrder::Tff), Rational::NTSC_FRAME)
    );
    assert_eq!(
        played.frames.len(),
        30,
        "24 film frames are 30 video frames"
    );
    assert_eq!(played.packets.len(), 24);

    let es = stream(&played.packets);
    assert_eq!(check(&es, &DvdStandard::Ntsc.limits()), vec![]);
    let pics = es::pictures(&es);
    assert_eq!(pics[0].sequence.unwrap().frame_rate_code, 4);
    assert!(!pics[0].sequence_extension.unwrap().progressive_sequence);
    for (p, packet) in pics.iter().zip(&played.packets) {
        let x = p.extension.unwrap();
        let k = pulldown::picture_at(packet.pts.unwrap());
        assert_eq!(packet.pts, Some(pulldown::field_of(k)));
        assert!(x.progressive_frame);
        assert_eq!(
            (x.top_field_first, x.repeat_first_field),
            pulldown::cadence(k)
        );
    }
    assert_eq!(pics.iter().map(|p| p.fields()).sum::<u32>(), 60);

    // A progressive-scan player shows the film frames; 2:3 of those is the interlaced output.
    let progressive = MpegSpec {
        player: PlayerOutput::Progressive,
        ..spec
    };
    let (engine, film) = record(&progressive, &source, None);
    assert_eq!(engine.output().frame_rate, Rational::new(24000, 1001));
    assert_eq!(film.frames.len(), 24);
    let coded = *film.frames[0].format();
    let mut telecine = Converter::new(
        coded,
        &Spec {
            scan: Scan::Interlaced(FieldOrder::Tff),
            frame_rate: Rational::NTSC_FRAME,
            rate: RateMode::PerField,
            ..Spec::keep(&coded)
        },
    )
    .unwrap();
    let mut expected = Vec::new();
    for f in film.frames {
        telecine.push(f).unwrap();
        while let Some(f) = telecine.pop().unwrap() {
            expected.push(f);
        }
    }
    telecine.finish();
    while let Some(f) = telecine.pop().unwrap() {
        expected.push(f);
    }
    assert_eq!(expected.len(), 30);
    for (i, (a, b)) in played.frames.iter().zip(&expected).enumerate() {
        for p in 0..3 {
            assert_eq!(a.plane(p).data(), b.plane(p).data(), "frame {i} plane {p}");
        }
    }
}

/// One and two passes land on the average rate, stay within DVD's rules, and two passes stream
/// out after the end through `drain`, a GOP at a time.
#[test]
fn two_passes_hit_the_rate() {
    let source = frames("576i", &ZONE, 125);
    let rate = |two_pass: bool| {
        let s = preset(
            None,
            &[
                ("bitrate", ParamValue::Float(4.0)),
                ("two_pass", ParamValue::Bool(two_pass)),
            ],
        );
        let spec = mpeg_spec(&s, source[0].format()).unwrap();
        let mut engine = MpegEngine::new(*source[0].format(), &spec, None).unwrap();
        let (mut early, mut packets) = (0, Vec::new());
        for f in &source {
            let p = engine.push(f.clone()).unwrap();
            early += p.frames.len();
            packets.extend(p.packets);
        }
        packets.extend(engine.finish().unwrap().packets);
        let mut drains = 0;
        while let Some(p) = engine.drain().unwrap() {
            packets.extend(p.packets);
            drains += 1;
        }
        if two_pass {
            assert_eq!(early, 0, "nothing comes out before the second pass");
            assert!(drains >= 10, "a GOP at a time: {drains}");
        }
        assert_eq!(check(&stream(&packets), &DvdStandard::Pal.limits()), vec![]);
        bits_per_second(&packets, 5.0)
    };
    for two_pass in [false, true] {
        let r = rate(two_pass);
        assert!(
            (r / 4e6 - 1.0).abs() < 0.1,
            "two passes {two_pass}: {r:.0} bit/s"
        );
    }
}

/// Other rasters: 1080p25 coded as progressive frames and output as interlaced ones; SIF as
/// 352 × 240 progressive; wide input at 352 letterboxed.
#[test]
fn rasters_follow_the_input_and_the_resolution() {
    let p25 = frames("1080p25", &ZONE, 3);
    let s = preset(None, &[]);
    let spec = mpeg_spec(&s, p25[0].format()).unwrap();
    assert_eq!(
        (spec.native.height, spec.native.scan),
        (576, Scan::Progressive)
    );
    let (engine, played) = record(&spec, &p25, None);
    assert_eq!(engine.output().scan, Scan::Interlaced(FieldOrder::Tff));
    assert_eq!(played.frames.len(), 3);
    let pics = es::pictures(&stream(&played.packets));
    assert!(pics.iter().all(|p| p.extension.unwrap().progressive_frame));
    assert_eq!(pics[0].sequence.unwrap().aspect, 3, "16:9");

    let i480 = frames("480i", &ZONE, 3);
    let slp = preset(Some("slp_recorder"), &[]);
    let spec = mpeg_spec(&slp, i480[0].format()).unwrap();
    let (engine, played) = record(&spec, &i480, None);
    let out = engine.output();
    assert_eq!(
        (out.width, out.height, out.scan),
        (352, 240, Scan::Progressive)
    );
    assert_eq!(played.frames.len(), 3);

    let lp = preset(Some("lp_recorder"), &[]);
    let spec = mpeg_spec(&lp, p25[0].format()).unwrap();
    assert_eq!(spec.native.par, Rational::new(24, 11), "4:3 at 352");
    let (_, played) = record(&spec, &p25, None);
    let top = played.frames[0].plane(0).row(4);
    let middle = played.frames[0].plane(0).row(288);
    let mean = |r: &[f32]| r.iter().sum::<f32>() / r.len() as f32;
    assert!(mean(top) < 0.03, "letterboxed: {}", mean(top));
    assert!(mean(middle) > 0.2);
}

/// A medium that loses all of one picture: the player shows the one before in its place, and
/// still gives a picture for every frame.
#[test]
fn a_lost_picture_repeats_the_last() {
    struct LoseOne(u64);
    impl Medium for LoseOne {
        fn read(&mut self, index: u64, packet: &RawPacket) -> Vec<Range<usize>> {
            if index == self.0 {
                std::iter::once(0..packet.data.len()).collect()
            } else {
                vec![]
            }
        }
    }
    let source = frames("576i", &ZONE, 12);
    let s = preset(None, &[("b_frames", ParamValue::Int(0))]);
    let spec = mpeg_spec(&s, source[0].format()).unwrap();
    let (_, played) = record(&spec, &source, Some(Box::new(LoseOne(5))));
    assert_eq!(played.frames.len(), 12);
    assert_eq!(played.packets.len(), 11, "nothing of picture 5 came back");
    for p in 0..3 {
        assert_eq!(
            played.frames[5].plane(p).data(),
            played.frames[4].plane(p).data()
        );
    }
}

/// `decoded` with the reference's zone-plate half put back: no error there, so measures see
/// only the flat half.
fn flat_half(decoded: &Frame, reference: &Frame) -> Frame {
    let mut out = decoded.clone();
    let w = out.plane(0).width() as usize;
    let src = reference.plane(0).data().to_vec();
    for (row, rrow) in out.plane_mut(0).data_mut().chunks_mut(w).zip(src.chunks(w)) {
        row[..w / 2].copy_from_slice(&rrow[..w / 2]);
    }
    out
}

/// MPEG-2's artefacts grow as the rate falls: PSNR down (on a zone plate), blocking and mosquito
/// noise up (on moving edges), from a Hollywood disc through a recorder's SP to a budget CBR
/// disc at 720; PSNR down and blocking up from LP to EP at half D1.
#[test]
fn artefacts_grow_as_the_rate_falls() {
    let zone = frames("480i", &ZONE, 15);
    // Moving edges between flat colours, where blocks and mosquito noise show, beside a zone
    // plate that takes the bits.
    let edges: Vec<Frame> = frames("480i", &Pattern::MovingEdges { speed_us: 0.4 }, 15)
        .into_iter()
        .zip(&zone)
        .map(|(mut e, z)| {
            for p in 0..3 {
                let w = e.plane(p).width() as usize;
                let src = z.plane(p).data().to_vec();
                for (row, zrow) in e.plane_mut(p).data_mut().chunks_mut(w).zip(src.chunks(w)) {
                    row[..w / 2].copy_from_slice(&zrow[..w / 2]);
                }
            }
            e
        })
        .collect();
    let measure = |name: &str, two_pass: bool| {
        let s = preset(Some(name), &[("two_pass", ParamValue::Bool(two_pass))]);
        let spec = mpeg_spec(&s, zone[0].format()).unwrap();
        let (engine, z) = record(&spec, &zone, None);
        let (_, b) = record(&spec, &edges, None);
        let coded = engine.stream().coded_format;
        let zref = convert(&zone, coded);
        let bref = convert(&edges, coded);
        let n = z.frames.len() as f64;
        let as_coded = |f: &Frame| f.clone().with_format(coded).unwrap();
        let p: f64 = z
            .frames
            .iter()
            .zip(&zref)
            .map(|(a, r)| psnr(&as_coded(a), r, 0))
            .sum::<f64>()
            / n;
        let block: f64 = b
            .frames
            .iter()
            .zip(&bref)
            .map(|(a, r)| blockiness(&flat_half(&as_coded(a), r), r, 0))
            .sum::<f64>()
            / n;
        let ring: f64 = b
            .frames
            .iter()
            .zip(&bref)
            .map(|(a, r)| ringing(&as_coded(a), r, 0))
            .sum::<f64>()
            / n;
        eprintln!("{name}: PSNR {p:.2} dB, blockiness {block:.3}, ringing {ring:.4}");
        (p, block, ring)
    };
    let full: Vec<(f64, f64, f64)> = [
        ("hollywood", false),
        ("sp_recorder", false),
        ("budget", false),
    ]
    .iter()
    .map(|&(n, t)| measure(n, t))
    .collect();
    for w in full.windows(2) {
        assert!(w[0].0 > w[1].0, "PSNR falls: {full:?}");
        assert!(w[0].1 < w[1].1, "blocking grows: {full:?}");
        assert!(w[0].2 < w[1].2, "ringing grows: {full:?}");
    }
    assert!(
        full[0].0 > 30.0,
        "a Hollywood disc is clean: {:.1} dB",
        full[0].0
    );
    let (lp, ep) = (measure("lp_recorder", false), measure("ep_recorder", false));
    // At half D1 and these rates edge blocks lose their AC altogether: EP smears edges rather
    // than ringing more than LP, so only the PSNR and the blocking are compared.
    assert!(lp.0 > ep.0 && lp.1 < ep.1, "{lp:?} {ep:?}");
}

/// The Hollywood preset's second pass comes out of a graph through `drain`: a picture per frame
/// and a coded picture per frame.
#[test]
fn two_passes_stream_through_a_graph() {
    let r = registry();
    let e = |s: &str| ParamValue::Enum(s.into());
    let build = || {
        let mut g = Graph::new();
        let pattern = g.add_node(
            "input.test_pattern",
            "Pattern",
            r.params_for(
                "input.test_pattern",
                None,
                &[
                    ("raster", e("576i")),
                    ("pattern", e("zone_plate")),
                    ("duration_s", ParamValue::Float(1.0)),
                ],
            )
            .unwrap(),
        );
        let dvd = g.add_node(
            DVD,
            "DVD",
            r.params_for(DVD, Some("hollywood"), &[]).unwrap(),
        );
        g.connect(pattern, 0, dvd, 0).unwrap();
        (g, dvd)
    };
    let (g, dvd) = build();
    let pictures = mrvs_measure::capture_port(&r, g, dvd, 0, SignalKind::DigitalVideo, None).units;
    assert_eq!(pictures.len(), 25);
    let (g, dvd) = build();
    let coded = mrvs_measure::capture_port(&r, g, dvd, 1, SignalKind::RawVideo, None).units;
    let packets: Vec<RawPacket> = coded
        .iter()
        .map(|u| match &**u {
            Signal::RawVideo(p) => p.clone(),
            _ => panic!("a coded picture"),
        })
        .collect();
    assert_eq!(packets.len(), 25);
    assert_eq!(check(&stream(&packets), &DvdStandard::Pal.limits()), vec![]);
}
