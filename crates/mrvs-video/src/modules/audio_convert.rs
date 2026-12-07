//! `convert.audio_adc` and `convert.audio_dac`: ideal converters between `[ANALOG-AUDIO]` and
//! `[DIGITAL-AUDIO]` (#94), aligned as EBU R68 has it (0 dBu is −18 dBFS, so full scale is
//! +18 dBu). The ADC clips at full scale and quantises, with TPDF dither if asked; the DAC maps
//! samples back to volts. Neither filters or resamples: the clock is the same on both sides. A
//! period converter's own faults are #105's.

use std::sync::Arc;

use mrvs_core::module::{
    Category, Context, Module, ModuleDescriptor, ModuleError, Outputs, ParamSpec, Params, PortSpec,
    Ports,
};
use mrvs_core::signal::audio::full_scale_peak_volts;
use mrvs_core::signal::{
    AnalogAudioFormat, AudioBlock, DigitalAudioFormat, Signal, SignalFormat, SignalKind,
};
use mrvs_dsp::noise::uniform;

use super::opt;
use super::settings::{boolean, choice};

pub const ADC_TYPE_ID: &str = "convert.audio_adc";
pub const DAC_TYPE_ID: &str = "convert.audio_dac";

const BITS: &[mrvs_core::module::EnumOption] = &[
    opt("16", "16-bit"),
    opt("20", "20-bit"),
    opt("24", "24-bit"),
];

fn adc_params() -> Vec<ParamSpec> {
    vec![
        choice(
            "bits",
            "Bits",
            "Bits per sample: 16 (CD, DAT, DV), 20 (early studio), 24.",
            "Converter",
            BITS,
            "16",
        ),
        boolean(
            "dither",
            "Dither",
            "Triangular (TPDF) dither of ±1 step before quantising, which turns the \
             quantisation's distortion on quiet signals into a steady hiss, as good converters \
             do.",
            "Converter",
            true,
        ),
    ]
}

pub fn adc_descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: ADC_TYPE_ID,
        name: "Audio ADC",
        category: Category::Converter,
        description: "Analog audio to PCM, as an ideal converter: 0 dBu becomes −18 dBFS (EBU \
                      R68), anything above +18 dBu clips at full scale, and samples are \
                      quantised to the bits set, with or without dither. Same sample rate.",
        params: adc_params(),
        presets: Vec::new(),
        macros: Vec::new(),
        factory: |params: &Params| {
            Ok(Box::new(AudioAdc {
                bits: params.enum_id("bits").parse().unwrap_or(16),
                dither: params.bool("dither"),
                output: None,
            }))
        },
    }
}

pub fn dac_descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: DAC_TYPE_ID,
        name: "Audio DAC",
        category: Category::Converter,
        description: "PCM to analog audio, as an ideal converter: −18 dBFS becomes 0 dBu (EBU \
                      R68), full scale +18 dBu. Same sample rate.",
        params: Vec::new(),
        presets: Vec::new(),
        macros: Vec::new(),
        factory: |_| Ok(Box::new(AudioDac { output: None })),
    }
}

/// Quantises `block` (volts) to `format`: full scale at [`full_scale_peak_volts`], TPDF dither of
/// ±1 step from `rng` per channel if `dither`, clipped to the two's-complement range.
pub fn quantise(
    block: &AudioBlock<AnalogAudioFormat>,
    format: DigitalAudioFormat,
    dither: bool,
    ctx: &Context,
) -> Result<AudioBlock<DigitalAudioFormat>, ModuleError> {
    let lsb = format.lsb();
    let scale = 1.0 / (full_scale_peak_volts() * lsb);
    let (low, high) = (-1.0 / lsb, 1.0 / lsb - 1.0);
    let mut out = AudioBlock::new(format, block.block_index())?;
    for c in 0..block.channel_count() {
        let mut rng = ctx.seeder.rng(block.block_index(), c as u32);
        for (o, v) in out.channel_mut(c).iter_mut().zip(block.channel(c)) {
            let d = if dither {
                f64::from(uniform(&mut rng)) - f64::from(uniform(&mut rng))
            } else {
                0.0
            };
            let steps = libm::round(f64::from(*v) * scale + d).clamp(low, high);
            *o = (steps * lsb) as f32;
        }
    }
    Ok(out)
}

/// `block` (PCM) in volts: full scale at [`full_scale_peak_volts`].
pub fn to_volts(
    block: &AudioBlock<DigitalAudioFormat>,
    format: AnalogAudioFormat,
) -> Result<AudioBlock<AnalogAudioFormat>, ModuleError> {
    let scale = full_scale_peak_volts();
    let mut out = AudioBlock::new(format, block.block_index())?;
    for c in 0..block.channel_count() {
        for (o, s) in out.channel_mut(c).iter_mut().zip(block.channel(c)) {
            *o = (f64::from(*s) * scale) as f32;
        }
    }
    Ok(out)
}

struct AudioAdc {
    bits: u8,
    dither: bool,
    output: Option<DigitalAudioFormat>,
}

impl Module for AudioAdc {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", SignalKind::AnalogAudio)],
            outputs: vec![PortSpec::new("out", SignalKind::DigitalAudio)],
        }
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::AnalogAudio(input)] = inputs else {
            return Err(ModuleError::InvalidInput("one [ANALOG-AUDIO] input".into()));
        };
        let output = DigitalAudioFormat::new(input.clock, self.bits);
        self.output = Some(output);
        Ok(vec![SignalFormat::DigitalAudio(output)])
    }

    fn process(
        &mut self,
        _: usize,
        input: Arc<Signal>,
        out: &mut Outputs,
        ctx: &Context,
    ) -> Result<(), ModuleError> {
        let Signal::AnalogAudio(block) = &*input else {
            return Err(ModuleError::InvalidInput(
                "expected an [ANALOG-AUDIO] block".into(),
            ));
        };
        let format = self.output.expect("configured");
        out.push(
            0,
            Signal::DigitalAudio(quantise(block, format, self.dither, ctx)?),
        );
        Ok(())
    }
}

struct AudioDac {
    output: Option<AnalogAudioFormat>,
}

impl Module for AudioDac {
    fn ports(&self) -> Ports {
        Ports {
            inputs: vec![PortSpec::new("in", SignalKind::DigitalAudio)],
            outputs: vec![PortSpec::new("out", SignalKind::AnalogAudio)],
        }
    }

    fn configure(&mut self, inputs: &[SignalFormat]) -> Result<Vec<SignalFormat>, ModuleError> {
        let [SignalFormat::DigitalAudio(input)] = inputs else {
            return Err(ModuleError::InvalidInput(
                "one [DIGITAL-AUDIO] input".into(),
            ));
        };
        let output = AnalogAudioFormat::new(input.clock);
        self.output = Some(output);
        Ok(vec![SignalFormat::AnalogAudio(output)])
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
        let format = self.output.expect("configured");
        out.push(0, Signal::AnalogAudio(to_volts(block, format)?));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::Rational;
    use mrvs_core::graph::NodeId;
    use mrvs_core::module::{CancelToken, Seeder};
    use mrvs_core::signal::audio::{LINE_UP_DBFS, dbu_to_volts};
    use mrvs_core::signal::{AudioClock, ChannelLayout};

    fn clock() -> AudioClock {
        AudioClock::new(48_000, ChannelLayout::Stereo, Rational::integer(25))
    }

    fn ctx() -> Context {
        Context {
            id: NodeId(3),
            node: 0,
            label: "ADC".into(),
            cancel: CancelToken::new(),
            seeder: Seeder::new(5, NodeId(3)),
        }
    }

    /// A 1 kHz sine at `dbu`, block `k`.
    fn sine(dbu: f64, k: u64) -> AudioBlock<AnalogAudioFormat> {
        let mut b = AudioBlock::new(AnalogAudioFormat::new(clock()), k).unwrap();
        let (first, peak) = (
            b.first_sample(),
            core::f64::consts::SQRT_2 * dbu_to_volts(dbu),
        );
        for c in 0..2 {
            for (i, v) in b.channel_mut(c).iter_mut().enumerate() {
                let t = (first + i as u64) as f64 / 48_000.0;
                *v = (peak * libm::sin(core::f64::consts::TAU * 1000.0 * t)) as f32;
            }
        }
        b
    }

    fn peak(b: &AudioBlock<DigitalAudioFormat>) -> (f32, f32) {
        let c = b.channel(0);
        (
            c.iter().copied().fold(f32::MIN, f32::max),
            c.iter().copied().fold(f32::MAX, f32::min),
        )
    }

    /// EBU R68: 0 dBu comes out at −18 dBFS, and every sample is a whole number of steps.
    #[test]
    fn line_up_is_minus_18_dbfs() {
        let f = DigitalAudioFormat::new(clock(), 16);
        let d = quantise(&sine(0.0, 2), f, false, &ctx()).unwrap();
        let (high, _) = peak(&d);
        let dbfs = 20.0 * libm::log10(f64::from(high));
        assert!((dbfs - LINE_UP_DBFS).abs() < 0.01, "{dbfs}");
        for v in d.channel(0) {
            let steps = f64::from(*v) / f.lsb();
            assert_eq!(steps, libm::round(steps));
        }
        assert_eq!((d.block_index(), d.first_sample()), (2, 3840));
    }

    /// Above +18 dBu the converter clips at full scale (one step short of +1, as two's
    /// complement has it).
    #[test]
    fn full_scale_clips() {
        let f = DigitalAudioFormat::new(clock(), 16);
        let d = quantise(&sine(24.0, 0), f, false, &ctx()).unwrap();
        assert_eq!(peak(&d), ((1.0 - f.lsb()) as f32, -1.0));
    }

    /// Dither on silence is a steady hiss about half a step r.m.s. (TPDF plus the rounding), the
    /// same every run and different from block to block.
    #[test]
    fn dither_is_seeded_hiss() {
        let f = DigitalAudioFormat::new(clock(), 16);
        let silence = AudioBlock::new(AnalogAudioFormat::new(clock()), 4).unwrap();
        let a = quantise(&silence, f, true, &ctx()).unwrap();
        let rms = libm::sqrt(
            a.channel(0)
                .iter()
                .map(|v| (f64::from(*v) / f.lsb()).powi(2))
                .sum::<f64>()
                / a.len() as f64,
        );
        assert!((0.4..0.6).contains(&rms), "{rms} steps");
        assert_eq!(a, quantise(&silence, f, true, &ctx()).unwrap());
        assert_ne!(a.channel(0), a.channel(1));
        let next = AudioBlock::new(AnalogAudioFormat::new(clock()), 5).unwrap();
        assert_ne!(
            a.channel(0)[..100],
            quantise(&next, f, true, &ctx()).unwrap().channel(0)[..100]
        );
        let off = quantise(&silence, f, false, &ctx()).unwrap();
        assert!(off.channel(0).iter().all(|v| *v == 0.0));
    }

    /// The DAC undoes the ADC to within half a step.
    #[test]
    fn round_trip() {
        let f = DigitalAudioFormat::new(clock(), 24);
        let input = sine(6.0, 1);
        let d = quantise(&input, f, false, &ctx()).unwrap();
        let back = to_volts(&d, AnalogAudioFormat::new(clock())).unwrap();
        let step = f.lsb() * full_scale_peak_volts();
        for (a, b) in input.channel(1).iter().zip(back.channel(1)) {
            assert!(f64::from((a - b).abs()) <= 0.5 * step + 1e-9, "{a} {b}");
        }
    }

    /// The modules take their own kind and keep the clock.
    #[test]
    fn modules_configure() {
        let analog = SignalFormat::AnalogAudio(AnalogAudioFormat::new(clock()));
        let mut adc = AudioAdc {
            bits: 20,
            dither: true,
            output: None,
        };
        let out = adc.configure(std::slice::from_ref(&analog)).unwrap();
        assert_eq!(
            out,
            [SignalFormat::DigitalAudio(DigitalAudioFormat::new(
                clock(),
                20
            ))]
        );
        let mut dac = AudioDac { output: None };
        assert_eq!(dac.configure(&out).unwrap(), std::slice::from_ref(&analog));
        assert!(adc.configure(&out).is_err());
        assert!(dac.configure(&[analog]).is_err());
    }
}
