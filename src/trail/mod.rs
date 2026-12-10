//! On-screen trail while drawing a gesture, plus result feedback.
//!
//! The trail runs on its own thread with its own Wayland connection (see
//! [`overlay`]). Input handling only ever *sends* to it through a
//! non-blocking channel, so a slow or failing overlay can never delay or
//! break input; at worst there is no trail.
//!
//! The cursor stays where it is while drawing, so the trail starts at the
//! cursor and follows the (scaled) movement of the mouse or finger.

pub mod label;
pub mod overlay;

use std::time::Duration;

use anyhow::{Result, bail};
use serde::Deserialize;

/// The `[trail]` config section.
#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields, default)]
pub struct TrailSettings {
    pub enabled: bool,
    /// Colour while drawing, `#rrggbb` or `#rrggbbaa`.
    pub color: String,
    /// Colour the trail turns when a gesture matched / didn't match.
    pub matched_color: String,
    pub unmatched_color: String,
    /// Line width in logical pixels.
    pub width: f64,
    /// Multiplier for how large the trail is drawn.
    pub scale: f64,
    /// How long the trail takes to fade out after releasing.
    pub fade_ms: u64,
    /// Show the matched gesture's name next to the trail.
    pub show_name: bool,
    /// Font file or fontconfig pattern; empty = the system's bold sans-serif.
    pub font: String,
    /// Label text size in logical pixels.
    pub font_size: f64,
}

impl Default for TrailSettings {
    fn default() -> Self {
        TrailSettings {
            enabled: true,
            color: "#3daee9".into(),
            matched_color: "#4caf50".into(),
            unmatched_color: "#e5534b".into(),
            width: 4.0,
            scale: 1.0,
            fade_ms: 350,
            show_name: true,
            font: String::new(),
            font_size: 15.0,
        }
    }
}

/// Parsed, validated trail settings.
#[derive(Clone, Debug, PartialEq)]
pub struct TrailStyle {
    pub enabled: bool,
    pub color: Rgba,
    pub matched: Rgba,
    pub unmatched: Rgba,
    pub width: f64,
    pub scale: f64,
    pub fade: Duration,
    pub show_name: bool,
    pub font: String,
    pub font_size: f64,
}

impl TrailSettings {
    pub fn style(&self) -> Result<TrailStyle> {
        if !(self.width > 0.0 && self.width <= 100.0) {
            bail!("trail.width must be between 0 and 100");
        }
        if self.scale.is_nan() || self.scale <= 0.0 {
            bail!("trail.scale must be positive");
        }
        if !(self.font_size >= 4.0 && self.font_size <= 200.0) {
            bail!("trail.font_size must be between 4 and 200");
        }
        Ok(TrailStyle {
            enabled: self.enabled,
            color: Rgba::parse(&self.color)?,
            matched: Rgba::parse(&self.matched_color)?,
            unmatched: Rgba::parse(&self.unmatched_color)?,
            width: self.width,
            scale: self.scale,
            fade: Duration::from_millis(self.fade_ms),
            show_name: self.show_name,
            font: self.font.clone(),
            font_size: self.font_size,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba(pub u8, pub u8, pub u8, pub u8);

impl Rgba {
    pub fn parse(s: &str) -> Result<Rgba> {
        let hex = s.trim().trim_start_matches('#');
        let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16);
        let parsed = match hex.len() {
            6 if hex.is_ascii() => (byte(0), byte(2), byte(4), Ok(255)),
            8 if hex.is_ascii() => (byte(0), byte(2), byte(4), byte(6)),
            _ => bail!("invalid colour \"{s}\" (use #rrggbb or #rrggbbaa)"),
        };
        match parsed {
            (Ok(r), Ok(g), Ok(b), Ok(a)) => Ok(Rgba(r, g, b, a)),
            _ => bail!("invalid colour \"{s}\" (use #rrggbb or #rrggbbaa)"),
        }
    }
}

/// How the device's units relate to on-screen pixels. Mice report raw
/// counts, touchpads (after the tracker) millimetres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Units {
    MouseCounts,
    TouchpadMm,
}

impl Units {
    /// Logical pixels per unit at `scale = 1`: roughly what a pointer would
    /// travel for a gesture of normal size.
    pub fn px_per_unit(self) -> f64 {
        match self {
            Units::MouseCounts => 0.6,
            Units::TouchpadMm => 15.0,
        }
    }
}

#[derive(Debug)]
pub enum TrailCmd {
    Begin { points: Vec<(f64, f64)>, units: Units },
    Extend(Vec<(f64, f64)>),
    End(TrailEnd),
    Style(TrailStyle),
}

#[derive(Clone, Debug, PartialEq)]
pub enum TrailEnd {
    /// With the label to show (the gesture's name).
    Matched(String),
    NoMatch,
    Cancelled,
}

/// Cheap, cloneable handle to the trail thread. All methods are
/// fire-and-forget.
#[derive(Clone, Default)]
pub struct Trail {
    tx: Option<smithay_client_toolkit::reexports::calloop::channel::Sender<TrailCmd>>,
}

impl Trail {
    /// A trail that draws nothing.
    pub fn disabled() -> Trail {
        Trail { tx: None }
    }

    /// Starts the overlay thread. If there's no Wayland compositor (or it
    /// lacks the layer-shell protocol) the thread logs why and exits, and the
    /// handle silently does nothing.
    pub fn spawn(style: TrailStyle) -> Trail {
        let (tx, rx) = smithay_client_toolkit::reexports::calloop::channel::channel();
        let spawned = std::thread::Builder::new()
            .name("restroke-trail".into())
            .spawn(move || {
                if let Err(e) = overlay::run(rx, style) {
                    crate::log!("trail disabled: {e:#}");
                }
            });
        match spawned {
            Ok(_) => Trail { tx: Some(tx) },
            Err(e) => {
                crate::log!("trail disabled: {e}");
                Trail::disabled()
            }
        }
    }

    fn send(&self, cmd: TrailCmd) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(cmd);
        }
    }

    pub fn begin(&self, points: Vec<(f64, f64)>, units: Units) {
        self.send(TrailCmd::Begin { points, units });
    }
    pub fn extend(&self, points: Vec<(f64, f64)>) {
        self.send(TrailCmd::Extend(points));
    }
    pub fn end(&self, how: TrailEnd) {
        self.send(TrailCmd::End(how));
    }
    pub fn set_style(&self, style: TrailStyle) {
        self.send(TrailCmd::Style(style));
    }
}

/// Feeds a tracker's live stroke points to the trail: call after every
/// frame with the tracker's current points (or `None` when not drawing).
#[derive(Default)]
pub struct TrailFeed {
    sent: Option<usize>,
}

impl TrailFeed {
    pub fn update(&mut self, trail: &Trail, live: Option<&[(f64, f64)]>, units: Units) {
        match (live, self.sent) {
            (Some(pts), None) => {
                trail.begin(pts.to_vec(), units);
                self.sent = Some(pts.len());
            }
            (Some(pts), Some(n)) if pts.len() > n => {
                trail.extend(pts[n..].to_vec());
                self.sent = Some(pts.len());
            }
            (None, Some(_)) => self.sent = None,
            _ => {}
        }
    }
}

/// Maps device points to buffer pixels: the first point lands on `origin`
/// (logical pixels within the output), movement is scaled by
/// `px_per_unit`, and everything is multiplied by the buffer scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Mapping {
    pub origin: (f64, f64),
    pub start: (f64, f64),
    pub px_per_unit: f64,
    pub buffer_scale: f64,
}

impl Mapping {
    pub fn to_buffer(&self, p: (f64, f64)) -> (f32, f32) {
        let x = (self.origin.0 + (p.0 - self.start.0) * self.px_per_unit) * self.buffer_scale;
        let y = (self.origin.1 + (p.1 - self.start.1) * self.px_per_unit) * self.buffer_scale;
        (x as f32, y as f32)
    }
}

/// Pixel rectangle `(x, y, w, h)` covering `pts` with a margin, clipped to
/// `size`. `None` if it's empty.
pub fn damage_rect(pts: &[(f32, f32)], margin: f32, size: (i32, i32)) -> Option<(i32, i32, i32, i32)> {
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for &(x, y) in pts {
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    let x0 = ((x0 - margin).floor() as i32).max(0);
    let y0 = ((y0 - margin).floor() as i32).max(0);
    let x1 = ((x1 + margin).ceil() as i32).min(size.0);
    let y1 = ((y1 + margin).ceil() as i32).min(size.1);
    (x1 > x0 && y1 > y0).then(|| (x0, y0, x1 - x0, y1 - y0))
}

/// Union of two rectangles.
pub fn union_rect(
    a: Option<(i32, i32, i32, i32)>,
    b: Option<(i32, i32, i32, i32)>,
) -> Option<(i32, i32, i32, i32)> {
    match (a, b) {
        (Some(a), Some(b)) => {
            let x0 = a.0.min(b.0);
            let y0 = a.1.min(b.1);
            let x1 = (a.0 + a.2).max(b.0 + b.2);
            let y1 = (a.1 + a.3).max(b.1 + b.3);
            Some((x0, y0, x1 - x0, y1 - y0))
        }
        (a, None) => a,
        (None, b) => b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colours() {
        assert_eq!(Rgba::parse("#3daee9").unwrap(), Rgba(0x3d, 0xae, 0xe9, 255));
        assert_eq!(Rgba::parse("ff000080").unwrap(), Rgba(255, 0, 0, 0x80));
        assert!(Rgba::parse("#fff").is_err());
        assert!(Rgba::parse("#gg0000").is_err());
        assert!(Rgba::parse("#ééé").is_err());
    }

    #[test]
    fn default_style_is_valid() {
        let s = TrailSettings::default().style().unwrap();
        assert!(s.enabled);
        assert_eq!(s.fade, Duration::from_millis(350));
        let bad = TrailSettings {
            width: 0.0,
            ..Default::default()
        };
        assert!(bad.style().is_err());
    }

    #[test]
    fn mapping_starts_at_origin_and_scales() {
        let m = Mapping {
            origin: (100.0, 50.0),
            start: (10.0, 10.0),
            px_per_unit: 2.0,
            buffer_scale: 1.5,
        };
        assert_eq!(m.to_buffer((10.0, 10.0)), (150.0, 75.0));
        assert_eq!(m.to_buffer((20.0, 10.0)), (180.0, 75.0));
    }

    #[test]
    fn damage_is_clipped() {
        assert_eq!(
            damage_rect(&[(10.0, 10.0), (20.0, 30.0)], 2.0, (100, 100)),
            Some((8, 8, 14, 24))
        );
        assert_eq!(
            damage_rect(&[(-50.0, 5.0), (5.0, 5.0)], 2.0, (100, 100)),
            Some((0, 3, 7, 4))
        );
        assert_eq!(damage_rect(&[(500.0, 500.0)], 2.0, (100, 100)), None);
        assert_eq!(damage_rect(&[], 2.0, (100, 100)), None);
    }

    #[test]
    fn union() {
        assert_eq!(
            union_rect(Some((0, 0, 10, 10)), Some((5, 5, 10, 10))),
            Some((0, 0, 15, 15))
        );
        assert_eq!(union_rect(None, Some((1, 2, 3, 4))), Some((1, 2, 3, 4)));
    }

    #[test]
    fn feed_sends_begin_then_only_new_points() {
        // Without a thread the handle is inert; check the bookkeeping only.
        let trail = Trail::disabled();
        let mut feed = TrailFeed::default();
        let pts = vec![(0.0, 0.0), (1.0, 0.0)];
        feed.update(&trail, Some(&pts), Units::MouseCounts);
        assert_eq!(feed.sent, Some(2));
        let more = vec![(0.0, 0.0), (1.0, 0.0), (2.0, 0.0)];
        feed.update(&trail, Some(&more), Units::MouseCounts);
        assert_eq!(feed.sent, Some(3));
        feed.update(&trail, None, Units::MouseCounts);
        assert_eq!(feed.sent, None);
    }
}
