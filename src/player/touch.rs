//! Multi-touch gesture recognition, independent of the engine.
//!
//! Layout (logical pixels, origin top-left):
//! * left half: a floating virtual joystick that appears where the finger lands;
//! * right half: drag to look, quick tap = break block, long press = place block;
//! * a round jump button in the bottom-right corner.
//!
//! Touches that start over a UI widget are ignored so buttons stay usable.

use bevy::math::Vec2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Started,
    Moved,
    Ended,
    Canceled,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TouchSample {
    pub id: u64,
    pub position: Vec2,
    pub phase: Phase,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TouchConfig {
    pub joystick_radius: f32,
    /// Radians of rotation per logical pixel dragged.
    pub look_sensitivity: f32,
    pub tap_max_secs: f32,
    pub tap_max_travel: f32,
    pub long_press_secs: f32,
    pub jump_button_radius: f32,
    /// Offset of the jump button centre from the bottom-right corner.
    pub jump_button_inset: Vec2,
}

impl Default for TouchConfig {
    fn default() -> Self {
        TouchConfig {
            joystick_radius: 70.0,
            look_sensitivity: 0.006,
            tap_max_secs: 0.3,
            tap_max_travel: 14.0,
            long_press_secs: 0.45,
            jump_button_radius: 52.0,
            jump_button_inset: Vec2::new(100.0, 190.0),
        }
    }
}

impl TouchConfig {
    pub fn jump_button_center(&self, screen: Vec2) -> Vec2 {
        screen - self.jump_button_inset
    }
}

/// Per-frame result of gesture processing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TouchOutput {
    /// x = strafe right, y = forward; length ≤ 1.
    pub move_axis: Vec2,
    /// Yaw/pitch change in radians (x = yaw left-positive, y = pitch up-positive).
    pub look_delta: Vec2,
    pub jump: bool,
    pub break_block: bool,
    pub place_block: bool,
}

#[derive(Clone, Copy, Debug)]
struct Stick {
    id: u64,
    origin: Vec2,
    current: Vec2,
}

#[derive(Clone, Copy, Debug)]
struct Look {
    id: u64,
    start: Vec2,
    last: Vec2,
    started_at: f32,
    travel: f32,
    long_press_fired: bool,
}

#[derive(Clone, Debug, Default)]
pub struct TouchControls {
    pub config: TouchConfig,
    stick: Option<Stick>,
    look: Option<Look>,
    jump_touch: Option<u64>,
    ignored: Vec<u64>,
    pending: TouchOutput,
}

impl TouchControls {
    pub fn new(config: TouchConfig) -> Self {
        TouchControls {
            config,
            ..Default::default()
        }
    }

    /// Current joystick (origin, knob) positions, for drawing.
    pub fn joystick(&self) -> Option<(Vec2, Vec2)> {
        self.stick.map(|s| {
            let offset = (s.current - s.origin).clamp_length_max(self.config.joystick_radius);
            (s.origin, s.origin + offset)
        })
    }

    pub fn active_touches(&self) -> usize {
        self.stick.is_some() as usize
            + self.look.is_some() as usize
            + self.jump_touch.is_some() as usize
    }

    /// Feeds one touch event. `over_ui` reports whether a point is covered by
    /// an interactive widget.
    pub fn handle(
        &mut self,
        sample: TouchSample,
        now: f32,
        screen: Vec2,
        over_ui: impl Fn(Vec2) -> bool,
    ) {
        match sample.phase {
            Phase::Started => self.start(sample, now, screen, over_ui),
            Phase::Moved => self.moved(sample),
            Phase::Ended => self.end(sample.id, now, true),
            Phase::Canceled => self.end(sample.id, now, false),
        }
    }

    fn start(&mut self, s: TouchSample, now: f32, screen: Vec2, over_ui: impl Fn(Vec2) -> bool) {
        let jump_center = self.config.jump_button_center(screen);
        if s.position.distance(jump_center) <= self.config.jump_button_radius {
            self.jump_touch = Some(s.id);
            return;
        }
        if over_ui(s.position) {
            self.ignored.push(s.id);
            return;
        }
        if s.position.x < screen.x * 0.5 {
            if self.stick.is_none() {
                self.stick = Some(Stick {
                    id: s.id,
                    origin: s.position,
                    current: s.position,
                });
            }
        } else if self.look.is_none() {
            self.look = Some(Look {
                id: s.id,
                start: s.position,
                last: s.position,
                started_at: now,
                travel: 0.0,
                long_press_fired: false,
            });
        }
    }

    fn moved(&mut self, s: TouchSample) {
        if let Some(stick) = self.stick.as_mut().filter(|st| st.id == s.id) {
            stick.current = s.position;
        }
        if let Some(look) = self.look.as_mut().filter(|l| l.id == s.id) {
            let delta = s.position - look.last;
            look.last = s.position;
            look.travel = look.travel.max(s.position.distance(look.start));
            // Dragging right turns right (negative yaw); dragging up looks up.
            self.pending.look_delta += Vec2::new(-delta.x, -delta.y) * self.config.look_sensitivity;
        }
    }

    fn end(&mut self, id: u64, now: f32, completed: bool) {
        self.ignored.retain(|i| *i != id);
        if self.jump_touch == Some(id) {
            self.jump_touch = None;
        }
        if self.stick.is_some_and(|s| s.id == id) {
            self.stick = None;
        }
        if let Some(look) = self.look.filter(|l| l.id == id) {
            self.look = None;
            let quick = now - look.started_at <= self.config.tap_max_secs;
            if completed
                && quick
                && look.travel <= self.config.tap_max_travel
                && !look.long_press_fired
            {
                self.pending.break_block = true;
            }
        }
    }

    /// Returns the accumulated output for this frame and clears one-shot actions.
    pub fn take_output(&mut self, now: f32) -> TouchOutput {
        if let Some(look) = self.look.as_mut() {
            if !look.long_press_fired
                && look.travel <= self.config.tap_max_travel
                && now - look.started_at >= self.config.long_press_secs
            {
                look.long_press_fired = true;
                self.pending.place_block = true;
            }
        }
        let move_axis = self
            .stick
            .map(|s| {
                let d = (s.current - s.origin) / self.config.joystick_radius;
                // Screen y grows downwards; pushing up means forward.
                Vec2::new(d.x, -d.y).clamp_length_max(1.0)
            })
            .unwrap_or(Vec2::ZERO);
        let out = TouchOutput {
            move_axis,
            jump: self.jump_touch.is_some(),
            ..self.pending
        };
        self.pending = TouchOutput::default();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Vec2 = Vec2::new(1000.0, 600.0);

    fn ev(id: u64, x: f32, y: f32, phase: Phase) -> TouchSample {
        TouchSample {
            id,
            position: Vec2::new(x, y),
            phase,
        }
    }

    fn no_ui(_: Vec2) -> bool {
        false
    }

    #[test]
    fn joystick_moves_forward_and_resets() {
        let mut c = TouchControls::default();
        c.handle(ev(1, 200.0, 400.0, Phase::Started), 0.0, SCREEN, no_ui);
        c.handle(ev(1, 200.0, 330.0, Phase::Moved), 0.1, SCREEN, no_ui);
        let out = c.take_output(0.1);
        assert!((out.move_axis.y - 1.0).abs() < 1e-5);
        assert!(out.move_axis.x.abs() < 1e-5);
        // Beyond the radius the axis saturates.
        c.handle(ev(1, 500.0, 400.0, Phase::Moved), 0.2, SCREEN, no_ui);
        assert!((c.take_output(0.2).move_axis.length() - 1.0).abs() < 1e-5);
        c.handle(ev(1, 500.0, 400.0, Phase::Ended), 0.3, SCREEN, no_ui);
        assert_eq!(c.take_output(0.3).move_axis, Vec2::ZERO);
    }

    #[test]
    fn simultaneous_move_and_look() {
        let mut c = TouchControls::default();
        c.handle(ev(1, 100.0, 300.0, Phase::Started), 0.0, SCREEN, no_ui);
        c.handle(ev(2, 700.0, 300.0, Phase::Started), 0.0, SCREEN, no_ui);
        assert_eq!(c.active_touches(), 2);
        c.handle(ev(1, 135.0, 300.0, Phase::Moved), 0.05, SCREEN, no_ui);
        c.handle(ev(2, 750.0, 280.0, Phase::Moved), 0.05, SCREEN, no_ui);
        let out = c.take_output(0.05);
        assert!(out.move_axis.x > 0.4);
        assert!(out.look_delta.x < 0.0, "drag right turns right");
        assert!(out.look_delta.y > 0.0, "drag up looks up");
        // Look delta is consumed.
        assert_eq!(c.take_output(0.06).look_delta, Vec2::ZERO);
    }

    #[test]
    fn tap_breaks_long_press_places() {
        let mut c = TouchControls::default();
        c.handle(ev(5, 800.0, 200.0, Phase::Started), 1.0, SCREEN, no_ui);
        c.handle(ev(5, 800.0, 200.0, Phase::Ended), 1.1, SCREEN, no_ui);
        let out = c.take_output(1.1);
        assert!(out.break_block && !out.place_block);

        c.handle(ev(6, 800.0, 200.0, Phase::Started), 2.0, SCREEN, no_ui);
        assert!(!c.take_output(2.2).place_block);
        assert!(c.take_output(2.5).place_block);
        assert!(!c.take_output(2.6).place_block, "fires only once");
        c.handle(ev(6, 800.0, 200.0, Phase::Ended), 2.7, SCREEN, no_ui);
        assert!(!c.take_output(2.7).break_block);
    }

    #[test]
    fn drag_is_not_a_tap() {
        let mut c = TouchControls::default();
        c.handle(ev(5, 800.0, 200.0, Phase::Started), 0.0, SCREEN, no_ui);
        c.handle(ev(5, 860.0, 200.0, Phase::Moved), 0.1, SCREEN, no_ui);
        c.handle(ev(5, 860.0, 200.0, Phase::Ended), 0.15, SCREEN, no_ui);
        assert!(!c.take_output(0.15).break_block);
    }

    #[test]
    fn jump_button_and_ui_are_respected() {
        let mut c = TouchControls::default();
        let jump = c.config.jump_button_center(SCREEN);
        c.handle(ev(9, jump.x, jump.y, Phase::Started), 0.0, SCREEN, no_ui);
        assert!(c.take_output(0.0).jump);
        c.handle(ev(9, jump.x, jump.y, Phase::Ended), 0.1, SCREEN, no_ui);
        assert!(!c.take_output(0.1).jump);

        c.handle(ev(3, 300.0, 580.0, Phase::Started), 0.0, SCREEN, |p| {
            p.y > 550.0
        });
        c.handle(ev(3, 330.0, 500.0, Phase::Moved), 0.1, SCREEN, no_ui);
        assert_eq!(c.take_output(0.1).move_axis, Vec2::ZERO);
        assert_eq!(c.active_touches(), 0);
    }

    #[test]
    fn canceled_touch_does_not_break() {
        let mut c = TouchControls::default();
        c.handle(ev(4, 900.0, 100.0, Phase::Started), 0.0, SCREEN, no_ui);
        c.handle(ev(4, 900.0, 100.0, Phase::Canceled), 0.05, SCREEN, no_ui);
        assert!(!c.take_output(0.05).break_block);
    }
}
