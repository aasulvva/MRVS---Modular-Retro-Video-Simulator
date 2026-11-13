//! Clipping and limiting, such as the white and dark clips applied to pre-emphasised video before
//! FM modulation.

/// Clamps every sample to [`lo`, `hi`].
pub fn hard_clip(samples: &mut [f32], lo: f32, hi: f32) {
    samples.iter_mut().for_each(|v| *v = v.clamp(lo, hi));
}

/// One sample through a soft clipper: linear up to `knee` below the limit, then a quadratic curve
/// meeting the limit with zero slope at `knee` above it (continuous value and slope).
#[inline]
pub fn soft_clip(x: f32, lo: f32, hi: f32, knee: f32) -> f32 {
    if knee <= 0.0 {
        return x.clamp(lo, hi);
    }
    let bend = |u: f32| {
        // u = distance past the start of the knee, in [0, 2·knee]
        if u >= 2.0 * knee {
            knee
        } else {
            u - u * u / (4.0 * knee)
        }
    };
    if x > hi - knee {
        hi - knee + bend(x - (hi - knee))
    } else if x < lo + knee {
        lo + knee - bend((lo + knee) - x)
    } else {
        x
    }
}

/// White and dark clip levels with an optional soft knee.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clipper {
    pub white: f32,
    pub dark: f32,
    /// 0 for a hard clip.
    pub knee: f32,
}

impl Clipper {
    pub fn apply(&self, samples: &mut [f32]) {
        if self.knee <= 0.0 {
            hard_clip(samples, self.dark, self.white);
        } else {
            for v in samples {
                *v = soft_clip(*v, self.dark, self.white, self.knee);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hard_and_soft() {
        let mut v = [-2.0, -0.5, 0.0, 0.5, 2.0];
        hard_clip(&mut v, -0.4, 1.0);
        assert_eq!(v, [-0.4, -0.4, 0.0, 0.5, 1.0]);

        let c = Clipper {
            white: 1.0,
            dark: -0.3,
            knee: 0.1,
        };
        let mut v = [0.5, 0.9, 1.0, 1.1, 5.0, -0.25, -9.0];
        c.apply(&mut v);
        assert_eq!(v[0], 0.5);
        assert_eq!(v[1], 0.9); // start of the knee
        assert!(v[2] > 0.9 && v[2] < 1.0);
        assert_eq!(v[3], 1.0); // the end of the knee reaches the limit
        assert_eq!(v[4], 1.0);
        assert!(v[5] < -0.2 && v[5] > -0.3);
        assert_eq!(v[6], -0.3);
        // Monotonic.
        let mut last = f32::MIN;
        for i in 0..400 {
            let y = soft_clip(-1.0 + i as f32 * 0.01, -0.3, 1.0, 0.1);
            assert!(y >= last);
            last = y;
        }
    }
}
