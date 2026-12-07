//! `utility.audio_conform` (#95): audio cut to one video rate, re-cut to another by playing it
//! faster or slower, as a film transfer does when it runs 24 frames/s at PAL's 25 (the "PAL
//! speed-up") or a PAL master is slowed back to film rate.
//!
//! Block `k` out holds block `k` in's content: the speed is the output's block rate over the
//! input's. Output sample `n` is from input position `n · speed` (counted from the start of the
//! stream, in exact integers), so the audio stays with the picture to the sample over any
//! length. Either the pitch moves with the speed (`resample`: a 4 % speed-up raises it by 4 %, as
//! a telecine's audio did) or it is kept (`stretch`: WSOLA, within ±10 ms of the nominal
//! position). The output is rounded to the input's bits.

use std::sync::Arc;

use mrvs_core::Rational;
use mrvs_core::module::{
    Category, Context, EnumOption, Module, ModuleDescriptor, ModuleError, Outputs, ParamSpec,
    ParamValue, Params, PortSpec, Ports, Preset,
};
use mrvs_core::signal::{
    AudioBlock, AudioClock, DigitalAudioFormat, Signal, SignalFormat, SignalKind,
};
use mrvs_dsp::resample::RateConverter;
use mrvs_dsp::stretch::Stretcher;

use super::opt;
use super::settings::choice;

pub const TYPE_ID: &str = "utility.audio_conform";

/// The block rates offered, with their exact values.
const RATES: &[(EnumOption, i64, i64)] = &[
    (opt("23.976", "23.976 (NTSC film)"), 24_000, 1001),
    (opt("24", "24 (film)"), 24, 1),
    (opt("25", "25 (PAL frames)"), 25, 1),
    (opt("29.97", "29.97 (NTSC frames)"), 30_000, 1001),
    (opt("30", "30"), 30, 1),
    (opt("47.952", "47.952 (NTSC film fields)"), 48_000, 1001),
    (opt("48", "48 (film fields)"), 48, 1),
    (opt("50", "50 (PAL fields)"), 50, 1),
    (opt("59.94", "59.94 (NTSC fields)"), 60_000, 1001),
    (opt("60", "60"), 60, 1),
];

const RATE_OPTIONS: &[EnumOption] = &{
    let mut out = [opt("", ""); RATES.len()];
    let mut i = 0;
    while i < RATES.len() {
        out[i] = RATES[i].0;
        i += 1;
    }
    out
};

const METHODS: &[EnumOption] = &[
    opt("resample", "Resample (pitch follows the speed)"),
    opt("stretch", "Time-stretch (pitch kept)"),
];

/// How far the speed may change: half to double.
const SPEED_RANGE: (f64, f64) = (0.5, 2.0);

fn params() -> Vec<ParamSpec> {
    vec![
        choice(
            "rate",
            "Block rate",
            "The video rate the audio is to go with, in units per second (frames, or fields \
             for an analog source). Its rate over the input's is the speed: 25 from 24 plays \
             4.2 % faster.",
            "Conform",
            RATE_OPTIONS,
            "25",
        ),
        choice(
            "method",
            "Method",
            "Resample: the pitch moves with the speed, as a telecine's or a varispeed tape's \
             did (a semitone is about 6 %). Time-stretch: the pitch is kept, as a modern \
             conform does, at some cost on sustained notes.",
            "Conform",
            METHODS,
            "resample",
        ),
    ]
}

fn presets() -> Vec<Preset> {
    let e = |id: &str| ParamValue::Enum(id.into());
    let set = |rate, method| vec![("rate", e(rate)), ("method", e(method))];
    vec![
        Preset {
            id: "pal_speedup",
            name: "PAL speed-up",
            description: "Film shown at 25 frames/s, as PAL television and video release did: \
                          4 % faster and about two thirds of a semitone higher.",
            values: set("25", "resample"),
        },
        Preset {
            id: "pal_speedup_corrected",
            name: "PAL speed-up, pitch corrected",
            description: "Film at 25 frames/s with the pitch put back, as later PAL masters \
                          had it.",
            values: set("25", "stretch"),
        },
        Preset {
            id: "pal_slowdown_24",
            name: "PAL slow-down to 24",
            description: "A 25 frames/s PAL master slowed back to film's 24, pitch kept.",
            values: set("24", "stretch"),
        },
        Preset {
            id: "pal_slowdown_23976",
            name: "PAL slow-down to 23.976",
            description: "A 25 frames/s PAL master slowed to NTSC film rate, for 3:2 pulldown, \
                          pitch kept.",
            values: set("23.976", "stretch"),
        },
    ]
}

pub fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: TYPE_ID,
        name: "Audio Conform",
        category: Category::Utility,
        description: "Re-cuts audio to another video rate by playing it faster or slower, \
                      block for block: put it between a source whose rate conversion is \
                      `speed` and what takes the picture, set to the picture's rate. The \
                      pitch follows the speed or is kept.",
        params: params(),
        presets: presets(),
        macros: Vec::new(),
        factory: |params: &Params| {
            let id = params.enum_id("rate");
            let &(_, num, den) = RATES
                .iter()
                .find(|(o, _, _)| o.id == id)
                .unwrap_or(&RATES[2]);
            Ok(Box::new(AudioConform::new(
                Rational::new(num, den),
                params.enum_id("method") == "stretch",
            )))
        },
    }
}

enum Engine {
    /// The rates are equal: blocks pass through.
    Same,
    Resample(Vec<RateConverter>),
    Stretch(Stretcher),
}

pub struct AudioConform {
    rate: Rational,
    stretch: bool,
    formats: Option<(DigitalAudioFormat, DigitalAudioFormat)>,
    engine: Option<Engine>,
    /// Output samples made and not yet given out, per channel, the first being output sample
    /// `pending_start`.
    pending: Vec<Vec<f32>>,
    pending_start: u64,
    /// The next input block expected, and the next output block to give out.
    next_in: u64,
    next_out: u64,
}

impl AudioConform {
    pub fn new(rate: Rational, stretch: bool) -> Self {
        AudioConform {
            rate,
            stretch,
            formats: None,
            engine: None,
            pending: Vec::new(),
            pending_start: 0,
            next_in: 0,
            next_out: 0,
        }
    }

    /// Starts the stream at input block `k`.
    fn start(&mut self, k: u64) {
        let (input, output) = self.formats.expect("configured");
        let speed = self.rate.div(input.clock.block_rate);
        let (from, to) = (speed.num() as u64, speed.den() as u64);
        let (first_in, first_out) = (input.clock.first_sample(k), output.clock.first_sample(k));
        let channels = input.clock.channels();
        self.engine = Some(if from == to {
            Engine::Same
        } else if self.stretch {
            Engine::Stretch(Stretcher::new(
                channels,
                input.clock.sample_rate,
                from,
                to,
                first_in,
                first_out,
            ))
        } else {
            Engine::Resample(
                (0..channels)
                    .map(|_| RateConverter::starting_at(from, to, first_in, first_out))
                    .collect(),
            )
        });
        self.pending = vec![Vec::new(); channels];
        self.pending_start = first_out;
        (self.next_in, self.next_out) = (k, k);
    }

    fn feed(&mut self, channels: &[&[f32]]) {
        match self.engine.as_mut().expect("started") {
            Engine::Same => unreachable!("passed through"),
            Engine::Resample(converters) => {
                for ((c, input), out) in converters.iter_mut().zip(channels).zip(&mut self.pending)
                {
                    c.process(input, out);
                }
            }
            Engine::Stretch(s) => s.process(channels, &mut self.pending),
        }
    }

    /// Gives out every output block that is complete and whose input block has arrived.
    fn emit(&mut self, out: &mut Outputs) -> Result<(), ModuleError> {
        let (input, output) = self.formats.expect("configured");
        let lsb = input.lsb();
        let (low, high) = (-1.0, 1.0 - lsb);
        while self.next_out < self.next_in {
            let k = self.next_out;
            let len = output.clock.block_len(k);
            if self.pending[0].len() < len {
                break;
            }
            debug_assert_eq!(self.pending_start, output.clock.first_sample(k));
            let mut block = AudioBlock::new(output, k)?;
            for (c, pending) in self.pending.iter_mut().enumerate() {
                for (o, v) in block.channel_mut(c).iter_mut().zip(pending.drain(..len)) {
                    *o = ((libm::round(f64::from(v) / lsb) * lsb).clamp(low, high)) as f32;
                }
            }
            self.pending_start += len as u64;
            self.next_out += 1;
            out.push(0, Signal::DigitalAudio(block));
        }
        Ok(())
    }
}

impl Module for AudioConform {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", SignalKind::DigitalAudio)],
            outputs: vec![PortSpec::new("out", SignalKind::DigitalAudio)],
        }
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::DigitalAudio(input)] = inputs else {
            return Err(ModuleError::InvalidInput(
                "one [DIGITAL-AUDIO] input".into(),
            ));
        };
        let speed = self.rate.div(input.clock.block_rate).to_f64();
        if !(SPEED_RANGE.0..=SPEED_RANGE.1).contains(&speed) {
            return Err(ModuleError::InvalidInput(format!(
                "the audio's blocks come at {}/s: a conform to {}/s would play it at {speed:.3}× \
                 (from {}× to {}×)",
                input.clock.block_rate, self.rate, SPEED_RANGE.0, SPEED_RANGE.1
            )));
        }
        let clock = AudioClock::new(input.clock.sample_rate, input.clock.layout, self.rate);
        let output = DigitalAudioFormat::new(clock, input.bits);
        self.formats = Some((*input, output));
        Ok(vec![SignalFormat::DigitalAudio(output)])
    }

    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        _: &Context,
    ) -> Result<(), ModuleError> {
        let Signal::DigitalAudio(block) = &*input else {
            return Err(ModuleError::InvalidInput(
                "expected a [DIGITAL-AUDIO] block".into(),
            ));
        };
        let k = block.block_index();
        if self.engine.is_none() {
            self.start(k);
        }
        if k != self.next_in {
            return Err(ModuleError::InvalidInput(format!(
                "audio block {k} came after block {}: blocks must come in order",
                self.next_in.wrapping_sub(1)
            )));
        }
        self.next_in += 1;
        if let Some(Engine::Same) = self.engine {
            let (_, output) = self.formats.expect("configured");
            out.push(0, Signal::DigitalAudio(block.clone().with_format(output)?));
            self.next_out += 1;
            return Ok(());
        }
        let channels: Vec<&[f32]> = block.channels().iter().map(Vec::as_slice).collect();
        self.feed(&channels);
        self.emit(out)
    }

    fn finish(&mut self, out: &mut Outputs, _: &Context) -> Result<(), ModuleError> {
        if matches!(self.engine, None | Some(Engine::Same)) {
            return Ok(());
        }
        let (_, output) = self.formats.expect("configured");
        let silence = vec![0.0f32; 1024];
        let channels = vec![&silence[..]; output.clock.channels()];
        while self.next_out < self.next_in {
            self.feed(&channels);
            self.emit(out)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::graph::NodeId;
    use mrvs_core::module::{CancelToken, Seeder};
    use mrvs_core::signal::ChannelLayout;
    use std::f64::consts::TAU;

    fn ctx() -> Context {
        Context {
            id: NodeId(1),
            node: 0,
            label: "Conform".into(),
            cancel: CancelToken::new(),
            seeder: Seeder::new(0, NodeId(1)),
        }
    }

    fn format(block_rate: Rational, layout: ChannelLayout) -> DigitalAudioFormat {
        DigitalAudioFormat::new(AudioClock::new(48_000, layout, block_rate), 24)
    }

    /// Blocks `range` of a stream whose sample `n` is `f(n)` (every channel the same).
    fn blocks(
        format: DigitalAudioFormat,
        range: core::ops::Range<u64>,
        f: impl Fn(u64) -> f64,
    ) -> Vec<Arc<Signal>> {
        let lsb = format.lsb();
        range
            .map(|k| {
                let mut b = AudioBlock::new(format, k).unwrap();
                let first = b.first_sample();
                for c in 0..b.channel_count() {
                    for (i, v) in b.channel_mut(c).iter_mut().enumerate() {
                        *v = (libm::round(f(first + i as u64) / lsb) * lsb) as f32;
                    }
                }
                Arc::new(Signal::DigitalAudio(b))
            })
            .collect()
    }

    /// Runs `m` over `input`, returning the output blocks.
    fn run(m: &mut AudioConform, input: Vec<Arc<Signal>>) -> Vec<AudioBlock<DigitalAudioFormat>> {
        let mut out = Outputs::default();
        for b in input {
            m.process(0, b, &mut out, &ctx()).unwrap();
        }
        m.finish(&mut out, &ctx()).unwrap();
        out.take()
            .into_iter()
            .map(|(port, s)| {
                assert_eq!(port, 0);
                let Signal::DigitalAudio(b) = Arc::unwrap_or_clone(s) else {
                    panic!("not audio")
                };
                b
            })
            .collect()
    }

    fn conform(
        from: Rational,
        to: Rational,
        stretch: bool,
        layout: ChannelLayout,
    ) -> (AudioConform, DigitalAudioFormat, DigitalAudioFormat) {
        let mut m = AudioConform::new(to, stretch);
        let input = format(from, layout);
        let out = m.configure(&[SignalFormat::DigitalAudio(input)]).unwrap();
        let [SignalFormat::DigitalAudio(output)] = out[..] else {
            panic!("{out:?}")
        };
        (m, input, output)
    }

    fn joined(blocks: &[AudioBlock<DigitalAudioFormat>], c: usize) -> Vec<f32> {
        blocks.iter().flat_map(|b| b.channel(c).to_vec()).collect()
    }

    /// Rising zero crossings, interpolated.
    fn frequency(x: &[f32], span: core::ops::Range<usize>) -> f64 {
        let crossings: Vec<f64> = (span.start + 1..span.end)
            .filter(|&n| x[n - 1] < 0.0 && x[n] >= 0.0)
            .map(|n| {
                let (a, b) = (f64::from(x[n - 1]), f64::from(x[n]));
                (n - 1) as f64 + a / (a - b)
            })
            .collect();
        (crossings.len() - 1) as f64 * 48_000.0 / (crossings[crossings.len() - 1] - crossings[0])
    }

    const FILM: Rational = Rational::new(24, 1);
    const PAL: Rational = Rational::new(25, 1);
    const NTSC_FILM: Rational = Rational::new(24_000, 1001);
    const NTSC: Rational = Rational::new(30_000, 1001);

    /// 24 → 25 and 25 → 23.976, both methods: every block comes out, each exactly as long as the
    /// output clock says, at the output's block rate; a 1 kHz tone moves to 1000 × speed
    /// (resample) or stays at 1 kHz (stretch).
    #[test]
    fn conform_lengths_and_pitch() {
        let tone = |n: u64| 0.5 * libm::sin(TAU * 1000.0 * n as f64 / 48_000.0);
        for (from, to) in [(FILM, PAL), (PAL, NTSC_FILM)] {
            for stretch in [false, true] {
                let (mut m, input, output) = conform(from, to, stretch, ChannelLayout::Stereo);
                assert_eq!(output.clock.block_rate, to);
                let out = run(&mut m, blocks(input, 0..48, tone));
                assert_eq!(out.len(), 48);
                for (k, b) in out.iter().enumerate() {
                    assert_eq!(b.block_index(), k as u64);
                    assert_eq!(b.len(), output.clock.block_len(k as u64));
                    assert_eq!(b.format(), &output);
                }
                let left = joined(&out, 0);
                assert_eq!(left, joined(&out, 1));
                let speed = to.div(from).to_f64();
                let want = if stretch { 1000.0 } else { 1000.0 * speed };
                let f = frequency(&left, 3000..left.len() - 3000);
                assert!((f - want).abs() < 0.5, "{from}→{to} stretch {stretch}: {f}");
                // Rounded to the input's bits.
                assert!(left.iter().all(|v| {
                    let s = f64::from(*v) / output.lsb();
                    s == libm::round(s)
                }));
            }
        }
    }

    /// The issue's case: 25 → 29.97 over ten minutes, a click every minute at a known sample,
    /// each found where the output clock puts it, to the sample.
    #[test]
    fn ten_minutes_in_sync() {
        let period = 48_000 * 60;
        let click = |n: u64| if n % period == 1000 { 0.9 } else { 0.0 };
        let (mut m, input, output) = conform(PAL, NTSC, false, ChannelLayout::Mono);
        let blocks_in = 25 * 600;
        let mut out = Outputs::default();
        let mut samples = Vec::new();
        for b in blocks(input, 0..blocks_in, click) {
            m.process(0, b, &mut out, &ctx()).unwrap();
            for (_, s) in out.take() {
                let Signal::DigitalAudio(b) = &*s else {
                    panic!()
                };
                samples.extend_from_slice(b.channel(0));
            }
        }
        m.finish(&mut out, &ctx()).unwrap();
        for (_, s) in out.take() {
            let Signal::DigitalAudio(b) = &*s else {
                panic!()
            };
            samples.extend_from_slice(b.channel(0));
        }
        assert_eq!(samples.len() as u64, output.clock.first_sample(blocks_in));
        let speed = NTSC.div(PAL);
        for minute in 0..10u64 {
            let at = minute * period + 1000;
            // Input sample `at` is output sample at / speed.
            let want = (at as f64 / speed.to_f64()).round() as usize;
            let window = &samples[want - 50..want + 50];
            let peak = (0..100)
                .max_by(|&a, &b| window[a].total_cmp(&window[b]))
                .unwrap();
            assert_eq!(peak, 50, "minute {minute}");
        }
    }

    /// A ranged run (from block 100) gives the same blocks as the whole run, once past the
    /// first few; equal rates pass the samples through untouched, relabelled.
    #[test]
    fn ranged_and_identity() {
        let tone = |n: u64| 0.3 * libm::sin(TAU * 440.0 * n as f64 / 48_000.0);
        for stretch in [false, true] {
            let (mut m, input, _) = conform(FILM, PAL, stretch, ChannelLayout::Mono);
            let whole = run(&mut m, blocks(input, 0..140, tone));
            let (mut m, input, _) = conform(FILM, PAL, stretch, ChannelLayout::Mono);
            let part = run(&mut m, blocks(input, 100..140, tone));
            assert_eq!(part.len(), 40);
            assert_eq!(part[0].block_index(), 100);
            assert_eq!(part[0].first_sample(), whole[100].first_sample());
            if !stretch {
                // The kernel reaches a little past the join; after that, identical.
                assert_eq!(part[2..], whole[102..]);
            }
        }
        let (mut m, input, output) = conform(PAL, PAL, true, ChannelLayout::Stereo);
        let input_blocks = blocks(input, 5..9, tone);
        let out = run(&mut m, input_blocks.clone());
        for (o, i) in out.iter().zip(&input_blocks) {
            let Signal::DigitalAudio(i) = &**i else {
                panic!()
            };
            assert_eq!((o.format(), o.channels()), (&output, i.channels()));
        }
    }

    /// Beyond half or double speed it refuses, naming the rates.
    #[test]
    fn refuses_extreme_speeds() {
        let mut m = AudioConform::new(Rational::integer(60), false);
        let err = m
            .configure(&[SignalFormat::DigitalAudio(format(
                FILM,
                ChannelLayout::Stereo,
            ))])
            .unwrap_err();
        assert!(err.to_string().contains("2.500×"), "{err}");
    }

    /// The options and presets build.
    #[test]
    fn descriptor_builds() {
        let d = descriptor();
        for p in &d.presets {
            let mut params = Params::defaults(&d.params);
            for (id, v) in &p.values {
                params.set(id, v.clone()).unwrap();
            }
            (d.factory)(&params).unwrap();
        }
        assert_eq!(RATE_OPTIONS.len(), RATES.len());
    }
}
