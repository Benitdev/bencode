//! BenCode's Forge Visor figures for bots: smooth, resolution-independent
//! vector robot-devices (anodized shell + dark glass visor + luminous glowing
//! eyes + sleek hardware accent) that express six moods.
//!
//! Pure: [`compose_visor`] produces normalized `0..=1` [`VisorOp`] primitives;
//! `ui/figure.rs` paints them with anti-aliased GPUI quads and paths, and
//! [`paint_visor`] software-rasterizes them with SDF anti-aliasing for the
//! macOS menu bar portraits.
//!
//! The roster keeps a figure as a code (`"flame.big.antenna"`, [`Figure::code`]);
//! existing saved codes and legacy MonoCode mascot names map cleanly onto the
//! Forge Visor parts without breaking `settings.json`.

use std::f32::consts::PI;

use gpui::Hsla;

macro_rules! parts {
    ($(#[$doc:meta])* $name:ident { $($variant:ident => $code:literal, $label:literal;)+ }) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum $name {
            $($variant),+
        }

        impl $name {
            pub const ALL: &[$name] = &[$($name::$variant),+];

            /// How the roster writes it.
            pub fn code(self) -> &'static str {
                match self {
                    $($name::$variant => $code),+
                }
            }

            /// How the pickers name it.
            pub fn label(self) -> &'static str {
                match self {
                    $($name::$variant => $label),+
                }
            }

            fn parse(code: &str) -> Option<Self> {
                Self::ALL.iter().copied().find(|part| part.code() == code)
            }
        }
    };
}

parts! {
    /// The anodized chassis silhouette.
    Body {
        Blob => "blob", "Pod";
        Bean => "bean", "Capsule";
        Flame => "flame", "Spire";
        Block => "block", "Monitor";
        Bun => "bun", "Ears";
    }
}

parts! {
    /// The luminous visor eyes.
    Eyes {
        Dot => "dot", "Dots";
        Tall => "tall", "Bars";
        Big => "big", "Prompt";
        Visor => "visor", "Scanner";
        Cyclops => "cyclops", "Lens";
    }
}

parts! {
    /// The hardware accent.
    Gear {
        None => "none", "Clean";
        Antenna => "antenna", "Antenna";
        Sprout => "sprout", "Halo";
        Hardhat => "hardhat", "Crown";
        Headphones => "headphones", "Headset";
        Shades => "shades", "Tint";
        Scarf => "scarf", "Collar";
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Figure {
    pub body: Body,
    pub eyes: Eyes,
    pub gear: Gear,
}

/// The looks new bots take, in turn, before any repeats.
pub const STARTERS: [Figure; 8] = [
    Figure::new(Body::Flame, Eyes::Big, Gear::None),
    Figure::new(Body::Blob, Eyes::Tall, Gear::Antenna),
    Figure::new(Body::Block, Eyes::Visor, Gear::Headphones),
    Figure::new(Body::Bun, Eyes::Tall, Gear::Scarf),
    Figure::new(Body::Bean, Eyes::Dot, Gear::Sprout),
    Figure::new(Body::Blob, Eyes::Cyclops, Gear::Hardhat),
    Figure::new(Body::Flame, Eyes::Dot, Gear::Shades),
    Figure::new(Body::Bean, Eyes::Big, Gear::Antenna),
];

impl Figure {
    pub const fn new(body: Body, eyes: Eyes, gear: Gear) -> Self {
        Self { body, eyes, gear }
    }

    /// `body.eyes.gear`, as the roster keeps it.
    pub fn code(self) -> String {
        format!(
            "{}.{}.{}",
            self.body.code(),
            self.eyes.code(),
            self.gear.code()
        )
    }

    /// A code read back; a part it does not know falls back to that part's first.
    pub fn parse(code: &str) -> Option<Self> {
        let mut parts = code.split('.');
        let body = parts.next().filter(|part| !part.is_empty())?;
        Some(Self {
            body: Body::parse(body).unwrap_or(Body::ALL[0]),
            eyes: parts.next().and_then(Eyes::parse).unwrap_or(Eyes::ALL[0]),
            gear: parts.next().and_then(Gear::parse).unwrap_or(Gear::ALL[0]),
        })
    }

    /// The look a Mono made before bots had figures takes, from the
    /// MonoCode mascot it wore; any other picks one from `seed`.
    pub fn from_mascot(mascot: &str, seed: &str) -> Self {
        use {Body as B, Eyes as E, Gear as G};
        let (body, eyes, gear) = match mascot {
            "invader" => (B::Bun, E::Dot, G::Antenna),
            "ghost" => (B::Flame, E::Big, G::None),
            "robot" => (B::Block, E::Visor, G::Antenna),
            "cat" => (B::Bun, E::Tall, G::None),
            "skull" => (B::Block, E::Cyclops, G::None),
            "crab" => (B::Blob, E::Dot, G::Headphones),
            "mushroom" => (B::Blob, E::Dot, G::Hardhat),
            "rocket" => (B::Flame, E::Dot, G::Antenna),
            "dino" => (B::Bean, E::Tall, G::Scarf),
            "frog" => (B::Blob, E::Big, G::None),
            _ => return Self::seeded(seed),
        };
        Self::new(body, eyes, gear)
    }

    /// A look picked from `seed`, stable for it.
    pub fn seeded(seed: &str) -> Self {
        let hash = seed.bytes().fold(0x811c_9dc5_u32, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
        }) as usize;
        Self {
            body: Body::ALL[hash % Body::ALL.len()],
            eyes: Eyes::ALL[(hash / 7) % Eyes::ALL.len()],
            gear: Gear::ALL[(hash / 61) % Gear::ALL.len()],
        }
    }

    /// The next starter none of `taken` wears, else one from `seed`.
    pub fn next(taken: &[Figure], seed: &str) -> Self {
        STARTERS
            .iter()
            .copied()
            .find(|figure| !taken.contains(figure))
            .unwrap_or_else(|| Self::seeded(seed))
    }
}

/// What the figure is up to; each has its own motion and marks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mood {
    /// Nothing to do: calm glowing visor, gently breathing where lively.
    Idle,
    /// A turn runs: hovers gently, eyes scan, voice bar pulses, beacon glows.
    Working,
    /// Waiting on the user: eyes flare and an alert mark goes up.
    NeedsYou,
    /// A turn just finished: happy `^ ^` visor arcs and sparks for a moment.
    Done,
    /// The last turn failed: dimmed visor, squinted eyes, muted puff above.
    Failed,
    /// Idle with a habit coming up: calm resting `- -` visor lines and a `z`.
    Asleep,
}

/// One frame of a figure: where it is in its motion.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    pub mood: Option<Mood>,
    /// Floating slightly up on its beat.
    pub up: bool,
    /// Voice bar active inside the visor while working.
    pub talk: bool,
    /// Eyes shut for a blink.
    pub blink: bool,
    /// Spire tip gentle sway.
    pub flicker: bool,
    /// Where its eyes glance: -1 left, 0 ahead, 1 right.
    pub look: i8,
    /// Energy level, 0 (low) to 3 (flaring).
    pub glow: u8,
    /// Second position of floating marks (alert, sparks, z).
    pub alt: bool,
    /// Floating mood marks outside the shell (omitted at tiny sizes).
    pub marks: bool,
}

/// How far each of a figure's cycles has come, 0..1: what [`Frame::at`]
/// steps it by. The views read them from the app's clock.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Phases {
    pub beat: f32,
    pub talk: f32,
    pub blink: f32,
    pub breath: f32,
    pub glance: f32,
}

/// The blink: eyes shut from 96% to 98.5% of its cycle.
pub const BLINK_EDGES: [f32; 2] = [0.96, 0.985];

impl Frame {
    /// A figure standing still in `mood`: no float, blink or breath.
    pub fn still(mood: Mood, marks: bool) -> Self {
        Self {
            mood: Some(mood),
            glow: rest_glow(mood),
            marks,
            ..Self::default()
        }
    }

    /// The frame for `mood` at `phases`. `lively` figures (greeting,
    /// settings face) breathe and blink at rest.
    pub fn at(mood: Mood, lively: bool, phases: Phases, marks: bool) -> Self {
        let blink = (BLINK_EDGES[0]..BLINK_EDGES[1]).contains(&phases.blink);
        let breath_up = phases.breath >= 0.5;
        let still = Self::still(mood, marks);
        match mood {
            Mood::Working => Self {
                up: phases.beat >= 0.5,
                talk: phases.talk >= 0.5,
                blink,
                flicker: phases.beat >= 0.5,
                look: [0, 1, 0, -1][(phases.glance * 4.0) as usize % 4],
                glow: if phases.talk >= 0.5 { 3 } else { 2 },
                ..still
            },
            Mood::NeedsYou => Self {
                blink,
                flicker: breath_up,
                glow: if breath_up { 3 } else { 2 },
                alt: breath_up,
                ..still
            },
            Mood::Done => Self {
                up: lively && breath_up,
                blink: false,
                alt: phases.beat >= 0.5,
                ..still
            },
            Mood::Idle if lively => Self {
                up: breath_up,
                blink,
                flicker: breath_up,
                glow: if breath_up { 2 } else { 1 },
                ..still
            },
            Mood::Asleep if lively => Self {
                alt: breath_up,
                glow: if breath_up { 1 } else { 0 },
                ..still
            },
            Mood::Idle | Mood::Asleep | Mood::Failed => still,
        }
    }
}

fn rest_glow(mood: Mood) -> u8 {
    match mood {
        Mood::Failed | Mood::Asleep => 0,
        Mood::Idle => 1,
        Mood::Working => 2,
        Mood::NeedsYou | Mood::Done => 3,
    }
}

/// How a bot's last turn ended, for as long as its figure shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    Done,
    Failed,
}

/// How long a finished turn's sparks last.
pub const DONE_FOR: std::time::Duration = std::time::Duration::from_secs(5);

/// The mood of an idle bot, and when it changes by itself.
pub fn idle_mood(
    ended: Option<(Ended, std::time::Duration)>,
    habit_ahead: bool,
) -> (Mood, Option<(std::time::Duration, Mood)>) {
    let rest = if habit_ahead {
        Mood::Asleep
    } else {
        Mood::Idle
    };
    match ended {
        Some((Ended::Failed, _)) => (Mood::Failed, None),
        Some((Ended::Done, ago)) if ago < DONE_FOR => (Mood::Done, Some((DONE_FOR - ago, rest))),
        _ => (rest, None),
    }
}

/// Semantic colours for the Forge Visor vector scene.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tone {
    /// Lower rim / shadow of the anodized chassis.
    ShellDark,
    /// Primary anodized body in the bot's colour.
    Shell,
    /// Subtle metallic top sheen on the chassis.
    ShellLight,
    /// Deep recessed bezel around the glass visor.
    VisorRim,
    /// Dark obsidian glass visor screen.
    Visor,
    /// Faint glass reflection along the upper visor.
    VisorSheen,
    /// Soft bloom behind the luminous eyes.
    EyeHalo,
    /// Bright glowing visor eye colour (derived from bot hue).
    EyeGlow,
    /// White-hot pinpoint core of the glowing eyes.
    EyeCore,
    /// Muted eye colour for asleep / failed moods.
    EyeDim,
    /// Dark titanium hardware (headset cups, shades, trim).
    Graphite,
    /// Brushed steel hardware (antenna stem, headband).
    Steel,
    /// Anodized gold/amber crown crest.
    Crown,
    CrownShade,
    /// Luminous halo ring / beacon glow.
    Beacon(u8),
    /// Accent collar trim.
    Collar,
    /// Mood marks.
    Alert,
    Spark,
    Smoke,
    Sleep,
}

/// One resolution-independent vector primitive in normalized `0.0..=1.0`
/// coordinates (floating marks may sit slightly outside `0..=1`).
#[derive(Clone, Debug, PartialEq)]
pub enum VisorOp {
    RoundRect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        tone: Tone,
    },
    Circle {
        cx: f32,
        cy: f32,
        r: f32,
        tone: Tone,
    },
    Stroke {
        points: Vec<(f32, f32)>,
        width: f32,
        tone: Tone,
    },
    Polygon {
        points: Vec<(f32, f32)>,
        tone: Tone,
    },
}

/// Layout anchors for each shell silhouette.
struct ShellSpec {
    /// Visor glass box `(x, y, w, h, r)`.
    visor: (f32, f32, f32, f32, f32),
    /// Left eye x, right eye x, eye centre y.
    eyes: (f32, f32, f32),
    /// Top centre y where antennas / halos attach.
    crown_y: f32,
    /// Left and right shell outer x near the visor midline (for headset cups).
    sides: (f32, f32),
    /// Lower rim y for collar trim.
    collar_y: f32,
    /// Horizontal span `(left, right)` of the shell top for crown/headband.
    top_span: (f32, f32),
}

impl Body {
    fn spec(self) -> ShellSpec {
        match self {
            Body::Blob => ShellSpec {
                visor: (0.20, 0.37, 0.60, 0.34, 0.16),
                eyes: (0.39, 0.61, 0.54),
                crown_y: 0.21,
                sides: (0.11, 0.89),
                collar_y: 0.82,
                top_span: (0.24, 0.76),
            },
            Body::Bean => ShellSpec {
                visor: (0.24, 0.30, 0.52, 0.32, 0.15),
                eyes: (0.40, 0.60, 0.46),
                crown_y: 0.16,
                sides: (0.18, 0.82),
                collar_y: 0.76,
                top_span: (0.28, 0.72),
            },
            Body::Flame => ShellSpec {
                visor: (0.22, 0.44, 0.56, 0.32, 0.15),
                eyes: (0.40, 0.60, 0.60),
                crown_y: 0.11,
                sides: (0.14, 0.86),
                collar_y: 0.84,
                top_span: (0.30, 0.70),
            },
            Body::Block => ShellSpec {
                visor: (0.18, 0.31, 0.64, 0.36, 0.10),
                eyes: (0.38, 0.62, 0.49),
                crown_y: 0.21,
                sides: (0.11, 0.89),
                collar_y: 0.78,
                top_span: (0.18, 0.82),
            },
            Body::Bun => ShellSpec {
                visor: (0.20, 0.42, 0.60, 0.33, 0.15),
                eyes: (0.39, 0.61, 0.58),
                crown_y: 0.25,
                sides: (0.12, 0.88),
                collar_y: 0.84,
                top_span: (0.24, 0.76),
            },
        }
    }
}

/// Composes the normalized vector scene for `figure` in `frame`.
pub fn compose_visor(figure: Figure, frame: Frame) -> Vec<VisorOp> {
    let spec = figure.body.spec();
    let mood = frame.mood.unwrap_or(Mood::Idle);
    let lift = if frame.up { -0.045 } else { 0.0 };
    let mut ops = Vec::with_capacity(32);

    // 1. Gear behind the shell (headset band, antenna stem).
    match figure.gear {
        Gear::Antenna => {
            let base_y = spec.crown_y + 0.03;
            let tip_y = (spec.crown_y - 0.14).max(0.03);
            ops.push(VisorOp::Stroke {
                points: vec![(0.50, base_y), (0.50, tip_y + 0.03)],
                width: 0.048,
                tone: Tone::Steel,
            });
            let level = frame.glow.max(1);
            ops.push(VisorOp::Circle {
                cx: 0.50,
                cy: tip_y,
                r: 0.088,
                tone: Tone::EyeHalo,
            });
            ops.push(VisorOp::Circle {
                cx: 0.50,
                cy: tip_y,
                r: 0.052,
                tone: Tone::Beacon(level),
            });
            ops.push(VisorOp::Circle {
                cx: 0.50,
                cy: tip_y,
                r: 0.022,
                tone: Tone::EyeCore,
            });
        }
        Gear::Headphones => {
            // Smooth titanium headband arching over the shell.
            let mid_y = spec.eyes.2;
            let (sl, sr) = spec.sides;
            let arch_top = (spec.crown_y - 0.08).max(0.04);
            let mut arc = Vec::with_capacity(11);
            let rx = (sr - sl) * 0.5 + 0.04;
            let ry = mid_y - arch_top;
            for i in 0..=10 {
                let a = PI + (i as f32 / 10.0) * PI;
                arc.push((0.50 + a.cos() * rx, mid_y + a.sin() * ry));
            }
            ops.push(VisorOp::Stroke {
                points: arc,
                width: 0.055,
                tone: Tone::Steel,
            });
        }
        Gear::Sprout => {
            // Luminous floating orbital halo above the crown.
            let hy = (spec.crown_y - 0.09).max(0.05);
            ops.push(VisorOp::RoundRect {
                x: 0.28,
                y: hy - 0.042,
                w: 0.44,
                h: 0.084,
                r: 0.042,
                tone: Tone::EyeHalo,
            });
            ops.push(VisorOp::RoundRect {
                x: 0.30,
                y: hy - 0.024,
                w: 0.40,
                h: 0.048,
                r: 0.024,
                tone: Tone::Beacon(frame.glow.max(1)),
            });
        }
        _ => {}
    }

    // 2. Anodized shell silhouette with subtle top sheen & darker lower rim.
    match figure.body {
        Body::Blob => {
            ops.push(VisorOp::RoundRect {
                x: 0.11,
                y: 0.24,
                w: 0.78,
                h: 0.67,
                r: 0.33,
                tone: Tone::ShellDark,
            });
            ops.push(VisorOp::RoundRect {
                x: 0.11,
                y: 0.21,
                w: 0.78,
                h: 0.66,
                r: 0.33,
                tone: Tone::Shell,
            });
            ops.push(VisorOp::RoundRect {
                x: 0.26,
                y: 0.25,
                w: 0.48,
                h: 0.06,
                r: 0.03,
                tone: Tone::ShellLight,
            });
        }
        Body::Bean => {
            // Sleek little stance feet.
            ops.push(VisorOp::RoundRect {
                x: 0.28,
                y: 0.78,
                w: 0.15,
                h: 0.15,
                r: 0.06,
                tone: Tone::ShellDark,
            });
            ops.push(VisorOp::RoundRect {
                x: 0.57,
                y: 0.78,
                w: 0.15,
                h: 0.15,
                r: 0.06,
                tone: Tone::ShellDark,
            });
            ops.push(VisorOp::RoundRect {
                x: 0.18,
                y: 0.18,
                w: 0.64,
                h: 0.68,
                r: 0.30,
                tone: Tone::ShellDark,
            });
            ops.push(VisorOp::RoundRect {
                x: 0.18,
                y: 0.16,
                w: 0.64,
                h: 0.66,
                r: 0.29,
                tone: Tone::Shell,
            });
            ops.push(VisorOp::RoundRect {
                x: 0.32,
                y: 0.20,
                w: 0.36,
                h: 0.05,
                r: 0.025,
                tone: Tone::ShellLight,
            });
        }
        Body::Flame => {
            let tip_x = if frame.flicker { 0.46 } else { 0.54 };
            // Lower rounded body + sleek spire crest.
            ops.push(VisorOp::RoundRect {
                x: 0.14,
                y: 0.35,
                w: 0.72,
                h: 0.57,
                r: 0.28,
                tone: Tone::ShellDark,
            });
            ops.push(VisorOp::Polygon {
                points: vec![
                    (0.16, 0.58),
                    (0.28, 0.32),
                    (tip_x, 0.09),
                    (0.72, 0.32),
                    (0.84, 0.58),
                ],
                tone: Tone::Shell,
            });
            ops.push(VisorOp::RoundRect {
                x: 0.14,
                y: 0.32,
                w: 0.72,
                h: 0.56,
                r: 0.28,
                tone: Tone::Shell,
            });
            ops.push(VisorOp::Stroke {
                points: vec![(0.32, 0.33), (tip_x, 0.15)],
                width: 0.04,
                tone: Tone::ShellLight,
            });
        }
        Body::Block => {
            // Monitor chin stand.
            ops.push(VisorOp::RoundRect {
                x: 0.30,
                y: 0.80,
                w: 0.40,
                h: 0.11,
                r: 0.045,
                tone: Tone::ShellDark,
            });
            // Crisp industrial monitor chassis.
            ops.push(VisorOp::RoundRect {
                x: 0.11,
                y: 0.24,
                w: 0.78,
                h: 0.60,
                r: 0.16,
                tone: Tone::ShellDark,
            });
            ops.push(VisorOp::RoundRect {
                x: 0.11,
                y: 0.21,
                w: 0.78,
                h: 0.59,
                r: 0.16,
                tone: Tone::Shell,
            });
            ops.push(VisorOp::RoundRect {
                x: 0.20,
                y: 0.24,
                w: 0.60,
                h: 0.045,
                r: 0.022,
                tone: Tone::ShellLight,
            });
        }
        Body::Bun => {
            // Sleek geometric sensor ears.
            ops.push(VisorOp::Polygon {
                points: vec![(0.14, 0.44), (0.18, 0.12), (0.42, 0.29)],
                tone: Tone::Shell,
            });
            ops.push(VisorOp::Polygon {
                points: vec![(0.86, 0.44), (0.82, 0.12), (0.58, 0.29)],
                tone: Tone::Shell,
            });
            ops.push(VisorOp::Polygon {
                points: vec![(0.20, 0.36), (0.22, 0.20), (0.34, 0.29)],
                tone: Tone::ShellLight,
            });
            ops.push(VisorOp::Polygon {
                points: vec![(0.80, 0.36), (0.78, 0.20), (0.66, 0.29)],
                tone: Tone::ShellLight,
            });
            ops.push(VisorOp::RoundRect {
                x: 0.12,
                y: 0.28,
                w: 0.76,
                h: 0.63,
                r: 0.29,
                tone: Tone::ShellDark,
            });
            ops.push(VisorOp::RoundRect {
                x: 0.12,
                y: 0.25,
                w: 0.76,
                h: 0.62,
                r: 0.29,
                tone: Tone::Shell,
            });
        }
    }

    // 3. Gear hugging the shell (Crown crest, Collar trim).
    match figure.gear {
        Gear::Hardhat => {
            let (tl, tr) = spec.top_span;
            let cy = spec.crown_y;
            ops.push(VisorOp::RoundRect {
                x: tl - 0.03,
                y: cy - 0.03,
                w: (tr - tl) + 0.06,
                h: 0.13,
                r: 0.065,
                tone: Tone::Crown,
            });
            ops.push(VisorOp::RoundRect {
                x: tl - 0.06,
                y: cy + 0.07,
                w: (tr - tl) + 0.12,
                h: 0.055,
                r: 0.028,
                tone: Tone::CrownShade,
            });
        }
        Gear::Scarf => {
            let cy = spec.collar_y;
            ops.push(VisorOp::RoundRect {
                x: 0.22,
                y: cy - 0.035,
                w: 0.56,
                h: 0.075,
                r: 0.038,
                tone: Tone::Collar,
            });
            ops.push(VisorOp::RoundRect {
                x: 0.58,
                y: cy + 0.01,
                w: 0.10,
                h: 0.11,
                r: 0.04,
                tone: Tone::Collar,
            });
        }
        _ => {}
    }

    // 4. Recessed dark glass visor screen.
    let (vx, vy, vw, vh, vr) = spec.visor;
    ops.push(VisorOp::RoundRect {
        x: vx - 0.02,
        y: vy - 0.02,
        w: vw + 0.04,
        h: vh + 0.04,
        r: vr + 0.015,
        tone: Tone::VisorRim,
    });
    ops.push(VisorOp::RoundRect {
        x: vx,
        y: vy,
        w: vw,
        h: vh,
        r: vr,
        tone: Tone::Visor,
    });
    // Subtle curved glass sheen along the upper visor edge.
    ops.push(VisorOp::RoundRect {
        x: vx + 0.07,
        y: vy + 0.03,
        w: (vw - 0.14).max(0.08),
        h: 0.038,
        r: 0.019,
        tone: Tone::VisorSheen,
    });

    // 5. Luminous visor eyes (driven by Eyes + Mood + blink + glance).
    let (lx0, rx0, ey) = spec.eyes;
    let glance = if figure.eyes == Eyes::Visor {
        0.0
    } else {
        f32::from(frame.look) * 0.038
    };
    let (lx, rx) = (lx0 + glance, rx0 + glance);
    let active_eyes = !matches!(mood, Mood::Asleep | Mood::Failed) && !frame.blink;
    let eye_tone = if active_eyes {
        Tone::EyeGlow
    } else {
        Tone::EyeDim
    };

    match mood {
        Mood::Done => {
            // Joyful glowing `^ ^` visor arcs.
            for cx in [lx, rx] {
                let pts = vec![
                    (cx - 0.06, ey + 0.025),
                    (cx, ey - 0.04),
                    (cx + 0.06, ey + 0.025),
                ];
                ops.push(VisorOp::Stroke {
                    points: pts.clone(),
                    width: 0.085,
                    tone: Tone::EyeHalo,
                });
                ops.push(VisorOp::Stroke {
                    points: pts,
                    width: 0.045,
                    tone: Tone::EyeGlow,
                });
            }
        }
        Mood::Asleep => {
            // Calm dim resting lines `- -`.
            for cx in [lx, rx] {
                ops.push(VisorOp::Stroke {
                    points: vec![(cx - 0.055, ey + 0.01), (cx + 0.055, ey + 0.01)],
                    width: 0.042,
                    tone: Tone::EyeDim,
                });
            }
        }
        Mood::Failed => {
            // Muted crossed `× ×` visor marks.
            for cx in [lx, rx] {
                let r = 0.045;
                ops.push(VisorOp::Stroke {
                    points: vec![(cx - r, ey - r), (cx + r, ey + r)],
                    width: 0.042,
                    tone: Tone::EyeDim,
                });
                ops.push(VisorOp::Stroke {
                    points: vec![(cx - r, ey + r), (cx + r, ey - r)],
                    width: 0.042,
                    tone: Tone::EyeDim,
                });
            }
        }
        _ if frame.blink => {
            // Brief natural blink lines.
            for cx in [lx, rx] {
                ops.push(VisorOp::Stroke {
                    points: vec![(cx - 0.055, ey + 0.01), (cx + 0.055, ey + 0.01)],
                    width: 0.042,
                    tone: Tone::EyeGlow,
                });
            }
        }
        _ => match figure.eyes {
            Eyes::Dot => {
                for cx in [lx, rx] {
                    ops.push(VisorOp::Circle {
                        cx,
                        cy: ey,
                        r: 0.095,
                        tone: Tone::EyeHalo,
                    });
                    ops.push(VisorOp::Circle {
                        cx,
                        cy: ey,
                        r: 0.056,
                        tone: eye_tone,
                    });
                    ops.push(VisorOp::Circle {
                        cx: cx - 0.015,
                        cy: ey - 0.015,
                        r: 0.022,
                        tone: Tone::EyeCore,
                    });
                }
            }
            Eyes::Tall => {
                // Sleek EVE-style vertical glowing capsules.
                for cx in [lx, rx] {
                    ops.push(VisorOp::RoundRect {
                        x: cx - 0.062,
                        y: ey - 0.105,
                        w: 0.124,
                        h: 0.21,
                        r: 0.062,
                        tone: Tone::EyeHalo,
                    });
                    ops.push(VisorOp::RoundRect {
                        x: cx - 0.038,
                        y: ey - 0.075,
                        w: 0.076,
                        h: 0.15,
                        r: 0.038,
                        tone: eye_tone,
                    });
                    ops.push(VisorOp::Circle {
                        cx,
                        cy: ey - 0.032,
                        r: 0.02,
                        tone: Tone::EyeCore,
                    });
                }
            }
            Eyes::Big => {
                // BenCode signature glowing `> <` prompt eyes.
                let left_pts = vec![
                    (lx - 0.045, ey - 0.052),
                    (lx + 0.035, ey),
                    (lx - 0.045, ey + 0.052),
                ];
                let right_pts = vec![
                    (rx + 0.045, ey - 0.052),
                    (rx - 0.035, ey),
                    (rx + 0.045, ey + 0.052),
                ];
                for pts in [left_pts, right_pts] {
                    ops.push(VisorOp::Stroke {
                        points: pts.clone(),
                        width: 0.082,
                        tone: Tone::EyeHalo,
                    });
                    ops.push(VisorOp::Stroke {
                        points: pts,
                        width: 0.044,
                        tone: eye_tone,
                    });
                }
            }
            Eyes::Visor => {
                // Luminous sweeping scanner strip.
                let span = (vw - 0.16).max(0.28);
                let sx = 0.50 - span * 0.5;
                ops.push(VisorOp::RoundRect {
                    x: sx - 0.02,
                    y: ey - 0.058,
                    w: span + 0.04,
                    h: 0.116,
                    r: 0.058,
                    tone: Tone::EyeHalo,
                });
                ops.push(VisorOp::RoundRect {
                    x: sx,
                    y: ey - 0.030,
                    w: span,
                    h: 0.060,
                    r: 0.030,
                    tone: eye_tone,
                });
                let scan_x = 0.50 + f32::from(frame.look) * (span * 0.34);
                ops.push(VisorOp::Circle {
                    cx: scan_x,
                    cy: ey,
                    r: 0.032,
                    tone: Tone::EyeCore,
                });
            }
            Eyes::Cyclops => {
                // Single optical lens with tracking pupil.
                let cx = 0.50 + glance * 1.1;
                ops.push(VisorOp::Circle {
                    cx,
                    cy: ey,
                    r: 0.135,
                    tone: Tone::EyeHalo,
                });
                ops.push(VisorOp::Circle {
                    cx,
                    cy: ey,
                    r: 0.092,
                    tone: eye_tone,
                });
                ops.push(VisorOp::Circle {
                    cx,
                    cy: ey,
                    r: 0.050,
                    tone: Tone::Visor,
                });
                ops.push(VisorOp::Circle {
                    cx: cx + glance * 0.45,
                    cy: ey,
                    r: 0.032,
                    tone: Tone::EyeCore,
                });
            }
        },
    }

    // Subtle glowing voice pulse bar inside the bottom of the visor while working.
    if frame.talk && mood == Mood::Working {
        ops.push(VisorOp::RoundRect {
            x: 0.42,
            y: vy + vh - 0.07,
            w: 0.16,
            h: 0.034,
            r: 0.017,
            tone: Tone::EyeCore,
        });
    }

    // 6. Gear over the visor/sides (Headset ear pods, Tint sheen).
    match figure.gear {
        Gear::Headphones => {
            let (sl, sr) = spec.sides;
            let mid_y = spec.eyes.2;
            for x in [sl - 0.075, sr - 0.015] {
                ops.push(VisorOp::RoundRect {
                    x,
                    y: mid_y - 0.125,
                    w: 0.095,
                    h: 0.25,
                    r: 0.048,
                    tone: Tone::Graphite,
                });
                ops.push(VisorOp::RoundRect {
                    x: x + 0.025,
                    y: mid_y - 0.075,
                    w: 0.045,
                    h: 0.15,
                    r: 0.022,
                    tone: Tone::Steel,
                });
            }
        }
        Gear::Shades => {
            // Sleek diagonal specular reflection streaks across the visor.
            ops.push(VisorOp::Stroke {
                points: vec![(vx + 0.12, vy + vh - 0.05), (vx + 0.24, vy + 0.05)],
                width: 0.036,
                tone: Tone::VisorSheen,
            });
            ops.push(VisorOp::Stroke {
                points: vec![(vx + 0.22, vy + vh - 0.05), (vx + 0.30, vy + 0.05)],
                width: 0.020,
                tone: Tone::VisorSheen,
            });
        }
        _ => {}
    }

    // 7. Floating mood marks outside the shell (when large enough).
    if frame.marks {
        let bob = if frame.alt { -0.045 } else { 0.0 };
        match mood {
            Mood::NeedsYou => {
                // Crisp glowing `!` beacon top-right.
                let x = 0.90;
                ops.push(VisorOp::Stroke {
                    points: vec![(x, -0.08 + bob), (x, 0.07 + bob)],
                    width: 0.07,
                    tone: Tone::Alert,
                });
                ops.push(VisorOp::Circle {
                    cx: x,
                    cy: 0.15 + bob,
                    r: 0.038,
                    tone: Tone::Alert,
                });
            }
            Mood::Done => {
                let pts = if frame.alt {
                    [(0.06, 0.14), (0.94, 0.22), (0.82, 0.02)]
                } else {
                    [(0.12, 0.04), (0.88, 0.08), (0.96, 0.34)]
                };
                for (x, y) in pts {
                    ops.push(VisorOp::Circle {
                        cx: x,
                        cy: y,
                        r: 0.042,
                        tone: Tone::Spark,
                    });
                }
            }
            Mood::Failed => {
                let y = spec.crown_y - 0.11;
                ops.push(VisorOp::Circle {
                    cx: 0.64,
                    cy: y,
                    r: 0.055,
                    tone: Tone::Smoke,
                });
                ops.push(VisorOp::Circle {
                    cx: 0.72,
                    cy: y - 0.07,
                    r: 0.042,
                    tone: Tone::Smoke,
                });
            }
            Mood::Asleep => {
                let x = 0.78;
                let y = 0.02 + bob;
                ops.push(VisorOp::Stroke {
                    points: vec![(x, y), (x + 0.14, y), (x, y + 0.13), (x + 0.14, y + 0.13)],
                    width: 0.042,
                    tone: Tone::Sleep,
                });
            }
            Mood::Idle | Mood::Working => {}
        }
    }

    // Apply smooth float lift to every primitive.
    if lift != 0.0 {
        for op in &mut ops {
            match op {
                VisorOp::RoundRect { y, .. } => *y += lift,
                VisorOp::Circle { cy, .. } => *cy += lift,
                VisorOp::Stroke { points, .. } | VisorOp::Polygon { points, .. } => {
                    for (_, y) in points {
                        *y += lift;
                    }
                }
            }
        }
    }

    ops
}

fn hex(rgb: u32) -> Hsla {
    gpui::rgb(rgb).into()
}

/// Resolves a semantic [`Tone`] into an `Hsla` colour for a bot tinted with `body`.
pub fn tone_color(tone: Tone, body: Hsla) -> Hsla {
    let tint = |s: f32, l: f32, a: f32| Hsla {
        h: body.h,
        s: s.clamp(0.0, 1.0),
        l: l.clamp(0.0, 1.0),
        a,
    };
    match tone {
        Tone::Shell => tint(body.s * 0.92, body.l.clamp(0.42, 0.56), 1.0),
        Tone::ShellDark => tint(body.s * 0.98, (body.l * 0.58).clamp(0.22, 0.36), 1.0),
        Tone::ShellLight => tint(body.s * 0.65, (body.l + 0.28).clamp(0.72, 0.88), 0.55),
        Tone::VisorRim => tint(body.s * 0.55, 0.18, 0.95),
        Tone::Visor => tint(body.s * 0.30, 0.07, 0.98),
        Tone::VisorSheen => Hsla {
            h: body.h,
            s: 0.15,
            l: 0.95,
            a: 0.16,
        },
        Tone::EyeHalo => tint((body.s * 1.1).min(1.0), body.l.clamp(0.62, 0.76), 0.30),
        Tone::EyeGlow => tint((body.s * 1.05).min(1.0), body.l.clamp(0.72, 0.84), 1.0),
        Tone::EyeCore => Hsla {
            h: body.h,
            s: 0.20,
            l: 0.98,
            a: 1.0,
        },
        Tone::EyeDim => tint(body.s * 0.40, 0.44, 0.85),
        Tone::Graphite => hex(0x2A303C),
        Tone::Steel => hex(0x7B8599),
        Tone::Crown => hex(0xF0B83A),
        Tone::CrownShade => hex(0xB87E14),
        Tone::Beacon(0) => tint(body.s * 0.6, 0.48, 0.85),
        Tone::Beacon(1) => hex(0xFF9E57),
        Tone::Beacon(2) => hex(0xFFB85C),
        Tone::Beacon(_) => hex(0xFFE08A),
        Tone::Collar => tint(
            (body.s * 1.05).min(1.0),
            (body.l + 0.18).clamp(0.60, 0.76),
            1.0,
        ),
        Tone::Alert => hex(0xFF7A1A),
        Tone::Spark => hex(0xFFD84D),
        Tone::Smoke => Hsla {
            h: 0.08,
            s: 0.08,
            l: 0.62,
            a: 0.70,
        },
        Tone::Sleep => hex(0x8FA8D6),
    }
}

/// Alpha-composites `[r, g, b, a]` (0..=1) over an RGBA8 pixel slice.
fn blend_pixel(dst: &mut [u8], src: [f32; 4], coverage: f32) {
    let a = (src[3] * coverage).clamp(0.0, 1.0);
    if a <= 0.001 {
        return;
    }
    let da = f32::from(dst[3]) / 255.0;
    let out_a = a + da * (1.0 - a);
    if out_a <= 1e-4 {
        return;
    }
    for c in 0..3 {
        let dc = f32::from(dst[c]) / 255.0;
        let out_c = (src[c] * a + dc * da * (1.0 - a)) / out_a;
        dst[c] = (out_c.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    dst[3] = (out_a.clamp(0.0, 1.0) * 255.0).round() as u8;
}

/// Signed distance to an axis-aligned rounded rectangle (negative inside).
fn sdf_round_rect(px: f32, py: f32, x: f32, y: f32, w: f32, h: f32, r: f32) -> f32 {
    let r = r.clamp(0.0, w.min(h) * 0.5);
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let qx = (px - cx).abs() - (w * 0.5 - r);
    let qy = (py - cy).abs() - (h * 0.5 - r);
    let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
    let inside = qx.max(qy).min(0.0);
    outside + inside - r
}

/// Unsigned distance from `(px, py)` to segment `a`–`b`.
fn dist_segment(px: f32, py: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 <= 1e-6 {
        0.0
    } else {
        (((px - a.0) * dx + (py - a.1) * dy) / len2).clamp(0.0, 1.0)
    };
    ((px - (a.0 + t * dx)).powi(2) + (py - (a.1 + t * dy)).powi(2)).sqrt()
}

/// Signed distance to a simple polygon (negative inside).
fn sdf_polygon(px: f32, py: f32, pts: &[(f32, f32)]) -> f32 {
    let n = pts.len();
    if n < 3 {
        return f32::MAX;
    }
    let mut min_dist = f32::MAX;
    let mut inside = false;
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = pts[i];
        let (xj, yj) = pts[j];
        min_dist = min_dist.min(dist_segment(px, py, (xi, yi), (xj, yj)));
        // The straddle test guarantees `yi != yj`, so the division is safe.
        let crosses = (yi > py) != (yj > py) && px < (xj - xi) * (py - yi) / (yj - yi) + xi;
        if crosses {
            inside = !inside;
        }
        j = i;
    }
    if inside { -min_dist } else { min_dist }
}

/// Software anti-aliased rasterizer of [`compose_visor`] onto a `side×side`
/// RGBA8 buffer, fitting the normalized `0..=1` box into `(origin_x, origin_y)`
/// of extent `span` pixels (used for macOS menu bar portraits).
pub fn paint_visor(
    rgba: &mut [u8],
    side: usize,
    figure: Figure,
    frame: Frame,
    body: Hsla,
    origin: (f32, f32),
    span: f32,
) {
    let ops = compose_visor(figure, frame);
    let (ox, oy) = origin;
    for op in &ops {
        let tone = match op {
            VisorOp::RoundRect { tone, .. }
            | VisorOp::Circle { tone, .. }
            | VisorOp::Stroke { tone, .. }
            | VisorOp::Polygon { tone, .. } => *tone,
        };
        let c = gpui::Rgba::from(tone_color(tone, body));
        let src = [c.r, c.g, c.b, c.a];

        match op {
            VisorOp::RoundRect { x, y, w, h, r, .. } => {
                let (rx, ry, rw, rh, rr) =
                    (ox + x * span, oy + y * span, w * span, h * span, r * span);
                let x0 = (rx - 1.5).floor().max(0.0) as usize;
                let y0 = (ry - 1.5).floor().max(0.0) as usize;
                let x1 = ((rx + rw + 1.5).ceil() as usize).min(side);
                let y1 = ((ry + rh + 1.5).ceil() as usize).min(side);
                for py in y0..y1 {
                    for px in x0..x1 {
                        let d =
                            sdf_round_rect(px as f32 + 0.5, py as f32 + 0.5, rx, ry, rw, rh, rr);
                        let cov = (0.5 - d).clamp(0.0, 1.0);
                        if cov > 0.0 {
                            let at = (py * side + px) * 4;
                            blend_pixel(&mut rgba[at..at + 4], src, cov);
                        }
                    }
                }
            }
            VisorOp::Circle { cx, cy, r, .. } => {
                let (rcx, rcy, rr) = (ox + cx * span, oy + cy * span, r * span);
                let x0 = (rcx - rr - 1.5).floor().max(0.0) as usize;
                let y0 = (rcy - rr - 1.5).floor().max(0.0) as usize;
                let x1 = ((rcx + rr + 1.5).ceil() as usize).min(side);
                let y1 = ((rcy + rr + 1.5).ceil() as usize).min(side);
                for py in y0..y1 {
                    for px in x0..x1 {
                        let d = ((px as f32 + 0.5 - rcx).powi(2) + (py as f32 + 0.5 - rcy).powi(2))
                            .sqrt()
                            - rr;
                        let cov = (0.5 - d).clamp(0.0, 1.0);
                        if cov > 0.0 {
                            let at = (py * side + px) * 4;
                            blend_pixel(&mut rgba[at..at + 4], src, cov);
                        }
                    }
                }
            }
            VisorOp::Stroke { points, width, .. } if points.len() >= 2 => {
                let half_w = (width * span * 0.5).max(0.5);
                let scaled: Vec<(f32, f32)> = points
                    .iter()
                    .map(|&(x, y)| (ox + x * span, oy + y * span))
                    .collect();
                let (mut min_x, mut min_y, mut max_x, mut max_y) =
                    (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
                for &(x, y) in &scaled {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
                let pad = half_w + 1.5;
                let x0 = (min_x - pad).floor().max(0.0) as usize;
                let y0 = (min_y - pad).floor().max(0.0) as usize;
                let x1 = ((max_x + pad).ceil() as usize).min(side);
                let y1 = ((max_y + pad).ceil() as usize).min(side);
                for py in y0..y1 {
                    for px in x0..x1 {
                        let mut dist = f32::MAX;
                        for pair in scaled.windows(2) {
                            dist = dist.min(dist_segment(
                                px as f32 + 0.5,
                                py as f32 + 0.5,
                                pair[0],
                                pair[1],
                            ));
                        }
                        let cov = (half_w + 0.5 - dist).clamp(0.0, 1.0);
                        if cov > 0.0 {
                            let at = (py * side + px) * 4;
                            blend_pixel(&mut rgba[at..at + 4], src, cov);
                        }
                    }
                }
            }
            VisorOp::Polygon { points, .. } if points.len() >= 3 => {
                let scaled: Vec<(f32, f32)> = points
                    .iter()
                    .map(|&(x, y)| (ox + x * span, oy + y * span))
                    .collect();
                let (mut min_x, mut min_y, mut max_x, mut max_y) =
                    (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
                for &(x, y) in &scaled {
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                }
                let x0 = (min_x - 1.5).floor().max(0.0) as usize;
                let y0 = (min_y - 1.5).floor().max(0.0) as usize;
                let x1 = ((max_x + 1.5).ceil() as usize).min(side);
                let y1 = ((max_y + 1.5).ceil() as usize).min(side);
                for py in y0..y1 {
                    for px in x0..x1 {
                        let d = sdf_polygon(px as f32 + 0.5, py as f32 + 0.5, &scaled);
                        let cov = (0.5 - d).clamp(0.0, 1.0);
                        if cov > 0.0 {
                            let at = (py * side + px) * 4;
                            blend_pixel(&mut rgba[at..at + 4], src, cov);
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polygon_inside_test_counts_rising_and_falling_edges() {
        // A spire: one edge falls, one rises; both must be counted.
        let spire = [(0.5, 0.09), (0.72, 0.32), (0.28, 0.32)];
        assert!(sdf_polygon(0.5, 0.25, &spire) < 0.0);
        assert!(sdf_polygon(0.7, 0.15, &spire) > 0.0);
        assert!(sdf_polygon(0.3, 0.15, &spire) > 0.0);
        let square = [(0.2, 0.2), (0.8, 0.2), (0.8, 0.8), (0.2, 0.8)];
        assert!(sdf_polygon(0.5, 0.5, &square) < 0.0);
        assert!(sdf_polygon(0.9, 0.5, &square) > 0.0);
    }

    fn every_figure() -> impl Iterator<Item = Figure> {
        Body::ALL.iter().flat_map(|&body| {
            Eyes::ALL.iter().flat_map(move |&eyes| {
                Gear::ALL
                    .iter()
                    .map(move |&gear| Figure::new(body, eyes, gear))
            })
        })
    }

    const MOODS: [Mood; 6] = [
        Mood::Idle,
        Mood::Working,
        Mood::NeedsYou,
        Mood::Done,
        Mood::Failed,
        Mood::Asleep,
    ];

    #[test]
    fn a_code_reads_back_and_unknown_parts_fall_back() {
        for figure in every_figure() {
            assert_eq!(Figure::parse(&figure.code()), Some(figure));
        }
        assert_eq!(
            Figure::parse("bean.laser.cape"),
            Some(Figure::new(Body::Bean, Eyes::Dot, Gear::None))
        );
        assert_eq!(
            Figure::parse("comet"),
            Some(Figure::new(Body::Blob, Eyes::Dot, Gear::None))
        );
        assert_eq!(Figure::parse(""), None);
    }

    #[test]
    fn every_figure_stays_near_its_box_in_every_mood() {
        for figure in every_figure() {
            for mood in MOODS {
                let ops = compose_visor(figure, Frame::still(mood, true));
                assert!(!ops.is_empty());
                for op in &ops {
                    match op {
                        VisorOp::RoundRect { x, y, w, h, .. } => {
                            assert!(*w > 0.0 && *h > 0.0);
                            assert!((-0.25..=1.25).contains(x) && (-0.25..=1.25).contains(y));
                        }
                        VisorOp::Circle { cx, cy, r, .. } => {
                            assert!(*r > 0.0);
                            assert!((-0.25..=1.25).contains(cx) && (-0.25..=1.25).contains(cy));
                        }
                        VisorOp::Stroke { points, width, .. } => {
                            assert!(points.len() >= 2 && *width > 0.0);
                            for (x, y) in points {
                                assert!((-0.25..=1.25).contains(x) && (-0.25..=1.25).contains(y));
                            }
                        }
                        VisorOp::Polygon { points, .. } => {
                            assert!(points.len() >= 3);
                            for (x, y) in points {
                                assert!((-0.25..=1.25).contains(x) && (-0.25..=1.25).contains(y));
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn small_figures_carry_no_marks() {
        let figure = Figure::new(Body::Blob, Eyes::Dot, Gear::None);
        for mood in [Mood::NeedsYou, Mood::Done, Mood::Failed, Mood::Asleep] {
            let with = compose_visor(figure, Frame::still(mood, true));
            let without = compose_visor(figure, Frame::still(mood, false));
            assert!(with.len() > without.len(), "{mood:?} adds floating marks");
        }
    }

    #[test]
    fn a_working_figure_floats_and_glances() {
        let figure = Figure::new(Body::Bean, Eyes::Dot, Gear::None);
        let calm = Frame::at(Mood::Idle, false, Phases::default(), true);
        let lively = Frame::at(
            Mood::Working,
            false,
            Phases {
                beat: 0.75,
                talk: 0.75,
                glance: 0.3,
                ..Phases::default()
            },
            true,
        );
        assert!(lively.up && lively.talk && lively.look == 1);
        assert_ne!(compose_visor(figure, calm), compose_visor(figure, lively));
    }

    #[test]
    fn new_bots_take_the_starters_in_turn() {
        assert_eq!(Figure::next(&[], "a"), STARTERS[0]);
        assert_eq!(Figure::next(&STARTERS[..2], "a"), STARTERS[2]);
        assert_eq!(Figure::next(&STARTERS, "a"), Figure::seeded("a"));
        assert_eq!(
            Figure::from_mascot("robot", "x"),
            Figure::new(Body::Block, Eyes::Visor, Gear::Antenna)
        );
        assert_eq!(Figure::from_mascot("", "x"), Figure::seeded("x"));
    }

    #[test]
    fn the_tones_follow_the_shell() {
        let body = gpui::hsla(0.6, 0.7, 0.5, 1.0);
        assert!(tone_color(Tone::ShellDark, body).l < tone_color(Tone::Shell, body).l);
        assert!(tone_color(Tone::EyeGlow, body).l > tone_color(Tone::Shell, body).l);
        assert!(tone_color(Tone::Visor, body).l < 0.15);
    }

    #[test]
    fn an_idle_bot_shows_how_its_turn_ended_then_rests() {
        let just_now = std::time::Duration::from_secs(1);
        assert_eq!(
            idle_mood(Some((Ended::Done, just_now)), false),
            (Mood::Done, Some((DONE_FOR - just_now, Mood::Idle)))
        );
        assert_eq!(
            idle_mood(Some((Ended::Done, DONE_FOR)), true),
            (Mood::Asleep, None)
        );
        assert_eq!(
            idle_mood(Some((Ended::Failed, DONE_FOR)), true),
            (Mood::Failed, None)
        );
    }
}
