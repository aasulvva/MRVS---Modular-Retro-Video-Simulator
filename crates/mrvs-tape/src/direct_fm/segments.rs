//! Segmented recording (quadruplex): the heads take turns every few lines, each with its own gain,
//! response and timing, so the picture is played back in bands.

use mrvs_core::module::Seeder;
use mrvs_dsp::fir::Fir;
use mrvs_dsp::noise::gaussian_pair;

use super::HeadMatch;
use crate::track::channel::{head_fir, read};
use crate::track::impair::CLOG_GAIN;
use crate::track::{HeadModel, Lines};

/// The seeder stream of the heads' mismatch ("TH").
const HEADS_STREAM: u32 = 0x5448;

/// How far the RF dips at the switch transient (−20 dB): the switcher hands over between two
/// heads that both read, so the carrier dips but doesn't go (a hole would spin the FM
/// demodulator's phase into sync-like spikes).
const TRANSIENT_DEPTH: f64 = 0.1;

/// One head of a segmented machine, as drawn for this tape copy.
struct Head {
    read: Fir,
    gain: f32,
    timing_s: f64,
}

pub(super) struct Segments {
    lines_per_segment: f64,
    heads: u8,
    /// The switch transient, as RF samples of the line before each segment (in its front
    /// porch).
    transient: Option<std::ops::Range<usize>>,
    /// The nominal head, worn as the condition says.
    worn: HeadModel,
    writing_speed_m_s: f64,
    fs: f64,
    matching: HeadMatch,
    /// Each head's response, gain and timing: drawn on the first field (the seeder comes with
    /// the fields), the same for the whole tape.
    drawn: Option<Vec<Head>>,
}

impl Segments {
    pub fn new(
        heads: u8,
        lines_per_segment: f64,
        transient: Option<std::ops::Range<usize>>,
        worn: HeadModel,
        writing_speed_m_s: f64,
        fs: f64,
        matching: &HeadMatch,
    ) -> Segments {
        Segments {
            lines_per_segment,
            heads: heads.max(1),
            transient,
            worn,
            writing_speed_m_s,
            fs,
            matching: matching.clone(),
            drawn: None,
        }
    }

    /// The segment absolute line `abs` is in.
    fn segment(&self, abs: u64) -> u64 {
        (abs as f64 / self.lines_per_segment) as u64
    }

    /// The first line of segment `k`.
    fn start(&self, k: u64) -> u64 {
        libm::ceil(k as f64 * self.lines_per_segment) as u64
    }

    /// The head that reads absolute line `abs`.
    fn head(&self, abs: u64) -> usize {
        (self.segment(abs) % u64::from(self.heads)) as usize
    }

    /// Draws the heads' mismatch, once: Gaussians of the nominal spreads times `mismatch`.
    pub fn draw(&mut self, seeder: &Seeder, generation_tag: u32) {
        if self.drawn.is_some() {
            return;
        }
        // Fixed for the whole tape: a generator no field uses.
        let mut rng = seeder
            .stream(HEADS_STREAM | generation_tag)
            .field_rng(u64::MAX);
        let m = &self.matching;
        let k = m.mismatch;
        let heads = (0..self.heads)
            .map(|_| {
                let (g, s) = gaussian_pair(&mut rng);
                let (t, _) = gaussian_pair(&mut rng);
                let head = HeadModel {
                    spacing_um: (self.worn.spacing_um + k * m.spacing_um * f64::from(s)).max(0.0),
                    ..self.worn.clone()
                };
                Head {
                    read: head_fir(self.fs, &head, self.writing_speed_m_s),
                    gain: libm::pow(10.0, k * m.gain_db * f64::from(g) / 20.0) as f32,
                    timing_s: k * m.timing_ns * 1e-9 * f64::from(t),
                }
            })
            .collect();
        self.drawn = Some(heads);
    }

    /// What the heads read of the field's RF, each line through its own head: the head's
    /// response and gain (`clogged`: head 1 reads next to nothing), the scallop across each pass,
    /// and the switch transients (a dip in the RF: with noise, a noise burst in the porch).
    pub fn read(&self, lines: &Lines, rf: &[f32], clogged: bool) -> Vec<f32> {
        let drawn = self.drawn.as_ref().expect("the heads are drawn first");
        let spl = lines.spl;
        let count = lines.count();
        let of_line: Vec<usize> = (0..count).map(|n| self.head(lines.abs(n))).collect();
        let mut out = vec![0.0; rf.len()];
        for (h, head) in drawn.iter().enumerate() {
            if !of_line.contains(&h) {
                continue;
            }
            let y = read(&head.read, rf);
            let gain = head.gain * if clogged && h == 1 { CLOG_GAIN } else { 1.0 };
            for (n, _) in of_line.iter().enumerate().filter(|(_, k)| **k == h) {
                let r = n * spl..(n + 1) * spl;
                out[r.clone()]
                    .iter_mut()
                    .zip(&y[r])
                    .for_each(|(o, v)| *o = gain * v);
            }
        }
        let scallop = self.matching.scallop_db;
        if scallop != 0.0 {
            // The RF falls by `scallop` dB towards both ends of each pass.
            for n in 0..count {
                let abs = lines.abs(n);
                let k = self.segment(abs);
                let (from, to) = (self.start(k), self.start(k + 1));
                let len = (to.saturating_sub(from)).max(1) as f64;
                let line = &mut out[n * spl..(n + 1) * spl];
                for (i, o) in line.iter_mut().enumerate() {
                    let u = ((abs - from) as f64 + i as f64 / spl as f64) / len;
                    let db = -scallop * (2.0 * u - 1.0) * (2.0 * u - 1.0);
                    *o *= libm::pow(10.0, db / 20.0) as f32;
                }
            }
        }
        if let Some(t) = &self.transient {
            // A raised-cosine dip over the transient.
            let width = t.len() as f64;
            let dip: Vec<f32> = (0..t.len())
                .map(|i| {
                    let w =
                        0.5 - 0.5 * libm::cos(core::f64::consts::TAU * (i as f64 + 0.5) / width);
                    (1.0 - (1.0 - TRANSIENT_DEPTH) * w) as f32
                })
                .collect();
            for n in 0..count {
                let abs = lines.abs(n);
                if self.segment(abs + 1) != self.segment(abs) {
                    out[n * spl + t.start..n * spl + t.end]
                        .iter_mut()
                        .zip(&dip)
                        .for_each(|(o, g)| *o *= g);
                }
            }
        }
        out
    }

    /// Adds each line's head timing to the field's timing error.
    pub fn retime(&self, lines: &Lines, timing_s: &mut [f64]) {
        let drawn = self.drawn.as_ref().expect("the heads are drawn first");
        for (n, t) in timing_s.iter_mut().enumerate() {
            *t += drawn[self.head(lines.abs(n))].timing_s;
        }
    }

    /// The neighbouring track of each sample: the RF a pass earlier (`previous`, the field
    /// before, for the first segment's worth; silence on the first field).
    pub fn neighbour(&self, previous: Option<&[f32]>, rf: &[f32], spl: usize) -> Vec<f32> {
        let shift = ((self.lines_per_segment * spl as f64).round() as usize).min(rf.len());
        let mut out = vec![0.0; rf.len()];
        if let Some(p) = previous {
            let take = shift.min(p.len());
            out[shift - take..shift].copy_from_slice(&p[p.len() - take..]);
        }
        out[shift..].copy_from_slice(&rf[..rf.len() - shift]);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad(lines_per_segment: f64) -> Segments {
        let head = HeadModel {
            gap_um: 0.6,
            spacing_um: 0.03,
            azimuth_deg: 0.0,
            eq_max_db: 12.0,
            wear_scale: 1.0,
        };
        Segments::new(
            4,
            lines_per_segment,
            None,
            head,
            40.0,
            54e6,
            &HeadMatch::default(),
        )
    }

    #[test]
    fn heads_take_turns() {
        let s = quad(15.625);
        // Segment 1 is 15.625..31.25: lines 16 to 31.
        assert_eq!(
            (s.head(15), s.head(16), s.head(31), s.head(32)),
            (0, 1, 1, 2)
        );
        assert_eq!((s.start(1), s.start(2)), (16, 32));
        assert_eq!(s.head(64), 0);
    }

    #[test]
    fn neighbour_is_a_pass_earlier() {
        let s = quad(2.0);
        let spl = 3;
        let previous: Vec<f32> = (0..12).map(|v| -(v as f32)).collect();
        let rf: Vec<f32> = (0..12).map(|v| v as f32).collect();
        let n = s.neighbour(Some(&previous), &rf, spl);
        assert_eq!(&n[..6], &previous[6..]);
        assert_eq!(&n[6..], &rf[..6]);
        let first = s.neighbour(None, &rf, spl);
        assert!(first[..6].iter().all(|v| *v == 0.0));
    }
}
