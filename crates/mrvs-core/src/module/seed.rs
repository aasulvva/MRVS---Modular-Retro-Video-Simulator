//! Deterministic randomness for modules.
//!
//! Every random process (noise, dropouts, jitter) draws from an [`Rng`] made by the node's
//! [`Seeder`] (`ctx.seeder`). A generator is derived from the pipeline seed, the node's stable
//! id, a stream tag, the field index and the line index, so:
//! - the same pipeline file and seed give the same output on any machine;
//! - lines processed in parallel each get their own generator, so the output does not depend
//!   on thread scheduling;
//! - adding, removing or reordering *other* nodes does not change a node's randomness.
//!
//! The derivation below is part of the output contract: changing it (or upgrading `rand_pcg`
//! to a version with different output) changes every render, and the golden tests fail.

use rand_pcg::rand_core::SeedableRng;

use crate::graph::NodeId;

/// The random generator modules use. Use it through the `rand::RngExt` trait (and `rand_distr`
/// for distributions).
pub type Rng = rand_pcg::Pcg64Mcg;

/// Makes the random generators of one node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Seeder {
    pipeline_seed: u64,
    node: NodeId,
    stream: u32,
}

/// Distinguishes [`Seeder::field_rng`] from every line index (which are `u32`).
const WHOLE_FIELD: u64 = 1 << 32;

impl Seeder {
    pub const fn new(pipeline_seed: u64, node: NodeId) -> Self {
        Seeder {
            pipeline_seed,
            node,
            stream: 0,
        }
    }

    /// An independent seeder for a different random process in the same module, for example
    /// `stream(1)` for dropouts next to the default stream 0 for noise.
    pub const fn stream(self, tag: u32) -> Self {
        Seeder {
            stream: tag,
            ..self
        }
    }

    /// The generator for one line of one field (or progressive frame). `field` counts fields
    /// from the start of the stream (see `AnalogField::field_index`).
    pub fn rng(&self, field: u64, line: u32) -> Rng {
        self.make(field, u64::from(line))
    }

    /// The generator for per-field decisions, such as where dropouts start. Independent of every
    /// line generator of the same field.
    pub fn field_rng(&self, field: u64) -> Rng {
        self.make(field, WHOLE_FIELD)
    }

    fn make(&self, field: u64, line: u64) -> Rng {
        let mut h = splitmix64(self.pipeline_seed);
        for v in [u64::from(self.node.0), u64::from(self.stream), field, line] {
            h = splitmix64(h ^ v);
        }
        let lo = splitmix64(h);
        let hi = splitmix64(lo);
        let mut seed = [0u8; 16];
        seed[..8].copy_from_slice(&lo.to_le_bytes());
        seed[8..].copy_from_slice(&hi.to_le_bytes());
        Rng::from_seed(seed)
    }
}

/// The SplitMix64 finaliser (Steele, Lea and Flood 2014): a fixed, well-mixed 64-bit hash step.
const fn splitmix64(x: u64) -> u64 {
    let mut z = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand_pcg::rand_core::Rng as _;

    fn first(mut rng: Rng) -> u64 {
        rng.next_u64()
    }

    #[test]
    fn golden_values() {
        // Locks the derivation and the generator. If this fails, every render has changed.
        let s = Seeder::new(1234, NodeId(3));
        let got = [
            first(s.rng(0, 0)),
            first(s.rng(7, 100)),
            first(s.field_rng(7)),
            first(s.stream(1).rng(7, 100)),
            first(Seeder::new(0, NodeId(0)).rng(0, 0)),
        ];
        assert_eq!(got, GOLDEN, "{got:#x?}");
    }

    const GOLDEN: [u64; 5] = [
        0x1414_0e45_82cc_4c1f,
        0xcffe_1f6e_2c24_713b,
        0x9620_976f_fb64_4151,
        0x736a_f0d9_7cc8_068c,
        0x3ecb_e308_4c68_900e,
    ];

    #[test]
    fn every_input_matters() {
        let base = Seeder::new(42, NodeId(1));
        let reference = first(base.rng(5, 10));
        assert_eq!(reference, first(base.rng(5, 10)), "reproducible");
        for other in [
            Seeder::new(43, NodeId(1)).rng(5, 10),
            Seeder::new(42, NodeId(2)).rng(5, 10),
            base.stream(1).rng(5, 10),
            base.rng(6, 10),
            base.rng(5, 11),
            base.field_rng(5),
        ] {
            assert_ne!(reference, first(other));
        }
        assert_ne!(first(base.field_rng(5)), first(base.field_rng(6)));
    }
}
