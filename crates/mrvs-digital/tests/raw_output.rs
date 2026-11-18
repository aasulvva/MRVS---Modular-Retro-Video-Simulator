//! `output.raw_digital` (#128) on the real formats: miniDV's `.dv` and DVD's `.vob` / `.m2v`
//! written by a pipeline open in FFmpeg with the right raster, field order, aspect and every
//! frame; damage is written as it is; and Matroska repackaging decodes to the same pictures.
//! (The audio side is tested in `mrvs-io`.)

mod common;

use std::path::{Path, PathBuf};

use common::scratch;
use mrvs_core::graph::{Graph, NodeId, RunOptions};
use mrvs_core::module::{ParamValue, Registry};
use mrvs_core::signal::{FieldOrder, Frame, RawPacket, Scan, Signal, SignalKind, Subsampling};
use mrvs_digital::modules::dvd::DVD;
use mrvs_digital::mpeg::es;
use mrvs_io::modules::raw_output::TYPE_ID as RAW_OUT;
use mrvs_io::{Input, InputOverrides};

fn registry() -> Registry {
    let mut r = common::registry();
    mrvs_io::modules::register(&mut r).unwrap();
    r
}

fn e(s: &str) -> ParamValue {
    ParamValue::Enum(s.into())
}

/// Test pattern → `module` (with `preset` and `params`); returns the graph and the format node.
fn recording(
    r: &Registry,
    raster: &str,
    seconds: f64,
    module: &str,
    preset: Option<&str>,
    params: &[(&str, ParamValue)],
) -> (Graph, NodeId) {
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
                ("duration_s", ParamValue::Float(seconds)),
            ],
        )
        .unwrap(),
    );
    let node = g.add_node(
        module,
        "Format",
        r.params_for(module, preset, params).unwrap(),
    );
    g.connect(pattern, 0, node, 0).unwrap();
    (g, node)
}

/// Adds a Raw Digital Output on the format's raw port (1) for each file, and renders.
fn write(r: &Registry, (mut g, node): (Graph, NodeId), files: &[&Path]) {
    for (i, path) in files.iter().enumerate() {
        let params = r
            .params_for(
                RAW_OUT,
                None,
                &[("path", ParamValue::Path(path.to_str().unwrap().into()))],
            )
            .unwrap();
        let out = g.add_node(RAW_OUT, &format!("Raw {i}"), params);
        g.connect(node, 1, out, 0).unwrap();
    }
    g.build(r).unwrap().run(&RunOptions::default()).unwrap();
}

/// The format's raw packets, captured from the same recording.
fn packets(r: &Registry, (g, node): (Graph, NodeId)) -> Vec<RawPacket> {
    mrvs_measure::capture_port(r, g, node, 1, SignalKind::RawDigital, None)
        .units
        .iter()
        .map(|u| match &**u {
            Signal::RawDigital(p) => p.clone(),
            _ => panic!("a packet"),
        })
        .collect()
}

fn concat(packets: &[RawPacket]) -> Vec<u8> {
    packets
        .iter()
        .flat_map(|p| p.data.iter().copied())
        .collect()
}

/// Checks that a `.dv` file holds `expected`'s DIF frames, except the subcode and VAUX blocks
/// (1–5 of each 150-block DIF sequence), which FFmpeg's `dv` muxer writes itself (timecode,
/// recording date, aspect); the header, audio and video blocks are as recorded.
fn assert_dif_is(path: &Path, expected: &[u8]) {
    let got = std::fs::read(path).unwrap();
    assert_eq!(got.len(), expected.len(), "{}", path.display());
    let blocks = |d: &[u8]| -> Vec<(usize, Vec<u8>)> {
        d.chunks(80)
            .enumerate()
            .filter(|(i, _)| !(1..=5).contains(&(i % 150)))
            .map(|(i, b)| (i, b.to_vec()))
            .collect()
    };
    let (a, b) = (blocks(&got), blocks(expected));
    let differ: Vec<usize> = a
        .iter()
        .zip(&b)
        .filter(|(x, y)| x != y)
        .map(|(x, _)| x.0)
        .collect();
    assert!(
        differ.is_empty(),
        "{}: DIF blocks {differ:?} differ",
        path.display()
    );
}

/// Checks that `path` holds exactly `expected`, reporting the first difference (and leaving
/// the expected bytes beside it) rather than printing both.
fn assert_file_is(path: &Path, expected: &[u8]) {
    let got = std::fs::read(path).unwrap();
    if got != expected {
        std::fs::write(path.with_extension("expected"), expected).unwrap();
        let at = got.iter().zip(expected).position(|(a, b)| a != b);
        let differ = got.iter().zip(expected).filter(|(a, b)| a != b).count();
        panic!(
            "{}: {} bytes, expected {}; first difference at {at:?}, {differ} bytes differ",
            path.display(),
            got.len(),
            expected.len()
        );
    }
}

struct Read {
    width: u32,
    height: u32,
    scan: Scan,
    subsampling: Subsampling,
    dar: f64,
    frames: Vec<Frame>,
}

fn read(path: &Path, active_width: f64) -> Read {
    let mut input = Input::open(path, &InputOverrides::default()).unwrap();
    let f = *input.format();
    let mut frames = Vec::new();
    while let Some(frame) = input.next_frame().unwrap() {
        frames.push(frame);
    }
    Read {
        width: f.width,
        height: f.height,
        scan: f.scan,
        subsampling: f.subsampling,
        dar: f.par.to_f64() * active_width / f64::from(f.height),
        frames,
    }
}

fn same_pictures(what: &str, a: &[Frame], b: &[Frame]) {
    assert_eq!(a.len(), b.len(), "{what}");
    for (i, (a, b)) in a.iter().zip(b).enumerate() {
        for p in 0..3 {
            assert_eq!(
                a.plane(p).data(),
                b.plane(p).data(),
                "{what}: frame {i} plane {p}"
            );
        }
    }
}

#[test]
fn minidv_writes_dv_files() {
    // Acceptance: .dv from miniDV, 525 and 625, 4:3 and 16:9, with the right raster, field
    // order, aspect and every frame; the file is the DIF frames themselves. Repackaged into MKV
    // and MOV, the same pictures decode.
    let r = registry();
    let dir = scratch("raw-out-dv");
    for (raster, lines, sub) in [
        ("480i", 480, Subsampling::S411),
        ("576i", 576, Subsampling::S420),
    ] {
        for (aspect, wide) in [("4_3", false), ("16_9", true)] {
            let what = format!("{raster} {aspect}");
            let rec = || {
                recording(
                    &r,
                    raster,
                    0.2,
                    "format.minidv",
                    None,
                    &[("aspect", e(aspect))],
                )
            };
            let files: Vec<PathBuf> = ["dv", "mkv", "mov"]
                .iter()
                .map(|ext| dir.join(format!("{raster}-{aspect}.{ext}")))
                .collect();
            write(
                &r,
                rec(),
                &files.iter().map(PathBuf::as_path).collect::<Vec<_>>(),
            );
            let packets = packets(&r, rec());
            assert!(packets.len() >= 5, "{what}: {}", packets.len());
            assert_dif_is(&files[0], &concat(&packets));
            let dv = read(&files[0], 720.0);
            assert_eq!((dv.width, dv.height), (720, lines), "{what}");
            assert_eq!(dv.scan, Scan::Interlaced(FieldOrder::Bff), "{what}");
            assert_eq!(dv.subsampling, sub, "{what}");
            assert_eq!(dv.dar > 1.6, wide, "{what}: {}", dv.dar);
            assert_eq!(dv.frames.len(), packets.len(), "{what}");
            for other in &files[1..] {
                let o = read(other, 720.0);
                assert_eq!(
                    (o.scan, o.dar > 1.6),
                    (dv.scan, wide),
                    "{}",
                    other.display()
                );
                same_pictures(&other.display().to_string(), &dv.frames, &o.frames);
            }
        }
    }
}

#[test]
fn a_worn_tape_is_written_with_its_damage() {
    // Acceptance: the damaged DIF frames go to the file as they are, and still decode.
    let r = registry();
    let dir = scratch("raw-out-dv-worn");
    let rec = || recording(&r, "576i", 0.4, "format.minidv", Some("dying"), &[]);
    let path = dir.join("worn.dv");
    write(&r, rec(), &[&path]);
    let damaged = packets(&r, rec());
    let clean = packets(
        &r,
        recording(&r, "576i", 0.4, "format.minidv", Some("fresh"), &[]),
    );
    assert_ne!(concat(&damaged), concat(&clean), "the tape is damaged");
    assert_dif_is(&path, &concat(&damaged));
    assert_eq!(read(&path, 720.0).frames.len(), damaged.len());
}

#[test]
fn dvd_writes_vob_and_m2v_files() {
    // Acceptance: .vob and .m2v from DVD, both standards, film with pulldown and a two-pass
    // preset, with the right raster, field order, aspect and every picture; the VOB in
    // 2048-byte packs; the MKV decoding to the same pictures.
    let r = registry();
    let dir = scratch("raw-out-dvd");
    for (name, raster, preset, aspect, lines, scan) in [
        (
            "pal",
            "576i",
            None,
            "16_9",
            576,
            Scan::Interlaced(FieldOrder::Tff),
        ),
        (
            "ntsc",
            "480i",
            None,
            "4_3",
            480,
            Scan::Interlaced(FieldOrder::Bff),
        ),
        ("film", "1080p23.976", None, "16_9", 480, Scan::Progressive),
        (
            "two-pass",
            "576i",
            Some("hollywood"),
            "4_3",
            576,
            Scan::Interlaced(FieldOrder::Tff),
        ),
    ] {
        let rec = || recording(&r, raster, 1.0, DVD, preset, &[("aspect", e(aspect))]);
        let files: Vec<PathBuf> = ["vob", "m2v", "mkv"]
            .iter()
            .map(|ext| dir.join(format!("{name}.{ext}")))
            .collect();
        write(
            &r,
            rec(),
            &files.iter().map(PathBuf::as_path).collect::<Vec<_>>(),
        );
        let m2v = std::fs::read(&files[1]).unwrap();
        let pictures = es::pictures(&m2v);
        assert!(pictures.len() >= 24, "{name}: {}", pictures.len());
        if name == "film" {
            // Soft pulldown: 24 progressive pictures flagged to show as 60 fields.
            assert_eq!(pictures.len(), 24);
            assert_eq!(pictures.iter().map(|p| p.fields()).sum::<u32>(), 60);
            assert!(
                pictures
                    .iter()
                    .any(|p| p.extension.unwrap().repeat_first_field)
            );
        }
        let vob = std::fs::read(&files[0]).unwrap();
        assert_eq!(vob.len() % 2048, 0, "{name}: whole sectors");
        assert!(
            vob.chunks(2048).all(|p| p[..4] == [0, 0, 1, 0xBA]),
            "{name}: a pack per sector"
        );
        let v = read(&files[0], 704.0);
        assert_eq!((v.width, v.height), (720, lines), "{name}");
        if name != "film" {
            assert_eq!(v.scan, scan, "{name}");
        }
        assert_eq!(v.dar > 1.6, aspect == "16_9", "{name}: {}", v.dar);
        assert_eq!(v.frames.len(), pictures.len(), "{name}");
        for other in &files[1..] {
            let o = read(other, 704.0);
            assert_eq!(o.dar > 1.6, aspect == "16_9", "{}", other.display());
            same_pictures(&other.display().to_string(), &v.frames, &o.frames);
        }
    }
}

#[test]
fn a_scratched_disc_is_written_with_its_damage() {
    // Acceptance: a scratched DVD's damaged sectors reach the file, which still demuxes and
    // decodes.
    let r = registry();
    let dir = scratch("raw-out-dvd-scratched");
    // Enough scratches to lose ECC blocks within two seconds (fewer are all corrected), not so
    // many that the first sequence header goes and FFmpeg can't find the stream.
    let scratched = [
        ("scratches", ParamValue::Int(100)),
        ("direction", e("random")),
    ];
    let rec = || recording(&r, "576i", 2.0, DVD, None, &scratched);
    let (vob, m2v) = (dir.join("scratched.vob"), dir.join("scratched.m2v"));
    write(&r, rec(), &[&vob, &m2v]);
    let damaged = packets(&r, rec());
    let clean = packets(&r, recording(&r, "576i", 2.0, DVD, Some("pristine"), &[]));
    let (d, c) = (concat(&damaged), concat(&clean));
    assert!(
        d.len() < c.len(),
        "sectors were lost: {} of {} bytes",
        d.len(),
        c.len()
    );
    assert_file_is(&m2v, &concat(&damaged));
    let v = read(&vob, 704.0);
    assert!(!v.frames.is_empty());
    assert_eq!(v.frames.len(), read(&m2v, 704.0).frames.len());
}
