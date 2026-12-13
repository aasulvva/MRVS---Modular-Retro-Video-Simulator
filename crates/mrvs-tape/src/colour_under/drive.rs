//! The deck's sound in the picture's AFM tones (#100): each Hi-Fi / AFM carrier's deviation from
//! a generation's record side ([`crate::hifi_audio::HiFiAudio::modulation`]), kept as the phase
//! it builds up, so the tones the video RF carries are the audio's real FM.
//!
//! The deviation is held over each audio sample, so its phase is a straight line between the
//! samples' starts: the recorder reads it at each RF sample's time by linear interpolation.
//! A generation's sound runs behind the source by the earlier generations' latency (the deck's
//! output is lined up only at the end), so it is read that far ahead: the picture carries the
//! sound recorded with it.

use crate::hifi_audio::Modulation;

/// One generation's drive (see the module docs).
#[derive(Debug, Clone)]
pub struct ToneDrive {
    /// The audio rate, Hz.
    fs: f64,
    /// How far this generation's sound runs behind the source, in its samples.
    lead: u64,
    /// The sample `phase[c][0]` is at.
    first: u64,
    /// Per carrier: the phase deviation at the start of each sample from `first` on, turns, one
    /// past the last sample pushed (its end).
    phase: Vec<Vec<f64>>,
}

impl ToneDrive {
    /// A drive at audio rate `fs`, reading `lead` samples ahead (see the module docs).
    pub fn new(fs: f64, lead: u64) -> ToneDrive {
        ToneDrive {
            fs,
            lead,
            first: 0,
            phase: Vec::new(),
        }
    }

    /// Adds the record side's next block. A block that doesn't follow on starts the phase
    /// again (from 0).
    pub fn push(&mut self, m: &Modulation) {
        let len = m.hz.first().map_or(0, Vec::len);
        if self.phase.len() != m.hz.len() || self.end() != Some(m.first_sample) {
            self.first = m.first_sample;
            self.phase = vec![vec![0.0]; m.hz.len()];
        }
        let dt = 1.0 / self.fs;
        for (phase, hz) in self.phase.iter_mut().zip(&m.hz) {
            debug_assert_eq!(hz.len(), len, "carriers of one length");
            phase.reserve(hz.len());
            let mut acc = *phase.last().expect("the start");
            for &h in hz {
                acc += f64::from(h) * dt;
                phase.push(acc);
            }
        }
    }

    /// The sample after the last pushed (`None`: nothing pushed yet).
    fn end(&self) -> Option<u64> {
        self.phase.first().map(|p| self.first + p.len() as u64 - 1)
    }

    /// Whether the drive has carrier `c`.
    pub fn carries(&self, c: usize) -> bool {
        c < self.phase.len()
    }

    /// The position of time `t` (s, from the stream's start) in the drive's samples.
    #[inline]
    fn position(&self, t: f64) -> f64 {
        t * self.fs + self.lead as f64
    }

    /// Whether the drive reaches time `t` (s): the picture up to `t` can be recorded.
    pub fn covers(&self, t: f64) -> bool {
        self.end().is_some_and(|end| self.position(t) <= end as f64)
    }

    /// Carrier `c`'s phase deviation at time `t` (s), turns; held at its ends outside what has
    /// been pushed.
    #[inline]
    pub fn turns(&self, c: usize, t: f64) -> f64 {
        let phase = &self.phase[c];
        let pos = self.position(t) - self.first as f64;
        if pos <= 0.0 {
            return phase[0];
        }
        let k = pos as usize;
        if k + 1 >= phase.len() {
            return phase[phase.len() - 1];
        }
        let frac = pos - k as f64;
        phase[k] + (phase[k + 1] - phase[k]) * frac
    }

    /// Drops what lies before time `t` (s): the picture before it has been recorded.
    pub fn drop_before(&mut self, t: f64) {
        let Some(len) = self.phase.first().map(Vec::len) else {
            return;
        };
        let pos = self.position(t) - self.first as f64;
        // A sample's margin, and the end always kept.
        let k = ((pos - 1.0).max(0.0) as usize).min(len - 1);
        if k > 0 {
            for p in &mut self.phase {
                p.drain(..k);
            }
            self.first += k as u64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(first: u64, hz: &[f32]) -> Modulation {
        Modulation {
            first_sample: first,
            hz: vec![hz.to_vec()],
        }
    }

    #[test]
    fn the_phase_is_the_deviation_integrated_and_read_between_samples() {
        let mut d = ToneDrive::new(1000.0, 0);
        d.push(&block(10, &[100.0, 100.0]));
        d.push(&block(12, &[-200.0]));
        // 100 Hz for 1 ms is 0.1 turn.
        assert!((d.turns(0, 0.011) - 0.1).abs() < 1e-12);
        assert!((d.turns(0, 0.0115) - 0.15).abs() < 1e-12);
        assert!((d.turns(0, 0.013) - 0.0).abs() < 1e-12);
        // Held at the ends.
        assert_eq!(d.turns(0, 0.0), 0.0);
        assert!((d.turns(0, 1.0) - 0.0).abs() < 1e-12);
        assert!(d.covers(0.013) && !d.covers(0.0131));
    }

    #[test]
    fn a_lead_reads_ahead_and_a_gap_starts_again() {
        let mut d = ToneDrive::new(1000.0, 2);
        d.push(&block(0, &[100.0; 4]));
        assert!((d.turns(0, 0.001) - 0.3).abs() < 1e-12);
        assert!(d.covers(0.002) && !d.covers(0.0021));
        d.push(&block(9, &[50.0]));
        assert!((d.turns(0, 0.0075) - 0.025).abs() < 1e-12);
    }

    #[test]
    fn dropping_keeps_what_is_still_to_be_read() {
        let mut d = ToneDrive::new(1000.0, 0);
        d.push(&block(0, &[100.0; 100]));
        let before = d.turns(0, 0.0405);
        d.drop_before(0.040);
        assert_eq!(d.turns(0, 0.0405), before);
        assert!(d.first < 40);
        d.drop_before(10.0);
        assert!(d.covers(0.1));
        assert!((d.turns(0, 0.1) - 10.0).abs() < 1e-9);
    }
}
