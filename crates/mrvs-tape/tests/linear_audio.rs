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
use mrvs_tape::linear_audio::{AudioCondition, Layout, LinearAudio, LinearTrack};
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
    let mut deck = LinearAudio::new(track, condition, FS, &seeder(), 0);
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
        edge_dropouts_per_s: 4.0,
        nr: true,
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
