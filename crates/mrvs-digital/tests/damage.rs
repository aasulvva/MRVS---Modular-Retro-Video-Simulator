//! DV tape damage and the deck's concealment (#21): concealed macroblocks are exactly the
//! previous frame's, scattered by the shuffle; C2 correction's cliff; head clogs and total loss;
//! errors passed on (grey or as they are); the damaged stream stays a valid DIF stream; and a
//! checksum of the damage. DVCPRO50's two-channel and DVCPRO HD's four-channel frames (#31)
//! take the same damage over all their tracks.

mod common;

use common::{ZONE, registry, source};
use mrvs_core::graph::NodeId;
use mrvs_core::module::Seeder;
use mrvs_core::signal::{Frame, RawPacket};
use mrvs_digital::dv::conceal::{
    Concealer, Concealment, DeckSpec, STA_ERROR, STA_OK, STA_PREVIOUS, TotalLoss,
};
use mrvs_digital::dv::dif::{self, BLOCK_BYTES, SEGMENT_MBS, SEGMENTS, VIDEO_BLOCKS};
use mrvs_digital::dv::shuffle::{MbRect, macroblock};
use mrvs_digital::dv::tape::{Clog, Damage, FIRST_VIDEO, SECTOR_BLOCKS, Tape, TapeSpec};
use mrvs_digital::dv::{DvEngine, DvSpec, Played, screens};
use mrvs_digital::formats::dv25::{DvKind, DvProfile, DvSystem, HdRaster};
use mrvs_digital::modules::dv25::{DIGITAL8, DVCAM, DVCPRO, DVCPRO_HD, DVCPRO50, MINIDV, dv_spec};
use mrvs_io::{RawDecodeOptions, RawDecoder};

const SYSTEMS: [DvSystem; 2] = [DvSystem::Sys525, DvSystem::Sys625];

fn seeder() -> Seeder {
    Seeder::new(42, NodeId(3))
}

fn record(frames: &[Frame], spec: &DvSpec) -> (DvEngine, Vec<Played>) {
    let mut engine = DvEngine::new(*frames[0].format(), spec).unwrap();
    let mut out = Vec::new();
    for f in frames {
        out.extend(engine.push(f.clone(), &seeder()).unwrap());
    }
    out.extend(engine.finish(&seeder()).unwrap());
    (engine, out)
}

fn decode(engine: &DvEngine, data: &[u8], like: &RawPacket) -> Frame {
    let mut dec = RawDecoder::new(engine.stream(), &RawDecodeOptions::default()).unwrap();
    let packet = RawPacket {
        data: data.to_vec(),
        ..like.clone()
    };
    let mut out = dec.decode(&packet).unwrap();
    out.extend(dec.flush().unwrap());
    out.pop().unwrap()
}

/// The picture rectangles of every bad segment.
fn condemned(system: DvSystem, damage: &Damage) -> Vec<MbRect> {
    let mut rects = Vec::new();
    for q in 0..system.sequences() {
        for s in 0..SEGMENTS {
            if damage.segment_bad(q, s) {
                rects.extend((0..SEGMENT_MBS).map(|k| macroblock(system, q, s, k)));
            }
        }
    }
    rects
}

/// Luma position of plane `p`'s sample (x, y).
fn luma_pos(frame: &Frame, p: usize, x: u32, y: u32) -> (u32, u32) {
    if p == 0 {
        return (x, y);
    }
    let (h, v) = frame.format().subsampling.factors();
    if v == 1 {
        (x * h, y)
    } else {
        (x * h, 4 * (y / 2) + y % 2)
    }
}

/// Checks `got` equals `inside` within `rects` and `outside` elsewhere, sample for sample.
fn assert_patched(got: &Frame, inside: &Frame, outside: &Frame, rects: &[MbRect], what: &str) {
    for p in 0..3 {
        for y in 0..got.plane(p).height() {
            let (g, i, o) = (
                got.plane(p).row(y as usize),
                inside.plane(p).row(y as usize),
                outside.plane(p).row(y as usize),
            );
            for x in 0..got.plane(p).width() {
                let (lx, ly) = luma_pos(got, p, x, y);
                let want = if rects.iter().any(|r| r.contains(lx, ly)) {
                    i
                } else {
                    o
                };
                assert_eq!(
                    g[x as usize], want[x as usize],
                    "{what}: plane {p} ({x}, {y})"
                );
            }
        }
    }
}

#[test]
fn concealed_macroblocks_are_the_previous_frames() {
    for system in SYSTEMS {
        let (engine, clean) = record(&source(system, &ZONE, 3), &DvSpec::default());
        let mut concealer = Concealer::new(
            system,
            DeckSpec::default(),
            screens(&engine.output()).unwrap(),
        );
        let first = concealer.apply(
            clean[0].packet.data.clone(),
            &Damage::none(system),
            0,
            &seeder(),
        );
        assert_eq!(first.stream, clean[0].packet.data);
        // One bad block in one segment, and a whole segment elsewhere.
        let mut damage = Damage::none(system);
        damage.mark(2, 37);
        for b in 0..5 {
            damage.mark(5, 60 + b);
        }
        let out = concealer.apply(clean[1].packet.data.clone(), &damage, 1, &seeder());
        assert!(out.picture.is_none());
        for q in 0..system.sequences() {
            for s in 0..SEGMENTS {
                let want = if damage.segment_bad(q, s) {
                    STA_PREVIOUS
                } else {
                    STA_OK
                };
                for block in out.stream[dif::segment_bytes(q, s)]
                    .as_chunks::<BLOCK_BYTES>()
                    .0
                {
                    assert_eq!(dif::sta(block), want, "{system:?} seq {q} seg {s}");
                }
            }
        }
        assert_eq!(dif::check_frame(system, &out.stream), Ok(()));
        let rects = condemned(system, &damage);
        assert_eq!(rects.len(), 10);
        let picture = decode(&engine, &out.stream, &clean[1].packet);
        assert_patched(
            &picture,
            &clean[0].frame,
            &clean[1].frame,
            &rects,
            &format!("{system:?}"),
        );
    }
}

#[test]
fn a_worn_tape_plays_scattered_previous_frame_blocks() {
    // Acceptance: on a worn tape, every frame is its clean decode except for whole macroblocks,
    // which are exactly the previous frame's output; not garbage.
    let worn = DvSpec {
        tape: TapeSpec {
            errors_per_s: 40.0,
            burst_blocks: 20.0,
            ..TapeSpec::default()
        },
        ..DvSpec::default()
    };
    for system in SYSTEMS {
        let frames = source(system, &ZONE, 24);
        let (_, clean) = record(&frames, &DvSpec::default());
        let (_, played) = record(&frames, &worn);
        assert_eq!(played.len(), clean.len());
        let damaged = played.iter().filter(|p| !p.damage.is_clean()).count();
        assert!(damaged >= 8, "{system:?}: {damaged} damaged frames");
        for i in 1..played.len() {
            let rects = condemned(system, &played[i].damage);
            assert_patched(
                &played[i].frame,
                &played[i - 1].frame,
                &clean[i].frame,
                &rects,
                &format!("{system:?} frame {i}"),
            );
            assert_eq!(dif::check_frame(system, &played[i].packet.data), Ok(()));
        }
    }
}

#[test]
fn a_burst_along_a_track_lands_as_scattered_blocks() {
    // 40 video blocks in a row on one track: eight segments, 40 macroblocks spread over five
    // superblock rows and all five columns.
    for system in SYSTEMS {
        let mut damage = Damage::none(system);
        for b in 50..90 {
            damage.mark(3, b);
        }
        let rects = condemned(system, &damage);
        assert_eq!(rects.len(), 40);
        let sb_height = system.height() / system.sequences() as u32;
        let rows: std::collections::BTreeSet<u32> = rects.iter().map(|r| r.y / sb_height).collect();
        let cols: std::collections::BTreeSet<u32> = rects.iter().map(|r| r.x * 5 / 720).collect();
        assert_eq!(rows.len(), 5, "{system:?}: rows {rows:?}");
        assert_eq!(cols.len(), 5, "{system:?}: columns {cols:?}");
        // Not a band: no row of the picture is hit in more than one superblock column.
        for y in (0..system.height()).step_by(8) {
            let hit: std::collections::BTreeSet<u32> = rects
                .iter()
                .filter(|r| r.contains(r.x, y))
                .map(|r| r.x * 5 / 720)
                .collect();
            assert!(hit.len() <= 1, "{system:?} row {y}: {hit:?}");
        }
    }
}

#[test]
fn error_correction_fills_eleven_sync_blocks_a_track() {
    for system in SYSTEMS {
        let tape = Tape::new(system, TapeSpec::default());
        let burst = |n: usize| {
            let mut erased = vec![[false; SECTOR_BLOCKS]; system.sequences()];
            erased[4][FIRST_VIDEO + 30..FIRST_VIDEO + 30 + n].fill(true);
            erased
        };
        assert!(tape.read(&burst(11), Clog::None).is_clean());
        let lost = tape.read(&burst(12), Clog::None);
        assert!((30..42).all(|b| lost.is_bad(4, b)));
        assert_eq!(lost.bits().iter().filter(|&&b| b).count(), 12);
        // Two short bursts on one track add up.
        let mut two = burst(6);
        two[4][100..106].fill(true);
        assert!(!tape.read(&two, Clog::None).is_clean());
        // Without C2 every erased video block is lost; parity and VAUX blocks lose nothing.
        let raw = Tape::new(
            system,
            TapeSpec {
                ecc: false,
                ..TapeSpec::default()
            },
        );
        assert_eq!(raw.read(&burst(1), Clog::None).bad_segments(), 1);
        let mut parity = vec![[false; SECTOR_BLOCKS]; system.sequences()];
        parity[0][SECTOR_BLOCKS - 5..].fill(true);
        assert!(raw.read(&parity, Clog::None).is_clean());
    }
}

#[test]
fn a_clogged_head_loses_every_other_track() {
    for system in SYSTEMS {
        let mut tape = Tape::new(
            system,
            TapeSpec {
                clog: 0.95,
                clog_both: 0.0,
                ..TapeSpec::default()
            },
        );
        let mut seen = 0;
        for f in 0..50 {
            let d = tape.damage(f, &seeder());
            if let Clog::Head(h) = d.clog {
                seen += 1;
                assert_eq!(d.bad_segments(), system.sequences() / 2 * SEGMENTS);
                for q in 0..system.sequences() {
                    assert_eq!(d.segment_bad(q, 0), q % 2 == usize::from(h));
                }
            }
        }
        assert!(seen > 30, "{system:?}: {seen}");
    }
}

#[test]
fn a_lost_frame_freezes_or_shows_the_decks_screen() {
    let system = DvSystem::Sys625;
    let (engine, clean) = record(&source(system, &ZONE, 2), &DvSpec::default());
    let mut lost = Damage::none(system);
    for q in 0..system.sequences() {
        for b in 0..VIDEO_BLOCKS {
            lost.mark(q, b);
        }
    }
    assert!(lost.is_total());
    for (total_loss, y, cb) in [
        (TotalLoss::Freeze, None, None),
        (TotalLoss::Blue, Some(0.0855), Some(0.375)),
        (TotalLoss::Black, Some(0.0), Some(0.0)),
    ] {
        let spec = DeckSpec {
            total_loss,
            ..DeckSpec::default()
        };
        let mut c = Concealer::new(system, spec, screens(&engine.output()).unwrap());
        c.apply(
            clean[0].packet.data.clone(),
            &Damage::none(system),
            0,
            &seeder(),
        );
        let out = c.apply(clean[1].packet.data.clone(), &lost, 1, &seeder());
        let picture = decode(&engine, &out.stream, &clean[1].packet);
        match (y, cb) {
            (Some(y), Some(cb)) => {
                let mean = |p: usize| {
                    let d = picture.plane(p).data();
                    d.iter().map(|&v| f64::from(v)).sum::<f64>() / d.len() as f64
                };
                assert!((mean(0) - y).abs() < 0.01, "{total_loss:?}: Y {}", mean(0));
                assert!(
                    (mean(1) - cb).abs() < 0.01,
                    "{total_loss:?}: Cb {}",
                    mean(1)
                );
            }
            _ => assert_patched(&picture, &clean[0].frame, &clean[0].frame, &[], "freeze"),
        }
    }
}

#[test]
fn errors_passed_on_are_flagged_and_shown_grey_or_as_they_are() {
    let system = DvSystem::Sys525;
    let (engine, clean) = record(&source(system, &ZONE, 1), &DvSpec::default());
    let mut damage = Damage::none(system);
    damage.mark(7, 12);
    let rects = condemned(system, &damage);
    for concealment in [Concealment::Grey, Concealment::None] {
        let spec = DeckSpec {
            concealment,
            ..DeckSpec::default()
        };
        let mut c = Concealer::new(system, spec, screens(&engine.output()).unwrap());
        let out = c.apply(clean[0].packet.data.clone(), &damage, 0, &seeder());
        for (k, block) in out.stream[dif::segment_bytes(7, 2)]
            .as_chunks::<BLOCK_BYTES>()
            .0
            .iter()
            .enumerate()
        {
            assert_eq!(dif::sta(block), STA_ERROR);
            let original = &clean[0].packet.data[dif::segment_bytes(7, 2)];
            let garbled = block[4..] != original[k * BLOCK_BYTES + 4..(k + 1) * BLOCK_BYTES];
            assert_eq!(garbled, k == 2, "{concealment:?} block {k}");
        }
        assert_eq!(dif::check_frame(system, &out.stream), Ok(()));
        let shown = out.picture.as_deref().unwrap_or(&out.stream);
        assert_eq!(out.picture.is_some(), concealment == Concealment::Grey);
        let picture = decode(&engine, shown, &clean[0].packet);
        // Outside the segment: untouched.
        let mut grey = clean[0].frame.clone();
        for p in 0..3 {
            grey.plane_mut(p)
                .data_mut()
                .fill(if p == 0 { 0.5 } else { 0.0 });
        }
        match concealment {
            Concealment::Grey => {
                // Grey to within DV's quantisation of a flat field.
                for r in &rects {
                    let v = picture.plane(0).row((r.y + 1) as usize)[(r.x + 1) as usize];
                    assert!((v - 0.5).abs() < 0.01, "{v}");
                }
                assert_patched(&picture, &picture, &clean[0].frame, &rects, "grey");
            }
            _ => assert_patched(&picture, &picture, &clean[0].frame, &rects, "none"),
        }
    }
}

#[test]
fn the_damage_is_locked() {
    // The damage a used tape with clogs gives, frame by frame: a function of the seed and the
    // frame index only. Re-lock with the printed value if the model changes on purpose.
    const CHECKSUM: u64 = 0xa1e4_facc_84ad_de86;
    let spec = TapeSpec {
        errors_per_s: 30.0,
        burst_blocks: 12.0,
        clog: 0.1,
        clog_both: 0.3,
        ecc: true,
    };
    let run = || {
        let mut tape = Tape::new(DvSystem::Sys625, spec);
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for f in 0..500 {
            let d = tape.damage(f, &seeder());
            let clog = match d.clog {
                Clog::None => 0u8,
                Clog::Head(x) => 1 + x,
                Clog::Both => 3,
            };
            for b in d.bits().iter().map(|&b| u8::from(b)).chain([clog]) {
                h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
            }
        }
        h
    };
    let (a, b) = (run(), run());
    println!("checksum {a:#018x}");
    assert_eq!(a, b);
    assert_eq!(a, CHECKSUM);
}

#[test]
fn every_preset_records() {
    let r = registry();
    let frames = source(DvSystem::Sys525, &ZONE, 2);
    for (id, kind) in [
        (MINIDV, DvKind::Dv25),
        (DIGITAL8, DvKind::Dv25),
        (DVCAM, DvKind::Dv25),
        (DVCPRO, DvKind::Dvcpro25),
        (DVCPRO50, DvKind::Dvcpro50),
        (DVCPRO_HD, DvKind::DvcproHd(HdRaster::I1080)),
    ] {
        let d = r.get(id).unwrap();
        assert!(d.presets.len() >= 5);
        for preset in &d.presets {
            let p = r.params_for(id, Some(preset.id), &[]).unwrap();
            let (_, played) = record(&frames, &dv_spec(kind, &p));
            assert_eq!(played.len(), 2, "{id} {}", preset.id);
        }
    }
}

#[test]
fn damage_covers_every_channel() {
    // A DVCPRO50 frame is two channels of 10 or 12 tracks, a DVCPRO HD 1080i frame four. Their
    // four heads each record every fourth track, over all channels; C2 corrects each track on
    // its own; a lost frame is lost in every channel; and the damaged stream is still a valid
    // DIF stream.
    let kinds = [
        (DvKind::Dvcpro50, 2),
        (DvKind::DvcproHd(HdRaster::I1080), 4),
        (DvKind::DvcproHd(HdRaster::P720), 2),
    ];
    for (kind, system, channels) in kinds
        .into_iter()
        .flat_map(|(k, c)| SYSTEMS.map(|s| (k, s, c)))
    {
        let profile = DvProfile::new(kind, system);
        let tracks = profile.tracks();
        assert_eq!(tracks, channels * system.sequences());

        let mut tape = Tape::new(
            profile,
            TapeSpec {
                clog: 0.95,
                clog_both: 0.0,
                ..TapeSpec::default()
            },
        );
        // Clogs last about half a second: enough frames for a few dozen of them.
        let mut heads = [0; 4];
        for f in 0..1000 {
            let d = tape.damage(f, &seeder());
            if let Clog::Head(h) = d.clog {
                heads[usize::from(h)] += 1;
                assert_eq!(d.bad_segments(), tracks / 4 * SEGMENTS);
                for q in 0..tracks {
                    assert_eq!(d.segment_bad(q, 0), q % 4 == usize::from(h), "track {q}");
                }
            }
        }
        assert!(heads.iter().all(|&n| n > 0), "{profile:?}: {heads:?}");

        // C2 on a track of the last channel.
        let tape = Tape::new(profile, TapeSpec::default());
        let burst = |n: usize| {
            let mut erased = vec![[false; SECTOR_BLOCKS]; tracks];
            erased[tracks - 2][FIRST_VIDEO + 30..FIRST_VIDEO + 30 + n].fill(true);
            erased
        };
        assert!(tape.read(&burst(11), Clog::None).is_clean());
        let lost = tape.read(&burst(12), Clog::None);
        assert!((30..42).all(|b| lost.is_bad(tracks - 2, b)));
        assert_eq!(lost.bits().iter().filter(|&&b| b).count(), 12);

        // A lost frame shows the deck's blue screen all over.
        let spec = DvSpec {
            kind,
            ..DvSpec::default()
        };
        let (engine, clean) = record(&source(system, &ZONE, 2), &spec);
        let mut total = Damage::none(profile);
        for q in 0..tracks {
            for b in 0..VIDEO_BLOCKS {
                total.mark(q, b);
            }
        }
        assert!(total.is_total());
        let deck = DeckSpec {
            total_loss: TotalLoss::Blue,
            ..DeckSpec::default()
        };
        let mut c = Concealer::new(profile, deck, screens(&engine.output()).unwrap());
        c.apply(
            clean[0].packet.data.clone(),
            &Damage::none(profile),
            0,
            &seeder(),
        );
        let out = c.apply(clean[1].packet.data.clone(), &total, 1, &seeder());
        assert_eq!(dif::check_frame(profile, &out.stream), Ok(()));
        let picture = decode(&engine, &out.stream, &clean[1].packet);
        let rows = picture.plane(0).height() as usize;
        for half in [
            0..rows / 4,
            rows / 4..rows / 2,
            rows / 2..rows * 3 / 4,
            rows * 3 / 4..rows,
        ] {
            let (mut sum, mut n) = (0.0, 0);
            for y in half.clone() {
                let row = picture.plane(0).row(y);
                sum += row.iter().map(|&v| f64::from(v)).sum::<f64>();
                n += row.len();
            }
            let y = sum / n as f64;
            assert!(
                (y - 0.0855).abs() < 0.01,
                "{profile:?} rows {half:?}: Y {y}"
            );
        }

        // A dying tape: every frame still a valid DIF stream that decodes.
        let spec = DvSpec {
            kind,
            tape: TapeSpec {
                errors_per_s: 200.0,
                burst_blocks: 20.0,
                clog: 0.3,
                clog_both: 0.3,
                ecc: true,
            },
            deck: DeckSpec {
                concealment: Concealment::Grey,
                total_loss: TotalLoss::Blue,
            },
            ..DvSpec::default()
        };
        let (_, played) = record(&source(system, &ZONE, 12), &spec);
        // 720p's frames come twice as fast as the interlaced source's.
        let frames = if kind == DvKind::DvcproHd(HdRaster::P720) {
            24
        } else {
            12
        };
        assert_eq!(played.len(), frames, "{profile:?}");
        assert!(played.iter().any(|p| !p.damage.is_clean()));
        for p in &played {
            assert_eq!(dif::check_frame(profile, &p.packet.data), Ok(()));
        }
    }
}
