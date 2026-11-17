//! The dropout compensator: each span of the dropout map, plus a guard either side, is
//! replaced from an earlier line of the output, so a long dropout repeats one line down the
//! field as a recirculating line memory does.
//!
//! Which line depends on the signal. Component takes the line before (1H). SECAM takes the line
//! two before, which carries the same colour difference. On QAM composite and S-Video it is the
//! nearest line (1 or 2 back) whose subcarrier is in phase or in antiphase and, on PAL, has the
//! same V switch; antiphase chroma is inverted (on composite, the band around the subcarrier).
//! NTSC takes 1H inverted; PAL, PAL-M and PAL-N 2H inverted. The hybrids, with no such line, take
//! 1H as it is, colour error and all.

use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm};
use mrvs_core::standards::ColorSystem;
use mrvs_dsp::fir::Fir;

use crate::raster::Raster;

/// The guard either side of a span, in µs (a dropout detector's hold-off).
const GUARD_US: f64 = 0.2;
/// Half the chroma band the compensator inverts on composite, Hz.
const CHROMA_HALF_BAND_HZ: f64 = 1.3e6;

/// Where a composite or S-Video line's chroma is.
#[derive(Debug, Clone)]
enum Chroma {
    /// Not inverted (component, SECAM, or a line in phase).
    Kept,
    /// S-Video: channel 1.
    Channel(usize),
    /// Composite: the band around the subcarrier.
    Band(Fir),
}

/// A dropout compensator for one signal format (see the module docs). Tape decks use it in
/// their playback too.
#[derive(Debug, Clone)]
pub struct Doc {
    /// How many lines back the substitute comes from.
    distance: u32,
    chroma: Chroma,
    guard: u32,
}

impl Doc {
    pub fn new(format: &AnalogFormat, raster: &Raster) -> Doc {
        let guard = libm::ceil(GUARD_US * raster.fs_mhz()) as u32;
        let qam = format
            .color_system
            .filter(|s| s.burst().is_some())
            .filter(|_| matches!(format.form, SignalForm::Composite | SignalForm::SVideo));
        let Some(system) = qam else {
            let secam = format.color_system == Some(ColorSystem::Secam)
                && matches!(format.form, SignalForm::Composite | SignalForm::SVideo);
            return Doc {
                distance: if secam { 2 } else { 1 },
                chroma: Chroma::Kept,
                guard,
            };
        };
        let cpl = system.cycles_per_line().expect("a QAM system");
        let mut choice = (1, false);
        for d in 1..=2u32 {
            if system.is_pal() && d % 2 == 1 {
                continue;
            }
            let frac = (f64::from(d) * cpl).rem_euclid(1.0);
            if frac.min(1.0 - frac) < 0.01 {
                choice = (d, false);
                break;
            }
            if (frac - 0.5).abs() < 0.01 {
                choice = (d, true);
                break;
            }
        }
        let (distance, invert) = choice;
        let chroma = match (invert, format.form) {
            (false, _) => Chroma::Kept,
            (true, SignalForm::SVideo) => Chroma::Channel(1),
            (true, _) => {
                let fsc = system.fsc().expect("a QAM system").to_f64();
                Chroma::Band(Fir::bandpass(
                    raster.fs_mhz() * 1e6,
                    fsc - CHROMA_HALF_BAND_HZ,
                    fsc + CHROMA_HALF_BAND_HZ,
                    0.5e6,
                    40.0,
                ))
            }
        };
        Doc {
            distance,
            chroma,
            guard,
        }
    }

    /// How many lines back the substitute comes from, and whether its chroma is inverted.
    #[cfg(test)]
    pub fn plan(&self) -> (u32, bool) {
        (self.distance, !matches!(self.chroma, Chroma::Kept))
    }

    /// Compensates every span of `out`'s dropout map (the map itself is left for the caller).
    pub fn apply(&self, out: &mut AnalogField) {
        let dropouts = out.dropouts().to_vec();
        let lines = out.line_count();
        let spl = out.samples_per_line();
        let channels = out.format().channel_count();
        for d in dropouts {
            let n = d.line;
            let src = if n >= self.distance {
                n - self.distance
            } else if n + self.distance < lines {
                n + self.distance
            } else {
                continue;
            };
            let range =
                d.start.saturating_sub(self.guard) as usize..(d.end + self.guard).min(spl) as usize;
            for ch in 0..channels {
                let mut line = out.line(ch, src).to_vec();
                match &self.chroma {
                    Chroma::Channel(c) if *c == ch => line.iter_mut().for_each(|v| *v = -*v),
                    Chroma::Band(fir) if ch == 0 => {
                        let band = fir.apply_vec(&line);
                        for (v, b) in line.iter_mut().zip(&band) {
                            *v -= 2.0 * b;
                        }
                    }
                    _ => {}
                }
                out.line_mut(ch, n)[range.clone()].copy_from_slice(&line[range.clone()]);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::standards::ColorSystem;

    #[test]
    fn substitute_lines() {
        let plan = |system, form| {
            let mut f = AnalogFormat::composite(system, 2);
            f.form = form;
            Doc::new(&f, &Raster::new(f).unwrap()).plan()
        };
        use SignalForm::{Composite, SVideo};
        assert_eq!(plan(ColorSystem::NtscM, Composite), (1, true));
        assert_eq!(plan(ColorSystem::NtscM, SVideo), (1, true));
        assert_eq!(plan(ColorSystem::Pal, Composite), (2, true));
        assert_eq!(plan(ColorSystem::PalM, Composite), (2, true));
        assert_eq!(plan(ColorSystem::PalN, Composite), (2, true));
        assert_eq!(plan(ColorSystem::Secam, Composite), (2, false));
        assert_eq!(plan(ColorSystem::Ntsc443, Composite), (1, false));
        assert_eq!(plan(ColorSystem::Pal60, Composite), (1, false));
        // B/W has no colour to match: the line before.
        assert_eq!(plan(ColorSystem::Mono525, Composite), (1, false));
        assert_eq!(plan(ColorSystem::Mono625, Composite), (1, false));
    }
}
