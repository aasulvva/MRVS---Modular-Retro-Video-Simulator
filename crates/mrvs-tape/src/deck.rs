//! The deck around a tape engine, and dubbing: the Y/C split of a composite input, the playback's
//! dropout compensator, built-in TBC, luma noise reduction (field-recursive, and VHS HQ's
//! line-recursive YNR) and picture control, and generations
//! (each copy recorded from the last one's playback over a composite or S-Video link, with an
//! optional TBC on the link, or over U-matic's dub link).
//!
//! Every format module shares this: the engine (`ColourUnder` so far) only records and plays
//! back S-Video.

use mrvs_core::error::CoreError;
use mrvs_core::module::Seeder;
use mrvs_core::signal::{AnalogField, AnalogFormat, SignalForm};
use mrvs_dsp::fir::{Align, Fir, FirScratch};
use mrvs_dsp::iir::analog::{Shape, lowpass};
use mrvs_video::decode::{DEFAULT_TRANSFORM_THRESHOLD, Separation, YcSplitter};
use mrvs_video::raster::Raster;
use mrvs_video::tbc::doc::Doc;
use mrvs_video::tbc::{Tbc, TbcMode, TbcSpec};
use rayon::prelude::*;

use crate::colour_under::{ColourUnder, ColourUnderFormat, DeckSettings, Speed};
use crate::hifi_audio::Modulation;

/// The deck's class: what its playback electronics do unless set otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// A home deck: notch Y/C split, DOC, no TBC, no noise reduction.
    Consumer,
    /// An editing deck for the home studio: 1H comb, DOC, a line TBC, light noise reduction.
    Prosumer,
    /// A professional deck: 2H comb, DOC, a full TBC, light noise reduction.
    Pro,
}

/// The playback's picture control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picture {
    /// Flat: no sharpening (for dubbing).
    Edit,
    Soft,
    Normal,
    Sharp,
}

impl Picture {
    /// The gain on the luma's high frequencies (cored): negative softens.
    fn amount(self) -> f32 {
        match self {
            Picture::Edit => 0.0,
            Picture::Soft => -0.4,
            Picture::Normal => 0.3,
            Picture::Sharp => 0.8,
        }
    }
}

/// What the deck's playback electronics do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeckSpec {
    /// How a composite input is split into Y and C before recording.
    pub separation: Separation,
    /// The dropout compensator.
    pub doc: bool,
    /// The built-in TBC (on Y and the chroma at baseband: see [`DeckSettings::tbc`]).
    pub tbc: TbcMode,
    /// Luma noise reduction: the share of the previous frame each still sample takes, 0 to
    /// about 0.7.
    pub luma_nr: f64,
    /// VHS HQ's YNR: a recursive 1H vertical comb on the luma's high frequencies, its
    /// correction limited so it takes out noise and leaves detail (JVC §3.4).
    pub ynr: bool,
    pub picture: Picture,
}

impl Tier {
    pub fn deck(self) -> DeckSpec {
        match self {
            Tier::Consumer => DeckSpec {
                separation: Separation::Notch,
                doc: true,
                tbc: TbcMode::None,
                luma_nr: 0.0,
                ynr: false,
                picture: Picture::Normal,
            },
            Tier::Prosumer => DeckSpec {
                separation: Separation::Comb2Line,
                doc: true,
                tbc: TbcMode::Line,
                luma_nr: NR_LOW,
                ynr: false,
                picture: Picture::Normal,
            },
            Tier::Pro => DeckSpec {
                separation: Separation::Comb3Line,
                doc: true,
                tbc: TbcMode::Full,
                luma_nr: NR_LOW,
                ynr: false,
                picture: Picture::Normal,
            },
        }
    }

    /// The class on a Y/C format's deck (S-VHS, which also plays VHS; Hi8, which also plays
    /// Video8): a comb Y/C split even on home decks, and digital noise reduction (field NR, YNR
    /// and CNR) from the JVC-style (or EV-S9000-class) editing decks up.
    pub fn yc_deck(self) -> DeckSpec {
        match self {
            Tier::Consumer => DeckSpec {
                separation: Separation::Comb2Line,
                ..Tier::Consumer.deck()
            },
            Tier::Prosumer => DeckSpec {
                separation: Separation::Comb3Line,
                ynr: true,
                ..Tier::Prosumer.deck()
            },
            Tier::Pro => DeckSpec {
                ynr: true,
                ..Tier::Pro.deck()
            },
        }
    }
}

/// The noise reduction's settings.
pub const NR_LOW: f64 = 0.35;
pub const NR_HIGH: f64 = 0.6;
/// Differences above this (V) are motion, which the noise reduction leaves alone.
const NR_MOTION_V: f32 = 0.04;
/// The YNR's split (the luma above it is combed), Hz; how much of the limited line-to-line
/// difference it takes out; and the limit, V.
const YNR_SPLIT_HZ: f64 = 1.0e6;
const YNR_SHARE: f32 = 0.5;
const YNR_LIMIT_V: f32 = 0.02;
/// The picture control's high band: the luma minus an RC low-pass with its corner (−3 dB)
/// here, Hz; and its coring, V.
const PICTURE_PEAK_HZ: f64 = 2.0e6;
const PICTURE_CORING_V: f32 = 0.006;

/// The link between the decks when dubbing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DubLink {
    Composite,
    SVideo,
    /// U-matic's dub connector (Y/688): the played-back luma and the colour-under band as it
    /// came off the tape. The chroma stays under, so each copy skips the conversion up to the
    /// subcarrier and back down, the Y/C split, and the record's chroma low-pass and ACC; the
    /// deck's noise reduction, picture control, DOC and TBC are not on it.
    Dub,
}

/// Dubbing: how many generations, and how each copy is fed from the last one's playback.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DubSpec {
    /// 1: the recording itself; 2: a copy of it; up to 10.
    pub generations: u32,
    /// The link between the decks.
    pub link: DubLink,
    /// A TBC on the link: an external one (`mrvs_video::tbc`) on the composite or S-Video
    /// signal. A full one locks to the burst, which on a colour-under deck's output (crystal
    /// chroma, jittering sync) corrects the timing only to the nearest subcarrier cycle, as
    /// burst-locked TBCs did on heterodyne sources.
    pub tbc: TbcMode,
}

impl Default for DubSpec {
    fn default() -> Self {
        DubSpec {
            generations: 1,
            link: DubLink::Composite,
            tbc: TbcMode::None,
        }
    }
}

/// The deck's playback electronics after the engine (its TBC is the engine's: see
/// [`DeckSettings::tbc`]).
struct Post {
    raster: Raster,
    doc: Option<Doc>,
    luma_nr: f32,
    /// The last output luma of each field parity, with its field index.
    previous: [Option<(u64, Vec<f32>)>; 2],
    picture: f32,
    split: Fir,
    ynr: Option<Fir>,
}

impl Post {
    fn new(format: AnalogFormat, spec: &DeckSpec) -> Result<Post, CoreError> {
        let raster = Raster::new(format)?;
        let fs = format.sample_rate.hz().to_f64();
        Ok(Post {
            doc: spec.doc.then(|| Doc::new(&format, &raster)),
            raster,
            luma_nr: spec.luma_nr.clamp(0.0, 0.9) as f32,
            previous: [None, None],
            picture: spec.picture.amount(),
            split: picture_split(fs),
            ynr: spec
                .ynr
                .then(|| Fir::lowpass(fs, YNR_SPLIT_HZ, 0.8e6, 50.0)),
        })
    }

    fn apply(&mut self, mut field: AnalogField) -> AnalogField {
        if let Some(doc) = &self.doc {
            doc.apply(&mut field);
            field.clear_dropouts();
        }
        if self.ynr.is_some() {
            self.ynr(&mut field);
        }
        if self.luma_nr > 0.0 {
            self.noise_reduction(&mut field);
        }
        if self.picture != 0.0 {
            self.sharpen(&mut field);
        }
        field
    }

    /// The picture's samples of each line that has one.
    fn active(&self, field: &AnalogField) -> Vec<(u32, std::ops::Range<usize>)> {
        let fs_mhz = self.raster.fs_mhz();
        let fim = field.field_in_frame();
        let spl = field.samples_per_line() as usize;
        (0..field.line_count())
            .filter_map(|n| {
                let a = self.raster.active(self.raster.frame_line(fim, n))?;
                let from = ((a.from_us * fs_mhz) as usize).min(spl);
                let to = ((a.to_us * fs_mhz) as usize).min(spl);
                (from < to).then_some((n, from..to))
            })
            .collect()
    }

    /// Field-recursive luma noise reduction against the previous frame (the same parity),
    /// gated by motion.
    fn noise_reduction(&mut self, field: &mut AnalogField) {
        let parity = field.field_in_frame().min(1);
        let index = field.field_index();
        let spl = field.samples_per_line() as usize;
        let active = self.active(field);
        let y = field.channel_mut(0);
        if let Some((at, prev)) = &self.previous[parity]
            && *at + 2 == index
            && prev.len() == y.len()
        {
            let k = self.luma_nr;
            for (n, range) in &active {
                let base = *n as usize * spl;
                for i in range.clone() {
                    let d = prev[base + i] - y[base + i];
                    let w = k * (1.0 - d.abs() / NR_MOTION_V).max(0.0);
                    y[base + i] += w * d;
                }
            }
        }
        self.previous[parity] = Some((index, y.to_vec()));
    }

    /// The YNR: down the field, each picture line's high frequencies less a share of their
    /// (limited) difference from the line above's, as already reduced.
    fn ynr(&self, field: &mut AnalogField) {
        let Some(split) = &self.ynr else { return };
        let spl = field.samples_per_line() as usize;
        let active = self.active(field);
        let mut scratch = FirScratch::default();
        let mut low = vec![0.0; spl];
        let mut above: Option<(u32, Vec<f32>)> = None;
        for (n, range) in active {
            let line = field.line_mut(0, n);
            split.apply(line, &mut low, &mut scratch);
            let mut high: Vec<f32> = line.iter().zip(&low).map(|(x, l)| x - l).collect();
            if let Some((m, prev)) = &above
                && m + 1 == n
            {
                for i in range {
                    let d = (high[i] - prev[i]).clamp(-YNR_LIMIT_V, YNR_LIMIT_V);
                    high[i] -= YNR_SHARE * d;
                    line[i] = low[i] + high[i];
                }
            }
            above = Some((n, high));
        }
    }

    /// The picture control: the luma's high frequencies, cored, added (or taken away).
    fn sharpen(&self, field: &mut AnalogField) {
        let spl = field.samples_per_line() as usize;
        let active = self.active(field);
        let mut scratch = FirScratch::default();
        let mut low = vec![0.0; spl];
        for (n, range) in active {
            let line = field.line_mut(0, n);
            self.split.apply(line, &mut low, &mut scratch);
            for i in range {
                let high = line[i] - low[i];
                let cored = high.signum() * (high.abs() - PICTURE_CORING_V).max(0.0);
                line[i] += self.picture * cored;
            }
        }
    }
}

/// The picture control's split: the luma minus this is a first-order high-pass, an RC peaking
/// network, so the control peaks (or, soft, smears) only after an edge, as the circuit does.
fn picture_split(fs: f64) -> Fir {
    let rc = lowpass(1, PICTURE_PEAK_HZ, -3.0, Shape::Bessel);
    Fir::from_analog(fs, &rc, 50.0, Align::Causal)
}

/// S-Video summed to composite.
fn to_composite(field: &AnalogField) -> Result<AnalogField, CoreError> {
    let format = AnalogFormat {
        form: SignalForm::Composite,
        ..*field.format()
    };
    let mut out = AnalogField::new(format, field.field_index())?;
    for ((o, y), c) in out
        .channel_mut(0)
        .iter_mut()
        .zip(field.channel(0))
        .zip(field.channel(1))
    {
        *o = y + c;
    }
    out.copy_playback_from(field);
    Ok(out)
}

/// One generation: a deck recording its input and playing it back, and what feeds the next.
struct Stage {
    splitter: Option<YcSplitter>,
    engine: ColourUnder,
    post: Post,
    /// The form this stage hands on (S-Video for the dub pair), and the TBC on the link to the
    /// next deck.
    form: SignalForm,
    link_tbc: Option<Tbc>,
    /// Hands on the dub pair, straight from the engine.
    dub: bool,
}

impl Stage {
    fn push(&mut self, field: AnalogField, seeder: &Seeder) -> Result<Vec<AnalogField>, CoreError> {
        let fields = match &mut self.splitter {
            Some(s) => s.push(field),
            None => vec![field],
        };
        fields.iter().map(|f| self.emit(f, seeder)).collect()
    }

    fn push_all(
        &mut self,
        fields: Vec<AnalogField>,
        seeder: &Seeder,
    ) -> Result<Vec<AnalogField>, CoreError> {
        let mut out = Vec::new();
        for f in fields {
            out.extend(self.push(f, seeder)?);
        }
        Ok(out)
    }

    fn finish(&mut self, seeder: &Seeder) -> Result<Vec<AnalogField>, CoreError> {
        let fields = self
            .splitter
            .as_mut()
            .map(YcSplitter::finish)
            .unwrap_or_default();
        fields.iter().map(|f| self.emit(f, seeder)).collect()
    }

    fn emit(&mut self, field: &AnalogField, seeder: &Seeder) -> Result<AnalogField, CoreError> {
        if self.dub {
            return self.engine.process(field, seeder);
        }
        let played = self.post.apply(self.engine.process(field, seeder)?);
        let mut out = match self.form {
            SignalForm::Composite => to_composite(&played)?,
            _ => played,
        };
        if let Some(tbc) = &mut self.link_tbc {
            out = tbc.process(&out);
        }
        Ok(out)
    }
}

/// A deck (or a chain of them, for generations) on a colour-under format: composite or
/// S-Video in, `output` out.
pub struct Machine {
    stages: Vec<Stage>,
    /// What each deck after the first has yet to take from the one before. The decks work on
    /// successive fields at once (the second plays the field before the one the first is
    /// recording), so a dub's decks run in parallel; each sees the same fields in the same
    /// order as it would one field at a time, so the output is the same, a field later per
    /// extra deck.
    waiting: Vec<Vec<AnalogField>>,
    output: AnalogFormat,
}

impl Machine {
    /// `output` is the last deck's output form (composite or S-Video). The dub link takes no
    /// TBC: `dub.tbc` is ignored on it. `played` is the parameter set of the deck that plays
    /// the final tape (`format` again for a deck of the tape's own); the earlier generations
    /// play on decks of the tape's.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        input: AnalogFormat,
        format: &ColourUnderFormat,
        played: &ColourUnderFormat,
        speed: &Speed,
        settings: &DeckSettings,
        deck: &DeckSpec,
        dub: &DubSpec,
        output: SignalForm,
    ) -> Result<Machine, CoreError> {
        let generations = dub.generations.clamp(1, 10);
        let mut stages = Vec::new();
        let mut feed = input;
        // Whether the feed is a dub pair.
        let mut feed_dub = false;
        for g in 0..generations {
            let last = g + 1 == generations;
            let dub_out = !last && dub.link == DubLink::Dub;
            let splitter = match feed.form {
                _ if feed_dub => None,
                SignalForm::Composite => Some(YcSplitter::new(
                    feed,
                    deck.separation,
                    DEFAULT_TRANSFORM_THRESHOLD,
                )?),
                SignalForm::SVideo => None,
                other => {
                    return Err(CoreError::Incompatible(format!(
                        "a tape deck records composite or S-Video, not {other:?}"
                    )));
                }
            };
            let svideo = AnalogFormat {
                form: SignalForm::SVideo,
                ..feed
            };
            let settings = DeckSettings {
                tbc: deck.tbc,
                ..settings.clone()
            };
            let mut engine =
                ColourUnder::new(svideo, format, speed, &settings, g)?.with_dub(feed_dub, dub_out);
            if last {
                engine = engine.played_on(played);
            }
            let post = Post::new(svideo, deck)?;
            let form = match (last, dub.link) {
                (true, _) => output,
                (false, DubLink::Composite) => SignalForm::Composite,
                (false, DubLink::SVideo | DubLink::Dub) => SignalForm::SVideo,
            };
            let handed = AnalogFormat { form, ..feed };
            let link_tbc = match (last || dub_out, dub.tbc) {
                (true, _) | (_, TbcMode::None) => None,
                (false, mode) => Some(Tbc::new(
                    handed,
                    &TbcSpec {
                        mode,
                        ..TbcSpec::default()
                    },
                )?),
            };
            stages.push(Stage {
                splitter,
                engine,
                post,
                form,
                link_tbc,
                dub: dub_out,
            });
            feed = handed;
            feed_dub = dub_out;
        }
        Ok(Machine {
            waiting: vec![Vec::new(); stages.len() - 1],
            stages,
            output: feed,
        })
    }

    pub fn format(&self) -> AnalogFormat {
        self.output
    }

    /// Adds the next block of generation `generation`'s sound (at `fs`, `lead` samples behind
    /// the source) to that deck's AFM tones' drive ([`ColourUnder::drive`]).
    pub fn drive(&mut self, generation: usize, fs: f64, lead: u64, m: &Modulation) {
        if let Some(stage) = self.stages.get_mut(generation) {
            stage.engine.drive(fs, lead, m);
        }
    }

    /// Whether every deck's drive reaches the end of `field`: pushed now, it records with the
    /// sound on every generation (the decks only work on it and the fields before it).
    pub fn drive_covers(&self, field: &AnalogField) -> bool {
        self.stages.iter().all(|s| s.engine.drive_covers(field))
    }

    /// Feeds one field in; returns what comes out (the splitters may hold some back, and each
    /// deck after the first works a field behind the one before).
    pub fn push(
        &mut self,
        field: AnalogField,
        seeder: &Seeder,
    ) -> Result<Vec<AnalogField>, CoreError> {
        let inputs: Vec<Vec<AnalogField>> = std::iter::once(vec![field])
            .chain(self.waiting.iter_mut().map(std::mem::take))
            .collect();
        let outputs = self
            .stages
            .par_iter_mut()
            .zip(inputs)
            .map(|(stage, fields)| stage.push_all(fields, seeder))
            .collect::<Vec<_>>();
        let mut outputs = outputs.into_iter().collect::<Result<Vec<_>, _>>()?;
        let last = outputs.pop().expect("a deck");
        self.waiting = outputs;
        Ok(last)
    }

    /// Drains every stage, in order: what it was waiting to take, then what it holds.
    pub fn finish(&mut self, seeder: &Seeder) -> Result<Vec<AnalogField>, CoreError> {
        let mut carried = Vec::new();
        for g in 0..self.stages.len() {
            let mut fields = match g {
                0 => Vec::new(),
                _ => std::mem::take(&mut self.waiting[g - 1]),
            };
            fields.append(&mut carried);
            let stage = &mut self.stages[g];
            carried = stage.push_all(fields, seeder)?;
            carried.extend(stage.finish(seeder)?);
        }
        Ok(carried)
    }
}
