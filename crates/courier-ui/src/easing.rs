use std::time::{Duration, Instant};

/// Cubic Bézier timing function matching CSS `cubic-bezier(x1, y1, x2, y2)` and
/// the `bezier-easing` algorithm (Newton-Raphson with bisection fallback).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CubicBezier {
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
}

impl CubicBezier {
    /// Crisp deceleration curve suitable for desktop panels and progress bars.
    pub const SNAPPY_OUT: Self = Self::new(0.22, 1.0, 0.36, 1.0);

    /// Balanced ease-in-out curve for gentle state transitions.
    #[allow(dead_code)]
    pub const EASE_IN_OUT: Self = Self::new(0.4, 0.0, 0.2, 1.0);

    /// Linear timing (useful for accurate countdown progress).
    #[allow(dead_code)]
    pub const LINEAR: Self = Self::new(0.0, 0.0, 1.0, 1.0);

    pub const fn new(x1: f32, y1: f32, x2: f32, y2: f32) -> Self {
        Self { x1, y1, x2, y2 }
    }

    /// Evaluates the easing curve at normalized time `x` in `[0.0, 1.0]`.
    pub fn sample(self, x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        if x <= 0.0 {
            return 0.0;
        }
        if x >= 1.0 {
            return 1.0;
        }
        if (self.x1 - self.y1).abs() < 1e-6 && (self.x2 - self.y2).abs() < 1e-6 {
            return x;
        }

        let t = self.solve_curve_x(x);
        Self::calc_bezier(t, self.y1, self.y2)
    }

    fn calc_bezier(t: f32, a1: f32, a2: f32) -> f32 {
        let a = 1.0 - 3.0 * a2 + 3.0 * a1;
        let b = 3.0 * a2 - 6.0 * a1;
        let c = 3.0 * a1;
        ((a * t + b) * t + c) * t
    }

    fn get_slope(t: f32, a1: f32, a2: f32) -> f32 {
        let a = 1.0 - 3.0 * a2 + 3.0 * a1;
        let b = 3.0 * a2 - 6.0 * a1;
        let c = 3.0 * a1;
        3.0 * a * t * t + 2.0 * b * t + c
    }

    fn solve_curve_x(self, x: f32) -> f32 {
        // Fast Newton-Raphson iterations first.
        let mut t = x;
        for _ in 0..5 {
            let slope = Self::get_slope(t, self.x1, self.x2);
            if slope.abs() < 1e-6 {
                break;
            }
            let current_x = Self::calc_bezier(t, self.x1, self.x2) - x;
            t -= current_x / slope;
            if current_x.abs() < 1e-5 {
                return t.clamp(0.0, 1.0);
            }
        }

        // Fallback to guaranteed-convergent bisection.
        let mut low = 0.0_f32;
        let mut high = 1.0_f32;
        t = x;
        for _ in 0..12 {
            let current_x = Self::calc_bezier(t, self.x1, self.x2);
            if (current_x - x).abs() < 1e-5 {
                return t;
            }
            if x > current_x {
                low = t;
            } else {
                high = t;
            }
            t = 0.5 * (low + high);
        }
        t
    }
}

/// Time-based scalar interpolation driven by a `CubicBezier` curve.
#[derive(Debug, Clone, Copy)]
pub struct Tween {
    from: f32,
    to: f32,
    started_at: Instant,
    duration: Duration,
    curve: CubicBezier,
}

impl Tween {
    pub fn settled(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            started_at: Instant::now(),
            duration: Duration::ZERO,
            curve: CubicBezier::SNAPPY_OUT,
        }
    }

    pub fn new(
        from: f32,
        to: f32,
        started_at: Instant,
        duration: Duration,
        curve: CubicBezier,
    ) -> Self {
        Self {
            from,
            to,
            started_at,
            duration,
            curve,
        }
    }

    pub fn retarget(&mut self, target: f32, now: Instant, duration: Duration, curve: CubicBezier) {
        let current = self.value_at(now);
        if (current - target).abs() < 1e-4 {
            self.from = target;
            self.to = target;
            self.duration = Duration::ZERO;
            self.started_at = now;
            self.curve = curve;
            return;
        }
        self.from = current;
        self.to = target;
        self.started_at = now;
        self.duration = duration;
        self.curve = curve;
    }

    #[allow(dead_code)]
    pub fn target(&self) -> f32 {
        self.to
    }

    pub fn is_active(&self, now: Instant) -> bool {
        !self.duration.is_zero()
            && (self.to - self.from).abs() >= 1e-4
            && now.saturating_duration_since(self.started_at) < self.duration
    }

    pub fn value_at(&self, now: Instant) -> f32 {
        if self.duration.is_zero() {
            return self.to;
        }
        let elapsed = now.saturating_duration_since(self.started_at);
        if elapsed >= self.duration {
            return self.to;
        }
        let raw_t = (elapsed.as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0);
        let eased = self.curve.sample(raw_t);
        self.from + (self.to - self.from) * eased
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bezier_endpoints_and_monotonicity() {
        let curve = CubicBezier::SNAPPY_OUT;
        assert!((curve.sample(0.0) - 0.0).abs() < 1e-5);
        assert!((curve.sample(1.0) - 1.0).abs() < 1e-5);

        let mut prev = 0.0;
        for step in 1..=20 {
            let x = step as f32 / 20.0;
            let y = curve.sample(x);
            assert!(y >= prev - 1e-5, "curve must be monotonic at x={x}");
            prev = y;
        }
        // SNAPPY_OUT rises faster than linear at midpoint.
        assert!(curve.sample(0.5) > 0.75);
    }

    #[test]
    fn linear_curve_matches_identity() {
        for step in 0..=10 {
            let x = step as f32 / 10.0;
            assert!((CubicBezier::LINEAR.sample(x) - x).abs() < 1e-5);
        }
    }

    #[test]
    fn tween_interpolates_and_retargets_smoothly() {
        let t0 = Instant::now();
        let mut tween = Tween::new(
            0.0,
            1.0,
            t0,
            Duration::from_millis(200),
            CubicBezier::SNAPPY_OUT,
        );
        assert!(tween.is_active(t0 + Duration::from_millis(50)));
        let mid = tween.value_at(t0 + Duration::from_millis(100));
        assert!(mid > 0.7 && mid < 1.0);

        tween.retarget(
            0.0,
            t0 + Duration::from_millis(100),
            Duration::from_millis(200),
            CubicBezier::SNAPPY_OUT,
        );
        assert!((tween.value_at(t0 + Duration::from_millis(100)) - mid).abs() < 1e-4);
        assert!(!tween.is_active(t0 + Duration::from_millis(320)));
        assert!((tween.value_at(t0 + Duration::from_millis(320)) - 0.0).abs() < 1e-4);
    }
}
