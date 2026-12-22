//! The cat on the pause button. Its two eyes are the pause bars; left alone it
//! blinks, winks and reacts to what the downloads are doing. Moods and numbers
//! come from Plexo's `Pet.tsx` / `pet.css`.

use crate::anim::Spring;
use eframe::egui::{pos2, vec2, Color32, Painter, Pos2, Shape, Stroke, Vec2};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mood {
    Neutral,
    Happy,
    Wink,
    Surprised,
    Worried,
    Curious,
    Grumpy,
    Angry,
    Sleepy,
    Drowsy,
    Yawn,
    Love,
    Shy,
    Content,
    Owo,
    Skeptical,
    Bliss,
}

/// Per eye: height scale, vertical offset, rotation in degrees. Then the head tilt.
fn shape(mood: Mood) -> ([f32; 3], [f32; 3], f32) {
    let both = |e: [f32; 3]| (e, e, 0.0);
    match mood {
        // At rest it is the logo: two tall bars, set low in the head, and no mouth.
        Mood::Neutral => both([0.78, 2.5, 0.0]),
        Mood::Happy => both([0.08, 0.6, 0.0]),
        Mood::Wink => ([0.78, 2.5, 0.0], [0.08, 0.6, 0.0], 0.0),
        Mood::Surprised => both([0.9, 2.0, 0.0]),
        Mood::Worried => ([0.55, 1.6, 18.0], [0.55, 1.6, -18.0], 0.0),
        Mood::Curious => ([0.55, 1.8, 0.0], [0.8, 0.4, 0.0], 12.0),
        Mood::Grumpy => ([0.5, 1.4, -28.0], [0.5, 1.4, 28.0], 0.0),
        Mood::Angry => ([0.44, 1.6, -38.0], [0.44, 1.6, 38.0], 0.0),
        Mood::Sleepy => both([0.1, 1.8, 0.0]),
        Mood::Drowsy => ([0.34, 1.6, 0.0], [0.34, 1.6, 0.0], 8.0),
        Mood::Yawn => both([0.08, 0.2, 0.0]),
        // The hearts and the U-eyes are drawn instead of the bars, which shrink away.
        Mood::Love => both([0.0, 0.6, 0.0]),
        Mood::Bliss => both([0.0, 0.8, 0.0]),
        Mood::Shy => ([0.08, 1.0, 0.0], [0.08, 1.0, 0.0], -10.0),
        Mood::Content => both([0.2, 0.6, 0.0]),
        Mood::Owo => both([0.32, 1.2, 0.0]),
        Mood::Skeptical => ([0.4, 1.6, 0.0], [0.6, 1.5, 0.0], -6.0),
    }
}

/// What floats up beside the head for a moment: a secondary action to the face's own.
#[derive(Clone, Copy)]
enum Say {
    Text(&'static str),
    Drop,
    Anger,
    Heart,
    Spark,
    Note,
}

#[derive(Clone, Copy)]
struct Callout {
    say: Say,
    born: f64,
    life: f32,
    /// Where it starts beside the head, how far it leans as it rises, and its size.
    x: f32,
    lean: f32,
    size: f32,
}

/// Moods it pulls on its own when nothing is going on, and for how long.
const GESTURES: [(Mood, f64); 8] = [(Mood::Curious, 1.8), (Mood::Wink, 0.9), (Mood::Happy, 1.3), (Mood::Grumpy, 1.1), (Mood::Content, 1.5), (Mood::Owo, 1.6), (Mood::Skeptical, 1.7), (Mood::Bliss, 1.8)];

pub struct Pet {
    eyes: [[Spring; 3]; 2],
    tilt: Spring,
    /// 0 = face, 1 = play triangle (up close, while everything is paused).
    play: Spring,
    /// Button press bounce.
    pub press: Spring,
    look: [Spring; 2],
    /// 0 = a face, 1 = plain pause bars (the pointer is on the button).
    awake: Spring,
    /// Hearts for eyes, brows, U-shaped eyes: each fades and grows in when its mood calls.
    hearts: Spring,
    brows: Spring,
    ueyes: Spring,
    mood: Mood,
    mood_at: f64,
    react: Option<(Mood, f64)>,
    /// Moods waiting their turn after the one showing (a yawn, then a start, then a smile).
    script: std::collections::VecDeque<(Mood, f64)>,
    blink_until: f64,
    next_blink: f64,
    next_whim: f64,
    /// The body's own move for the mood: a hop, a shake, a sway.
    bob: Vec2,
    sway: f32,
    /// What the downloads were doing last frame, and how many link problems in a row.
    was_paused: bool,
    was_error: bool,
    errors: u32,
    /// When the pointer last moved, and where it was.
    last_move: f64,
    last_pointer: Vec2,
    /// It follows the pointer for a while, then amuses itself for a while.
    watching: bool,
    next_attention: f64,
    wander: Vec2,
    next_z: f64,
    zs: u32,
    say_at: Option<(Mood, f64)>,
    callouts: Vec<Callout>,
    started: bool,
    dice: u64,
}

impl Default for Pet {
    fn default() -> Self {
        let eye = [Spring::new(0.78), Spring::new(2.5), Spring::new(0.0)];
        Self {
            eyes: [eye; 2],
            tilt: Spring::new(0.0),
            play: Spring::new(0.0),
            press: Spring::new(1.0),
            look: [Spring::new(0.0); 2],
            awake: Spring::new(0.0),
            hearts: Spring::new(0.0),
            brows: Spring::new(0.0),
            ueyes: Spring::new(0.0),
            mood: Mood::Neutral,
            mood_at: 0.0,
            react: None,
            script: Default::default(),
            blink_until: 0.0,
            next_blink: 3.0,
            next_whim: 24.0,
            bob: Vec2::ZERO,
            sway: 0.0,
            was_paused: false,
            was_error: false,
            errors: 0,
            last_move: 0.0,
            last_pointer: Vec2::ZERO,
            watching: true,
            next_attention: 12.0,
            wander: Vec2::ZERO,
            next_z: 0.0,
            zs: 0,
            say_at: None,
            callouts: Vec::new(),
            started: false,
            dice: 0x2545_F491_4F6C_DD1D,
        }
    }
}

impl Pet {
    /// A number from 0 to 1, different every time.
    fn roll(&mut self) -> f64 {
        self.dice ^= self.dice << 13;
        self.dice ^= self.dice >> 7;
        self.dice ^= self.dice << 17;
        (self.dice >> 11) as f64 / (1u64 << 53) as f64
    }

    fn between(&mut self, a: f64, z: f64) -> f64 {
        a + self.roll() * (z - a)
    }

    /// Show a mood for a moment (a click, a finished download).
    pub fn react(&mut self, mood: Mood, now: f64, secs: f64) {
        self.script.clear();
        self.react = Some((mood, now + secs));
    }

    /// A download finished: hearts for eyes, then bashful or blissful.
    pub fn finished(&mut self, now: f64) {
        self.react(Mood::Love, now, 2.0);
        let after = if self.roll() < 0.5 { Mood::Shy } else { Mood::Bliss };
        self.script.push_back((after, 1.6));
    }

    fn say(&mut self, say: Say, now: f64, dx: f32, life: f32) {
        if self.callouts.len() >= 6 {
            return;
        }
        // None is the same twice: each starts a little apart, leans its own way and lasts its own time.
        let (x, lean, size, pace) = (self.between(-3.0, 3.0) as f32, self.between(-5.0, 7.0) as f32, self.between(0.88, 1.14) as f32, self.between(0.85, 1.25) as f32);
        self.callouts.push(Callout { say, born: now, life: life * pace, x: dx + x, lean, size });
    }

    /// The callout that goes with a mood, a moment after the face.
    fn speak(&mut self, mood: Mood, now: f64) {
        let twice = self.roll() < 0.8;
        match mood {
            Mood::Curious => self.say(Say::Text("?"), now, 0.0, 1.3),
            Mood::Surprised => self.say(Say::Text("!"), now, 0.0, 1.0),
            Mood::Worried => self.say(Say::Drop, now, 0.0, 1.5),
            Mood::Angry => self.say(Say::Anger, now, 0.0, 1.3),
            Mood::Owo => self.say(Say::Spark, now, 0.0, 1.3),
            Mood::Skeptical => self.say(Say::Text("…"), now, 0.0, 1.4),
            Mood::Content | Mood::Bliss | Mood::Love => {
                let what = match mood {
                    Mood::Content => Say::Spark,
                    Mood::Bliss => Say::Note,
                    _ => Say::Heart,
                };
                self.say(what, now, 0.0, 1.5);
                if twice {
                    // The second comes after a breath.
                    self.callouts.push(Callout { say: what, born: now + 0.55, life: 1.5, x: -11.0, lean: -3.0, size: 0.85 });
                }
            }
            _ => {}
        }
    }

    /// Advance the face. `base` is the mood the downloads call for, `look_at` is
    /// where the pointer is relative to the button. Returns true while it moves.
    pub fn update(&mut self, base: Mood, paused: bool, hovered: bool, look_at: Option<Vec2>, now: f64, dt: f32, lively: bool) -> bool {
        if !self.started {
            self.started = true;
            self.dice ^= (now * 1e6) as u64 | 1;
            (self.last_move, self.next_blink, self.next_whim, self.next_attention) = (now, now + 2.5, now + 22.0, now + 10.0);
            self.was_paused = paused;
            self.was_error = base == Mood::Worried;
        }
        // For pictures: BG_MOOD=<name> holds one face.
        static HELD: std::sync::OnceLock<Option<Mood>> = std::sync::OnceLock::new();
        let held = *HELD.get_or_init(|| {
            let name = std::env::var("BG_MOOD").ok()?.to_lowercase();
            [Mood::Happy, Mood::Wink, Mood::Surprised, Mood::Worried, Mood::Curious, Mood::Grumpy, Mood::Angry, Mood::Sleepy, Mood::Drowsy, Mood::Yawn, Mood::Love, Mood::Shy, Mood::Content, Mood::Owo, Mood::Skeptical, Mood::Bliss].into_iter().find(|m| format!("{m:?}").to_lowercase() == name)
        });
        if let Some(mood) = held {
            if self.react.is_none_or(|r| r.0 != mood) {
                self.react = Some((mood, now + 3600.0));
            }
        }
        // The pointer moving keeps it awake; left alone for a quarter of a minute it nods off.
        let pointer = look_at.unwrap_or(self.last_pointer);
        let dozing = now - self.last_move > 15.0;
        if (pointer - self.last_pointer).length() > 1.5 {
            if dozing && lively && !paused && base == Mood::Neutral && self.react.is_none() {
                self.react(Mood::Surprised, now, 0.7);
                self.blink_until = now + 0.12;
            }
            (self.last_move, self.last_pointer) = (now, pointer);
        }
        // What the downloads just did: pausing sends it to sleep, resuming wakes it with a
        // yawn and a start; a link problem makes it sad, and angry when it keeps happening.
        let error = base == Mood::Worried;
        if error && !self.was_error {
            self.errors += 1;
        } else if !error && !paused {
            self.errors = 0;
        }
        if lively && paused && !self.was_paused {
            self.react(Mood::Drowsy, now, 0.9);
        } else if lively && !paused && self.was_paused && !error {
            self.react(Mood::Yawn, now, 1.1);
            self.script.extend([(Mood::Surprised, 0.4), (Mood::Happy, 1.1)]);
        }
        (self.was_paused, self.was_error) = (paused, error);

        // The mood showing for a moment, and the next one waiting behind it.
        if matches!(self.react, Some((_, until)) if now >= until) {
            self.react = self.script.pop_front().map(|(mood, secs)| (mood, now + secs));
        }
        let resting = if paused {
            Mood::Sleepy
        } else if error {
            if self.errors > 1 { Mood::Angry } else { Mood::Worried }
        } else if base != Mood::Neutral {
            base
        } else if dozing && lively {
            Mood::Sleepy
        } else {
            Mood::Neutral
        };
        // Mostly it just rests: an expression of its own only now and then.
        if hovered && now >= self.next_whim {
            self.next_whim = now + 6.0;
        }
        if lively && !hovered && resting == Mood::Neutral && self.react.is_none() && now >= self.next_whim {
            let pick = (self.roll() * GESTURES.len() as f64) as usize % GESTURES.len();
            self.react = Some((GESTURES[pick].0, now + GESTURES[pick].1));
            self.next_whim = now + self.between(20.0, 40.0);
        }
        let mood = if lively { self.react.map_or(resting, |r| r.0) } else { Mood::Neutral };
        if mood != self.mood {
            // Anticipation: the eyes close for an instant and the face draws in before the
            // new look opens out, a little past its size and back.
            if lively && !matches!(mood, Mood::Sleepy | Mood::Drowsy | Mood::Neutral) {
                self.blink_until = now + 0.07;
                self.press.value = self.press.value.min(0.93);
            }
            (self.mood, self.mood_at) = (mood, now);
            self.say_at = Some((mood, now + self.between(0.08, 0.3)));
        }
        if let Some((m, at)) = self.say_at {
            if now >= at {
                self.say_at = None;
                if m == self.mood && !hovered {
                    self.speak(m, now);
                }
            }
        }
        // z z Z while it sleeps, unhurried: a breath between each, a longer one after the Z.
        if self.mood == Mood::Sleepy && !hovered && lively {
            if self.next_z < self.mood_at {
                self.next_z = now + 1.4;
            }
            if now >= self.next_z {
                let big = self.zs % 3 == 2;
                self.say(Say::Text(if big { "Z" } else { "z" }), now, (self.zs % 3) as f32 * 4.0, if big { 2.2 } else { 1.8 });
                self.zs += 1;
                self.next_z = now + if self.zs % 3 == 0 { self.between(1.8, 3.4) } else { self.between(0.7, 1.3) };
            }
        }
        self.callouts.retain(|c| now < c.born + c.life as f64);

        // A blink at no fixed beat, and now and then a second straight after the first.
        let open_eyed = matches!(self.mood, Mood::Neutral | Mood::Curious | Mood::Skeptical | Mood::Surprised | Mood::Worried);
        if lively && now >= self.next_blink {
            if open_eyed {
                self.blink_until = now + 0.13;
            }
            self.next_blink = now + if self.roll() < 0.2 { 0.32 } else { self.between(1.3, 2.4) + self.roll() * self.roll() * 7.0 };
        }
        let (mut left, mut right, mut tilt) = shape(self.mood);
        // Come close and it turns back into a plain pause button.
        if hovered {
            (left, right, tilt) = ([1.0, 0.0, 0.0], [1.0, 0.0, 0.0], 0.0);
        }
        self.awake.target = if hovered { 1.0 } else { 0.0 };
        self.awake.step(dt);
        if now < self.blink_until && !hovered {
            left[0] = left[0].min(0.07);
            right[0] = right[0].min(0.07);
        }
        for (eye, target) in self.eyes.iter_mut().zip([left, right]) {
            for (spring, t) in eye.iter_mut().zip(target) {
                spring.target = t;
                spring.step(dt);
            }
        }
        let extra = |on: bool| if on && !hovered { 1.0 } else { 0.0 };
        self.hearts.target = extra(self.mood == Mood::Love);
        self.brows.target = extra(matches!(self.mood, Mood::Angry | Mood::Worried | Mood::Owo | Mood::Skeptical));
        self.ueyes.target = extra(self.mood == Mood::Bliss);
        self.tilt.target = tilt;
        self.play.target = if paused && hovered { 1.0 } else { 0.0 };
        for spring in [&mut self.hearts, &mut self.brows, &mut self.ueyes, &mut self.tilt, &mut self.play, &mut self.press] {
            spring.step(dt);
        }
        // The body's own move, timed from when the mood began; each eases in and out.
        let t = (now - self.mood_at) as f32;
        let arc = |t: f32, secs: f32, times: f32| if t < secs * times { (std::f32::consts::PI * (t / secs).fract()).sin() } else { 0.0 };
        (self.bob, self.sway) = (Vec2::ZERO, 0.0);
        if !hovered && lively {
            match self.mood {
                Mood::Happy => self.bob.y = -1.6 * arc(t, 0.5, 1.0),
                Mood::Content => self.bob.y = -1.3 * arc(t, 0.42, 2.0),
                Mood::Yawn => self.bob.y = -1.4 * arc(t, 1.0, 1.0),
                Mood::Love => self.bob.y = -0.5 * arc(t - 0.4, 0.35, 2.0).max(0.0),
                Mood::Angry if t < 0.8 => self.bob.x = 0.9 * (t * 42.0).sin() * (1.0 - t / 0.8),
                Mood::Bliss if t < 1.5 => self.sway = 7.0 * (t / 1.5 * std::f32::consts::TAU).sin() * (std::f32::consts::PI * t / 1.5).sin(),
                _ => {}
            }
        }

        // Its attention comes and goes: for a while it follows the pointer, then it looks
        // about on its own. Asleep it looks nowhere.
        if lively && now >= self.next_attention {
            self.watching = !self.watching;
            self.next_attention = now + if self.watching { self.between(9.0, 18.0) } else { self.between(3.0, 6.0) };
            self.wander = vec2(self.between(-0.9, 0.9) as f32, self.between(-0.6, 0.6) as f32);
            self.blink_until = now + 0.11;
        }
        let aim = if matches!(self.mood, Mood::Sleepy | Mood::Drowsy | Mood::Yawn) || hovered {
            Vec2::ZERO
        } else if !self.watching && lively {
            self.wander
        } else {
            // Quickly for what is near, less and less for what is far, so the eyes never hit a stop.
            look_at.map_or(Vec2::ZERO, |v| {
                let far = v.length();
                if far < 0.5 { Vec2::ZERO } else { v / far * (far / 150.0).tanh() }
            })
        };
        // They glide after it without any bounce: that keeps a strong follow from looking jerky.
        let ease = 1.0 - (-dt * 9.0).exp();
        for (s, target) in self.look.iter_mut().zip([aim.x, aim.y]) {
            s.target = target;
            s.velocity = (target - s.value) * 9.0;
            s.value += (target - s.value) * ease;
            if (target - s.value).abs() < 0.002 {
                (s.value, s.velocity) = (target, 0.0);
            }
        }

        let springs = self.eyes.iter().flatten().chain([&self.tilt, &self.play, &self.press, &self.awake, &self.hearts, &self.brows, &self.ueyes]).chain(self.look.iter());
        springs.into_iter().any(Spring::moving) || now < self.blink_until || self.react.is_some() || !self.callouts.is_empty() || self.say_at.is_some() || now - self.mood_at < 1.6
    }

    /// How far the head has folded into a plain round button (0 = cat, 1 = circle).
    pub fn fold(&self) -> f32 {
        self.awake.value.clamp(0.0, 1.0)
    }

    /// Wake-ups the pet needs even when nothing else is moving.
    pub fn next_event(&self, now: f64) -> f64 {
        let mut next = self.next_blink.min(self.next_whim).min(self.next_attention).min(self.last_move + 15.05);
        if self.mood == Mood::Sleepy {
            next = next.min(self.next_z);
        }
        if next <= now { 1.0 } else { next - now }
    }

    /// Draw the face `face` points wide (the design's 24-unit icon box) around `center`.
    pub fn paint(&self, p: &Painter, center: Pos2, face: f32, color: Color32, now: f64) {
        let s = face / 24.0 * self.press.value;
        let turn = self.tilt.value + self.sway;
        let (sin, cos) = turn.to_radians().sin_cos();
        let drift = vec2(self.look[0].value, self.look[1].value) * (2.3 * s) + self.bob * s;
        // Icon grid -> screen, with the head tilt.
        let at = |x: f32, y: f32| {
            let (dx, dy) = ((x - 12.0) * s, (y - 12.0) * s);
            pos2(center.x + dx * cos - dy * sin, center.y + dx * sin + dy * cos) + drift
        };
        // A curve through three points of the icon grid, as so many short lines.
        let curve = |pts: &[(f32, f32)], into: &mut Vec<Pos2>| {
            for w in pts.windows(3).step_by(2) {
                for i in 0..=8 {
                    let (t, u) = (i as f32 / 8.0, 1.0 - i as f32 / 8.0);
                    into.push(at(u * u * w[0].0 + 2.0 * u * t * w[1].0 + t * t * w[2].0, u * u * w[0].1 + 2.0 * u * t * w[1].1 + t * t * w[2].1));
                }
            }
        };
        let play = self.play.value.clamp(0.0, 1.0);
        let awake = self.awake.value.clamp(0.0, 1.0);
        let face_color = color.gamma_multiply(1.0 - play);
        let quiet = face_color.gamma_multiply(1.0 - awake);
        let arrived = (((now - self.mood_at) / 0.16) as f32).clamp(0.0, 1.0);
        let pen = (1.6 * (face / 30.0).clamp(0.9, 1.5)).max(1.4);
        if play < 0.98 {
            let shrink = 1.0 - 0.8 * play;
            let apart = 2.2 * (1.0 - awake);
            let eye_x = |side: usize| if side == 0 { 8.6 - apart } else { 15.4 + apart };
            for (side, eye) in self.eyes.iter().enumerate() {
                let [sy, ey, rot] = [eye[0].value, eye[1].value, eye[2].value];
                if sy < 0.03 && (self.hearts.value > 0.3 || self.ueyes.value > 0.3) {
                    continue;
                }
                // The bar is 3.2 wide with a 1.6 outline in the design; drawn solid at its outer size.
                let half = vec2((1.6 * s + 0.8) * shrink, ((7.0 * sy.max(0.02)) * s + 0.8) * shrink);
                let bar = pill(at(eye_x(side), 12.0 + ey), half, rot + turn);
                if self.mood == Mood::Owo && awake < 0.5 {
                    // Wide and hollow.
                    p.add(Shape::closed_line(bar, Stroke::new(pen, quiet)));
                } else {
                    p.add(Shape::convex_polygon(bar, face_color, Stroke::NONE));
                }
            }
            // Hearts for eyes: they pop in a little past their size and beat twice.
            let hearts = self.hearts.value;
            if hearts > 0.02 {
                let t = (now - self.mood_at) as f32 - 0.4;
                let beat = if (0.0..1.4).contains(&t) { 1.0 + 0.16 * (t / 0.7 * std::f32::consts::TAU).sin().max(0.0) } else { 1.0 };
                for side in 0..2 {
                    heart(p, at(eye_x(side), 12.6), 2.5 * s * hearts.max(0.0) * beat, quiet.gamma_multiply(hearts.clamp(0.0, 1.0)));
                }
            }
            // Eyes closed in a smile: two U shapes.
            let ueyes = self.ueyes.value.clamp(0.0, 1.0);
            if ueyes > 0.02 {
                for side in 0..2 {
                    let x = eye_x(side);
                    let mut line = Vec::new();
                    curve(&[(x - 1.9, 10.4), (x - 1.9, 14.5), (x, 14.5), (x + 1.9, 14.5), (x + 1.9, 10.4)], &mut line);
                    p.line(line, Stroke::new(pen * 1.3, quiet.gamma_multiply(ueyes)));
                }
            }
            // Brows, only for the looks that need them.
            let brows = self.brows.value.clamp(0.0, 1.0);
            if brows > 0.02 {
                let pair: Option<[[(f32, f32); 3]; 2]> = match self.mood {
                    Mood::Angry => Some([[(4.5, 7.3), (6.4, 8.1), (8.2, 9.3)], [(15.8, 9.3), (17.6, 8.1), (19.5, 7.3)]]),
                    Mood::Worried => Some([[(4.6, 9.1), (6.2, 8.3), (8.0, 7.5)], [(16.0, 7.5), (17.8, 8.3), (19.4, 9.1)]]),
                    Mood::Owo => Some([[(4.6, 7.9), (6.2, 8.2), (7.7, 8.6)], [(16.3, 8.6), (17.8, 8.2), (19.4, 7.9)]]),
                    Mood::Skeptical => Some([[(4.5, 9.1), (6.4, 9.4), (8.2, 10.1)], [(15.6, 7.4), (17.6, 5.4), (19.6, 7.4)]]),
                    _ => None,
                };
                for brow in pair.iter().flatten() {
                    let mut line = Vec::new();
                    curve(brow, &mut line);
                    p.line(line, Stroke::new(pen, quiet.gamma_multiply(brows)));
                }
            }
            // Only a face that is pulling one has a mouth; the logo has none.
            let ink = Stroke::new(pen, quiet.gamma_multiply(arrived));
            let mut line = Vec::new();
            let mut closed = false;
            match self.mood {
                Mood::Happy | Mood::Wink | Mood::Love => curve(&[(10.6, 16.2), (12.0, 19.0), (13.4, 16.2)], &mut line),
                Mood::Curious | Mood::Sleepy | Mood::Drowsy => curve(&[(11.3, 17.1), (12.0, 17.2), (12.7, 17.1)], &mut line),
                Mood::Grumpy | Mood::Worried => curve(&[(11.0, 17.7), (12.0, 15.7), (13.0, 17.7)], &mut line),
                Mood::Angry => curve(&[(10.8, 17.8), (12.0, 15.4), (13.2, 17.8)], &mut line),
                Mood::Surprised => curve(&[(11.6, 17.1), (12.0, 17.7), (12.4, 17.1)], &mut line),
                Mood::Shy => curve(&[(11.5, 17.2), (12.0, 17.9), (12.5, 17.2)], &mut line),
                Mood::Skeptical => curve(&[(11.0, 17.7), (11.95, 17.55), (13.1, 17.2)], &mut line),
                Mood::Owo => curve(&[(10.4, 16.4), (10.6, 17.9), (11.3, 17.7), (12.0, 17.5), (12.0, 16.8), (12.0, 17.5), (12.7, 17.7), (13.4, 17.9), (13.6, 16.4)], &mut line),
                Mood::Bliss => curve(&[(11.0, 16.7), (11.1, 17.7), (11.6, 17.6), (12.0, 17.5), (12.0, 17.0), (12.0, 17.5), (12.4, 17.6), (12.9, 17.7), (13.0, 16.7)], &mut line),
                Mood::Content => {
                    closed = true;
                    line.push(at(10.5, 16.1));
                    curve(&[(13.5, 16.1), (13.3, 18.5), (12.0, 18.5), (10.7, 18.5), (10.5, 16.1)], &mut line);
                }
                Mood::Yawn => {
                    // The mouth opens wide and closes again over the yawn.
                    let wide = (std::f32::consts::PI * ((now - self.mood_at) as f32 / 1.1).clamp(0.0, 1.0)).sin();
                    let deep = 16.4 + 3.0 * wide;
                    closed = true;
                    line.push(at(11.0, 16.0));
                    curve(&[(13.0, 16.0), (13.3, deep), (12.0, deep), (10.7, deep), (11.0, 16.0)], &mut line);
                }
                Mood::Neutral => {}
            }
            if line.len() > 1 {
                p.add(if closed { Shape::closed_line(line, ink) } else { Shape::line(line, ink) });
            }
        }
        if play > 0.02 {
            let k = (0.4 + 0.6 * play) * face / 24.0 * 0.62;
            let tri = [(9.0, 5.5), (19.0, 12.0), (9.0, 18.5)].map(|(x, y): (f32, f32)| pos2(center.x + (x - 12.5) * k, center.y + (y - 12.0) * k));
            p.add(Shape::closed_line(tri.to_vec(), Stroke::new(1.6, color.gamma_multiply(play))));
        }
        // What floats up beside the head: it pops in, rises on a slight arc and fades.
        for c in &self.callouts {
            let t = ((now - c.born) as f32 / c.life).clamp(0.0, 1.0);
            if now < c.born {
                continue;
            }
            let pop = (t / 0.14).min(1.0);
            let grow = c.size * (0.5 + 0.5 * pop + 0.18 * (std::f32::consts::PI * pop).sin());
            let fade = pop * (1.0 - ((t - 0.55) / 0.45).clamp(0.0, 1.0)).powi(2);
            let rise = 1.0 - (1.0 - t).powi(2);
            let spot = center + vec2(face * 0.62 + c.x + c.lean * rise * rise, -face * 0.5 - face * 0.42 * rise);
            let ink = color.gamma_multiply(fade * 0.9);
            let u = face / 44.0 * grow;
            match c.say {
                Say::Text(words) => {
                    let size = if words == "Z" { 14.0 } else { 11.5 } * u;
                    crate::draw::text(p, spot, eframe::egui::Align2::CENTER_CENTER, words, size, crate::draw::Weight::Semi, ink);
                }
                Say::Heart => heart(p, spot, 4.6 * u, ink),
                Say::Drop => {
                    // A bead of sweat, sliding down instead of up.
                    let spot = center + vec2(face * 0.5 + c.x, -face * 0.42 + face * 0.3 * rise);
                    p.circle_filled(spot, 2.6 * u, ink);
                    p.add(Shape::convex_polygon(vec![spot + vec2(-2.3 * u, -1.0 * u), spot + vec2(0.0, -6.2 * u), spot + vec2(2.3 * u, -1.0 * u)], ink, Stroke::NONE));
                }
                Say::Anger => {
                    for (sx, sy) in [(-1.0f32, -1.0f32), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                        let o = spot + vec2(sx, sy) * (1.4 * u);
                        p.line(vec![o + vec2(sx * 3.4 * u, 0.0), o, o + vec2(0.0, sy * 3.4 * u)], Stroke::new(1.5, ink));
                    }
                }
                Say::Spark => {
                    let (long, short) = (5.0 * u, 1.3 * u);
                    let star: Vec<Pos2> = (0..8).map(|i| {
                        let a = i as f32 * std::f32::consts::FRAC_PI_4;
                        spot + vec2(a.sin(), -a.cos()) * if i % 2 == 0 { long } else { short }
                    }).collect();
                    for i in (0..8).step_by(2) {
                        p.add(Shape::convex_polygon(vec![spot, star[(i + 7) % 8], star[i], star[(i + 1) % 8]], ink, Stroke::NONE));
                    }
                }
                Say::Note => {
                    let head = spot + vec2(-1.6 * u, 3.4 * u);
                    p.circle_filled(head, 2.3 * u, ink);
                    p.line(vec![head + vec2(2.0 * u, 0.0), head + vec2(2.0 * u, -8.0 * u), head + vec2(5.6 * u, -6.4 * u)], Stroke::new(1.5, ink));
                }
            }
        }
    }
}

/// A small filled heart, `r` points from its middle to its side.
fn heart(p: &Painter, c: Pos2, r: f32, color: Color32) {
    if r <= 0.1 {
        return;
    }
    p.circle_filled(c + vec2(-0.5 * r, -0.3 * r), 0.56 * r, color);
    p.circle_filled(c + vec2(0.5 * r, -0.3 * r), 0.56 * r, color);
    p.add(Shape::convex_polygon(vec![c + vec2(-1.02 * r, -0.08 * r), c + vec2(0.0, -0.3 * r), c + vec2(1.02 * r, -0.08 * r), c + vec2(0.0, 1.1 * r)], color, Stroke::NONE));
}

/// A rounded bar as a polygon, so it can be rotated.
fn pill(center: Pos2, half: Vec2, degrees: f32) -> Vec<Pos2> {
    let r = half.x.min(half.y);
    let (sin, cos) = degrees.to_radians().sin_cos();
    let mut pts = Vec::with_capacity(24);
    for (corner, (cx, cy)) in [(half.x - r, half.y - r), (-(half.x - r), half.y - r), (-(half.x - r), -(half.y - r)), (half.x - r, -(half.y - r))].into_iter().enumerate() {
        for i in 0..=5 {
            let a = (corner as f32 * 90.0 + i as f32 * 18.0).to_radians();
            let (x, y) = (cx + r * a.cos(), cy + r * a.sin());
            pts.push(pos2(center.x + x * cos - y * sin, center.y + x * sin + y * cos));
        }
    }
    pts
}

// The logo's outline (Plexo's cat-path): a start point, then cubic segments
// [c1x, c1y, c2x, c2y, x, y]. The last one closes the notch between the ears.
const CAT_START: [f32; 2] = [345.0, 217.0];
const CAT_SEGMENTS: [[f32; 6]; 7] = [
    [331.0, 174.0, 315.0, 120.0, 272.0, 117.0],
    [229.0, 117.0, 193.0, 204.0, 194.0, 300.0],
    [194.0, 451.0, 259.0, 512.0, 373.0, 516.0],
    [487.0, 512.0, 551.0, 453.0, 553.0, 300.0],
    [553.0, 194.0, 515.0, 118.0, 475.0, 118.0],
    [437.0, 112.0, 403.0, 181.0, 402.0, 217.0],
    [383.0, 217.0, 364.0, 217.0, 345.0, 217.0],
];
const HEAD_CENTER: [f32; 2] = [373.5, 336.0];
const HEAD_RADIUS: f32 = 180.0;

/// The same segments drawn as a circle: what the cat folds into up close.
fn circle_segments() -> ([f32; 2], [[f32; 6]; 7]) {
    let [cx, cy] = HEAD_CENTER;
    let angle = |x: f32, y: f32| (y - cy).atan2(x - cx);
    let at = |t: f32| [cx + t.cos() * HEAD_RADIUS, cy + t.sin() * HEAD_RADIUS];
    let mut a0 = angle(CAT_START[0], CAT_START[1]);
    let start = at(a0);
    let mut out = [[0.0; 6]; 7];
    for (seg, slot) in CAT_SEGMENTS.iter().zip(out.iter_mut()) {
        let mut a1 = angle(seg[4], seg[5]);
        // Go round the same way as the outline does.
        while a1 > a0 {
            a1 -= std::f32::consts::TAU;
        }
        if a0 - a1 > std::f32::consts::PI * 1.5 {
            a1 += std::f32::consts::TAU;
        }
        let k = 4.0 / 3.0 * ((a1 - a0) / 4.0).tan() * HEAD_RADIUS;
        let (p0, p1) = (at(a0), at(a1));
        *slot = [p0[0] - a0.sin() * k, p0[1] + a0.cos() * k, p1[0] + a1.sin() * k, p1[1] - a1.cos() * k, p1[0], p1[1]];
        a0 = a1;
    }
    (start, out)
}

/// The cat's head: the logo outline with its two ears, `radius` points from centre to cheek.
/// `fold` (0 to 1) morphs it into a circle, as the released app does when the pointer comes close.
pub fn head(p: &Painter, center: Pos2, radius: f32, fold: f32, fill: Color32, outline: Color32) {
    let (circle_start, circle) = circle_segments();
    let k = radius / HEAD_RADIUS;
    let map = |x: f32, y: f32, tx: f32, ty: f32| {
        let (x, y) = (x + (tx - x) * fold, y + (ty - y) * fold);
        pos2(center.x + (x - HEAD_CENTER[0]) * k, center.y + (y - HEAD_CENTER[1]) * k)
    };
    let mut pts = vec![map(CAT_START[0], CAT_START[1], circle_start[0], circle_start[1])];
    for (seg, round) in CAT_SEGMENTS.iter().zip(circle) {
        let from = *pts.last().unwrap_or(&center);
        let c1 = map(seg[0], seg[1], round[0], round[1]);
        let c2 = map(seg[2], seg[3], round[2], round[3]);
        let to = map(seg[4], seg[5], round[4], round[5]);
        for i in 1..=14 {
            let t = i as f32 / 14.0;
            let u = 1.0 - t;
            pts.push((from.to_vec2() * (u * u * u) + c1.to_vec2() * (3.0 * u * u * t) + c2.to_vec2() * (3.0 * u * t * t) + to.to_vec2() * (t * t * t)).to_pos2());
        }
    }
    // The last segment ends where the first began: a doubled point makes the outline spike.
    pts.pop();
    // The ears lean outwards, so no single point sees the whole outline: cut it into
    // triangles ear by ear instead of fanning it (a fan overlaps itself and shows seams).
    let mut mesh = eframe::egui::Mesh::default();
    for pt in &pts {
        mesh.colored_vertex(*pt, fill);
    }
    let cross = |a: Pos2, b: Pos2, c: Pos2| (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
    let area: f32 = (0..pts.len()).map(|i| pts[i].x * pts[(i + 1) % pts.len()].y - pts[(i + 1) % pts.len()].x * pts[i].y).sum();
    let turn = if area >= 0.0 { 1.0 } else { -1.0 };
    let mut left: Vec<u32> = (0..pts.len() as u32).collect();
    let mut i = 0;
    let mut stalled = 0;
    while left.len() > 3 && stalled <= left.len() {
        let n = left.len();
        let (a, b, c) = (left[(i + n - 1) % n], left[i % n], left[(i + 1) % n]);
        let (pa, pb, pc) = (pts[a as usize], pts[b as usize], pts[c as usize]);
        let convex = cross(pa, pb, pc) * turn >= 0.0;
        let empty = convex
            && !left.iter().any(|&q| {
                let pq = pts[q as usize];
                q != a && q != b && q != c && cross(pa, pb, pq) * turn > 0.0 && cross(pb, pc, pq) * turn > 0.0 && cross(pc, pa, pq) * turn > 0.0
            });
        if empty {
            mesh.add_triangle(a, b, c);
            left.remove(i % n);
            stalled = 0;
        } else {
            i += 1;
            stalled += 1;
        }
        if i >= left.len() {
            i = 0;
        }
    }
    if left.len() == 3 {
        mesh.add_triangle(left[0], left[1], left[2]);
    }
    p.add(Shape::mesh(mesh));
    p.add(Shape::closed_line(pts, Stroke::new(1.6, outline)));
}
