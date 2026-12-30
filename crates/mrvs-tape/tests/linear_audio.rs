//! The linear audio track's engine (#99): band, noise, noise reduction, saturation, flutter and
//! determinism, against the parameter sets' figures.

use mrvs_core::Rational;
use mrvs_core::graph::NodeId;
use mrvs_core::module::Seeder;
use mrvs_core::signal::audio::DBU_VOLTS;
use mrvs_core::signal::{
    Alignment, AnalogAudioFormat, AudioBlock, AudioClock, ChannelLayout, DigitalAudioFormat,
};
use mrvs_measure::audio::{
    Detector, FLUTTER_TONE_HZ, Weighting, frequency_response, level_dbfs, thd, wow_flutter,
};
use mrvs_tape::colour_under::Speed;
use mrvs_tape::formats::{betamax, umatic, vhs};
use mrvs_tape::linear_audio::{AlcSettings, AudioCondition, Layout, LinearAudio, LinearTrack};
use mrvs_video::modules::audio_convert::to_volts;

const FS: f64 = 48_000.0;
/// Blocks of 1600 samples (30 a second).
const BLOCK: usize = 1600;

fn seeder() -> Seeder {
    Seeder::new(7, NodeId(1))
}

fn vhs_speed(lines: u32, id: &str) -> Speed {
    let f = vhs::vhs(lines, None, false).expect("VHS");
    f.speeds.into_iter().find(|s| s.id == id).expect("speed")
}

/// Runs `input` (one buffer per track) through the track in blocks, returning what plays back
/// with the latency taken off.
fn run(track: &LinearTrack, condition: &AudioCondition, input: &[Vec<f32>]) -> Vec<Vec<f32>> {
    run_generation(track, condition, input, 0)
}

/// [`run`] as dub generation `generation` (its own noise).
fn run_generation(
    track: &LinearTrack,
    condition: &AudioCondition,
    input: &[Vec<f32>],
    generation: u32,
) -> Vec<Vec<f32>> {
    let mut deck = LinearAudio::new(track, condition, FS, &seeder(), generation);
    let latency = deck.latency();
    let len = input[0].len();
    let mut out = vec![Vec::with_capacity(len + latency); input.len()];
    let mut k = 0u64;
    let mut at = 0;
    while at < len + latency {
        let n = BLOCK.min(len + latency - at);
        let mut bufs: Vec<Vec<f32>> = input
            .iter()
            .map(|x| {
                (at..at + n)
                    .map(|i| x.get(i).copied().unwrap_or(0.0))
                    .collect()
            })
            .collect();
        deck.process(k, at as u64, &mut bufs);
        for (o, b) in out.iter_mut().zip(bufs) {
            o.extend(b);
        }
        at += n;
        k += 1;
    }
    out.into_iter().map(|o| o[latency..].to_vec()).collect()
}

/// A sine at `dbu` (peak volts), `seconds` long.
fn tone(f: f64, dbu: f64, seconds: f64) -> Vec<f32> {
    let a = std::f64::consts::SQRT_2 * DBU_VOLTS * 10f64.powf(dbu / 20.0);
    (0..(seconds * FS) as usize)
        .map(|n| (a * (std::f64::consts::TAU * f * n as f64 / FS).sin()) as f32)
        .collect()
}

/// The −3 dB band of `track` (no noise reduction): stepped tones at −10 dBu.
fn band(track: &LinearTrack) -> (f64, f64) {
    let freqs: Vec<f64> = (0..=60)
        .map(|k| 20.0 * 2f64.powf(f64::from(k) / 6.0))
        .filter(|f| *f < 20_000.0)
        .collect();
    let condition = AudioCondition {
        nr: false,
        ..AudioCondition::default()
    };
    let response: Vec<(f64, f64)> = freqs
        .iter()
        .map(|&f| {
            let x = tone(f, -10.0, 0.5);
            let y = run(track, &condition, &vec![x.clone(); track.tracks]);
            let skip = 4800;
            frequency_response(&x[skip..], &y[0][skip..], FS, &[f])[0]
        })
        .collect();
    let at_1k = response
        .iter()
        .min_by(|a, b| (a.0 - 1000.0).abs().total_cmp(&(b.0 - 1000.0).abs()))
        .expect("1 kHz")
        .1;
    let low = response.iter().find(|p| p.1 > at_1k - 3.0).expect("low").0;
    let high = response
        .iter()
        .rev()
        .find(|p| p.1 > at_1k - 3.0)
        .expect("high")
        .0;
    (low, high)
}

/// The unweighted SNR of a track (sine at MOL over the hiss), dB, and the hiss through a
/// weighting.
fn noise_db(track: &LinearTrack, condition: &AudioCondition, weighting: Weighting) -> f64 {
    let silence = vec![vec![0.0; (2.0 * FS) as usize]; track.tracks];
    let y = run(track, condition, &silence);
    level_dbfs(&y[0][4800..], FS, weighting, Detector::Rms)
}

/// The MOL's sine, dB re 1 V peak.
fn mol_dbfs(track: &LinearTrack) -> f64 {
    20.0 * (std::f64::consts::SQRT_2 * DBU_VOLTS).log10() + track.mol_db
}

#[test]
fn vhs_sp_mono_band_and_noise() {
    let track = LinearTrack::vhs(525, &vhs_speed(525, "sp"), Layout::Mono);
    let (low, high) = band(&track);
    println!("VHS SP: {low:.0}–{high:.0} Hz");
    assert!((40.0..=120.0).contains(&low), "{low}");
    assert!((8_500.0..=12_000.0).contains(&high), "{high}");
    let condition = AudioCondition::default();
    let snr = mol_dbfs(&track) - noise_db(&track, &condition, Weighting::Unweighted);
    println!("VHS SP SNR {snr:.1} dB");
    assert!((snr - 43.0).abs() < 1.5, "{snr}");
}

#[test]
fn vhs_slower_speeds_lose_the_top() {
    for (lines, id, lo, hi) in [
        (525, "lp", 6_000.0, 9_000.0),
        (525, "ep", 4_500.0, 7_000.0),
        (625, "sp", 7_500.0, 11_000.0),
        (625, "lp", 4_500.0, 7_000.0),
    ] {
        let track = LinearTrack::vhs(lines, &vhs_speed(lines, id), Layout::Mono);
        let (_, high) = band(&track);
        println!("VHS {lines} {id}: top {high:.0} Hz");
        assert!((lo..=hi).contains(&high), "{lines} {id}: {high}");
    }
}

#[test]
fn betamax_and_umatic_bands() {
    let beta = betamax::betamax(525, None, Default::default()).expect("Betamax");
    let beta1 = LinearTrack::betamax(525, &beta.speeds[0], Layout::Mono);
    let (low, high) = band(&beta1);
    println!("Beta I: {low:.0}–{high:.0} Hz");
    assert!(
        low <= 80.0 && (9_000.0..=12_500.0).contains(&high),
        "{low} {high}"
    );

    let um = umatic::umatic(525, None, Default::default()).expect("U-matic");
    let track = LinearTrack::umatic(525, &um.speeds[0]);
    let (low, high) = band(&track);
    println!("U-matic: {low:.0}–{high:.0} Hz");
    assert!(
        low <= 70.0 && (13_000.0..=17_000.0).contains(&high),
        "{low} {high}"
    );
    let snr =
        mol_dbfs(&track) - noise_db(&track, &AudioCondition::default(), Weighting::Unweighted);
    assert!((snr - 46.0).abs() < 1.5, "{snr}");
}

#[test]
fn dolby_b_lowers_the_weighted_hiss() {
    let track = LinearTrack::vhs(525, &vhs_speed(525, "sp"), Layout::Stereo);
    let on = noise_db(&track, &AudioCondition::default(), Weighting::Arm);
    let off = noise_db(
        &track,
        &AudioCondition {
            nr: false,
            ..AudioCondition::default()
        },
        Weighting::Arm,
    );
    println!("Dolby B: {:.1} dB", off - on);
    assert!((7.0..=12.0).contains(&(off - on)), "{off} {on}");
}

#[test]
fn saturation_reaches_3_percent_at_mol() {
    let track = LinearTrack::vhs(525, &vhs_speed(525, "sp"), Layout::Mono);
    let condition = AudioCondition {
        nr: false,
        ..AudioCondition::default()
    };
    let distortion = |dbu: f64| {
        let y = run(&track, &condition, &[tone(315.0, dbu, 1.0)]);
        thd(&y[0][4800..], FS, 315.0, 5)
    };
    let at_mol = distortion(track.mol_db);
    let below = distortion(track.mol_db - 10.0);
    println!(
        "THD at MOL {:.2}%, 10 dB under {:.2}%",
        100.0 * at_mol,
        100.0 * below
    );
    assert!((0.02..=0.04).contains(&at_mol), "{at_mol}");
    assert!(below < 0.006, "{below}");
}

#[test]
fn flutter_reads_as_set() {
    let track = LinearTrack::vhs(525, &vhs_speed(525, "sp"), Layout::Mono);
    let condition = AudioCondition {
        flutter: 0.003,
        nr: false,
        ..AudioCondition::default()
    };
    let y = run(&track, &condition, &[tone(FLUTTER_TONE_HZ, 0.0, 12.0)]);
    let w = wow_flutter(&y[0], FS, FLUTTER_TONE_HZ);
    println!("flutter {:.3}% weighted peak", 100.0 * w.weighted_peak);
    assert!(
        (0.5 * condition.flutter..=1.1 * condition.flutter).contains(&w.weighted_peak),
        "{}",
        w.weighted_peak
    );
}

#[test]
fn same_seed_same_output() {
    let track = LinearTrack::vhs(525, &vhs_speed(525, "ep"), Layout::Stereo);
    let condition = AudioCondition {
        flutter: 0.003,
        azimuth_arcmin: 3.0,
        edge_flaws_per_m: 120.0,
        edge_damage: 2.0,
        nr: true,
        record_level_db: 0.0,
        alc: Some(AlcSettings::TYPICAL),
    };
    let x = vec![tone(1000.0, -6.0, 1.0), tone(440.0, -6.0, 1.0)];
    let a = run(&track, &condition, &x);
    let b = run(&track, &condition, &x);
    assert_eq!(a, b);
    let checksum: f64 = a.iter().flatten().map(|v| f64::from(*v).abs()).sum();
    assert!(checksum.is_finite() && checksum > 0.0);
}

/// A 0 dBFS sine through a consumer-aligned DAC (full scale 2 V r.m.s.) lands on a VHS linear
/// track within 3 dB of its maximum output level; through an EBU R68 DAC (full scale +18 dBu)
/// it lands 12 dB over and the track crushes it (#202).
#[test]
fn a_consumer_dac_feeds_vhs_near_its_mol() {
    let track = LinearTrack::vhs(625, &vhs_speed(625, "sp"), Layout::Mono);
    let condition = AudioCondition {
        nr: false,
        ..AudioCondition::default()
    };
    let clock = AudioClock::new(48_000, ChannelLayout::Mono, Rational::integer(1));
    let format = DigitalAudioFormat::new(clock, 24);
    let sine = (0..48_000)
        .map(|n| (std::f64::consts::TAU * 1000.0 * f64::from(n) / FS).sin() as f32)
        .collect();
    let pcm = AudioBlock::from_channels(format, 0, vec![sine]).unwrap();
    let through = |alignment: Alignment| {
        let volts = to_volts(&pcm, AnalogAudioFormat::new(clock), alignment).unwrap();
        let y = run(&track, &condition, &[volts.channel(0).to_vec()]);
        let level = level_dbfs(&y[0][4800..], FS, Weighting::Unweighted, Detector::Rms);
        (level - mol_dbfs(&track), thd(&y[0][4800..], FS, 1000.0, 5))
    };
    let (consumer, consumer_thd) = through(Alignment::Consumer);
    let (ebu, ebu_thd) = through(Alignment::EbuR68);
    println!(
        "re MOL: consumer {consumer:+.2} dB ({:.1}% THD), EBU R68 {ebu:+.2} dB ({:.1}% THD)",
        100.0 * consumer_thd,
        100.0 * ebu_thd
    );
    assert!(consumer.abs() <= 3.0, "{consumer}");
    assert!(ebu > 5.0 && ebu_thd > 0.2, "{ebu} {ebu_thd}");
}

/// The level of the `f` Hz component of `x[from..to]`, dBu (a sine's peak as [`tone`] sets it):
/// one bin of a DFT, so the hiss and the other track's crosstalk at another frequency don't
/// count.
fn level_at(x: &[f32], f: f64, from: usize, to: usize) -> f64 {
    let (mut re, mut im) = (0.0, 0.0);
    for (n, v) in x[from..to].iter().enumerate() {
        let w = std::f64::consts::TAU * f * (from + n) as f64 / FS;
        re += f64::from(*v) * w.cos();
        im += f64::from(*v) * w.sin();
    }
    let amp = 2.0 * (re * re + im * im).sqrt() / (to - from) as f64;
    20.0 * (amp / (std::f64::consts::SQRT_2 * DBU_VOLTS)).log10()
}

fn alc(release_s: f64) -> AudioCondition {
    AudioCondition {
        alc: Some(AlcSettings {
            release_s,
            ..AlcSettings::TYPICAL
        }),
        ..AudioCondition::default()
    }
}

/// With the ALC on, a 1 kHz source from −8 dBu (a consumer line input's nominal level) to
/// +20 dBu comes off the tape near the ALC's target (4 dB under the track's maximum output
/// level, +6 dBu on VHS); a quieter one gets the ALC's full lift of 10 dB and no more.
#[test]
fn the_alc_holds_any_level_near_its_target() {
    let track = LinearTrack::vhs(625, &vhs_speed(625, "sp"), Layout::Mono);
    let target = track.mol_db + AlcSettings::TYPICAL.target_db;
    for dbu in [-20.0, -8.0, 0.0, 10.0, 20.0] {
        let y = run(&track, &alc(2.0), &[tone(1000.0, dbu, 5.0)]);
        let out = level_at(&y[0], 1000.0, 192_000, 240_000);
        let expected = target.min(dbu + 10.0);
        assert!(
            (out - expected).abs() < 3.0,
            "{dbu} dBu in: {out:.2} dBu out, {expected:.2} expected"
        );
    }
}

/// A 12 dB step up settles within 1 dB in ten attack times; a step down in four release times.
#[test]
fn the_alc_settles_after_a_level_step() {
    let track = LinearTrack::vhs(625, &vhs_speed(625, "sp"), Layout::Mono);
    let release = 0.5;
    let condition = alc(release);
    let attack = AlcSettings::TYPICAL.attack_s;
    let window = 480; // 10 ms: ten cycles.
    for (from, to) in [(-6.0, 6.0), (6.0, -6.0)] {
        let mut x = tone(1000.0, from, 3.0);
        x.extend(tone(1000.0, to, 3.0));
        let y = run(&track, &condition, &[x]);
        let step = 144_000;
        let settled = level_at(&y[0], 1000.0, y[0].len() - 24_000, y[0].len());
        let after = if to > from {
            10.0 * attack
        } else {
            4.0 * release
        };
        let at = step + (after * FS) as usize;
        let level = level_at(&y[0], 1000.0, at, at + window);
        assert!(
            (level - settled).abs() < 1.0,
            "{from} → {to} dBu: {level:.2} dBu after {after} s, settles at {settled:.2}"
        );
        // And not before: the step shows (the ALC rides it, it doesn't jump).
        let level = level_at(&y[0], 1000.0, step, step + window);
        assert!(
            (level - settled).abs() > 1.0,
            "{from} → {to} dBu: {level:.2}"
        );
    }
}

/// The ALC's gain is the same on both tracks of a stereo deck: a loud left and a quiet right keep
/// their ratio (as a manual level keeps it).
#[test]
fn the_alc_is_linked_across_stereo_tracks() {
    let track = LinearTrack::vhs(625, &vhs_speed(625, "sp"), Layout::Stereo);
    // Low enough on the tape that saturation doesn't change the ratio; no Dolby, whose gain
    // depends on the level.
    let on = AudioCondition {
        nr: false,
        alc: Some(AlcSettings {
            target_db: -16.0,
            ..AlcSettings::TYPICAL
        }),
        ..AudioCondition::default()
    };
    let off = AudioCondition {
        nr: false,
        record_level_db: -10.0,
        ..AudioCondition::default()
    };
    let x = vec![tone(1000.0, 0.0, 2.0), tone(1100.0, -20.0, 2.0)];
    let ratio = |c: &AudioCondition| {
        let y = run(&track, c, &x);
        level_at(&y[0], 1000.0, 48_000, 96_000) - level_at(&y[1], 1100.0, 48_000, 96_000)
    };
    let (on, off) = (ratio(&on), ratio(&off));
    assert!((on - off).abs() < 0.1, "ALC {on:.3} dB, manual {off:.3} dB");
}

/// With the ALC off, a record level of 0 dB leaves the track as it was (no arithmetic on the
/// samples), and +6 dB records 6 dB hotter.
#[test]
fn the_manual_record_level_is_a_trim() {
    let track = LinearTrack::vhs(625, &vhs_speed(625, "sp"), Layout::Mono);
    let x = [tone(1000.0, -20.0, 1.0)];
    let plain = run(&track, &AudioCondition::default(), &x);
    let zero = AudioCondition {
        record_level_db: 0.0,
        alc: None,
        ..AudioCondition::default()
    };
    assert_eq!(run(&track, &zero, &x), plain);
    let hot = AudioCondition {
        record_level_db: 6.0,
        ..AudioCondition::default()
    };
    let y = run(&track, &hot, &x);
    let gain = level_at(&y[0], 1000.0, 9_600, 48_000) - level_at(&plain[0], 1000.0, 9_600, 48_000);
    assert!((gain - 6.0).abs() < 0.1, "{gain:.3} dB");
    // ALC on ignores it.
    let both = AudioCondition {
        record_level_db: 6.0,
        ..alc(2.0)
    };
    assert_eq!(run(&track, &both, &x), run(&track, &alc(2.0), &x));
}

/// Dubbing silence through three generations with the ALC on lifts the hiss over the same dub
/// with it off by a bounded amount: each copy's ALC rides the last copy's hiss up by at most its
/// 10 dB lift, nowhere near the programme level (a 26 dB lift took it to −11 dB re MOL). And a
/// quiet start doesn't open on the ALC's full lift: the first copy's first moments hold the
/// hiss where the ALC-off deck has it.
#[test]
fn dubbing_silence_with_the_alc_keeps_the_hiss_down() {
    let track = LinearTrack::vhs(625, &vhs_speed(625, "sp"), Layout::Mono);
    let silence = vec![vec![0.0f32; (10.0 * FS) as usize]];
    let dub =
        |c: &AudioCondition| (0..3).fold(silence.clone(), |x, g| run_generation(&track, c, &x, g));
    let hiss = |y: &[Vec<f32>], from: usize, to: usize| {
        level_dbfs(&y[0][from..to], FS, Weighting::Unweighted, Detector::Rms) - mol_dbfs(&track)
    };
    let (on, off) = (dub(&alc(2.0)), dub(&AudioCondition::default()));
    let end = on[0].len();
    let (on_end, off_end) = (hiss(&on, end - 48_000, end), hiss(&off, end - 48_000, end));
    println!("three copies of silence, re MOL: ALC on {on_end:.1} dB, off {off_end:.1} dB");
    assert!(on_end - off_end < 15.0, "{on_end:.1} vs {off_end:.1}");
    assert!(on_end < -24.0, "{on_end:.1} dB re MOL");

    let once = run(&track, &alc(2.0), &silence);
    let plain = run(&track, &AudioCondition::default(), &silence);
    let (start, start_off) = (hiss(&once, 0, 4_800), hiss(&plain, 0, 4_800));
    println!("first 100 ms, re MOL: ALC on {start:.1} dB, off {start_off:.1} dB");
    assert!(
        (start - start_off).abs() < 1.0,
        "{start:.1} vs {start_off:.1}"
    );
}

/// The linear track's flaws a metre for the tape module's `dropouts` (a standard tape): its
/// share of them, at the rate NTSC VHS SP passes them.
fn flaws_per_m(dropouts: f64) -> f64 {
    dropouts * 0.05 / 0.033_35
}

/// Per block of [`BLOCK`] samples: how far the 300 Hz and 4.5 kHz tones of `worn` fall under
/// `clean`'s, dB (whole cycles of both in a block).
fn block_dips(clean: &[f32], worn: &[f32]) -> Vec<(f64, f64)> {
    (BLOCK..clean.len() - BLOCK)
        .step_by(BLOCK)
        .map(|a| {
            let dip = |f| level_at(clean, f, a, a + BLOCK) - level_at(worn, f, a, a + BLOCK);
            (dip(300.0), dip(4500.0))
        })
        .collect()
}

/// A bass and a treble tone, `seconds` long, at −10 dBu.
fn bass_and_treble(seconds: f64) -> Vec<f32> {
    tone(300.0, -10.0, seconds)
        .iter()
        .zip(tone(4500.0, -10.0, seconds))
        .map(|(a, b)| a + b)
        .collect()
}

/// A dropout on a linear track is the tape lifting off the head: the treble goes, the bass
/// stays (#245).
#[test]
fn dropouts_take_the_treble_not_the_bass() {
    let track = LinearTrack::vhs(525, &vhs_speed(525, "ep"), Layout::Mono);
    let clean = AudioCondition {
        nr: false,
        ..AudioCondition::default()
    };
    let worn = AudioCondition {
        edge_flaws_per_m: 600.0,
        ..clean.clone()
    };
    let x = vec![bass_and_treble(8.0)];
    let dips = block_dips(&run(&track, &clean, &x)[0], &run(&track, &worn, &x)[0]);
    let treble = dips.iter().filter(|d| d.1 > 3.0).count();
    let bass = dips.iter().filter(|d| d.0 > 3.0).count();
    let worst = dips
        .iter()
        .fold((0.0f64, 0.0f64), |w, d| (w.0.max(d.0), w.1.max(d.1)));
    println!(
        "{} blocks: treble down 3 dB in {treble}, bass in {bass}; worst {:.1} / {:.1} dB",
        dips.len(),
        worst.1,
        worst.0
    );
    assert!(treble * 5 > dips.len(), "{treble}");
    assert!(bass * 10 < treble, "{bass} {treble}");
    // Up to the spacing loss at 4.5 kHz of a 3 µm lift at EP (66 dB), into the hiss.
    assert!(worst.1 > 20.0 && worst.1 < 70.0, "{}", worst.1);
}

/// Edge damage is a slow, uneven treble loss, not more short dropouts.
#[test]
fn edge_damage_wanders_the_treble() {
    let track = LinearTrack::vhs(525, &vhs_speed(525, "ep"), Layout::Mono);
    let clean = AudioCondition {
        nr: false,
        ..AudioCondition::default()
    };
    let worn = AudioCondition {
        edge_damage: 8.0,
        ..clean.clone()
    };
    let x = vec![bass_and_treble(20.0)];
    let dips = block_dips(&run(&track, &clean, &x)[0], &run(&track, &worn, &x)[0]);
    let (lo, hi) = dips.iter().fold((f64::MAX, f64::MIN), |(lo, hi), d| {
        (lo.min(d.1), hi.max(d.1))
    });
    let bass = dips.iter().fold(0.0f64, |w, d| w.max(d.0.abs()));
    // Neighbouring blocks (33 ms) hardly differ: the lift lasts seconds.
    let step = dips
        .windows(2)
        .fold(0.0f64, |w, p| w.max((p[1].1 - p[0].1).abs()));
    println!("treble down {lo:.1}–{hi:.1} dB, block to block ≤ {step:.2} dB; bass ≤ {bass:.2} dB");
    assert!(hi - lo > 3.0, "{lo} {hi}");
    assert!(step < 0.25 * (hi - lo), "{step}");
    assert!(bass < 3.0, "{bass}");
}

/// The tape module's simple-mode tape steps (`dropouts`, `edge_damage`) at SP, LP and EP: the
/// worn steps lose treble, and the bass never gates (#245).
#[test]
fn tape_steps_never_gate_the_bass() {
    const STEPS: [(&str, f64, f64); 8] = [
        ("Pristine", 0.0, 0.0),
        ("Fresh", 0.5, 0.0),
        ("Used", 2.0, 0.0),
        ("Well used", 5.0, 1.0),
        ("Worn", 10.0, 2.0),
        ("Shedding", 25.0, 4.0),
        ("Badly shedding", 50.0, 8.0),
        ("Ruined", 150.0, 15.0),
    ];
    let x = vec![bass_and_treble(10.0)];
    for speed in ["sp", "lp", "ep"] {
        let track = LinearTrack::vhs(525, &vhs_speed(525, speed), Layout::Mono);
        let clean = AudioCondition {
            nr: false,
            ..AudioCondition::default()
        };
        let reference = run(&track, &clean, &x);
        for (name, dropouts, edge_damage) in STEPS {
            let worn = AudioCondition {
                edge_flaws_per_m: flaws_per_m(dropouts),
                edge_damage,
                ..clean.clone()
            };
            let dips = block_dips(&reference[0], &run(&track, &worn, &x)[0]);
            let n = dips.len() as f64;
            let share = |p: &dyn Fn(&(f64, f64)) -> bool| {
                100.0 * dips.iter().filter(|d| p(d)).count() as f64 / n
            };
            let mut treble: Vec<f64> = dips.iter().map(|d| d.1).collect();
            treble.sort_by(f64::total_cmp);
            let gated = share(&|d| d.0 > 12.0);
            println!(
                "{speed} {name:>14}: treble −3 dB in {:5.1}% (median {:5.1}, worst {:5.1} dB); \
                 bass −3 dB in {:4.1}%, −12 dB in {gated:3.1}% (worst {:5.1} dB)",
                share(&|d| d.1 > 3.0),
                treble[treble.len() / 2],
                treble[treble.len() - 1],
                share(&|d| d.0 > 3.0),
                dips.iter().fold(0.0f64, |w, d| w.max(d.0)),
            );
            assert!(gated < 1.0, "{speed} {name}: {gated}%");
            if name == "Ruined" {
                assert!(share(&|d| d.1 > 3.0) > 20.0, "{speed} {name}");
            }
        }
    }
}
