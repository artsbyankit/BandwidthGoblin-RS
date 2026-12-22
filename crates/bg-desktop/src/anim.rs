//! Small animation helpers. egui has no CSS transitions, so these stand in for
//! the design's `--spring` easing and its slow colour fades.

use eframe::egui::Color32;

/// A value that chases its target with a little overshoot, like the design's spring.
#[derive(Clone, Copy)]
pub struct Spring {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
}

impl Spring {
    pub const fn new(value: f32) -> Self {
        Self { value, velocity: 0.0, target: value }
    }

    pub fn step(&mut self, dt: f32) {
        // The fast spatial spring: stiffness 800, damping ratio 0.6.
        const STIFFNESS: f32 = 800.0;
        const DAMPING: f32 = 33.9;
        // Two half steps keep it stable when a frame is late.
        for _ in 0..4 {
            let h = dt * 0.25;
            let accel = STIFFNESS * (self.target - self.value) - DAMPING * self.velocity;
            self.velocity += accel * h;
            self.value += self.velocity * h;
        }
    }

    pub fn moving(&self) -> bool {
        (self.target - self.value).abs() > 0.002 || self.velocity.abs() > 0.02
    }
}

/// `a` with `t` of `b` mixed in (0 = all a, 1 = all b).
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_premultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

/// A colour that drifts toward a target over about a second and a half.
#[derive(Clone, Copy)]
pub struct Drift {
    now: [f32; 3],
}

impl Drift {
    pub fn new(c: Color32) -> Self {
        Self { now: [c.r() as f32, c.g() as f32, c.b() as f32] }
    }

    /// Moves toward `target`; returns true while it is still changing.
    pub fn step(&mut self, target: Color32, dt: f32) -> bool {
        let goal = [target.r() as f32, target.g() as f32, target.b() as f32];
        let k = 1.0 - (-dt * 3.0).exp();
        let mut moving = false;
        for (c, g) in self.now.iter_mut().zip(goal) {
            if (g - *c).abs() > 0.5 {
                *c += (g - *c) * k;
                moving = true;
            } else {
                *c = g;
            }
        }
        moving
    }

    pub fn set(&mut self, c: Color32) {
        *self = Self::new(c);
    }

    pub fn color(&self) -> Color32 {
        Color32::from_rgb(self.now[0] as u8, self.now[1] as u8, self.now[2] as u8)
    }
}

/// Ease-out, the design's `--out` curve near enough: fast start, soft landing.
pub fn ease_in_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

pub fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

/// Text that changes like an odometer: only the characters that changed move.
/// The old one lifts away as the new one rises in (`RollNumber` in the released app).
#[derive(Default)]
pub struct Roll {
    pub from: String,
    pub to: String,
    pub at: f64,
    /// When it was last drawn.
    pub seen: f64,
}

impl Roll {
    pub const SECS: f64 = 0.34;

    pub fn set(&mut self, text: &str, now: f64) {
        if self.to != text {
            self.from = std::mem::replace(&mut self.to, text.to_owned());
            self.at = now;
        }
    }

    pub fn progress(&self, now: f64) -> f32 {
        ((now - self.at) / Self::SECS) as f32
    }
}

/// The motion physics system of Material 3 Expressive (m3.material.io/styles/motion): every
/// movement is a spring, named by what it moves and how big that is. Spatial springs move
/// things (place, size, turn) and run a little past before settling; effects springs change
/// colour and opacity and never overshoot. Fast is for small parts (a switch, a button),
/// the plain one for things that cover part of the window (a sheet), slow for the whole window.
/// The figures are the expressive scheme's damping ratio and stiffness.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Motion {
    FastSpatial,
    Spatial,
    SlowSpatial,
    FastEffects,
    Effects,
    SlowEffects,
    /// The standard scheme's spatial springs: barely any bounce. For sheets, whose text
    /// would otherwise be seen to shake as it settles.
    CalmFastSpatial,
    CalmSpatial,
}

impl Motion {
    /// (damping ratio, stiffness).
    pub const fn spring(self) -> (f32, f32) {
        match self {
            Motion::FastSpatial => (0.6, 800.0),
            Motion::Spatial => (0.8, 380.0),
            Motion::SlowSpatial => (0.8, 200.0),
            Motion::FastEffects => (1.0, 3800.0),
            Motion::Effects => (1.0, 1600.0),
            Motion::SlowEffects => (1.0, 800.0),
            Motion::CalmFastSpatial => (0.9, 1400.0),
            Motion::CalmSpatial => (0.9, 700.0),
        }
    }

    /// Where this spring is `secs` after being let go from 0 toward 1: for motion that runs
    /// on a clock (something arriving) and is never interrupted. Before 0 it is 0.
    pub fn at(self, secs: f32) -> f32 {
        if secs <= 0.0 {
            return 0.0;
        }
        let (damping, stiffness) = self.spring();
        let w = stiffness.sqrt();
        if damping >= 1.0 {
            1.0 - (-w * secs).exp() * (1.0 + w * secs)
        } else {
            let wd = w * (1.0 - damping * damping).sqrt();
            1.0 - (-damping * w * secs).exp() * ((wd * secs).cos() + damping * w / wd * (wd * secs).sin())
        }
    }

    /// About how long it takes to come to rest, in seconds.
    pub fn settle(self) -> f64 {
        let (damping, stiffness) = self.spring();
        (if damping >= 1.0 { 8.0 } else { 6.5 / damping } / stiffness.sqrt()) as f64
    }
}

#[derive(Clone, Copy)]
struct Glide {
    at: f32,
    speed: f32,
    pass: u64,
}

/// A value that follows `target` on one of the springs above. It keeps its speed when the
/// target changes mid-way, so an interrupted motion turns round smoothly. The first time it
/// is asked for it is simply at the target; with `on` false (Performance mode) it jumps.
pub fn motion(ctx: &eframe::egui::Context, id: impl std::hash::Hash + std::fmt::Debug, target: f32, token: Motion, on: bool) -> f32 {
    if !on {
        return target;
    }
    let id = eframe::egui::Id::unique(("spring", id));
    let pass = ctx.cumulative_pass_nr();
    let mut s = ctx.data(|d| d.get_temp::<Glide>(id)).unwrap_or(Glide { at: target, speed: 0.0, pass });
    if s.pass != pass || s.at != target {
        if s.pass != pass {
            let dt = ctx.input(|i| i.stable_dt).min(1.0 / 30.0);
            let (damping, stiffness) = token.spring();
            let w = stiffness.sqrt();
            // Small steps: the stiffest spring would run away on a whole frame.
            let steps = (dt * w / 0.15).ceil().max(1.0);
            let h = dt / steps;
            for _ in 0..steps as usize {
                s.speed += (stiffness * (target - s.at) - 2.0 * damping * w * s.speed) * h;
                s.at += s.speed * h;
            }
            s.pass = pass;
        }
        let near = 0.002 * target.abs().max(1.0);
        if (target - s.at).abs() < near && s.speed.abs() < near * 8.0 {
            (s.at, s.speed) = (target, 0.0);
        } else {
            ctx.request_repaint();
        }
    }
    ctx.data_mut(|d| d.insert_temp(id, s));
    s.at
}

/// Puts a spring at `value`, at rest, so its next move starts from there.
pub fn spring_set(ctx: &eframe::egui::Context, id: impl std::hash::Hash + std::fmt::Debug, value: f32) {
    let id = eframe::egui::Id::unique(("spring", id));
    ctx.data_mut(|d| d.insert_temp(id, Glide { at: value, speed: 0.0, pass: 0 }));
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Motion; 6] = [Motion::FastSpatial, Motion::Spatial, Motion::SlowSpatial, Motion::FastEffects, Motion::Effects, Motion::SlowEffects];

    #[test]
    fn springs_start_at_rest_and_arrive() {
        for m in ALL {
            assert_eq!(m.at(0.0), 0.0);
            assert!((m.at(m.settle() as f32) - 1.0).abs() < 0.01, "{m:?} has not arrived when it says it has");
            assert!((m.at(5.0) - 1.0).abs() < 1e-4);
        }
    }

    #[test]
    fn only_spatial_springs_run_past() {
        for m in ALL {
            let peak = (0..2000).map(|i| m.at(i as f32 / 1000.0)).fold(0.0, f32::max);
            let spatial = matches!(m, Motion::FastSpatial | Motion::Spatial | Motion::SlowSpatial);
            assert_eq!(peak > 1.001, spatial, "{m:?} peaks at {peak}");
        }
        // The calm springs barely pass their mark: under one part in a hundred.
        for m in [Motion::CalmFastSpatial, Motion::CalmSpatial] {
            let peak = (0..2000).map(|i| m.at(i as f32 / 1000.0)).fold(0.0, f32::max);
            assert!(peak < 1.01, "{m:?} peaks at {peak}");
            assert!(peak < 1.12, "{m:?} overshoots too far: {peak}");
        }
    }

    #[test]
    fn the_cat_spring_stays_steady_on_a_late_frame() {
        let mut s = Spring::new(0.0);
        s.target = 1.0;
        for _ in 0..90 {
            s.step(1.0 / 30.0);
            assert!(s.value.abs() < 2.0);
        }
        assert!(!s.moving());
    }
}
