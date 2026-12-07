//! Frame-rate conversion and interlacing: which source pictures make each output frame.
//!
//! The source is a sequence of **pictures**: whole frames, or fields for interlaced material
//! (field 0 is the one captured first). Each output frame is made of **parts**: the whole frame
//! (progressive output), or its two fields in temporal order (interlaced output). Every part is a
//! weighted sum of source pictures, which the converter scales onto the part's rows.
//!
//! An output frame or field stands for the interval it is displayed in, and takes the source
//! picture covering that interval's **midpoint**. All times are exact rationals.

use mrvs_core::Rational;
use mrvs_core::signal::{Parity, Scan};

/// How output frames are made from source frames at another rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RateMode {
    /// Whole source frames are repeated or dropped. Both fields of an interlaced output frame
    /// come from the same instant; interlaced sources keep their own two fields.
    #[default]
    DropDup,
    /// Neighbouring source frames are mixed in proportion to time (field blending, as 1980s
    /// standards converters did).
    Blend,
    /// Each output field (or frame) takes the source picture at its own time: 2:3 pulldown for
    /// 23.976p → 59.94i, 2:2 for 25p → 50i, and field-accurate motion from interlaced sources.
    /// Progressive output from interlaced material takes one field per frame (bob).
    PerField,
    /// Each output field (or frame) mixes the two source pictures (fields of interlaced
    /// material) either side of its own time, in proportion to time: the field-based
    /// interpolation of 1980s electronic standards converters, which leaves a double image on
    /// motion. A neighbour of the other parity is interpolated onto the output's rows.
    FieldBlend,
    /// Every source frame is kept and played at the output's rate, faster or slower (PAL
    /// speed-up of film, 24 → 25): output frame `m` is source frame `m`. The converter treats
    /// the source as if it ran at the output's rate, so the parts are drop/repeat's at equal
    /// rates.
    Speed,
}

impl RateMode {
    /// The rate the source's frames are timed at: their own, or the output's when sped.
    pub fn source_rate(self, source: Rational, output: Rational) -> Rational {
        if self == RateMode::Speed {
            output
        } else {
            source
        }
    }
}

/// A source picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Pic {
    /// A whole frame.
    Frame(u64),
    /// Field `field` (0 = first in time) of frame `frame`.
    Field { frame: u64, field: u8 },
}

impl Pic {
    pub fn frame(self) -> u64 {
        match self {
            Pic::Frame(k) | Pic::Field { frame: k, .. } => k,
        }
    }

    /// The same picture, moved to frame `k` (for clamping at the end of the source).
    pub fn at(self, k: u64) -> Pic {
        match self {
            Pic::Frame(_) => Pic::Frame(k),
            Pic::Field { field, .. } => Pic::Field { frame: k, field },
        }
    }
}

/// One part of an output frame.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    /// The output rows it fills: all of them, or one field.
    pub parity: Option<Parity>,
    /// Source pictures and their weights (summing to one).
    pub sources: Vec<(Pic, f64)>,
}

/// The rates and scans on both sides of a conversion.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Timing {
    pub in_rate: Rational,
    pub in_scan: Scan,
    pub out_rate: Rational,
    pub out_scan: Scan,
    pub mode: RateMode,
}

/// `floor(n · a / b)` for rationals, exactly.
fn floor_scaled(n: i128, a: Rational, b: Rational) -> i128 {
    let num = n * i128::from(a.num()) * i128::from(b.den());
    let den = i128::from(a.den()) * i128::from(b.num());
    num.div_euclid(den)
}

/// Where output unit `n` falls among the source's pictures, at `out_units` units per output
/// frame and `in_units` pictures per source frame: the picture `k` before it and how far it is
/// towards the next, linear in time between picture midpoints. Before the first midpoint it is
/// the first picture.
fn bracket(t: &Timing, n: u64, out_units: i128, in_units: i128) -> (u64, f64) {
    // Position n + ½ in output units is x + ½ in source pictures.
    let num =
        (2 * n as i128 + 1) * in_units * i128::from(t.in_rate.num()) * i128::from(t.out_rate.den());
    let den = 2 * out_units * i128::from(t.in_rate.den()) * i128::from(t.out_rate.num());
    // x = num/den − ½
    let x2 = 2 * num - den; // 2·den·x
    let k = x2.div_euclid(2 * den);
    if k < 0 {
        return (0, 0.0);
    }
    let frac = (x2.rem_euclid(2 * den)) as f64 / (2 * den) as f64;
    (k as u64, frac)
}

impl Timing {
    /// Whether output frames are source frames one for one.
    pub fn is_identity(&self) -> bool {
        self.in_rate == self.out_rate && self.in_scan == self.out_scan
    }

    /// The source frame whose interval covers time `(2n + 1) / (2 · units_per_second)`: the
    /// midpoint of output unit `n` at `units` units per output frame.
    fn frame_at(&self, n: u64, units: i128) -> u64 {
        // (n + ½) / (units · out) · in = (2n + 1) · in / (2 · units · out)
        let twice = Rational::new(2 * units as i64, 1).mul(self.out_rate);
        floor_scaled(2 * n as i128 + 1, self.in_rate, twice).max(0) as u64
    }

    /// The source field (counting both fields of every frame) covering output unit `n`'s
    /// midpoint.
    fn field_at(&self, n: u64, units: i128) -> Pic {
        let twice = Rational::new(2 * units as i64, 1).mul(self.out_rate);
        let q = floor_scaled(
            2 * n as i128 + 1,
            self.in_rate.mul(Rational::integer(2)),
            twice,
        )
        .max(0) as u64;
        Pic::Field {
            frame: q / 2,
            field: (q % 2) as u8,
        }
    }

    /// The parts of output frame `m`, in temporal order.
    pub fn parts(&self, m: u64) -> Vec<Part> {
        let out_fields = match self.out_scan {
            Scan::Progressive => None,
            Scan::Interlaced(order) => {
                let first = order.first();
                let second = if first == Parity::Top {
                    Parity::Bottom
                } else {
                    Parity::Top
                };
                Some([first, second])
            }
        };
        let in_interlaced = matches!(self.in_scan, Scan::Interlaced(_));
        let single = |pic| vec![(pic, 1.0)];
        match self.mode {
            RateMode::DropDup | RateMode::Blend | RateMode::Speed => {
                let sources = |field: Option<u8>| -> Vec<(Pic, f64)> {
                    let pic = |k| match field {
                        Some(f) if in_interlaced => Pic::Field { frame: k, field: f },
                        _ => Pic::Frame(k),
                    };
                    if self.mode != RateMode::Blend {
                        return single(pic(self.frame_at(m, 1)));
                    }
                    let (k, frac) = bracket(self, m, 1, 1);
                    if frac == 0.0 {
                        single(pic(k))
                    } else {
                        vec![(pic(k), 1.0 - frac), (pic(k + 1), frac)]
                    }
                };
                match out_fields {
                    None => vec![Part {
                        parity: None,
                        sources: sources(None),
                    }],
                    Some(parities) => parities
                        .iter()
                        .enumerate()
                        .map(|(f, &p)| Part {
                            parity: Some(p),
                            sources: sources(Some(f as u8)),
                        })
                        .collect(),
                }
            }
            RateMode::FieldBlend => {
                let in_units = if in_interlaced { 2 } else { 1 };
                let pic = |q: u64| {
                    if in_interlaced {
                        Pic::Field {
                            frame: q / 2,
                            field: (q % 2) as u8,
                        }
                    } else {
                        Pic::Frame(q)
                    }
                };
                let sources = |n: u64, out_units: i128| {
                    let (k, frac) = bracket(self, n, out_units, in_units);
                    if frac == 0.0 {
                        single(pic(k))
                    } else {
                        vec![(pic(k), 1.0 - frac), (pic(k + 1), frac)]
                    }
                };
                match out_fields {
                    None => vec![Part {
                        parity: None,
                        sources: sources(m, 1),
                    }],
                    Some(parities) => parities
                        .iter()
                        .enumerate()
                        .map(|(f, &p)| Part {
                            parity: Some(p),
                            sources: sources(2 * m + f as u64, 2),
                        })
                        .collect(),
                }
            }
            RateMode::PerField => match out_fields {
                None => {
                    let pic = if in_interlaced {
                        self.field_at(m, 1)
                    } else {
                        Pic::Frame(self.frame_at(m, 1))
                    };
                    vec![Part {
                        parity: None,
                        sources: single(pic),
                    }]
                }
                Some(parities) => parities
                    .iter()
                    .enumerate()
                    .map(|(f, &p)| {
                        let n = 2 * m + f as u64;
                        let pic = if in_interlaced {
                            self.field_at(n, 2)
                        } else {
                            Pic::Frame(self.frame_at(n, 2))
                        };
                        Part {
                            parity: Some(p),
                            sources: single(pic),
                        }
                    })
                    .collect(),
            },
        }
    }

    /// How many output frames `n_in` source frames make: those whose midpoint falls inside the
    /// source's running time.
    pub fn output_count(&self, n_in: u64) -> u64 {
        if self.is_identity() {
            return n_in;
        }
        // m + ½ < n_in · out / in  ⇔  2m + 1 < 2 · n_in · out / in
        let num =
            2 * i128::from(n_in) * i128::from(self.out_rate.num()) * i128::from(self.in_rate.den());
        let den = i128::from(self.out_rate.den()) * i128::from(self.in_rate.num());
        // Largest odd 2m + 1 strictly below num/den.
        let limit = (num + den - 1).div_euclid(den); // ceil
        ((limit - 1).div_euclid(2) + 1).max(0) as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::signal::FieldOrder;

    const P: Scan = Scan::Progressive;
    const TFF: Scan = Scan::Interlaced(FieldOrder::Tff);
    const BFF: Scan = Scan::Interlaced(FieldOrder::Bff);

    fn timing(
        in_rate: Rational,
        in_scan: Scan,
        out_rate: Rational,
        out_scan: Scan,
        mode: RateMode,
    ) -> Timing {
        Timing {
            in_rate,
            in_scan,
            out_rate,
            out_scan,
            mode,
        }
    }

    fn frames_of(parts: &[Part]) -> Vec<u64> {
        parts.iter().map(|p| p.sources[0].0.frame()).collect()
    }

    #[test]
    fn pulldown_is_2_3() {
        let t = timing(
            Rational::NTSC_FILM,
            P,
            Rational::NTSC_FRAME,
            BFF,
            RateMode::PerField,
        );
        let fields: Vec<u64> = (0..5).flat_map(|m| frames_of(&t.parts(m))).collect();
        // A A B B B C C D D D
        assert_eq!(fields, [0, 0, 1, 1, 1, 2, 2, 3, 3, 3]);
        let parts = t.parts(0);
        assert_eq!(parts[0].parity, Some(Parity::Bottom));
        assert_eq!(parts[1].parity, Some(Parity::Top));
        // 4 film frames become 5 video frames.
        assert_eq!(t.output_count(4), 5);
        assert_eq!(t.output_count(24000), 30000);
    }

    #[test]
    fn drop_dup_keeps_running_time() {
        let t = timing(
            Rational::integer(25),
            P,
            Rational::NTSC_FRAME,
            P,
            RateMode::DropDup,
        );
        let n = t.output_count(250);
        // 10 s at 25 fps is 299.7 frames at 29.97: frames 0 … 299 have their midpoints inside.
        assert_eq!(n, 300);
        let used: Vec<u64> = (0..n).map(|m| frames_of(&t.parts(m))[0]).collect();
        assert!(used.windows(2).all(|w| w[1] == w[0] || w[1] == w[0] + 1));
        assert_eq!(*used.last().unwrap(), 249);
        // Every source frame is used; the extra 50 are repeats.
        let distinct = used.iter().collect::<std::collections::BTreeSet<_>>().len();
        assert_eq!(distinct, 250);
    }

    #[test]
    fn same_rate_is_one_for_one() {
        for mode in [
            RateMode::DropDup,
            RateMode::Blend,
            RateMode::PerField,
            RateMode::FieldBlend,
        ] {
            let t = timing(Rational::integer(25), TFF, Rational::integer(25), TFF, mode);
            for m in 0..10 {
                let parts = t.parts(m);
                assert_eq!(parts.len(), 2);
                for (f, part) in parts.iter().enumerate() {
                    assert_eq!(
                        part.sources,
                        vec![(
                            Pic::Field {
                                frame: m,
                                field: f as u8
                            },
                            1.0
                        )],
                        "{mode:?}"
                    );
                }
            }
            assert_eq!(t.output_count(10), 10);
        }
    }

    #[test]
    fn blend_weights_follow_time() {
        // 50p → 25p is exact: each output frame sits midway between two source frames.
        let t = timing(
            Rational::integer(50),
            P,
            Rational::integer(25),
            P,
            RateMode::Blend,
        );
        assert_eq!(
            t.parts(3)[0].sources,
            vec![(Pic::Frame(6), 0.5), (Pic::Frame(7), 0.5)]
        );
        // 24 → 25: weights move by 1/25 per frame.
        let t = timing(
            Rational::integer(24),
            P,
            Rational::integer(25),
            P,
            RateMode::Blend,
        );
        let s = &t.parts(5)[0].sources;
        // Output 5's midpoint is 5.5/25 s = 5.28 source frames, so x = 4.78.
        assert_eq!(s[0].0, Pic::Frame(4));
        assert!((s[1].1 - 0.78).abs() < 1e-12, "{s:?}");
    }

    #[test]
    fn field_blend_mixes_neighbouring_fields() {
        // 50i → 59.94i: output field n sits at x = (n + ½)·50/59.94 − ½ source fields.
        let t = timing(
            Rational::integer(25),
            TFF,
            Rational::NTSC_FRAME,
            BFF,
            RateMode::FieldBlend,
        );
        for n in 0..40u64 {
            let part = &t.parts(n / 2)[(n % 2) as usize];
            let x = (n as f64 + 0.5) * 50.0 / (60000.0 / 1001.0) - 0.5;
            if x < 0.0 {
                // Before the first field's midpoint: the first field.
                assert_eq!(part.sources, vec![(Pic::Field { frame: 0, field: 0 }, 1.0)]);
                continue;
            }
            let k = x.floor() as u64;
            let frac = x - x.floor();
            let field = |q: u64| Pic::Field {
                frame: q / 2,
                field: (q % 2) as u8,
            };
            assert_eq!(part.sources[0].0, field(k), "{n}");
            assert!((part.sources[0].1 - (1.0 - frac)).abs() < 1e-9, "{n}");
            if frac > 0.0 {
                assert_eq!(part.sources[1].0, field(k + 1));
            }
        }
        // The same running time as the other modes.
        let per_field = Timing {
            mode: RateMode::PerField,
            ..t
        };
        assert_eq!(t.output_count(250), per_field.output_count(250));
        assert_eq!(t.output_count(250), 300);
        // Progressive in and out: frames.
        let t = timing(
            Rational::integer(50),
            P,
            Rational::integer(25),
            P,
            RateMode::FieldBlend,
        );
        assert_eq!(
            t.parts(3)[0].sources,
            vec![(Pic::Frame(6), 0.5), (Pic::Frame(7), 0.5)]
        );
    }

    #[test]
    fn field_order_change_and_bob() {
        // TFF → BFF at the same rate: the output's first (bottom) field takes the source's first
        // field (top), so motion stays in order.
        let t = timing(
            Rational::integer(25),
            TFF,
            Rational::integer(25),
            BFF,
            RateMode::DropDup,
        );
        let parts = t.parts(0);
        assert_eq!(parts[0].parity, Some(Parity::Bottom));
        assert_eq!(parts[0].sources[0].0, Pic::Field { frame: 0, field: 0 });
        // 50i → 50p per field: one field per output frame.
        let t = timing(
            Rational::integer(25),
            TFF,
            Rational::integer(50),
            P,
            RateMode::PerField,
        );
        let pics: Vec<Pic> = (0..4).map(|m| t.parts(m)[0].sources[0].0).collect();
        assert_eq!(
            pics,
            [
                Pic::Field { frame: 0, field: 0 },
                Pic::Field { frame: 0, field: 1 },
                Pic::Field { frame: 1, field: 0 },
                Pic::Field { frame: 1, field: 1 },
            ]
        );
        // Progressive → interlaced drop/dup: both fields from one frame.
        let t = timing(
            Rational::integer(25),
            P,
            Rational::integer(25),
            TFF,
            RateMode::DropDup,
        );
        assert_eq!(frames_of(&t.parts(7)), [7, 7]);
        assert_eq!(t.parts(7)[0].sources[0].0, Pic::Frame(7));
    }

    /// Speed keeps every frame, whatever the rates: 24 → 25 and 25 → 23.976.
    #[test]
    fn speed_keeps_every_frame() {
        for (from, to) in [
            (Rational::integer(24), Rational::integer(25)),
            (Rational::integer(25), Rational::new(24_000, 1001)),
        ] {
            let t = Timing {
                in_rate: RateMode::Speed.source_rate(from, to),
                in_scan: P,
                out_rate: to,
                out_scan: TFF,
                mode: RateMode::Speed,
            };
            assert_eq!(t.output_count(1000), 1000);
            for m in [0, 1, 7, 999] {
                assert_eq!(frames_of(&t.parts(m)), [m, m]);
            }
        }
    }
}
