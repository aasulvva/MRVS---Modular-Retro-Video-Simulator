//! What the linked FFmpeg provides.

use ffmpeg_the_third as ffmpeg;

use crate::error::{IoError, Result};

/// Encoders MRVS relies on: the real codecs behind the digital format modules, and the
/// Video File Output codecs.
pub const REQUIRED_ENCODERS: &[&str] = &[
    "dvvideo",    // DV25 / DV50 / DVCPRO HD
    "mpeg1video", // VCD
    "mpeg2video", // DVD, SVCD, HDV, IMX, Betacam SX, XDCAM
    "libx264",    // Video File Output
    "libx265",    // Video File Output
    "prores_ks",  // Video File Output
];

/// Version, licence and encoder availability of the FFmpeg libraries MRVS is linked against.
#[derive(Debug, Clone)]
pub struct FfmpegInfo {
    pub avcodec: Version,
    pub avformat: Version,
    pub avutil: Version,
    pub license: String,
    /// Each entry of [`REQUIRED_ENCODERS`] with whether it is available.
    pub encoders: Vec<(&'static str, bool)>,
}

impl FfmpegInfo {
    /// Names of required encoders that are not available.
    pub fn missing_encoders(&self) -> Vec<&'static str> {
        self.encoders
            .iter()
            .filter(|(_, ok)| !ok)
            .map(|(name, _)| *name)
            .collect()
    }
}

/// An FFmpeg library version (`major.minor.micro`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub micro: u32,
}

impl Version {
    fn from_int(v: u32) -> Self {
        Self {
            major: v >> 16,
            minor: (v >> 8) & 0xff,
            micro: v & 0xff,
        }
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.micro)
    }
}

/// Initialises FFmpeg and reports its versions, licence and the availability of
/// [`REQUIRED_ENCODERS`].
pub fn ffmpeg_info() -> Result<FfmpegInfo, ffmpeg::Error> {
    crate::init()?;
    let encoders = REQUIRED_ENCODERS
        .iter()
        .map(|&name| (name, ffmpeg::encoder::find_by_name(name).is_some()))
        .collect();
    Ok(FfmpegInfo {
        avcodec: Version::from_int(ffmpeg::codec::version()),
        avformat: Version::from_int(ffmpeg::format::version()),
        avutil: Version::from_int(ffmpeg::util::version()),
        license: ffmpeg::codec::license().to_string(),
        encoders,
    })
}

/// How to get an FFmpeg with every encoder MRVS uses.
pub const ENCODER_HINT: &str = "MRVS needs a GPL build of FFmpeg 8.1 with libx264 and libx265: \
on Fedora, RPM Fusion's `ffmpeg` (not `ffmpeg-free`); elsewhere, a BtbN `gpl-shared` build. \
See docs/DEVELOPMENT.md.";

/// Finds an FFmpeg encoder by name, or explains how to get it.
pub fn require_encoder(name: &str) -> Result<ffmpeg::Codec> {
    crate::init().map_err(|source| IoError::Ffmpeg {
        context: "initialising FFmpeg".into(),
        source,
    })?;
    ffmpeg::encoder::find_by_name(name).ok_or_else(|| IoError::MissingEncoder {
        name: name.to_string(),
        hint: ENCODER_HINT.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_from_int() {
        let v = Version::from_int((62 << 16) | (11 << 8) | 100);
        assert_eq!(v.to_string(), "62.11.100");
    }

    #[test]
    fn ffmpeg_initialises_and_has_format_encoders() {
        let info = ffmpeg_info().expect("FFmpeg should initialise");
        assert!(info.avcodec.major > 0);
        for name in ["dvvideo", "mpeg2video"] {
            let found = info.encoders.iter().any(|&(n, ok)| n == name && ok);
            assert!(found, "built-in encoder {name} missing from FFmpeg");
        }
    }

    #[test]
    fn missing_encoder_is_explained() {
        assert!(require_encoder("mpeg2video").is_ok());
        match require_encoder("mrvs-no-such-encoder") {
            Err(IoError::MissingEncoder { name, hint }) => {
                assert_eq!(name, "mrvs-no-such-encoder");
                assert!(hint.contains("GPL"));
            }
            Err(other) => panic!("expected MissingEncoder, got {other:?}"),
            Ok(_) => panic!("found an encoder that can't exist"),
        }
    }
}
