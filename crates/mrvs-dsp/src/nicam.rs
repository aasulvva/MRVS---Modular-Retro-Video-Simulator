//! NICAM near-instantaneous companding (NICAM 728): 14-bit samples sent as 10-bit codes in
//! blocks of 32, each block with a scale factor, after ITU-T J.17 pre-emphasis.
//!
//! Each block is shifted right by the least of 0–4 bits that fits its largest sample into 10
//! bits (two's complement; the dropped bits are discarded, as the coder does), and the decoder
//! shifts back. Quiet blocks keep all 14 bits; loud ones lose up to 4 low bits, under the
//! programme. J.17 is a shelf 18.75 dB deep: insertion loss
//! 10·log10((75 + (ω/3000)²) / (1 + (ω/3000)²)), flat at high frequencies; the decoder undoes
//! it. Samples are amplitudes with 1.0 at full scale.

use crate::emphasis::LinearEmphasis;
use crate::iir::{Cascade, CascadeState};

/// Samples per block.
pub const BLOCK: usize = 32;
/// Bits per sample before and after companding.
pub const SAMPLE_BITS: u32 = 14;
pub const CODE_BITS: u32 = 10;
/// The largest shift (the scale factor's range is 0..=`MAX_SHIFT`).
pub const MAX_SHIFT: u8 = (SAMPLE_BITS - CODE_BITS) as u8;

/// Full scale in 14-bit units.
const FULL_SCALE: f64 = (1 << (SAMPLE_BITS - 1)) as f64;

/// J.17's zero, rad/s, and its depth (√75: 18.75 dB).
const J17_ZERO_RAD_S: f64 = 3000.0;
const J17_DEPTH: f64 = 8.660_254_037_844_386;

/// One coded block: its shift and its codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NicamBlock {
    pub shift: u8,
    pub codes: [i16; BLOCK],
}

/// A sample to 14 bits, rounded and clipped.
pub fn quantise(x: f64) -> i16 {
    let max = FULL_SCALE - 1.0;
    (x * FULL_SCALE).round().clamp(-FULL_SCALE, max) as i16
}

/// Compresses 32 14-bit samples.
pub fn compress(samples: &[i16; BLOCK]) -> NicamBlock {
    let lim = 1i16 << (CODE_BITS - 1);
    let shift = (0..MAX_SHIFT)
        .find(|&k| samples.iter().all(|&s| (-lim..lim).contains(&(s >> k))))
        .unwrap_or(MAX_SHIFT);
    NicamBlock {
        shift,
        codes: samples.map(|s| s >> shift),
    }
}

/// Expands a block back to 14-bit samples.
pub fn expand(block: &NicamBlock) -> [i16; BLOCK] {
    block.codes.map(|c| c << block.shift)
}

/// The NICAM chain at sample rate `fs` (32 kHz on air): J.17, quantisation and companding.
#[derive(Debug, Clone, PartialEq)]
pub struct Nicam {
    pre: Cascade,
    de: Cascade,
}

/// The state of one direction of a [`Nicam`].
#[derive(Debug, Clone, PartialEq)]
pub struct NicamState(CascadeState);

impl Nicam {
    pub fn new(fs: f64) -> Self {
        let (tau, depth_db) = (1.0 / J17_ZERO_RAD_S, crate::math::db(J17_DEPTH));
        Nicam {
            pre: LinearEmphasis::pre(fs, tau, depth_db).cascade().clone(),
            de: LinearEmphasis::de(fs, tau, depth_db).cascade().clone(),
        }
    }

    /// A fresh state for either direction.
    pub fn state(&self) -> NicamState {
        NicamState(self.pre.state())
    }

    /// Encodes whole blocks of `input` (its length a multiple of [`BLOCK`]) onto `blocks`.
    pub fn encode(&self, state: &mut NicamState, input: &[f32], blocks: &mut Vec<NicamBlock>) {
        assert!(
            input.len().is_multiple_of(BLOCK),
            "input must be whole blocks"
        );
        for chunk in input.as_chunks::<BLOCK>().0 {
            let mut samples = [0i16; BLOCK];
            for (s, x) in samples.iter_mut().zip(chunk) {
                let e = self.pre.tick(&mut state.0, f64::from(*x)) / J17_DEPTH;
                *s = quantise(e);
            }
            blocks.push(compress(&samples));
        }
    }

    /// Decodes `blocks` into `output` (`BLOCK` samples each).
    pub fn decode(&self, state: &mut NicamState, blocks: &[NicamBlock], output: &mut [f32]) {
        assert_eq!(
            output.len(),
            blocks.len() * BLOCK,
            "output must hold the blocks"
        );
        for (block, out) in blocks.iter().zip(output.as_chunks_mut::<BLOCK>().0) {
            for (s, o) in expand(block).iter().zip(out) {
                let x = f64::from(*s) / FULL_SCALE * J17_DEPTH;
                *o = self.de.tick(&mut state.0, x) as f32;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::db;
    use crate::response::FrequencyResponse;

    #[test]
    fn blocks_take_the_least_shift_that_fits() {
        let mut s = [0i16; BLOCK];
        assert_eq!(compress(&s).shift, 0);
        s[5] = 511;
        assert_eq!(compress(&s).shift, 0);
        s[5] = 512;
        assert_eq!(compress(&s).shift, 1);
        s[5] = -1024;
        assert_eq!(compress(&s).shift, 1);
        s[5] = -8192;
        let b = compress(&s);
        assert_eq!((b.shift, b.codes[5]), (4, -512));
        s[9] = 8191;
        let b = compress(&s);
        assert_eq!((b.shift, b.codes[9]), (4, 511));
        assert_eq!(expand(&b)[9], 8176);
    }

    #[test]
    fn quiet_blocks_keep_every_bit() {
        let s: [i16; BLOCK] = std::array::from_fn(|i| i as i16 * 31 - 496);
        assert_eq!(expand(&compress(&s)), s);
    }

    #[test]
    fn j17_follows_its_formula() {
        let fs = 32_000.0;
        let n = Nicam::new(fs);
        for f in [50.0, 500.0, 2000.0, 5000.0] {
            let w2 = (2.0 * std::f64::consts::PI * f / J17_ZERO_RAD_S).powi(2);
            let loss = 10.0 * libm::log10((75.0 + w2) / (1.0 + w2));
            let got = n.pre.magnitude_db(f, fs) - db(J17_DEPTH);
            // The bilinear warp moves the curve a little near the top of the band.
            assert!((got + loss).abs() < 0.3, "{f}: {got} vs {}", -loss);
        }
    }
}
