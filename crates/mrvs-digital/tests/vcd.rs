//! `format.vcd` (#33): every preset within the Video CD's rules, as FFmpeg's `-target vcd`
//! streams are; the constant 1.15 Mbit/s; film at 23.976; the `[RAW-DIGITAL]` output in the
//! Video CD's 2324-byte sectors; the layout against FFmpeg's `vcd` muxer; and a scratch a DVD
//! corrects breaking a Video CD up.

mod common;

use std::f64::consts::PI;

use common::{ZONE, convert, frames, registry, scratch};
use mrvs_core::Rational;
use mrvs_core::graph::{Graph, NodeId};
use mrvs_core::module::{ParamValue, Seeder};
use mrvs_core::signal::{CodecId, FieldOrder, Frame, RawPacket, Scan, Signal, SignalKind};
use mrvs_digital::dvd::disc::{CD, DVD};
use mrvs_digital::dvd::layout::{self, Layout};
use mrvs_digital::dvd::{Condition, Damage, DiscMedium, Scratch};
use mrvs_digital::formats::dvd::DvdStandard;
use mrvs_digital::formats::vcd::{self, BITRATE};
use mrvs_digital::modules::vcd::{TYPE_ID, VcdSettings, mpeg_spec, settings};
use mrvs_digital::mpeg::check::{Violation, check};
use mrvs_digital::mpeg::es::{self, PictureType};
use mrvs_digital::mpeg::{Medium, MpegEngine, MpegSpec, Played};
use mrvs_io::{Container, Input, InputOverrides, RawEncoder, VideoTrack, Writer};

const PRESETS: [Option<&str>; 3] = [None, Some("pressed"), Some("burned")];

fn preset(name: Option<&str>, overrides: &[(&str, ParamValue)]) -> VcdSettings {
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

/// Acceptance: every preset, on both standards, gives an MPEG-1 stream within the Video CD's
/// rules (SIF raster, rate, pel aspect, the 1.15 Mbit/s bit_rate field and 40 KiB buffer, GOP
/// length, peak rate), flagged as constrained parameters, and a TV picture (480i / 576i) for
/// every input frame.
#[test]
fn every_preset_is_vcd_compliant() {
    for (raster, standard, lines, aspect) in [
        ("480i", DvdStandard::Ntsc, 240, 12),
        ("576i", DvdStandard::Pal, 288, 8),
    ] {
        let source = frames(raster, &ZONE, 40);
        for name in PRESETS {
            let s = preset(name, &[]);
            let spec = mpeg_spec(&s, source[0].format()).unwrap();
            let (engine, played) = record(&spec, &source, None);
            let what = format!("{name:?} {raster}");
            assert_eq!(played.frames.len(), 40, "{what}");
            assert_eq!(played.packets.len(), 40, "{what}");
            let out = engine.output();
            assert_eq!(
                (out.width, out.height, out.scan),
                (720, lines * 2, Scan::Interlaced(FieldOrder::Tff)),
                "{what}"
            );
            assert!(played.frames.iter().all(|f| f.format() == &out), "{what}");
            let es = stream(&played.packets);
            let violations = check(&es, &vcd::limits(standard));
            assert!(violations.is_empty(), "{what}: {violations:?}");
            let pics = es::pictures(&es);
            assert!(
                pics.iter().all(|p| p.sequence_extension.is_none()),
                "{what}"
            );
            let seq = pics[0].sequence.unwrap();
            assert_eq!(
                (seq.width, seq.height, seq.aspect),
                (352, lines, aspect),
                "{what}"
            );
            assert_eq!(u64::from(seq.bit_rate) * 400, BITRATE, "{what}");
            assert_eq!(seq.vbv_buffer, 20, "{what}");
            assert!(seq.constrained, "{what}");
            let gop = vcd::usual_gop(standard) as usize;
            assert_eq!(
                pics.iter().filter(|p| p.gop_start).count(),
                40usize.div_ceil(gop)
            );
            assert_eq!(pics[0].header.coding_type, PictureType::I);
            // In coded order a P-picture follows the I either way: IPBB… or IPPP….
            assert_eq!(pics[1].header.coding_type, PictureType::P, "{what}");
            if s.cd.b_frames > 0 {
                assert_eq!(pics[2].header.coding_type, PictureType::B, "{what}");
            } else {
                assert!(pics.iter().all(|p| p.header.coding_type != PictureType::B));
            }
        }
    }
}

/// The reference: MPEG-1 coded with FFmpeg's `-target pal-vcd` / `ntsc-vcd` options passes the
/// same check, and the checker catches what a Video CD forbids: MPEG-2, a DVD raster, a higher
/// rate and a bigger buffer.
#[test]
fn ffmpeg_s_vcd_target_passes_and_the_rest_doesnt() {
    for (raster, standard, gop) in [
        ("576i", DvdStandard::Pal, "15"),
        ("480i", DvdStandard::Ntsc, "18"),
    ] {
        let source = frames(raster, &ZONE, 40);
        let s = preset(None, &[]);
        let spec = mpeg_spec(&s, source[0].format()).unwrap();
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
            ("b", "1150000"),
            ("maxrate", "1150000"),
            ("minrate", "1150000"),
            ("bufsize", "327680"),
            ("g", gop),
        ];
        let limits = vcd::limits(standard);
        let reference = encode(CodecId::Mpeg1Video, spec.native, &target);
        assert_eq!(check(&reference, &limits), vec![], "{raster}");

        let mpeg2 = encode(CodecId::Mpeg2Video, spec.native, &target);
        assert!(
            check(&mpeg2, &limits).contains(&Violation::NotMpeg1),
            "{raster}"
        );
        let full = mrvs_digital::formats::dvd::native(
            standard,
            mrvs_digital::formats::dvd::Resolution::Full,
            false,
            mrvs_digital::formats::dvd::Coding::Progressive,
        );
        let d1 = encode(CodecId::Mpeg1Video, full, &target);
        assert!(
            check(&d1, &limits).contains(&Violation::Raster {
                width: 720,
                height: full.height
            }),
            "{raster}"
        );
        let fast = encode(
            CodecId::Mpeg1Video,
            spec.native,
            &[
                ("b", "2500000"),
                ("maxrate", "2500000"),
                ("minrate", "2500000"),
                ("bufsize", "655360"),
                ("g", gop),
            ],
        );
        let v = check(&fast, &limits);
        assert!(
            v.contains(&Violation::BitRate(2_500_000)),
            "{raster}: {v:?}"
        );
        assert!(v.contains(&Violation::Vbv(655_360)), "{raster}: {v:?}");
    }
}

/// The video is a constant 1.15 Mbit/s: every second of pictures carries it, to within the
/// buffer.
#[test]
fn the_rate_is_constant() {
    let source = frames("576i", &ZONE, 75);
    let spec = mpeg_spec(&preset(None, &[]), source[0].format()).unwrap();
    let (_, played) = record(&spec, &source, None);
    let bits: Vec<usize> = played.packets.iter().map(|p| p.data.len() * 8).collect();
    for second in bits.chunks(25) {
        let rate = second.iter().sum::<usize>() as f64;
        assert!(
            (rate - BITRATE as f64).abs() < vcd::VBV_BITS as f64,
            "{rate} bits in a second"
        );
    }
}

/// Film on 525 goes on the disc at 23.976 frames/s (frame_rate_code 1), every frame kept; a
/// player shows it as decoded at 23.976, or sends a TV 2:3 pulldown at 29.97.
#[test]
fn film_stays_at_23_976() {
    let source = frames("1080p23.976", &ZONE, 24);
    let decoded = ("player", ParamValue::Enum("decoded".into()));
    let spec = mpeg_spec(&preset(None, &[decoded]), source[0].format()).unwrap();
    let (engine, played) = record(&spec, &source, None);
    let out = engine.output();
    assert_eq!(
        (out.width, out.height, out.scan, out.frame_rate),
        (352, 240, Scan::Progressive, Rational::new(24000, 1001))
    );
    assert_eq!((played.frames.len(), played.packets.len()), (24, 24));
    let tv = mpeg_spec(&preset(None, &[]), source[0].format()).unwrap();
    let (engine, on_tv) = record(&tv, &source, None);
    let out = engine.output();
    assert_eq!(
        (out.height, out.scan, out.frame_rate),
        (480, Scan::Interlaced(FieldOrder::Tff), Rational::NTSC_FRAME)
    );
    assert_eq!(on_tv.frames.len(), 30, "24 film frames are 30 video frames");
    let es = stream(&played.packets);
    assert_eq!(check(&es, &vcd::limits(DvdStandard::Ntsc)), vec![]);
    let pics = es::pictures(&es);
    assert_eq!(pics[0].sequence.unwrap().frame_rate_code, 1);
    // Off, film is converted to 29.97 frames/s.
    let video = mpeg_spec(
        &preset(None, &[("film", ParamValue::Enum("off".into()))]),
        source[0].format(),
    )
    .unwrap();
    assert_eq!(video.native.frame_rate, Rational::NTSC_FRAME);
}

/// A TV player sends the full raster: each SIF line in both fields (rows 2k and 2k + 1 the
/// same), 352 samples scaled onto the 704 of the nominal picture with the 8 either side
/// blank, and the same picture a player showing it as decoded does, scaled.
#[test]
fn a_tv_player_doubles_the_lines() {
    let source = frames("576i", &ZONE, 15);
    let tv = mpeg_spec(&preset(None, &[]), source[0].format()).unwrap();
    let decoded = mpeg_spec(
        &preset(None, &[("player", ParamValue::Enum("decoded".into()))]),
        source[0].format(),
    )
    .unwrap();
    let (_, on_tv) = record(&tv, &source, None);
    let (_, sif) = record(&decoded, &source, None);
    assert_eq!((on_tv.frames.len(), sif.frames.len()), (15, 15));
    for (t, d) in on_tv.frames.iter().zip(&sif.frames) {
        let (y, sif_y) = (t.plane(0), d.plane(0));
        for k in 0..288 {
            assert_eq!(y.row(2 * k), y.row(2 * k + 1), "line {k} in both fields");
        }
        for k in [40, 144, 250] {
            let row = y.row(2 * k);
            let black = row[0];
            assert!(row[..6].iter().chain(&row[714..]).all(|&v| v == black));
            // Across: SIF sample x is centred between TV samples 8 + 2x and 8 + 2x + 1.
            let sif_row = sif_y.row(k);
            let err: f32 = (40..300)
                .map(|x| ((row[8 + 2 * x] + row[9 + 2 * x]) / 2.0 - sif_row[x]).abs())
                .sum::<f32>()
                / 260.0;
            assert!(err < 0.05, "row {k}: {err}");
        }
    }
}

/// The `mpg` port, captured through a graph and written natively, is a Video CD's system
/// stream: whole 2324-byte sectors, each a pack or empty, reading back as MPEG-1 SIF with a
/// picture per frame.
#[test]
fn the_raw_output_is_in_vcd_sectors() {
    let r = registry();
    let dir = scratch("vcd-raw");
    let e = |s: &str| ParamValue::Enum(s.into());
    for (raster, lines) in [("480i", 240), ("576i", 288)] {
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
        let node = g.add_node(TYPE_ID, "VCD", r.params_for(TYPE_ID, None, &[]).unwrap());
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
        assert_eq!(Container::for_raw(&info), Some(Container::Vcd));
        let path = dir.join(format!("{lines}.mpg"));
        let mut w = Writer::create(&path, Container::Vcd, VideoTrack::Raw(info), None).unwrap();
        for p in &packets {
            w.write_packet(p).unwrap();
        }
        w.finish().unwrap();

        let mpg = std::fs::read(&path).unwrap();
        assert_eq!(mpg.len() % 2324, 0, "{raster}: whole sectors");
        assert!(
            mpg.chunks(2324)
                .all(|p| p[..4] == [0, 0, 1, 0xBA] || p.iter().all(|&b| b == 0)),
            "{raster}: a pack or an empty sector each"
        );
        // MPEG-1 pack headers ('0010' after the start code).
        assert_eq!(mpg[4] >> 4, 0b0010, "{raster}");
        // 75 sectors a second.
        let sectors = mpg.len() / 2324;
        let seconds = packets.len() as f64 / spec.native.frame_rate.to_f64();
        assert!(
            (sectors as f64 - 75.0 * seconds).abs() < 12.0,
            "{raster}: {sectors} sectors for {seconds} s"
        );
        let mut input = Input::open(&path, &InputOverrides::default()).unwrap();
        let f = *input.format();
        assert_eq!(
            (f.width, f.height, f.scan),
            (352, lines, Scan::Progressive),
            "{raster}"
        );
        let mut n = 0;
        while input.next_frame().unwrap().is_some() {
            n += 1;
        }
        assert_eq!(n, packets.len(), "{raster}");
    }
}

/// The track's sectors are FFmpeg's `vcd` muxer's: a recording laid out with empty sectors in
/// the audio's place takes the sectors the muxed `.mpg` does, to within a few.
#[test]
fn the_vcd_layout_matches_the_muxer() {
    for raster in ["576i", "480i"] {
        let source = frames(raster, &ZONE, 75);
        let spec = mpeg_spec(&preset(Some("pristine"), &[]), source[0].format()).unwrap();
        let (engine, played) = record(&spec, &source, None);
        let mut layout = Layout::of(
            &layout::VCD,
            engine.stream().time_base,
            layout::VCD.audio_bytes_per_s,
        );
        for p in &played.packets {
            layout.place(p);
        }
        let path = scratch("vcd-layout").join(format!("{raster}.mpg"));
        let mut w = Writer::create(
            &path,
            Container::Vcd,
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

/// #33's point: a scratch across the track erasing 2.6 mm a turn, which a DVD's RS-PC fills,
/// beats CIRC: the Video CD loses a sector or two every turn, and the pictures break up.
#[test]
fn a_scratch_a_dvd_corrects_breaks_a_vcd_up() {
    let source = frames("576i", &ZONE, 50);
    let spec = mpeg_spec(&preset(None, &[]), source[0].format()).unwrap();
    let (engine, clean) = record(&spec, &source, None);
    let time_base = engine.stream().time_base;
    let seeder = Seeder::new(7, NodeId(1));
    // Across the first turns of the disc, at both discs' starts (24 and 25 mm).
    let scratch = |r| Scratch::at(r, 1.0, PI / 2.0, 4.0, 2.6 - CD.spot_mm / 2.0);
    let medium = |disc, r, format| {
        let damage =
            Damage::with_scratches_on(disc, Condition::default(), vec![scratch(r)], &seeder);
        DiscMedium::with_damage(
            damage,
            0.0,
            Layout::of(format, time_base, format.audio_bytes_per_s),
        )
    };

    struct Counting(DiscMedium, std::sync::Arc<std::sync::atomic::AtomicU64>);
    impl Medium for Counting {
        fn read(&mut self, index: u64, packet: &RawPacket) -> Vec<std::ops::Range<usize>> {
            let lost = self.0.read(index, packet);
            self.1
                .store(self.0.lost_sectors(), std::sync::atomic::Ordering::Relaxed);
            lost
        }
    }
    let lost_on = |m: DiscMedium| {
        let count = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let (_, played) = record(&spec, &source, Some(Box::new(Counting(m, count.clone()))));
        (count.load(std::sync::atomic::Ordering::Relaxed), played)
    };
    let (cd_lost, cd) = lost_on(medium(&CD, 25.005, &layout::VCD));
    let (dvd_lost, dvd) = lost_on(medium(&DVD, 24.005, &layout::DVD));
    assert_eq!(dvd_lost, 0, "a DVD corrects it");
    assert!(cd_lost >= 5, "the CD loses sectors: {cd_lost}");
    let same = |a: &Frame, b: &Frame| a == b;
    assert!(
        dvd.frames
            .iter()
            .zip(&clean.frames)
            .all(|(a, b)| same(a, b))
    );
    let broken = cd
        .frames
        .iter()
        .zip(&clean.frames)
        .filter(|(a, b)| !same(a, b))
        .count();
    assert!(broken >= 10, "{broken} of 50 pictures broken");
}
