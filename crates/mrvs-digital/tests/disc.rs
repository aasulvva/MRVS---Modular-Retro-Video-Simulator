//! The DVD as a medium (#22): scratches crossing the spiral, the drive's error correction and its
//! cliff, disc rot towards the rim, the title's layout in sectors against FFmpeg's `dvd` muxer,
//! and the player's damage bounded by I-pictures, decoded through (skip) or held (freeze). The
//! CD of Video CD (#33): CIRC per sector, and what the same scratches cost it.

mod common;

use std::f64::consts::PI;
use std::ops::Range;

use common::{ZONE, frames, registry, scratch};
use mrvs_core::graph::{Graph, NodeId};
use mrvs_core::module::{ParamValue, Seeder};
use mrvs_core::signal::{Frame, RawPacket, Signal, SignalKind};
use mrvs_digital::dvd::disc::{self, CORRECTABLE_MM, ECC_SECTORS, SECTOR_MM};
use mrvs_digital::dvd::layout::Layout;
use mrvs_digital::dvd::{Condition, Damage, Direction, Scratch};
use mrvs_digital::modules::dvd::{DVD, mpeg_spec, settings};
use mrvs_digital::mpeg::es::{self, PictureType};
use mrvs_digital::mpeg::{Medium, MpegEngine, MpegSpec, OnError, Played};
use mrvs_io::{Container, Input, InputOverrides, VideoTrack, Writer};

const SEEDER: Seeder = Seeder::new(7, NodeId(1));

/// Lost sectors among data-zone sectors `range`.
fn lost(damage: &mut Damage, range: Range<u64>) -> Vec<u64> {
    range.filter(|&n| damage.lost(n)).collect()
}

/// Runs of consecutive sectors: (first, length).
fn runs(sectors: &[u64]) -> Vec<(u64, u64)> {
    let mut out: Vec<(u64, u64)> = Vec::new();
    for &s in sectors {
        match out.last_mut() {
            Some((first, len)) if *first + *len == s => *len += 1,
            _ => out.push((s, 1)),
        }
    }
    out
}

/// A disc with these scratches and nothing else.
fn scratched(scratches: Vec<Scratch>, ecc: bool) -> Damage {
    let condition = Condition {
        ecc,
        ..Condition::default()
    };
    Damage::with_scratches(condition, scratches, &SEEDER)
}

/// Data-zone sectors at about `r` mm, `turns` turns of them.
fn sectors_at(r: f64, turns: f64) -> Range<u64> {
    let first = (disc::track_to(r) / SECTOR_MM) as u64;
    let n = (turns * 2.0 * PI * r / SECTOR_MM) as u64;
    first..first + n
}

/// A scratch across the track loses a fraction of a millimetre at every turn: the error
/// correction fills it, and without it one sector (or two) goes at every turn, a turn's
/// sectors apart.
#[test]
fn a_radial_scratch_is_corrected() {
    let s = Scratch::at(40.0, 1.0, PI / 2.0, 10.0, 0.3);
    let range = sectors_at(40.0, 20.0);
    assert_eq!(
        lost(&mut scratched(vec![s], true), range.clone()),
        Vec::<u64>::new()
    );
    let without = lost(&mut scratched(vec![s], false), range);
    let runs = runs(&without);
    assert!((19..=21).contains(&runs.len()), "{runs:?}");
    assert!(runs.iter().all(|r| r.1 <= 2), "{runs:?}");
    let per_turn = 2.0 * PI * 40.0 / SECTOR_MM;
    for w in runs.windows(2) {
        let gap = (w[1].0 - w[0].0) as f64;
        assert!((gap - per_turn).abs() < 2.0, "{gap} vs {per_turn}");
    }
}

/// RS-PC's cliff: an erasure up to 6.35 mm of a block's track is corrected, a little more and
/// the whole block is gone. A scratch straight across the track erases its width plus half the
/// laser spot.
#[test]
fn error_correction_has_a_cliff() {
    let range = sectors_at(30.0, 10.0);
    let erase = |w: f64| w + mrvs_digital::dvd::damage::SPOT_MM / 2.0;
    let narrow = CORRECTABLE_MM - 0.2 - mrvs_digital::dvd::damage::SPOT_MM / 2.0;
    let wide = CORRECTABLE_MM + 0.2 - mrvs_digital::dvd::damage::SPOT_MM / 2.0;
    assert!(erase(narrow) < CORRECTABLE_MM && erase(wide) > CORRECTABLE_MM);
    let at = |w| Scratch::at(30.0, 2.0, PI / 2.0, 5.0, w);
    assert_eq!(
        lost(&mut scratched(vec![at(narrow)], true), range.clone()),
        Vec::<u64>::new()
    );
    let gone = lost(&mut scratched(vec![at(wide)], true), range);
    // Whole ECC blocks, one or two a turn (where the erasure straddles two blocks each is
    // corrected).
    let runs = runs(&gone);
    assert!(!runs.is_empty());
    assert!(
        runs.iter()
            .all(|&(first, len)| first % ECC_SECTORS == 0 && len % ECC_SECTORS == 0),
        "{runs:?}"
    );
    assert!(runs.len() <= 10, "{runs:?}");
}

/// A scratch along the track grazes the turns it is tangent to: each loses whole blocks, and
/// the losses come back a turn's sectors apart, for as many turns as the scratch spans.
#[test]
fn a_scratch_along_the_track_loses_a_block_every_turn() {
    let s = Scratch::at(35.0, 0.5, 0.0, 12.0, 0.3);
    let range = sectors_at(35.0 - 0.02, 60.0);
    let gone = lost(&mut scratched(vec![s], true), range);
    let runs = runs(&gone);
    assert!(runs.len() >= 20, "{runs:?}");
    assert!(
        runs.iter()
            .all(|&(first, len)| first % ECC_SECTORS == 0 && len % ECC_SECTORS == 0),
        "{runs:?}"
    );
    // A turn here is 42.6 sectors: losses recur with that period (to within a block).
    let per_turn = 2.0 * PI * 35.0 / SECTOR_MM;
    let turns: Vec<f64> = runs
        .windows(2)
        .map(|w| (w[1].0 - w[0].0) as f64 / per_turn)
        .collect();
    assert!(
        turns
            .iter()
            .all(|t| (t - t.round()).abs() < 0.5 && t.round() >= 1.0),
        "{turns:?}"
    );
    // The same scratch across the track is corrected.
    let across = Scratch::at(35.0, 0.5, PI / 2.0, 12.0, 0.3);
    assert_eq!(
        lost(&mut scratched(vec![across], true), sectors_at(35.0, 60.0)),
        Vec::<u64>::new()
    );
}

/// Disc rot is worse towards the rim, and its losses are whole ECC blocks.
#[test]
fn rot_is_worse_at_the_rim() {
    let condition = Condition {
        rot: 1.0,
        ..Condition::default()
    };
    let count = |r: f64| {
        let mut d = Damage::new(condition, &SEEDER);
        let gone = lost(&mut d, sectors_at(r, 400.0));
        assert!((gone.len() as u64).is_multiple_of(ECC_SECTORS));
        gone.len()
    };
    let (inner, outer) = (count(25.0), count(57.0));
    assert!(outer > 4 * inner.max(1), "inner {inner}, outer {outer}");
    let none = lost(
        &mut Damage::new(Condition::default(), &SEEDER),
        sectors_at(57.0, 400.0),
    );
    assert!(none.is_empty());
}

/// The scratches drawn for each direction run that way, and a played disc's few radial ones
/// lose nothing.
#[test]
fn scratches_run_their_way() {
    for (direction, steep) in [(Direction::Radial, true), (Direction::Circular, false)] {
        let condition = Condition {
            scratches: 50,
            direction,
            ..Condition::default()
        };
        let d = Damage::new(condition, &SEEDER);
        assert_eq!(d.scratches().len(), 50);
        for s in d.scratches() {
            // The angle to the track at the scratch's middle.
            let (x, y) = (
                s.start.0 + s.direction.0 * s.length / 2.0,
                s.start.1 + s.direction.1 * s.length / 2.0,
            );
            let r = x.hypot(y);
            assert!((23.0..59.0).contains(&r), "{r}");
            let sin = ((s.direction.0 * x + s.direction.1 * y) / r).abs();
            assert_eq!(sin > 0.5, steep, "{direction:?}: {sin}");
        }
    }
    let played = Condition {
        scratches: 3,
        ..Condition::default()
    };
    let mut d = Damage::new(played, &SEEDER);
    let start = disc::CAPACITY_SECTORS / 3;
    assert_eq!(lost(&mut d, start..start + 200_000), Vec::<u64>::new());
}

/// The title's sectors are FFmpeg's `dvd` muxer's: a recording's video laid out without audio
/// takes the sectors the muxed `.vob` does, to within a few.
#[test]
fn the_layout_matches_the_muxer() {
    let source = frames("576i", &ZONE, 50);
    let s = settings(&registry().params_for(DVD, Some("pristine"), &[]).unwrap());
    let spec = mpeg_spec(&s, source[0].format()).unwrap();
    let (engine, played) = record(&spec, &source, None);
    // Each coded picture lasts a frame, so the layout can time the audio's packs (#33).
    assert!(played.packets.iter().all(|p| p.duration == 1));
    let mut layout = Layout::with_audio(engine.stream().time_base, 0.0);
    for p in &played.packets {
        layout.place(p);
    }
    let path = scratch("dvd-layout").join("title.vob");
    let mut w = Writer::create(
        &path,
        Container::Vob,
        VideoTrack::Raw(engine.stream().clone()),
        None,
    )
    .unwrap();
    for p in &played.packets {
        w.write_packet(p).unwrap();
    }
    w.finish().unwrap();
    let muxed = std::fs::metadata(&path).unwrap().len() / 2048;
    let ours = layout.sectors();
    println!("layout {ours} sectors, muxer {muxed}");
    assert!(
        ours.abs_diff(muxed) * 50 <= muxed,
        "layout {ours} sectors, muxer {muxed}"
    );
}

/// Records `frames` through an engine, draining a second pass.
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

/// A disc that can't read the second sector of one picture.
struct BadSector {
    layout: Layout,
    picture: u64,
}

impl Medium for BadSector {
    fn read(&mut self, index: u64, packet: &RawPacket) -> Vec<Range<usize>> {
        let placed = self.layout.place(packet);
        if index != self.picture {
            return vec![];
        }
        let second = placed[0].1 + 1;
        placed
            .into_iter()
            .filter(|(_, s)| *s == second)
            .map(|(r, _)| r)
            .collect()
    }
}

fn same(a: &Frame, b: &Frame) -> bool {
    (0..3).all(|p| a.plane(p).data() == b.plane(p).data())
}

/// Acceptance: damage is bounded by I-pictures. A bad sector in a GOP's first P-picture spoils
/// the GOP from there on (everything is predicted from it), and only that: every picture of the other GOPs is exactly the clean
/// decode (closed GOPs). Skipping decodes through it (pictures differ); freezing holds the last
/// good picture, so every picture is the clean one or the one before it.
#[test]
fn damage_stops_at_the_next_i_picture() {
    let source = frames("576i", &ZONE, 48);
    let s = settings(
        &registry()
            .params_for(DVD, Some("sp_recorder"), &[])
            .unwrap(),
    );
    let spec = mpeg_spec(&s, source[0].format()).unwrap();
    assert_eq!(spec.gop.length, 12);
    let (engine, clean) = record(&spec, &source, None);
    // The display indices of each GOP, from the coded stream.
    let mut gop_of = vec![0usize; clean.frames.len()];
    let mut gop = 0;
    let mut hit = None;
    for (i, p) in clean.packets.iter().enumerate() {
        if p.keyframe && i > 0 {
            gop += 1;
        }
        gop_of[p.pts.unwrap() as usize] = gop;
        // The second GOP's first P-picture: the reference of what follows in the GOP.
        let kind = es::pictures(&p.data)[0].header.coding_type;
        if gop == 1 && hit.is_none() && kind == PictureType::P {
            hit = Some(i as u64);
        }
    }
    let hit = hit.unwrap();
    let hit_gop = gop_of[clean.packets[hit as usize].pts.unwrap() as usize];
    assert_eq!(hit_gop, 1);
    let time_base = engine.stream().time_base;
    let medium = || {
        Box::new(BadSector {
            layout: Layout::new(time_base),
            picture: hit,
        })
    };
    assert!(
        clean.packets[hit as usize].data.len() > 3 * 2048,
        "the picture spans a few sectors"
    );

    for on_error in [OnError::Skip, OnError::Freeze] {
        let spec = MpegSpec {
            on_error,
            ..spec.clone()
        };
        let (_, damaged) = record(&spec, &source, Some(medium()));
        assert_eq!(damaged.frames.len(), clean.frames.len());
        let mut spoilt = 0;
        for (k, (d, c)) in damaged.frames.iter().zip(&clean.frames).enumerate() {
            if gop_of[k] != hit_gop {
                assert!(same(d, c), "{on_error:?}: picture {k} outside the GOP");
            } else if !same(d, c) {
                spoilt += 1;
                if on_error == OnError::Freeze {
                    assert!(
                        same(d, &damaged.frames[k - 1]),
                        "{on_error:?}: picture {k} holds the one before"
                    );
                }
            }
        }
        // The P-picture, the B-pictures before it and everything after it in the GOP.
        assert!(spoilt >= 10, "{on_error:?}: {spoilt}");
        println!("{on_error:?}: {spoilt} pictures spoilt");
        if on_error == OnError::Skip {
            // The damaged stream, written as a .vob, still demuxes and decodes.
            let path = scratch("dvd-damaged").join("bad-sector.vob");
            let mut w = Writer::create(
                &path,
                Container::Vob,
                VideoTrack::Raw(engine.stream().clone()),
                None,
            )
            .unwrap();
            for p in &damaged.packets {
                w.write_packet(p).unwrap();
            }
            w.finish().unwrap();
            let mut input = Input::open(&path, &InputOverrides::default()).unwrap();
            let mut n = 0;
            while input.next_frame().unwrap().is_some() {
                n += 1;
            }
            assert_eq!(n, damaged.packets.len());
        }
    }
}

/// `format.dvd` with damage: a heavily scratched disc loses sectors from the `vob` output and the
/// player still gives a picture for every frame. Every damage preset runs.
#[test]
fn a_scratched_disc_through_the_module() {
    let r = registry();
    let e = |s: &str| ParamValue::Enum(s.into());
    let run = |preset: &str, overrides: &[(&str, ParamValue)], port: usize| {
        let mut g = Graph::new();
        let pattern = g.add_node(
            "input.test_pattern",
            "Pattern",
            r.params_for(
                "input.test_pattern",
                None,
                &[
                    ("raster", e("480i")),
                    ("pattern", e("zone_plate")),
                    ("duration_s", ParamValue::Float(1.0)),
                ],
            )
            .unwrap(),
        );
        let dvd = g.add_node(
            DVD,
            "DVD",
            r.params_for(DVD, Some(preset), overrides).unwrap(),
        );
        g.connect(pattern, 0, dvd, 0).unwrap();
        let kind = if port == 0 {
            SignalKind::DigitalVideo
        } else {
            SignalKind::RawVideo
        };
        mrvs_measure::capture_port(&r, g, dvd, port, kind, None).units
    };
    let bytes = |units: &[std::sync::Arc<Signal>]| -> usize {
        units
            .iter()
            .map(|u| match &**u {
                Signal::RawVideo(p) => p.data.len(),
                _ => panic!("a coded picture"),
            })
            .sum()
    };
    let heavy = [
        ("scratches", ParamValue::Int(200)),
        ("direction", e("random")),
    ];
    let clean = bytes(&run("pristine", &[], 1));
    let damaged_units = run("pristine", &heavy, 1);
    let damaged = bytes(&damaged_units);
    assert!(damaged < clean, "{damaged} of {clean} bytes");
    println!("200 scratches: {damaged} of {clean} bytes read");
    for on_error in ["skip", "freeze"] {
        let pictures = run(
            "pristine",
            &[
                heavy[0].clone(),
                heavy[1].clone(),
                ("on_error", e(on_error)),
            ],
            0,
        );
        assert_eq!(pictures.len(), 30, "{on_error}");
    }

    for preset in ["pristine", "played", "rental", "scratched", "rotting"] {
        assert_eq!(run(preset, &[], 0).len(), 30, "{preset}");
    }
}

/// The damage is locked: a change to the draws or the geometry changes this (update it, with
/// the new value printed, when that is intended).
#[test]
fn the_damage_is_locked() {
    let condition = Condition {
        scratches: 60,
        direction: Direction::Random,
        width_mm: 0.3,
        rot: 0.5,
        ecc: true,
    };
    let mut d = Damage::new(condition, &SEEDER);
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut count = 0;
    for n in 0..disc::CAPACITY_SECTORS {
        if d.lost(n) {
            count += 1;
            hash = (hash ^ n).wrapping_mul(0x100_0000_01b3);
        }
    }
    println!("lost {count} sectors, hash {hash:#018x}");
    assert_eq!((count, hash), (564_176, 0x2e92_aa90_df33_db35));
}

/// A CD with these scratches and nothing else.
fn scratched_cd(scratches: Vec<Scratch>, ecc: bool) -> Damage {
    let condition = Condition {
        ecc,
        ..Condition::default()
    };
    Damage::with_scratches_on(&disc::CD, condition, scratches, &SEEDER)
}

/// CD sectors at about `r` mm, `turns` turns of them.
fn cd_sectors_at(r: f64, turns: f64) -> Range<u64> {
    let first = (disc::CD.track_to(r) / disc::CD.sector_mm) as u64;
    let n = (turns * 2.0 * PI * r / disc::CD.sector_mm) as u64;
    first..first + n
}

/// #33: CIRC corrects each burst up to 2.4 mm of track; a longer one loses its sector and,
/// de-interleaved, the next one or two. A Mode 2 Form 2 sector has nothing else to fall back
/// on, so a scratch across the track that a DVD's RS-PC fills (it takes 6.35 mm a block)
/// loses a sector or two at every turn of a CD.
#[test]
fn circ_corrects_short_bursts_and_loses_long_ones() {
    let spot = disc::CD.spot_mm / 2.0;
    let range = cd_sectors_at(40.0, 12.0);
    let at = |w| Scratch::at(40.0, 2.0, PI / 2.0, 6.0, w);
    // 2.2 mm erased: corrected.
    assert_eq!(
        lost(&mut scratched_cd(vec![at(2.2 - spot)], true), range.clone()),
        Vec::<u64>::new()
    );
    // 2.6 mm: every turn loses the sector under it and the interleave's next.
    let gone = lost(&mut scratched_cd(vec![at(2.6 - spot)], true), range.clone());
    let turns = runs(&gone);
    assert!((11..=13).contains(&turns.len()), "{turns:?}");
    assert!(turns.iter().all(|r| (2..=3).contains(&r.1)), "{turns:?}");
    let per_turn = 2.0 * PI * 40.0 / disc::CD.sector_mm;
    for w in turns.windows(2) {
        let gap = (w[1].0 - w[0].0) as f64;
        assert!((gap - per_turn).abs() < 2.0, "{gap} vs {per_turn}");
    }
    // A DVD corrects the same scratch.
    let dvd_range = sectors_at(40.0, 12.0);
    assert_eq!(
        lost(&mut scratched(vec![at(2.6 - spot)], true), dvd_range),
        Vec::<u64>::new()
    );
    // Without correction, even a hairline loses its sectors.
    let hair = lost(&mut scratched_cd(vec![at(0.1)], false), range);
    let hair_runs = runs(&hair).len();
    assert!((11..=13).contains(&hair_runs), "{hair:?}");
}

/// The same light scratching costs a CD far more of its track than a DVD: CIRC fills 2.4 mm of
/// erasure in its 17.6 mm interleave span where a DVD's ECC block fills 6.35 mm in 82.5, and
/// the CD's wider spot widens every scratch. (Badly scratched, both are mostly gone: a DVD's
/// erasures add up over its long blocks.)
#[test]
fn scratches_cost_a_cd_more_than_a_dvd() {
    // The same band of the disc, 30 to 45 mm.
    let band = |disc: &disc::Disc| {
        let a = (disc.track_to(30.0) / disc.sector_mm) as u64;
        let b = (disc.track_to(45.0) / disc.sector_mm) as u64;
        a..b
    };
    for direction in [Direction::Radial, Direction::Random, Direction::Circular] {
        let condition = Condition {
            scratches: 20,
            direction,
            width_mm: 0.4,
            ..Condition::default()
        };
        let share = |disc: &'static disc::Disc| {
            let mut d = Damage::on(disc, condition, &SEEDER);
            let sectors = band(disc);
            let n = sectors.end - sectors.start;
            lost(&mut d, sectors).len() as f64 / n as f64
        };
        let (cd, dvd) = (share(&disc::CD), share(&disc::DVD));
        println!("{direction:?}: lost CD {cd:.4}, DVD {dvd:.4}");
        assert!(cd > dvd && cd > 0.01, "{direction:?}: CD {cd}, DVD {dvd}");
    }
}
