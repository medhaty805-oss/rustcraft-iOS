//! Day/night cycle maths.

use std::f32::consts::TAU;

/// Normalised time of day: 0.0 = sunrise, 0.25 = noon, 0.5 = sunset, 0.75 = midnight.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DayNightCycle {
    pub time: f32,
    pub day_length_secs: f32,
    pub paused: bool,
}

impl Default for DayNightCycle {
    fn default() -> Self {
        DayNightCycle {
            time: 0.1,
            day_length_secs: 600.0,
            paused: false,
        }
    }
}

impl DayNightCycle {
    pub fn new(time: f32, day_length_secs: f32) -> Self {
        DayNightCycle {
            time: time.rem_euclid(1.0),
            day_length_secs: day_length_secs.max(1.0),
            paused: false,
        }
    }

    pub fn advance(&mut self, delta_secs: f32) {
        if !self.paused {
            self.time = (self.time + delta_secs / self.day_length_secs).rem_euclid(1.0);
        }
    }

    /// Sun elevation angle in radians (0 at horizon, π/2 at noon, negative at night).
    pub fn sun_angle(&self) -> f32 {
        self.time * TAU
    }

    /// Sun height factor in [-1, 1].
    pub fn sun_height(&self) -> f32 {
        self.sun_angle().sin()
    }

    pub fn is_day(&self) -> bool {
        self.sun_height() > 0.0
    }

    /// Daylight factor in [0, 1] with soft twilight.
    pub fn daylight(&self) -> f32 {
        ((self.sun_height() + 0.1) / 0.4).clamp(0.0, 1.0)
    }

    /// Directional light illuminance in lux.
    pub fn sun_illuminance(&self) -> f32 {
        self.daylight() * 10_000.0
    }

    /// Ambient light brightness (never fully dark so night stays playable).
    pub fn ambient_brightness(&self) -> f32 {
        80.0 + self.daylight() * 420.0
    }

    /// Sky colour in sRGB.
    pub fn sky_color(&self) -> [f32; 3] {
        let night = [0.02, 0.03, 0.08];
        let day = [0.50, 0.74, 0.98];
        let dusk = [0.95, 0.55, 0.30];
        let d = self.daylight();
        let mut c = [0.0; 3];
        for i in 0..3 {
            c[i] = night[i] + (day[i] - night[i]) * d;
        }
        // Tint towards orange around sunrise/sunset.
        let twilight = (1.0 - (self.sun_height().abs() / 0.25)).clamp(0.0, 1.0) * 0.6;
        for i in 0..3 {
            c[i] += (dusk[i] - c[i]) * twilight;
        }
        c
    }

    /// "HH:MM" clock where 0.0 maps to 06:00.
    pub fn clock(&self) -> String {
        let minutes = ((self.time * 24.0 * 60.0) as u32 + 6 * 60) % (24 * 60);
        format!("{:02}:{:02}", minutes / 60, minutes % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advances_and_wraps() {
        let mut c = DayNightCycle::new(0.9, 100.0);
        c.advance(20.0);
        assert!((c.time - 0.1).abs() < 1e-5);
        c.paused = true;
        c.advance(50.0);
        assert!((c.time - 0.1).abs() < 1e-5);
    }

    #[test]
    fn noon_is_bright_midnight_is_dark() {
        let noon = DayNightCycle::new(0.25, 600.0);
        let midnight = DayNightCycle::new(0.75, 600.0);
        assert!(noon.is_day() && !midnight.is_day());
        assert!((noon.daylight() - 1.0).abs() < 1e-5);
        assert_eq!(midnight.daylight(), 0.0);
        assert!(noon.sun_illuminance() > midnight.sun_illuminance());
        assert!(midnight.ambient_brightness() > 0.0);
        let (n, m) = (noon.sky_color(), midnight.sky_color());
        assert!(n[2] > m[2]);
    }

    #[test]
    fn clock_format() {
        assert_eq!(DayNightCycle::new(0.0, 600.0).clock(), "06:00");
        assert_eq!(DayNightCycle::new(0.25, 600.0).clock(), "12:00");
        assert_eq!(DayNightCycle::new(0.75, 600.0).clock(), "00:00");
    }
}
