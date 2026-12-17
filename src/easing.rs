//! Segment timing in normalized time and progress coordinates.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Easing {
    Bounce,
    Spring,
    #[serde(untagged)]
    Bezier([f64; 4]),
}

pub const Y_MIN: f64 = -0.6;
pub const Y_MAX: f64 = 1.6;
pub const Y_RANGE: f64 = Y_MAX - Y_MIN;

impl Default for Easing {
    fn default() -> Self {
        Self::LINEAR
    }
}

impl Easing {
    pub const LINEAR: Self = Self::Bezier([0.25, 0.25, 0.75, 0.75]);
    pub const IN: Self = Self::Bezier([0.42, 0., 1., 1.]);
    pub const OUT: Self = Self::Bezier([0., 0., 0.58, 1.]);
    pub const IN_OUT: Self = Self::Bezier([0.42, 0., 0.58, 1.]);

    pub const OVERSHOOT: Self = Self::Bezier([0.25, 0.9, 0.35, 1.5]);

    pub fn is_linear(&self) -> bool {
        *self == Self::LINEAR
    }

    pub fn valid(self) -> bool {
        match self {
            Self::Bezier([x1, y1, x2, y2]) => {
                (0.0..=1.0).contains(&x1)
                    && (x1..=1.0).contains(&x2)
                    && (Y_MIN..=Y_MAX).contains(&y1)
                    && (Y_MIN..=Y_MAX).contains(&y2)
            }
            _ => true,
        }
    }

    pub fn can_subdivide(self) -> bool {
        matches!(self, Self::Bezier([_, a, _, b]) if 0. <= a && a <= b && b <= 1.)
    }

    pub fn point(self, t: f64) -> [f64; 2] {
        let Self::Bezier([x1, y1, x2, y2]) = self else {
            return [t, self.progress(t)];
        };
        let u = 1. - t;
        let axis = |a, b| 3. * u * t * (u * a + t * b) + t * t * t;

        [axis(x1, x2), axis(y1, y2)]
    }

    // The parameter t is not elapsed time. Invert x(t) by bisection,
    // including curves with a horizontal time derivative at either end.
    fn parameter(self, time: f64) -> f64 {
        let (mut lo, mut hi) = (0., 1.);
        for _ in 0..48 {
            let mid = (lo + hi) * 0.5;
            let x = self.point(mid)[0];
            if x == time {
                return mid;
            }
            if x < time {
                lo = mid
            } else {
                hi = mid
            }
        }
        (lo + hi) * 0.5
    }

    pub fn progress(self, time: f64) -> f64 {
        if self.is_linear() || time <= 0. || time >= 1. {
            return time.clamp(0., 1.);
        }
        match self {
            Self::Bezier(_) => self.point(self.parameter(time))[1],
            Self::Spring => {
                // A damped oscillator starts at rest and settles exactly at the end.
                let phase = 5. * std::f64::consts::PI * time;
                1. - (1. - time).powi(5) * (phase.cos() + phase.sin() / std::f64::consts::PI)
            }
            Self::Bounce => {
                // The initial drop and three parabolic rebounds share one gravity.
                let u = time * 2.75;
                if u < 1. {
                    u * u
                } else if u < 2. {
                    0.75 + (u - 1.5).powi(2)
                } else if u < 2.5 {
                    0.9375 + (u - 2.25).powi(2)
                } else {
                    0.984375 + (u - 2.625).powi(2)
                }
            }
        }
    }

    // De Casteljau subdivision keeps the same motion when a key is inserted.
    pub fn split(self, time: f64) -> (Self, Self) {
        if self.is_linear() {
            return (self, self);
        }
        let Self::Bezier(p) = self else {
            unreachable!("Only monotone cubics are subdivided")
        };
        let t = self.parameter(time);
        let lerp = |a: f64, b: f64| a + (b - a) * t;
        let mut left = [0.25, 0.25, 0.75, 0.75];
        let mut right = left;
        for i in 0..2 {
            let a = lerp(0., p[i]);
            let b = lerp(p[i], p[i + 2]);
            let c = lerp(p[i + 2], 1.);
            let d = lerp(a, b);
            let e = lerp(b, c);
            let m = lerp(d, e);
            if m > 0. {
                left[i] = a / m;
                left[i + 2] = d / m;
            }
            if m < 1. {
                right[i] = (e - m) / (1. - m);
                right[i + 2] = (c - m) / (1. - m);
            }
        }
        (Self::Bezier(left), Self::Bezier(right))
    }
}

#[cfg(test)]
mod tests {
    use super::Easing;

    #[test]
    fn timing_inverts_the_horizontal_axis_and_handles_flat_endpoints() {
        let cubic = Easing::Bezier([0., 0., 0., 1.]);
        // x(t) = t^3, so x = 1/8 corresponds to t = 1/2.
        assert_eq!(cubic.progress(0.125), 0.5);
        assert_eq!(Easing::LINEAR.progress(0.25), 0.25);
        assert!((Easing::IN.progress(0.5) - 0.3153568125).abs() < 1e-9);
        assert!((Easing::OUT.progress(0.5) - 0.6846431875).abs() < 1e-9);
        assert!(Easing::IN_OUT.progress(0.25) < 0.25);
        assert!(Easing::IN_OUT.progress(0.75) > 0.75);
        for curve in [
            cubic,
            Easing::IN,
            Easing::OUT,
            Easing::IN_OUT,
            Easing::Bezier([0.2, 0.3, 0.4, 0.99]),
        ] {
            assert_eq!(curve.progress(0.), 0.);
            assert_eq!(curve.progress(1.), 1.);
            for cut in [0.01, 0.3, 0.5, 0.97] {
                let (a, b) = curve.split(cut);
                assert!(a.valid() && b.valid());
                let y = curve.progress(cut);
                for i in 0..=100 {
                    let x = i as f64 / 100.;
                    let split = if x < cut {
                        a.progress(x / cut) * y
                    } else {
                        y + b.progress((x - cut) / (1. - cut)) * (1. - y)
                    };
                    assert!((split - curve.progress(x)).abs() < 1e-10);
                }
            }
        }
    }
}
