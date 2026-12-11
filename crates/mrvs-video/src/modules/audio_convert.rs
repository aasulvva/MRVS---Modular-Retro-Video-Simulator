//! `convert.audio_adc` and `convert.audio_dac`: ideal converters between `[ANALOG-AUDIO]` and
//! `[DIGITAL-AUDIO]` (#94), at an [`Alignment`] (#202): EBU R68 (0 dBu is −18 dBFS, so full scale
//! is +18 dBu), SMPTE RP155 (+4 dBu is −20 dBFS, full scale +24 dBu) or consumer (full scale
//! 2 V r.m.s.). The ADC clips at full scale and quantises, with TPDF dither if asked; the DAC maps
//! samples back to volts and tags its output with the alignment. Neither filters or resamples:
//! the clock is the same on both sides. A period converter's own faults are #105's.

use std::sync::Arc;

use mrvs_core::module::{
    Category, Context, Module, ModuleDescriptor, ModuleError, Outputs, ParamSpec, Params, PortSpec,
    Ports, Seeder,
};
use mrvs_core::signal::audio::Alignment;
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

const ALIGNMENTS: &[mrvs_core::module::EnumOption] = &[
    opt("ebu_r68", "EBU R68 (−18 dBFS = 0 dBu)"),
    opt("smpte_rp155", "SMPTE RP155 (−20 dBFS = +4 dBu)"),
    opt("consumer", "Consumer (full scale 2 V r.m.s.)"),
];

/// The `alignment` setting of an audio converter: which analog level digital full scale is.
/// Read it with [`alignment`].
pub fn alignment_param() -> ParamSpec {
    alignment_param_as("alignment", "Converter", Alignment::EbuR68)
}

/// An alignment setting under another id and group, with its own default (the video ADC's and
/// DAC's audio, #201). Read it with [`alignment_of`].
pub fn alignment_param_as(id: &'static str, group: &'static str, default: Alignment) -> ParamSpec {
    choice(
        id,
        "Alignment",
        "The level standard: which analog level digital full scale is. EBU R68 (European \
         broadcast): 0 dBu is −18 dBFS, full scale +18 dBu. SMPTE RP155 (North American \
         broadcast): +4 dBu is −20 dBFS, full scale +24 dBu. Consumer: full scale is 2 V r.m.s. \
         (about +8.2 dBu), as a CD or DVD player's output; use it to feed a VHS, Betamax or 8mm \
         deck, whose linear track saturates around +6 dBu: at a broadcast alignment a file \
         mastered near 0 dBFS reaches it 12 dB or more too hot and clips.",
        group,
        ALIGNMENTS,
        default.id(),
    )
}

/// The [`alignment_param`] set in `params` (EBU R68 if it isn't one).
pub fn alignment(params: &Params) -> Alignment {
    alignment_of(params, "alignment")
}

/// The alignment set in `params` under `id` (EBU R68 if it isn't one).
pub fn alignment_of(params: &Params, id: &str) -> Alignment {
    Alignment::from_id(params.enum_id(id)).unwrap_or_default()
}

/// An ADC's audio settings: bits per sample, dither and alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioAdcSpec {
    pub bits: u8,
    pub dither: bool,
    pub alignment: Alignment,
}

impl AudioAdcSpec {
    /// The settings [`adc_audio_params`] put in `params`.
    pub fn from_params(params: &Params) -> AudioAdcSpec {
        AudioAdcSpec {
            bits: params.enum_id("audio_bits").parse().unwrap_or(16),
            dither: params.bool("audio_dither"),
            alignment: alignment_of(params, "audio_alignment"),
        }
    }
}

fn bits_param(id: &'static str, group: &'static str) -> ParamSpec {
    choice(
        id,
        "Bits",
        "Bits per sample: 16 (CD, DAT, DV), 20 (early studio), 24.",
        group,
        BITS,
        "16",
    )
}

fn dither_param(id: &'static str, group: &'static str) -> ParamSpec {
    boolean(
        id,
        "Dither",
        "Triangular (TPDF) dither of ±1 step before quantising, which turns the \
         quantisation's distortion on quiet signals into a steady hiss, as good converters do.",
        group,
        true,
    )
}

/// The Audio ADC's settings under `audio_` ids in `group`, for a video ADC's audio (#201):
/// `audio_bits`, `audio_dither`, `audio_alignment`. Read them with [`AudioAdcSpec::from_params`].
pub fn adc_audio_params(group: &'static str) -> Vec<ParamSpec> {
    vec![
        bits_param("audio_bits", group),
        dither_param("audio_dither", group),
        alignment_param_as("audio_alignment", group, Alignment::EbuR68),
    ]
}

fn adc_params() -> Vec<ParamSpec> {
    vec![
        bits_param("bits", "Converter"),
        dither_param("dither", "Converter"),
        alignment_param(),
    ]
}

pub fn adc_descriptor() -> ModuleDescriptor {
    ModuleDescriptor {
        type_id: ADC_TYPE_ID,
        name: "Audio ADC",
        category: Category::Converter,
        description: "Analog audio to PCM, as an ideal converter at the alignment set (EBU R68: \
                      0 dBu becomes −18 dBFS and anything above +18 dBu clips at full scale; \
                      SMPTE RP155: full scale +24 dBu; consumer: 2 V r.m.s.), with samples \
                      quantised to the bits set, with or without dither. Same sample rate.",
        params: adc_params(),
        presets: Vec::new(),
        macros: Vec::new(),
        factory: |params: &Params| {
            Ok(Box::new(AudioAdc {
                bits: params.enum_id("bits").parse().unwrap_or(16),
                dither: params.bool("dither"),
                alignment: alignment(params),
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
        description: "PCM to analog audio, as an ideal converter at the alignment set (EBU R68: \
                      −18 dBFS becomes 0 dBu, full scale +18 dBu; SMPTE RP155: full scale \
                      +24 dBu; consumer: 2 V r.m.s., as a CD or DVD player). Same sample rate.",
        params: vec![alignment_param()],
        presets: Vec::new(),
        macros: Vec::new(),
        factory: |params: &Params| {
            Ok(Box::new(AudioDac {
                alignment: alignment(params),
                output: None,
            }))
        },
    }
}

/// Quantises `block` (volts) to `format`: full scale at `alignment`'s
/// [`full_scale_peak_volts`](Alignment::full_scale_peak_volts), TPDF dither of ±1 step from
/// `seeder` per channel if `dither`, clipped to the two's-complement range.
pub fn quantise(
    block: &AudioBlock<AnalogAudioFormat>,
    format: DigitalAudioFormat,
    alignment: Alignment,
    dither: bool,
    seeder: &Seeder,
) -> Result<AudioBlock<DigitalAudioFormat>, ModuleError> {
    let lsb = format.lsb();
    let scale = 1.0 / (alignment.full_scale_peak_volts() * lsb);
    let (low, high) = (-1.0 / lsb, 1.0 / lsb - 1.0);
    let mut out = AudioBlock::new(format, block.block_index())?;
    for c in 0..block.channel_count() {
        let mut rng = seeder.rng(block.block_index(), c as u32);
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

/// `block` (PCM) in volts: full scale at `alignment`'s
/// [`full_scale_peak_volts`](Alignment::full_scale_peak_volts).
pub fn to_volts(
    block: &AudioBlock<DigitalAudioFormat>,
    format: AnalogAudioFormat,
    alignment: Alignment,
) -> Result<AudioBlock<AnalogAudioFormat>, ModuleError> {
    let scale = alignment.full_scale_peak_volts();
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
    alignment: Alignment,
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
            Signal::DigitalAudio(quantise(
                block,
                format,
                self.alignment,
                self.dither,
                &ctx.seeder,
            )?),
        );
        Ok(())
    }
}

struct AudioDac {
    alignment: Alignment,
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
        let output = AnalogAudioFormat::new(input.clock).with_alignment(Some(self.alignment));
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
        out.push(
            0,
            Signal::AnalogAudio(to_volts(block, format, self.alignment)?),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::Rational;
    use mrvs_core::graph::NodeId;
    use mrvs_core::signal::audio::{LINE_UP_DBFS, dbu_to_volts};
    use mrvs_core::signal::{AudioClock, ChannelLayout};

    fn clock() -> AudioClock {
        AudioClock::new(48_000, ChannelLayout::Stereo, Rational::integer(25))
    }

    fn seeder() -> Seeder {
        Seeder::new(5, NodeId(3))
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
        let d = quantise(&sine(0.0, 2), f, Alignment::EbuR68, false, &seeder()).unwrap();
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
        let d = quantise(&sine(24.0, 0), f, Alignment::EbuR68, false, &seeder()).unwrap();
        assert_eq!(peak(&d), ((1.0 - f.lsb()) as f32, -1.0));
    }

    /// Dither on silence is a steady hiss about half a step r.m.s. (TPDF plus the rounding), the
    /// same every run and different from block to block.
    #[test]
    fn dither_is_seeded_hiss() {
        let f = DigitalAudioFormat::new(clock(), 16);
        let silence = AudioBlock::new(AnalogAudioFormat::new(clock()), 4).unwrap();
        let a = quantise(&silence, f, Alignment::EbuR68, true, &seeder()).unwrap();
        let rms = libm::sqrt(
            a.channel(0)
                .iter()
                .map(|v| (f64::from(*v) / f.lsb()).powi(2))
                .sum::<f64>()
                / a.len() as f64,
        );
        assert!((0.4..0.6).contains(&rms), "{rms} steps");
        assert_eq!(
            a,
            quantise(&silence, f, Alignment::EbuR68, true, &seeder()).unwrap()
        );
        assert_ne!(a.channel(0), a.channel(1));
        let next = AudioBlock::new(AnalogAudioFormat::new(clock()), 5).unwrap();
        assert_ne!(
            a.channel(0)[..100],
            quantise(&next, f, Alignment::EbuR68, true, &seeder())
                .unwrap()
                .channel(0)[..100]
        );
        let off = quantise(&silence, f, Alignment::EbuR68, false, &seeder()).unwrap();
        assert!(off.channel(0).iter().all(|v| *v == 0.0));
    }

    /// At each alignment, a sine half a dB under its full scale reads −0.5 dBFS.
    #[test]
    fn alignments_set_full_scale() {
        let f = DigitalAudioFormat::new(clock(), 24);
        for a in Alignment::ALL {
            let d = quantise(&sine(a.full_scale_dbu() - 0.5, 0), f, a, false, &seeder()).unwrap();
            let dbfs = 20.0 * libm::log10(f64::from(peak(&d).0));
            assert!((dbfs + 0.5).abs() < 0.01, "{a}: {dbfs}");
        }
    }

    /// At each alignment the DAC undoes the ADC to within half a step.
    #[test]
    fn round_trip() {
        let f = DigitalAudioFormat::new(clock(), 24);
        let input = sine(6.0, 1);
        for a in Alignment::ALL {
            let d = quantise(&input, f, a, false, &seeder()).unwrap();
            let back = to_volts(&d, AnalogAudioFormat::new(clock()), a).unwrap();
            let step = f.lsb() * a.full_scale_peak_volts();
            for (x, y) in input.channel(1).iter().zip(back.channel(1)) {
                assert!(
                    f64::from((x - y).abs()) <= 0.5 * step + 1e-6,
                    "{a}: {x} {y}"
                );
            }
        }
    }

    /// EBU R68 is sample for sample what the converters did before #202, when its full scale
    /// was the only one.
    #[test]
    fn ebu_r68_is_unchanged() {
        let before = core::f64::consts::SQRT_2 * dbu_to_volts(18.0);
        let f = DigitalAudioFormat::new(clock(), 16);
        let input = sine(3.0, 7);
        let d = quantise(&input, f, Alignment::EbuR68, true, &seeder()).unwrap();
        let mut rng = seeder().rng(7, 0);
        for (o, v) in d.channel(0).iter().zip(input.channel(0)) {
            let dither = f64::from(uniform(&mut rng)) - f64::from(uniform(&mut rng));
            let steps = libm::round(f64::from(*v) / (before * f.lsb()) + dither)
                .clamp(-1.0 / f.lsb(), 1.0 / f.lsb() - 1.0);
            assert_eq!(*o, (steps * f.lsb()) as f32);
        }
        let back = to_volts(&d, AnalogAudioFormat::new(clock()), Alignment::EbuR68).unwrap();
        for (o, s) in back.channel(0).iter().zip(d.channel(0)) {
            assert_eq!(*o, (f64::from(*s) * before) as f32);
        }
    }

    /// The parameter defaults to EBU R68, as graphs saved before #202 were.
    #[test]
    fn alignment_defaults_to_ebu_r68() {
        let params = Params::defaults(&dac_descriptor().params);
        assert_eq!(alignment(&params), Alignment::EbuR68);
    }

    /// The modules take their own kind and keep the clock.
    #[test]
    fn modules_configure() {
        let analog = SignalFormat::AnalogAudio(AnalogAudioFormat::new(clock()));
        let mut adc = AudioAdc {
            bits: 20,
            dither: true,
            alignment: Alignment::Consumer,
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
        let mut dac = AudioDac {
            alignment: Alignment::Consumer,
            output: None,
        };
        let tagged = SignalFormat::AnalogAudio(
            AnalogAudioFormat::new(clock()).with_alignment(Some(Alignment::Consumer)),
        );
        assert_eq!(dac.configure(&out).unwrap(), [tagged]);
        assert!(adc.configure(&out).is_err());
        assert!(dac.configure(&[analog]).is_err());
    }
}
