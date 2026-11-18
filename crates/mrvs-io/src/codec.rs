//! The Video File Output's codec settings ([`VideoSettings`]): profile, rate control, speed,
//! tune, level, keyframe interval and interlacing for x264, x265 and ProRes, and how they
//! apply to a given input ([`VideoSettings::resolve`]): the profile, subsampling and bit depth
//! the file is coded with, the FFmpeg options, and what had to be converted.

use mrvs_core::signal::{ColorModel, FieldOrder, FrameFormat, Scan, Subsampling};

use crate::encode::{EncoderSettings, FieldCoding, InterlaceCoding, VideoCodec};
use crate::error::{Result, unsupported};

/// A codec profile. `Auto` picks the lowest profile of the codec that holds the input's
/// subsampling and bit depth.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Profile {
    #[default]
    Auto,
    /// H.264 High: 4:2:0, 8-bit.
    H264High,
    /// H.264 High 10: 4:2:0, 10-bit.
    H264High10,
    /// H.264 High 4:2:2: 4:2:2, 8- or 10-bit.
    H264High422,
    /// H.264 High 4:4:4 Predictive: 4:4:4, 8- or 10-bit; the only profile with lossless coding.
    H264High444,
    /// HEVC Main: 4:2:0, 8-bit.
    HevcMain,
    /// HEVC Main 10: 4:2:0, 10-bit.
    HevcMain10,
    /// HEVC Main 12: 4:2:0, 12-bit.
    HevcMain12,
    /// HEVC Main 4:2:2 10: 4:2:2, 10-bit.
    HevcMain422_10,
    /// HEVC Main 4:4:4: 4:4:4, 8-bit.
    HevcMain444,
    /// HEVC Main 4:4:4 10: 4:4:4, 10-bit.
    HevcMain444_10,
    /// ProRes 422 Proxy (all ProRes 422 profiles are 4:2:2 10-bit).
    ProResProxy,
    ProResLt,
    ProResStandard,
    ProResHq,
    /// ProRes 4444 (4:4:4 10-bit; the alpha channel isn't used).
    ProRes4444,
    ProRes4444Xq,
}

impl Profile {
    /// The codec the profile belongs to (`None` for `Auto`).
    pub const fn codec(self) -> Option<VideoCodec> {
        use Profile::*;
        match self {
            Auto => None,
            H264High | H264High10 | H264High422 | H264High444 => Some(VideoCodec::X264),
            HevcMain | HevcMain10 | HevcMain12 | HevcMain422_10 | HevcMain444 | HevcMain444_10 => {
                Some(VideoCodec::X265)
            }
            ProResProxy | ProResLt | ProResStandard | ProResHq | ProRes4444 | ProRes4444Xq => {
                Some(VideoCodec::ProRes)
            }
        }
    }

    /// The name used in messages.
    pub const fn name(self) -> &'static str {
        use Profile::*;
        match self {
            Auto => "auto",
            H264High => "High",
            H264High10 => "High 10",
            H264High422 => "High 4:2:2",
            H264High444 => "High 4:4:4 Predictive",
            HevcMain => "Main",
            HevcMain10 => "Main 10",
            HevcMain12 => "Main 12",
            HevcMain422_10 => "Main 4:2:2 10",
            HevcMain444 => "Main 4:4:4",
            HevcMain444_10 => "Main 4:4:4 10",
            ProResProxy => "ProRes 422 Proxy",
            ProResLt => "ProRes 422 LT",
            ProResStandard => "ProRes 422",
            ProResHq => "ProRes 422 HQ",
            ProRes4444 => "ProRes 4444",
            ProRes4444Xq => "ProRes 4444 XQ",
        }
    }

    /// The encoder's `profile` option.
    const fn option(self) -> &'static str {
        use Profile::*;
        match self {
            Auto => "",
            H264High => "high",
            H264High10 => "high10",
            H264High422 => "high422",
            H264High444 => "high444",
            HevcMain => "main",
            HevcMain10 => "main10",
            HevcMain12 => "main12",
            HevcMain422_10 => "main422-10",
            HevcMain444 => "main444-8",
            HevcMain444_10 => "main444-10",
            ProResProxy => "proxy",
            ProResLt => "lt",
            ProResStandard => "standard",
            ProResHq => "hq",
            ProRes4444 => "4444",
            ProRes4444Xq => "4444xq",
        }
    }

    /// The subsampling the profile stores and the bit depths it codes (lowest first).
    const fn layout(self) -> (Subsampling, &'static [u8]) {
        use Profile::*;
        use Subsampling::*;
        match self {
            Auto => (S444, &[]),
            H264High | HevcMain => (S420, &[8]),
            H264High10 | HevcMain10 => (S420, &[10]),
            HevcMain12 => (S420, &[12]),
            H264High422 => (S422, &[8, 10]),
            H264High444 => (S444, &[8, 10]),
            HevcMain422_10 => (S422, &[10]),
            HevcMain444 => (S444, &[8]),
            HevcMain444_10 => (S444, &[10]),
            ProResProxy | ProResLt | ProResStandard | ProResHq => (S422, &[10]),
            ProRes4444 | ProRes4444Xq => (S444, &[10]),
        }
    }

    /// The lowest profile of `codec` for a subsampling (4:2:0, 4:2:2 or 4:4:4) and depth.
    fn lowest(codec: VideoCodec, subsampling: Subsampling, depth: u8) -> Profile {
        use Profile::*;
        use Subsampling::*;
        match (codec, subsampling) {
            (VideoCodec::X264, S420) if depth <= 8 => H264High,
            (VideoCodec::X264, S420) => H264High10,
            (VideoCodec::X264, S422) => H264High422,
            (VideoCodec::X264, _) => H264High444,
            (VideoCodec::X265, S420) if depth <= 8 => HevcMain,
            (VideoCodec::X265, S420) if depth <= 10 => HevcMain10,
            (VideoCodec::X265, S420) => HevcMain12,
            (VideoCodec::X265, S422) => HevcMain422_10,
            (VideoCodec::X265, _) if depth <= 8 => HevcMain444,
            (VideoCodec::X265, _) => HevcMain444_10,
            (VideoCodec::ProRes, S444) => ProRes4444,
            (VideoCodec::ProRes, _) => ProResHq,
        }
    }
}

/// How the bitrate is chosen (x264 and x265; ProRes's profile sets its own).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RateControl {
    /// Constant quality, 0–51 (lower is better).
    Crf(f64),
    /// An average bitrate, in one or two passes, with an optional VBV cap.
    Bitrate {
        kbps: u32,
        two_pass: bool,
        /// Peak bitrate (kbit/s).
        maxrate: Option<u32>,
        /// VBV buffer (kbit); defaults to one second at `maxrate`.
        bufsize: Option<u32>,
    },
    /// Mathematically lossless: x264 QP 0 (High 4:4:4 Predictive), x265 `lossless=1`.
    Lossless,
}

/// The encoder's speed preset (x264 and x265 share the names).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Speed {
    Ultrafast,
    Superfast,
    Veryfast,
    Faster,
    Fast,
    Medium,
    #[default]
    Slow,
    Slower,
    Veryslow,
    Placebo,
}

impl Speed {
    pub const ALL: [Speed; 10] = [
        Speed::Ultrafast,
        Speed::Superfast,
        Speed::Veryfast,
        Speed::Faster,
        Speed::Fast,
        Speed::Medium,
        Speed::Slow,
        Speed::Slower,
        Speed::Veryslow,
        Speed::Placebo,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Speed::Ultrafast => "ultrafast",
            Speed::Superfast => "superfast",
            Speed::Veryfast => "veryfast",
            Speed::Faster => "faster",
            Speed::Fast => "fast",
            Speed::Medium => "medium",
            Speed::Slow => "slow",
            Speed::Slower => "slower",
            Speed::Veryslow => "veryslow",
            Speed::Placebo => "placebo",
        }
    }
}

/// The encoder's tune: x264 has film, animation and grain; x265 grain, psnr and ssim.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Tune {
    #[default]
    None,
    Film,
    Animation,
    Grain,
    Psnr,
    Ssim,
}

impl Tune {
    pub const fn id(self) -> &'static str {
        match self {
            Tune::None => "none",
            Tune::Film => "film",
            Tune::Animation => "animation",
            Tune::Grain => "grain",
            Tune::Psnr => "psnr",
            Tune::Ssim => "ssim",
        }
    }

    /// The tunes `codec` offers.
    pub const fn for_codec(codec: VideoCodec) -> &'static [Tune] {
        match codec {
            VideoCodec::X264 => &[Tune::None, Tune::Film, Tune::Animation, Tune::Grain],
            VideoCodec::X265 => &[Tune::None, Tune::Grain, Tune::Psnr, Tune::Ssim],
            VideoCodec::ProRes => &[Tune::None],
        }
    }
}

/// H.264 levels (Annex A).
pub const H264_LEVELS: &[&str] = &[
    "1", "1b", "1.1", "1.2", "1.3", "2", "2.1", "2.2", "3", "3.1", "3.2", "4", "4.1", "4.2", "5",
    "5.1", "5.2", "6", "6.1", "6.2",
];

/// HEVC levels (Annex A).
pub const HEVC_LEVELS: &[&str] = &[
    "1", "2", "2.1", "3", "3.1", "4", "4.1", "5", "5.1", "5.2", "6", "6.1", "6.2",
];

/// ProRes's quantiser matrix (`prores_ks` `quant_mat`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum QuantMatrix {
    /// The profile's own.
    #[default]
    Auto,
    Default,
    Proxy,
    Lt,
    Standard,
    Hq,
}

impl QuantMatrix {
    const fn option(self) -> Option<&'static str> {
        match self {
            QuantMatrix::Auto => None,
            QuantMatrix::Default => Some("default"),
            QuantMatrix::Proxy => Some("proxy"),
            QuantMatrix::Lt => Some("lt"),
            QuantMatrix::Standard => Some("standard"),
            QuantMatrix::Hq => Some("hq"),
        }
    }
}

/// Everything the Video File Output codes with.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoSettings {
    pub codec: VideoCodec,
    /// `Auto` or a profile of `codec`.
    pub profile: Profile,
    /// The depth to code at (`None`: the input's). With `Auto` it helps pick the profile; a
    /// profile that codes several depths (H.264 High 4:2:2 and High 4:4:4) codes this one.
    pub bit_depth: Option<u8>,
    /// x264 and x265 only.
    pub rate: RateControl,
    pub speed: Speed,
    pub tune: Tune,
    /// An explicit level (`None`: the encoder picks).
    pub level: Option<String>,
    /// Seconds between keyframes.
    pub keyframe_interval: f64,
    pub interlace: InterlaceCoding,
    /// ProRes: the quantiser scale, 1–31 (lower is better; `None`: the profile's own).
    pub prores_qscale: Option<u8>,
    pub prores_quant_matrix: QuantMatrix,
    /// Ordered dither when the coded depth is below the input's.
    pub dither: bool,
}

impl VideoSettings {
    /// x264 CRF 18, slow, keyframes every 2 s, the lowest profile that fits.
    pub fn new(codec: VideoCodec) -> Self {
        VideoSettings {
            codec,
            profile: Profile::Auto,
            bit_depth: None,
            rate: RateControl::Crf(18.0),
            speed: Speed::Slow,
            tune: Tune::None,
            level: None,
            keyframe_interval: 2.0,
            interlace: InterlaceCoding::Auto,
            prores_qscale: None,
            prores_quant_matrix: QuantMatrix::Auto,
            dither: true,
        }
    }

    /// Works out what frames of `input` are coded as, and how.
    pub fn resolve(&self, input: &FrameFormat) -> Result<Resolved> {
        input.validate()?;
        let codec = self.codec;
        let mut notices = Vec::new();
        if let Some(c) = self.profile.codec()
            && c != codec
        {
            return Err(unsupported(format!(
                "{} is {} profile, not {} one",
                self.profile.name(),
                with_article(c),
                with_article(codec)
            )));
        }
        if !Tune::for_codec(codec).contains(&self.tune) {
            let names: Vec<&str> = Tune::for_codec(codec).iter().map(|t| t.id()).collect();
            return Err(unsupported(format!(
                "{} has no `{}` tune; it has {}",
                codec_name(codec),
                self.tune.id(),
                names.join(", ")
            )));
        }
        if let Some(level) = &self.level {
            let levels = match codec {
                VideoCodec::X264 => H264_LEVELS,
                VideoCodec::X265 => HEVC_LEVELS,
                VideoCodec::ProRes => &[],
            };
            if !levels.contains(&level.as_str()) {
                return Err(unsupported(if levels.is_empty() {
                    "ProRes has no levels".to_string()
                } else {
                    format!(
                        "{} has no level {level}; it has {}",
                        codec_name(codec),
                        levels.join(", ")
                    )
                }));
            }
        }
        if !(self.keyframe_interval.is_finite() && self.keyframe_interval > 0.0) {
            return Err(unsupported(format!(
                "keyframe interval {} s isn't positive",
                self.keyframe_interval
            )));
        }
        if let Some(depth) = self.bit_depth
            && !matches!(depth, 8 | 10 | 12)
        {
            return Err(unsupported(format!(
                "can't code {depth}-bit; use 8, 10 or 12"
            )));
        }
        if let Some(q) = self.prores_qscale
            && !(1..=31).contains(&q)
        {
            return Err(unsupported(format!("ProRes qscale {q} is outside 1–31")));
        }
        let lossless = codec != VideoCodec::ProRes && self.rate == RateControl::Lossless;
        if let RateControl::Crf(crf) = self.rate
            && !(0.0..=51.0).contains(&crf)
        {
            return Err(unsupported(format!("CRF {crf} is outside 0–51")));
        }
        if let RateControl::Bitrate { kbps: 0, .. } = self.rate {
            return Err(unsupported("a target bitrate of 0"));
        }

        // The layout: R'G'B' is matrixed to Y'CbCr, and subsampling no profile stores goes to
        // the nearest that keeps the vertical resolution.
        let source_sub = match input.color_model {
            ColorModel::Rgb => Subsampling::S444,
            ColorModel::YCbCr => input.subsampling,
        };
        let natural = match source_sub {
            Subsampling::S411 | Subsampling::S311 => Subsampling::S422,
            Subsampling::S410 => Subsampling::S420,
            s => s,
        };
        let wanted_depth = self.bit_depth.unwrap_or(input.bit_depth);
        let mut profile = match self.profile {
            Profile::Auto => Profile::lowest(codec, natural, max_depth(codec).min(wanted_depth)),
            p => p,
        };
        let (subsampling, depths) = profile.layout();
        let depth = match self.bit_depth {
            Some(d) if depths.contains(&d) => d,
            Some(d) => {
                return Err(unsupported(format!(
                    "{} codes {} bits, not {d}",
                    profile.name(),
                    list(depths)
                )));
            }
            // The smallest depth holding the input's, else the deepest.
            None => depths
                .iter()
                .copied()
                .find(|&d| d >= input.bit_depth)
                .unwrap_or(depths[depths.len() - 1]),
        };
        if input.color_model == ColorModel::Rgb {
            notices.push(format!(
                "R'G'B' converted to Y'CbCr ({:?}): {} stores Y'CbCr",
                input.colorimetry,
                codec_name(codec)
            ));
        }
        if subsampling != source_sub {
            let per_field = match input.scan {
                Scan::Interlaced(_) => " per field",
                Scan::Progressive => "",
            };
            notices.push(format!(
                "{} converted to {}{per_field}: {} can't store {}",
                sub_name(source_sub),
                sub_name(subsampling),
                profile.name(),
                sub_name(source_sub)
            ));
        }
        let dither = self.dither && depth < input.bit_depth;
        if depth < input.bit_depth {
            notices.push(format!(
                "{}-bit reduced to {depth}-bit{}",
                input.bit_depth,
                if dither { " with dither" } else { "" }
            ));
        }
        if lossless && codec == VideoCodec::X264 && profile != Profile::H264High444 {
            if self.profile != Profile::Auto {
                notices.push(format!(
                    "lossless x264 codes {} as High 4:4:4 Predictive (x264 has no lossless {})",
                    sub_name(subsampling),
                    profile.name()
                ));
            }
            profile = Profile::H264High444;
        }

        let coded = FrameFormat {
            color_model: ColorModel::YCbCr,
            subsampling,
            bit_depth: depth,
            ..*input
        };
        coded.validate()?;

        let mut settings = EncoderSettings::new(codec).interlace(self.interlace);
        settings.bit_depth = Some(depth);
        settings.dither = dither;
        let field_pictures = settings.field_coding(input.scan)? == FieldCoding::Pictures;
        let gop = (self.keyframe_interval
            * coded.frame_rate.to_f64()
            * if field_pictures { 2.0 } else { 1.0 })
        .round()
        .max(1.0);
        let mut two_pass = false;
        match codec {
            VideoCodec::ProRes => {
                settings = settings
                    .option("profile", profile.option())
                    .option("vendor", "apl0");
                if let Some(m) = self.prores_quant_matrix.option() {
                    settings = settings.option("quant_mat", m);
                }
                settings.qscale = self.prores_qscale;
            }
            VideoCodec::X264 | VideoCodec::X265 => {
                settings = settings
                    .option("profile", profile.option())
                    .option("preset", self.speed.id())
                    .option("g", gop.to_string());
                if self.tune != Tune::None {
                    settings = settings.option("tune", self.tune.id());
                }
                let mut x265 = vec!["log-level=error".to_string()];
                match self.rate {
                    RateControl::Crf(crf) => settings = settings.option("crf", crf.to_string()),
                    RateControl::Lossless if codec == VideoCodec::X264 => {
                        settings = settings.option("qp", "0")
                    }
                    RateControl::Lossless => x265.push("lossless=1".into()),
                    RateControl::Bitrate {
                        kbps,
                        two_pass: passes,
                        maxrate,
                        bufsize,
                    } => {
                        two_pass = passes;
                        settings = settings.option("b", (u64::from(kbps) * 1000).to_string());
                        if let Some(max) = maxrate {
                            let buf = bufsize.unwrap_or(max);
                            settings = settings
                                .option("maxrate", (u64::from(max) * 1000).to_string())
                                .option("bufsize", (u64::from(buf) * 1000).to_string());
                        } else if bufsize.is_some() {
                            return Err(unsupported("a VBV buffer needs a maximum bitrate"));
                        }
                    }
                }
                if let Some(level) = &self.level {
                    match codec {
                        VideoCodec::X264 => settings = settings.option("level", level.clone()),
                        _ => x265.push(format!("level-idc={level}")),
                    }
                }
                if codec == VideoCodec::X265 {
                    settings = settings.option("x265-params", x265.join(":"));
                }
            }
        }
        Ok(Resolved {
            profile,
            format: coded,
            settings,
            two_pass,
            notices,
        })
    }
}

/// What [`VideoSettings::resolve`] works out for an input.
#[derive(Debug, Clone, PartialEq)]
pub struct Resolved {
    /// The profile coded (never `Auto`).
    pub profile: Profile,
    /// The frames as coded: the input's raster, rate, scan and colorimetry, in the profile's
    /// subsampling and bit depth, Y'CbCr.
    pub format: FrameFormat,
    pub settings: EncoderSettings,
    /// Code twice, the second pass with the first's statistics.
    pub two_pass: bool,
    /// Every conversion of the input, for the user (GUI warnings, CLI).
    pub notices: Vec<String>,
}

const fn codec_name(codec: VideoCodec) -> &'static str {
    match codec {
        VideoCodec::X264 => "x264",
        VideoCodec::X265 => "x265",
        VideoCodec::ProRes => "ProRes",
    }
}

/// "an x264", "an x265", "a ProRes".
const fn with_article(codec: VideoCodec) -> &'static str {
    match codec {
        VideoCodec::X264 => "an x264",
        VideoCodec::X265 => "an x265",
        VideoCodec::ProRes => "a ProRes",
    }
}

/// The deepest an encoder codes.
const fn max_depth(codec: VideoCodec) -> u8 {
    match codec {
        VideoCodec::X264 | VideoCodec::ProRes => 10,
        VideoCodec::X265 => 12,
    }
}

const fn sub_name(s: Subsampling) -> &'static str {
    match s {
        Subsampling::S444 => "4:4:4",
        Subsampling::S422 => "4:2:2",
        Subsampling::S420 => "4:2:0",
        Subsampling::S411 => "4:1:1",
        Subsampling::S410 => "4:1:0",
        Subsampling::S311 => "3:1:1",
    }
}

fn list(depths: &[u8]) -> String {
    let names: Vec<String> = depths.iter().map(u8::to_string).collect();
    names.join(" or ")
}

/// The field order of an interlaced scan (for x265's `interlace=`).
pub(crate) const fn field_order_name(order: FieldOrder) -> &'static str {
    match order {
        FieldOrder::Tff => "tff",
        FieldOrder::Bff => "bff",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mrvs_core::Rational;
    use mrvs_core::signal::{ChromaSiting, Colorimetry, Range};

    fn format(subsampling: Subsampling, bit_depth: u8, scan: Scan) -> FrameFormat {
        FrameFormat {
            width: 720,
            height: 480,
            color_model: ColorModel::YCbCr,
            subsampling,
            siting: ChromaSiting::Left,
            bit_depth,
            range: Range::Limited,
            colorimetry: Colorimetry::Bt601_525,
            scan,
            frame_rate: Rational::NTSC_FRAME,
            par: Rational::new(10, 11),
        }
    }

    const BFF: Scan = Scan::Interlaced(FieldOrder::Bff);

    fn option<'a>(r: &'a Resolved, key: &str) -> Option<&'a str> {
        r.settings
            .options
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn auto_picks_the_lowest_profile() {
        let s = |codec, sub, depth| {
            VideoSettings::new(codec)
                .resolve(&format(sub, depth, BFF))
                .unwrap()
        };
        use Subsampling::*;
        use VideoCodec::*;
        for (codec, sub, depth, profile, coded_sub, coded_depth) in [
            (X264, S420, 8, Profile::H264High, S420, 8),
            (X264, S420, 10, Profile::H264High10, S420, 10),
            (X264, S422, 8, Profile::H264High422, S422, 8),
            (X264, S411, 8, Profile::H264High422, S422, 8),
            (X264, S410, 8, Profile::H264High, S420, 8),
            (X264, S444, 12, Profile::H264High444, S444, 10),
            (X265, S420, 8, Profile::HevcMain, S420, 8),
            (X265, S420, 12, Profile::HevcMain12, S420, 12),
            (X265, S422, 8, Profile::HevcMain422_10, S422, 10),
            (X265, S444, 8, Profile::HevcMain444, S444, 8),
            (X265, S444, 10, Profile::HevcMain444_10, S444, 10),
            (ProRes, S420, 8, Profile::ProResHq, S422, 10),
            (ProRes, S444, 8, Profile::ProRes4444, S444, 10),
        ] {
            let r = s(codec, sub, depth);
            assert_eq!(r.profile, profile, "{codec:?} {sub:?} {depth}");
            assert_eq!(
                (r.format.subsampling, r.format.bit_depth),
                (coded_sub, coded_depth),
                "{codec:?} {sub:?} {depth}"
            );
        }
    }

    #[test]
    fn conversions_are_reported() {
        let mut s = VideoSettings::new(VideoCodec::X264);
        s.profile = Profile::H264High;
        let r = s.resolve(&format(Subsampling::S422, 10, BFF)).unwrap();
        assert_eq!(
            (r.format.subsampling, r.format.bit_depth),
            (Subsampling::S420, 8)
        );
        assert!(r.settings.dither);
        assert_eq!(
            r.notices,
            [
                "4:2:2 converted to 4:2:0 per field: High can't store 4:2:2",
                "10-bit reduced to 8-bit with dither"
            ]
        );
        // Nothing to say when the input fits.
        let r = VideoSettings::new(VideoCodec::X264)
            .resolve(&format(Subsampling::S420, 8, BFF))
            .unwrap();
        assert!(r.notices.is_empty());
        assert!(!r.settings.dither);
    }

    #[test]
    fn lossless_x264_is_high_444_predictive() {
        let mut s = VideoSettings::new(VideoCodec::X264);
        s.rate = RateControl::Lossless;
        let r = s.resolve(&format(Subsampling::S420, 8, BFF)).unwrap();
        assert_eq!(r.profile, Profile::H264High444);
        assert_eq!(r.format.subsampling, Subsampling::S420);
        assert_eq!(option(&r, "qp"), Some("0"));
        assert_eq!(option(&r, "profile"), Some("high444"));
        assert!(r.notices.is_empty());
        s.profile = Profile::H264High422;
        let r = s.resolve(&format(Subsampling::S422, 8, BFF)).unwrap();
        assert_eq!(r.profile, Profile::H264High444);
        assert_eq!(r.format.subsampling, Subsampling::S422);
        assert_eq!(r.notices.len(), 1, "{:?}", r.notices);
    }

    #[test]
    fn options_per_codec() {
        let mut s = VideoSettings::new(VideoCodec::X265);
        s.rate = RateControl::Bitrate {
            kbps: 5000,
            two_pass: true,
            maxrate: Some(8000),
            bufsize: None,
        };
        s.level = Some("4.1".into());
        s.tune = Tune::Grain;
        let r = s.resolve(&format(Subsampling::S420, 8, BFF)).unwrap();
        assert!(r.two_pass);
        assert_eq!(option(&r, "b"), Some("5000000"));
        assert_eq!(option(&r, "bufsize"), Some("8000000"));
        assert_eq!(option(&r, "tune"), Some("grain"));
        assert_eq!(option(&r, "g"), Some("60"));
        assert_eq!(
            option(&r, "x265-params"),
            Some("log-level=error:level-idc=4.1")
        );

        let mut p = VideoSettings::new(VideoCodec::ProRes);
        p.prores_qscale = Some(4);
        p.prores_quant_matrix = QuantMatrix::Hq;
        let r = p.resolve(&format(Subsampling::S422, 10, BFF)).unwrap();
        assert_eq!(option(&r, "profile"), Some("hq"));
        assert_eq!(option(&r, "vendor"), Some("apl0"));
        assert_eq!(option(&r, "quant_mat"), Some("hq"));
        assert_eq!(r.settings.qscale, Some(4));
    }

    #[test]
    fn refusals_name_the_alternatives() {
        let f = format(Subsampling::S420, 8, BFF);
        let err = |s: VideoSettings| s.resolve(&f).unwrap_err().to_string();
        let mut s = VideoSettings::new(VideoCodec::X264);
        s.tune = Tune::Psnr;
        assert!(err(s).contains("it has none, film, animation, grain"));
        let mut s = VideoSettings::new(VideoCodec::X265);
        s.level = Some("1b".into());
        assert!(err(s).contains("x265 has no level 1b"));
        let mut s = VideoSettings::new(VideoCodec::X264);
        s.profile = Profile::HevcMain10;
        assert!(err(s).contains("Main 10 is an x265 profile, not an x264 one"));
        let mut s = VideoSettings::new(VideoCodec::X264);
        s.profile = Profile::H264High;
        s.bit_depth = Some(10);
        assert!(err(s).contains("High codes 8 bits, not 10"));
    }

    #[test]
    fn rgb_is_matrixed() {
        let rgb = FrameFormat {
            color_model: ColorModel::Rgb,
            subsampling: Subsampling::S444,
            ..format(Subsampling::S444, 8, Scan::Progressive)
        };
        let r = VideoSettings::new(VideoCodec::ProRes)
            .resolve(&rgb)
            .unwrap();
        assert_eq!(r.format.color_model, ColorModel::YCbCr);
        assert_eq!(r.profile, Profile::ProRes4444);
        assert!(r.notices[0].starts_with("R'G'B' converted to Y'CbCr"));
    }
}
