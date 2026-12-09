//! The parameter set of a colour-under format on one line standard: everything the engine needs,
//! so a new format is data only.

/// How the chroma's phase is turned line by line on each head's tracks, so the azimuth-proof
/// chroma crosstalk from the neighbouring track cancels in the playback comb.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhaseScheme {
    /// No scheme: the crosstalk stays (the first U-matic decks, and a reference for tests).
    None,
    /// "PS" on 525 lines (NTSC VHS): one head's tracks advance 90° per line, the other head's
    /// retard 90° per line, so after the playing head's rotation is undone the neighbour's
    /// crosstalk turns 180° per line and a 1H comb cancels it. `advancing_head` is 0 or 1 (see
    /// [`head_of`]).
    Shift90 { advancing_head: u8 },
    /// "PS" on 625 lines (PAL VHS, US 4,881,134; PAL Video8, Hi8 and Betamax too): one head's tracks lag 90° per line, the other
    /// head's are recorded as they are, so the crosstalk turns 180° every two lines and a 2H
    /// comb (two lines apart, with the same PAL V switch) cancels it.
    Lag90 { head: u8 },
    /// "PI" (NTSC Video8, Hi8, Betamax and ED Beta): one head's tracks are inverted on every other line, the other's are not.
    Invert { head: u8 },
}

impl PhaseScheme {
    /// The rotation in turns, from +U towards +V, that head `head` records line `line` of its
    /// track with. Lines are counted along the track (field line 0 first), as the deck's line
    /// counter does from the head-switching pulse, so the neighbouring tracks' line `n` always
    /// differ by the scheme's half turn per line, whatever the field's line count.
    pub fn turns(self, head: u8, line: u64) -> f64 {
        match self {
            PhaseScheme::None => 0.0,
            PhaseScheme::Shift90 { advancing_head } => {
                let quarter = (line % 4) as f64 * 0.25;
                if head == advancing_head {
                    quarter
                } else {
                    -quarter
                }
            }
            PhaseScheme::Lag90 { head: lagging } => {
                if head == lagging {
                    -((line % 4) as f64 * 0.25)
                } else {
                    0.0
                }
            }
            PhaseScheme::Invert { head: inverting } => {
                if head == inverting && line % 2 == 1 {
                    0.5
                } else {
                    0.0
                }
            }
        }
    }
}

/// Which head records a field: they alternate field by field (unit by unit on 240p/288p), head 0
/// on even fields.
pub fn head_of(field_index: u64) -> u8 {
    (field_index % 2) as u8
}

/// The level-dependent luma emphasis: a shelf H(s) = (1 + sτ)/(1 + sτ/G) whose boost shrinks
/// for large high-frequency excursions (see `mrvs_dsp::emphasis::NonLinearEmphasis`). A curve of
/// one point at gain 1 is the plain linear emphasis.
#[derive(Debug, Clone, PartialEq)]
pub struct Emphasis {
    pub tau_s: f64,
    pub hf_gain_db: f64,
    /// (envelope of the added high frequencies, in deviation units, → emphasis amount 0…1).
    pub curve: Vec<(f32, f32)>,
    /// The envelope follower's release, s.
    pub release_s: f64,
}

/// The luma FM channel. Levels are in **deviation units**: 0 at the sync tip, 1 at peak white.
#[derive(Debug, Clone, PartialEq)]
pub struct LumaFm {
    /// Carrier at the sync tip and at peak white, Hz.
    pub sync_tip_hz: f64,
    pub white_hz: f64,
    /// The record low-pass before emphasis, Hz (−6 dB).
    pub record_lowpass_hz: f64,
    /// The playback low-pass after de-emphasis, Hz (−6 dB).
    pub playback_lowpass_hz: f64,
    pub emphasis: Emphasis,
    /// The clips after emphasis, in deviation units.
    pub white_clip: f64,
    pub dark_clip: f64,
    /// The high-pass that clears the colour-under band from the FM, on record and playback, Hz
    /// (−6 dB).
    pub fm_highpass_hz: f64,
    /// A record-side detail enhancer (VHS HQ's), if the deck has one.
    pub detail: Option<Detail>,
    /// A linear sub-emphasis after the level-dependent one (S-VHS's), as (τ s, high-frequency
    /// gain dB): pre-emphasis on record, its exact inverse on playback.
    pub sub_emphasis: Option<(f64, f64)>,
    /// Above this the playback equaliser rolls off (raised cosine to 1.5×), Hz.
    pub eq_top_hz: f64,
    /// The FM demodulator keeps the carrier centre ± this, Hz.
    pub demod_half_band_hz: f64,
}

/// A record-side detail enhancer: the luma's high frequencies boosted where they are small, so
/// fine, low-contrast detail survives the FM channel's noise and large edges don't overshoot
/// more (the boost is 1 + gain/(1 + (envelope/knee)²)).
#[derive(Debug, Clone, PartialEq)]
pub struct Detail {
    /// Where the high frequencies start, Hz (−6 dB).
    pub split_hz: f64,
    /// The boost of the smallest detail, as a gain added to 1.
    pub gain: f64,
    /// The detail's envelope (deviation units) at which the boost has halved.
    pub knee: f64,
    /// The envelope follower's release, s.
    pub release_s: f64,
}

/// The colour-under chroma.
#[derive(Debug, Clone, PartialEq)]
pub struct ChromaUnder {
    /// The colour-under frequency as cycles per line, exactly (numerator, denominator): VHS NTSC
    /// 40/1, VHS PAL 321/8.
    pub cycles_per_line: (u64, u64),
    pub scheme: PhaseScheme,
    /// The chroma low-pass (U/V at baseband) on record and on playback, Hz (−6 dB each).
    pub bandwidth_hz: f64,
    /// The colour-under burst's amplitude relative to the FM carrier's.
    pub burst_level: f64,
    /// The crosstalk-cancelling playback comb: each line is averaged with the one this many
    /// lines before it on the track (1 or 2 to match the phase scheme; 0: no comb).
    pub comb_lines: u32,
    /// How the deck records SECAM, if it can.
    pub secam: Option<SecamUnder>,
    /// The playback chroma band-pass's lower skirt on the RF, Hz (−6 dB), ahead of the
    /// heterodyne: 8 mm's, between the ATF pilots and the colour-under (None: none; the
    /// band-pass's upper side is the chroma low-pass).
    pub rf_highpass_hz: Option<f64>,
}

/// SECAM's FM chroma mixed down against a fixed local oscillator and back up on playback
/// (MESECAM): no phase scheme, no comb, no AFC or APC (FM chroma doesn't mind its phase).
#[derive(Debug, Clone, PartialEq)]
pub struct SecamUnder {
    /// The local oscillator as cycles per line, exactly (MESECAM: PAL's subcarrier plus
    /// (40 + 1/8) fH, 5 060 571.875 Hz).
    pub lo_cycles_per_line: (u64, u64),
    /// The SECAM band the deck takes in and gives back, Hz (−6 dB).
    pub band_hz: (f64, f64),
    /// The colour-under band on the tape, Hz (−6 dB): the LO less the SECAM band, inverted.
    pub under_hz: (f64, f64),
    /// The chroma's amplitude on the tape at the bell's centre (M0), relative to the FM
    /// carrier's.
    pub level: f64,
}

/// The video heads.
#[derive(Debug, Clone, PartialEq)]
pub struct HeadModel {
    /// Gap length, µm (gap loss sinc(g·f/v)).
    pub gap_um: f64,
    /// Head-to-tape spacing, µm (spacing loss e^(−2π·d·f/v), 54.6·d/λ dB).
    pub spacing_um: f64,
    /// Azimuth either side of the track's normal, degrees.
    pub azimuth_deg: f64,
    /// The playback equaliser's largest boost, dB.
    pub eq_max_db: f64,
    /// How much worn-out heads (`head_wear` 1) lengthen the gap and the spacing, against VHS's
    /// 0.15 and 0.25 µm: formats with shorter wavelengths scale it down so wear looks alike.
    pub wear_scale: f64,
}

/// A tape speed.
#[derive(Debug, Clone, PartialEq)]
pub struct Speed {
    pub id: &'static str,
    pub name: &'static str,
    /// Linear tape speed, mm/s.
    pub tape_mm_s: f64,
    /// Video track width, µm (the pitch, with no guard band).
    pub track_um: f64,
    /// The unrecorded guard band between neighbouring tracks, µm (U-matic's; 0 on the
    /// azimuth formats, whose tracks touch).
    pub guard_um: f64,
    /// How far the playing head reaches over the neighbouring track, µm: the crosstalk's
    /// width, and its level as a fraction of the track.
    pub overlap_um: f64,
    /// RF carrier-to-noise in a 1 MHz band, dB.
    pub cnr_db: f64,
    /// Whether the real format had this speed on this standard (others need "hypothetical").
    pub real: bool,
}

/// What a tone recorded with the picture is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToneKind {
    /// An FM audio carrier (8 mm's AFM, Beta Hi-Fi's), here unmodulated.
    Afm,
    /// The tracking pilots (8 mm's ATF).
    Atf,
}

/// A tone written into the RF with the picture, phase-continuous in time: one frequency is a
/// fixed tone, several take turns, one per track (the field index modulo their count).
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedTone {
    pub kind: ToneKind,
    pub freqs_hz: Vec<f64>,
    /// Amplitude against the luma FM carrier's (1).
    pub level: f64,
}

impl RecordedTone {
    /// The tone on the track of field `field_index`, Hz.
    pub fn freq_hz(&self, field_index: u64) -> f64 {
        self.freqs_hz[(field_index % self.freqs_hz.len() as u64) as usize]
    }
}

/// A colour-under format on one line standard.
#[derive(Debug, Clone, PartialEq)]
pub struct ColourUnderFormat {
    pub name: &'static str,
    /// 525 or 625 (also taking 240p or 288p at the same line rate).
    pub lines: u32,
    pub luma: LumaFm,
    pub chroma: ChromaUnder,
    pub head: HeadModel,
    /// The head-to-tape writing speed, m/s.
    pub writing_speed_m_s: f64,
    /// The head switch, in lines before the end of each field (where the next field's vertical
    /// sync is near).
    pub head_switch_lines: f64,
    pub speeds: Vec<Speed>,
    /// Whether the decks had an S-Video output.
    pub svideo_out: bool,
    /// Tones recorded with the picture (8 mm's AFM and ATF, Beta Hi-Fi's AFM; none on VHS).
    pub tones: Vec<RecordedTone>,
}

impl ColourUnderFormat {
    pub fn speed(&self, id: &str) -> Option<&Speed> {
        self.speeds.iter().find(|s| s.id == id)
    }
}
