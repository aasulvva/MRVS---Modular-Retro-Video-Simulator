//! Throughput of the main DSP blocks on one 525-line field sampled at 54 MS/s
//! (3432 samples × 262 lines ≈ 0.9 M samples). Run with `cargo bench -p mrvs-dsp`.

use std::f64::consts::PI;
use std::hint::black_box;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use mrvs_dsp::fm::DemodScratch;
use mrvs_dsp::{
    Fir, FirScratch, FmMap, FmModulator, Interpolator, QuadratureDemod, ZeroCrossingDemod,
};

const FS: f64 = 54.0e6;
const FIELD: usize = 3432 * 262;

fn video() -> Vec<f32> {
    (0..FIELD)
        .map(|n| {
            let t = n as f64 / FS;
            (0.5 + 0.3 * libm::sin(2.0 * PI * 0.5e6 * t) + 0.1 * libm::sin(2.0 * PI * 2.3e6 * t))
                as f32
        })
        .collect()
}

fn map() -> FmMap {
    FmMap::new((0.0, 3.4e6), (1.0, 4.4e6))
}

fn fir(c: &mut Criterion) {
    let input = video();
    let mut out = vec![0.0; FIELD];
    let mut scratch = FirScratch::default();
    let mut g = c.benchmark_group("fir");
    g.throughput(Throughput::Elements(FIELD as u64));
    g.sample_size(20);
    for taps in [31usize, 63, 65, 127, 255] {
        let f = Fir::from_taps(
            Fir::lowpass(FS, 3.0e6, 1.0e6, 60.0)
                .taps()
                .iter()
                .copied()
                .chain(std::iter::repeat(0.0))
                .take(taps)
                .collect(),
        );
        let path = if format!("{f:?}").contains("fft: None") {
            "direct"
        } else {
            "fft"
        };
        g.bench_function(format!("{taps} taps ({path})"), |b| {
            b.iter(|| f.apply(black_box(&input), &mut out, &mut scratch))
        });
    }
    g.finish();
}

fn resample(c: &mut Criterion) {
    let input = video();
    let mut out = vec![0.0; FIELD - 100];
    let ip = Interpolator::new();
    let mut g = c.benchmark_group("resample");
    g.throughput(Throughput::Elements(out.len() as u64));
    g.sample_size(10);
    g.bench_function("ratio 1.0001", |b| {
        b.iter(|| ip.resample(black_box(&input), 1.0001, 0.0, &mut out))
    });
    g.bench_function("time-base error", |b| {
        b.iter(|| {
            ip.warp(
                black_box(&input),
                |i| i as f64 + 0.8 * libm::sin(i as f64 * 1e-4),
                &mut out,
            )
        })
    });
    g.finish();
}

fn fm(c: &mut Criterion) {
    let input = video();
    let mut rf = vec![0.0; FIELD];
    FmModulator::new(FS, map()).modulate(&input, &mut rf);
    let mut out = vec![0.0; FIELD];
    let mut g = c.benchmark_group("fm");
    g.throughput(Throughput::Elements(FIELD as u64));
    g.sample_size(10);
    g.bench_function("modulate", |b| {
        let mut m = FmModulator::new(FS, map());
        b.iter(|| m.modulate(black_box(&input), &mut out))
    });
    let q = QuadratureDemod::new(FS, map(), 3.9e6, 3.0e6);
    let mut scratch = DemodScratch::default();
    g.bench_function("quadrature demod", |b| {
        b.iter(|| q.demod(black_box(&rf), &mut out, &mut scratch))
    });
    let z = ZeroCrossingDemod::new(FS, map());
    g.bench_function("zero-crossing demod", |b| {
        b.iter(|| z.demod(black_box(&rf), &mut out))
    });
    g.finish();
}

criterion_group!(benches, fir, resample, fm);
criterion_main!(benches);
