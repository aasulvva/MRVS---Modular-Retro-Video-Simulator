//! The DV engine and its decks: `format.minidv` / `format.digital8` (#21), `format.dvcam`,
//! `format.dvcpro` and `format.dvcpro50` (#31): the DIF structure (one channel or two), the
//! macroblock map against FFmpeg's decoder, a clean recording's quality against `dvvideo`
//! alone, the `[RAW-DIGITAL]` output as a `.dv` file, and conversion to the native format.

mod common;

use common::{ZONE, convert, psnr, registry, scratch, source};
use mrvs_core::Rational;
use mrvs_core::graph::{Graph, NodeId};
use mrvs_core::module::{ParamValue, Seeder};
use mrvs_core::signal::{
    ChromaSiting, FieldOrder, Frame, RawPacket, Scan, Signal, SignalKind, Subsampling,
};
use mrvs_digital::dv::dif::{self, BLOCK_BYTES, SEGMENT_MBS, SEGMENTS};
use mrvs_digital::dv::shuffle::{MbRect, macroblock};
use mrvs_digital::dv::{Aspect, DvEngine, DvSpec, Played};
use mrvs_digital::formats::dv25::{DvKind, DvProfile, DvSystem};
use mrvs_io::{
    Container, Input, InputOverrides, RawDecodeOptions, RawDecoder, RawEncoder, VideoTrack, Writer,
};
use mrvs_video::generate::{DigitalRaster, render_frame};
use mrvs_video::pattern::Pattern;

const SYSTEMS: [DvSystem; 2] = [DvSystem::Sys525, DvSystem::Sys625];
const KINDS: [DvKind; 3] = [DvKind::Dv25, DvKind::Dvcpro25, DvKind::Dvcpro50];

/// Every bitstream on every system.
fn profiles() -> impl Iterator<Item = DvProfile> {
    KINDS
        .into_iter()
        .flat_map(|k| SYSTEMS.map(|s| DvProfile::new(k, s)))
}

fn spec(profile: DvProfile) -> DvSpec {
    DvSpec {
        kind: profile.kind,
        ..DvSpec::default()
    }
}

fn record(system: DvSystem, frames: &[Frame], spec: &DvSpec) -> (DvEngine, Vec<Played>) {
    let mut engine = DvEngine::new(*frames[0].format(), spec).unwrap();
    assert_eq!(engine.system(), system);
    let seeder = Seeder::new(42, NodeId(3));
    let mut out = Vec::new();
    for f in frames {
        out.extend(engine.push(f.clone(), &seeder).unwrap());
    }
    out.extend(engine.finish(&seeder).unwrap());
    (engine, out)
}

fn decode(dec: &mut RawDecoder, packet: &RawPacket) -> Frame {
    let mut out = dec.decode(packet).unwrap();
    out.extend(dec.flush().unwrap());
    assert_eq!(out.len(), 1);
    out.pop().unwrap()
}

#[test]
fn every_dif_block_is_where_iec_61834_puts_it() {
    // DVCPRO50's two channels each number their sequences from 0, and carry their channel in
    // the blocks' FSC/FSP bits.
    for profile in profiles() {
        let system = profile.system;
        let (engine, played) = record(system, &source(system, &ZONE, 2), &spec(profile));
        assert_eq!(engine.profile(), profile);
        assert_eq!(played.len(), 2);
        for p in &played {
            assert_eq!(
                dif::check_frame(profile, &p.packet.data),
                Ok(()),
                "{profile:?}"
            );
            assert!(p.packet.keyframe);
            for seq in 0..profile.tracks() {
                for seg in 0..SEGMENTS {
                    let bytes = &p.packet.data[dif::segment_bytes(seq, seg)];
                    for block in bytes.chunks_exact(BLOCK_BYTES) {
                        assert_eq!(dif::sta(block), 0, "a clean recording has no errors");
                    }
                }
            }
        }
    }
}

/// The luma rectangle chroma sample (x, y) of `frame`'s format belongs to.
fn chroma_to_luma(frame: &Frame, x: u32, y: u32) -> (u32, u32) {
    let (h, v) = frame.format().subsampling.factors();
    if v == 1 {
        return (x * h, y);
    }
    // Interlaced 4:2:0: chroma row y is field y % 2's row y / 2, covering two of its rows.
    let field_row = y / 2;
    (x * h, 2 * (2 * field_row) + y % 2)
}

#[test]
fn the_macroblock_map_matches_ffmpegs_decoder() {
    // Wiping one video segment changes the five macroblocks the shuffle says it holds, and
    // nothing else, in every plane.
    for system in SYSTEMS {
        let frames = source(system, &ZONE, 1);
        let (engine, played) = record(system, &frames, &DvSpec::default());
        let clean = &played[0];
        for seq in 0..system.sequences() {
            for seg in 0..SEGMENTS {
                let mut packet = clean.packet.clone();
                for block in packet.data[dif::segment_bytes(seq, seg)].chunks_exact_mut(BLOCK_BYTES)
                {
                    block[4..].fill(0);
                }
                let mut dec =
                    RawDecoder::new(engine.stream(), &RawDecodeOptions::default()).unwrap();
                let wiped = decode(&mut dec, &packet);
                let rects: Vec<MbRect> = (0..SEGMENT_MBS)
                    .map(|k| macroblock(system, seq, seg, k))
                    .collect();
                let mut hit = [false; SEGMENT_MBS];
                for p in 0..3 {
                    let (a, b) = (clean.frame.plane(p), wiped.plane(p));
                    for y in 0..a.height() {
                        let (ra, rb) = (a.row(y as usize), b.row(y as usize));
                        for x in 0..a.width() {
                            if ra[x as usize] == rb[x as usize] {
                                continue;
                            }
                            let (lx, ly) = if p == 0 {
                                (x, y)
                            } else {
                                chroma_to_luma(&clean.frame, x, y)
                            };
                            let Some(k) = rects.iter().position(|r| r.contains(lx, ly)) else {
                                panic!(
                                    "{system:?} seq {seq} seg {seg}: plane {p} ({x}, {y}) \
                                     changed outside {rects:?}"
                                );
                            };
                            hit[k] = true;
                        }
                    }
                }
                assert!(
                    hit.iter().all(|&h| h),
                    "{system:?} seq {seq} seg {seg}: {hit:?}"
                );
            }
        }
    }
}

#[test]
fn a_clean_recording_is_dvvideo_alone() {
    // Acceptance: with no damage, the deck's picture is within ±0.5 dB of FFmpeg's dvvideo
    // encoding and decoding the same frames.
    for (profile, pattern) in profiles().flat_map(|p| [(p, ZONE), (p, Pattern::SmpteBars)]) {
        let system = profile.system;
        let src = source(system, &pattern, 4);
        let native = convert(&src, profile.format(false));
        let (_, played) = record(system, &native, &spec(profile));
        let mut enc =
            RawEncoder::new(mrvs_core::signal::CodecId::DvVideo, native[0].format(), &[]).unwrap();
        let mut packets = Vec::new();
        for n in &native {
            packets.extend(enc.encode(n).unwrap());
        }
        packets.extend(enc.finish().unwrap());
        assert_eq!(played.len(), native.len());
        assert_eq!(packets.len(), native.len());
        for (i, ((n, p), packet)) in native.iter().zip(&played).zip(&packets).enumerate() {
            let mut dec = RawDecoder::new(enc.info(), &RawDecodeOptions::default()).unwrap();
            let alone = decode(&mut dec, packet);
            for plane in 0..3 {
                let (deck, ffmpeg) = (psnr(n, &p.frame, plane), psnr(n, &alone, plane));
                println!(
                    "{profile:?} {pattern:?} frame {i} plane {plane}: {deck:.2} vs {ffmpeg:.2} dB"
                );
                assert!((deck - ffmpeg).abs() <= 0.5, "{profile:?} plane {plane}");
                // A dense zone plate is hard for DV; this only catches a broken picture.
                assert!(deck > 25.0, "{profile:?} plane {plane}: {deck:.1} dB");
            }
        }
        // Recording the 4:4:4 source converts it the same way.
        let (_, direct) = record(system, &src, &spec(profile));
        for (a, b) in direct.iter().zip(&played) {
            assert_eq!(a.packet.data, b.packet.data);
        }
    }
}

#[test]
fn the_raw_output_is_a_dv_file_ffmpeg_reads() {
    // Acceptance: the [RAW-DIGITAL] port, captured through a graph, muxes into a .dv file that
    // FFmpeg demuxes and decodes, with the system, field order and aspect flag intact.
    let r = registry();
    let dir = scratch("raw");
    let (s411, s420, s422) = (
        (Subsampling::S411, ChromaSiting::Left),
        (Subsampling::S420, ChromaSiting::DvPal420),
        (Subsampling::S422, ChromaSiting::Left),
    );
    for (module, kind, raster, aspect, lines, wide, sampling) in [
        (
            "format.minidv",
            DvKind::Dv25,
            "480i",
            "4_3",
            480,
            false,
            s411,
        ),
        (
            "format.digital8",
            DvKind::Dv25,
            "576i",
            "16_9",
            576,
            true,
            s420,
        ),
        (
            "format.dvcam",
            DvKind::Dv25,
            "576i",
            "4_3",
            576,
            false,
            s420,
        ),
        (
            "format.dvcpro",
            DvKind::Dvcpro25,
            "480i",
            "16_9",
            480,
            true,
            s411,
        ),
        (
            "format.dvcpro",
            DvKind::Dvcpro25,
            "576i",
            "4_3",
            576,
            false,
            s411,
        ),
        (
            "format.dvcpro50",
            DvKind::Dvcpro50,
            "480i",
            "4_3",
            480,
            false,
            s422,
        ),
        (
            "format.dvcpro50",
            DvKind::Dvcpro50,
            "576i",
            "16_9",
            576,
            true,
            s422,
        ),
    ] {
        let e = |s: &str| ParamValue::Enum(s.into());
        let mut g = Graph::new();
        let pattern = g.add_node(
            mrvs_video::modules::DIGITAL_TYPE_ID,
            "Pattern",
            r.params_for(
                mrvs_video::modules::DIGITAL_TYPE_ID,
                None,
                &[
                    ("raster", e(raster)),
                    ("pattern", e("zone_plate")),
                    ("duration_s", ParamValue::Float(0.2)),
                ],
            )
            .unwrap(),
        );
        let dv = g.add_node(
            module,
            "DV",
            r.params_for(module, None, &[("aspect", e(aspect))])
                .unwrap(),
        );
        g.connect(pattern, 0, dv, 0).unwrap();
        let units = mrvs_measure::capture_port(&r, g, dv, 1, SignalKind::RawDigital, None).units;
        let packets: Vec<RawPacket> = units
            .iter()
            .map(|u| match &**u {
                Signal::RawDigital(p) => p.clone(),
                _ => panic!("a DIF frame"),
            })
            .collect();
        assert!(packets.len() >= 4, "{module}: {}", packets.len());

        let system = DvSystem::for_rate(DigitalRaster::find(raster).unwrap().frame_rate);
        let spec = DvSpec {
            kind,
            aspect: if wide { Aspect::Wide } else { Aspect::Standard },
            ..DvSpec::default()
        };
        let probe =
            DvEngine::new(DigitalRaster::find(raster).unwrap().format(false, 8), &spec).unwrap();
        assert_eq!(probe.system(), system);
        let profile = DvProfile::new(kind, system);
        for p in &packets {
            assert_eq!(dif::check_frame(profile, &p.data), Ok(()), "{module}");
        }
        let path = dir.join(format!("{module}-{raster}.dv"));
        let mut w = Writer::create(
            &path,
            Container::Dv,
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
        assert_eq!((f.width, f.height), (720, lines), "{module}");
        assert_eq!(f.scan, Scan::Interlaced(FieldOrder::Bff), "{module}");
        assert_eq!((f.subsampling, f.siting), sampling, "{module} {raster}");
        let dar = f.par.to_f64() * 720.0 / f64::from(lines);
        assert_eq!(dar > 1.6, wide, "{module}: PAR {}", f.par);
        let mut n = 0;
        while input.next_frame().unwrap().is_some() {
            n += 1;
        }
        assert_eq!(n, packets.len(), "{module}");
    }
}

#[test]
fn input_is_converted_to_the_native_format() {
    // 1080p25 → 625 4:2:0, 16:9 (auto); 576i TFF → BFF; 59.94i HD → 525 4:1:1.
    for (raster, system, wide) in [
        ("1080p25", DvSystem::Sys625, true),
        ("576i", DvSystem::Sys625, false),
        ("1080i59.94", DvSystem::Sys525, true),
    ] {
        let r = DigitalRaster::find(raster).unwrap();
        let frames: Vec<Frame> = (0..3)
            .map(|i| render_frame(&ZONE, &r, false, 8, i).unwrap())
            .collect();
        let (engine, played) = record(system, &frames, &DvSpec::default());
        let native = DvProfile::from(system).format(wide);
        assert_eq!(engine.output(), native, "{raster}");
        assert_eq!(played.len(), 3, "{raster}");
        for p in &played {
            assert_eq!(p.frame.format(), &native);
        }
    }
    // Forcing the system converts the rate too.
    let r = DigitalRaster::find("576i").unwrap();
    let frames: Vec<Frame> = (0..10)
        .map(|i| render_frame(&ZONE, &r, false, 8, i).unwrap())
        .collect();
    let spec = DvSpec {
        system: Some(DvSystem::Sys525),
        aspect: Aspect::Standard,
        ..DvSpec::default()
    };
    let (engine, played) = record(DvSystem::Sys525, &frames, &spec);
    assert_eq!(engine.output().frame_rate, Rational::NTSC_FRAME);
    assert_eq!(played.len(), 12);
}
