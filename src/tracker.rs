//! Per-device gesture state machine.
//!
//! Pure logic, no I/O: it consumes input frames (all events up to a
//! `SYN_REPORT`) from one physical mouse and decides what to forward to that
//! mouse's virtual mirror and when a stroke has been drawn. This is where the
//! easystroke behaviour lives:
//!
//! * Pressing the gesture button is held back ("pending").
//! * Moving further than `start_distance` from the press point turns it into
//!   a gesture: motion is no longer forwarded (the cursor stays put) and the
//!   path is recorded until the button is released.
//! * Releasing before that replays the original click exactly.
//! * Holding still for `hold_timeout`, pressing another button or scrolling
//!   replays the press and passes everything through, so press-and-hold and
//!   drags with the gesture button keep working.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use evdev::{EventType, InputEvent, KeyCode, RelativeAxisCode};

/// All events between two `SYN_REPORT`s (the `SYN_REPORT` itself excluded).
pub type Frame = Vec<InputEvent>;

#[derive(Clone, Debug, PartialEq)]
pub struct TrackerConfig {
    pub button: KeyCode,
    /// Distance (in raw device units) from the press point before the
    /// movement counts as a gesture.
    pub start_distance: f64,
    pub hold_timeout: Duration,
    /// `false` in apps where gestures are turned off: everything passes
    /// straight through.
    pub enabled: bool,
}

#[derive(Debug, PartialEq)]
pub enum Output {
    /// Send this frame to the virtual mirror device.
    Forward(Frame),
    /// A gesture was drawn; points are in raw device units, y pointing down.
    Stroke(Vec<(f64, f64)>),
    /// A gesture was started but abandoned (another button was pressed).
    Cancelled,
}

#[derive(Debug)]
enum State {
    Idle,
    Pending {
        press: Frame,
        buffered: Vec<Frame>,
        pos: (f64, f64),
        points: Vec<(f64, f64)>,
        deadline: Instant,
    },
    Drawing {
        pos: (f64, f64),
        points: Vec<(f64, f64)>,
        aborted: bool,
    },
    /// The press was replayed; pass everything through until release.
    Held,
}

#[derive(Debug)]
pub struct Tracker {
    cfg: TrackerConfig,
    state: State,
    /// Buttons whose press we swallowed; their release must be swallowed too.
    swallowed: HashSet<u16>,
}

#[derive(Default)]
struct FrameInfo {
    dx: f64,
    dy: f64,
    gesture_press: bool,
    gesture_release: bool,
    /// Any key/button event other than the gesture button.
    other_key: bool,
    scroll: bool,
}

impl FrameInfo {
    fn of(frame: &Frame, button: KeyCode) -> FrameInfo {
        let mut info = FrameInfo::default();
        for ev in frame {
            match ev.event_type() {
                EventType::RELATIVE => match RelativeAxisCode(ev.code()) {
                    RelativeAxisCode::REL_X => info.dx += ev.value() as f64,
                    RelativeAxisCode::REL_Y => info.dy += ev.value() as f64,
                    _ => info.scroll = true,
                },
                EventType::KEY if ev.code() == button.code() => match ev.value() {
                    1 => info.gesture_press = true,
                    0 => info.gesture_release = true,
                    _ => {}
                },
                EventType::KEY => info.other_key = true,
                _ => {}
            }
        }
        info
    }

    fn moved(&self) -> bool {
        self.dx != 0.0 || self.dy != 0.0
    }
}

impl Tracker {
    pub fn new(cfg: TrackerConfig) -> Tracker {
        Tracker {
            cfg,
            state: State::Idle,
            swallowed: HashSet::new(),
        }
    }

    /// Applies a new configuration. Only takes effect while idle, so a
    /// gesture in progress is never cut in half; returns whether it applied.
    pub fn set_config(&mut self, cfg: TrackerConfig) -> bool {
        if matches!(self.state, State::Idle) {
            self.cfg = cfg;
            true
        } else {
            false
        }
    }

    pub fn is_idle(&self) -> bool {
        matches!(self.state, State::Idle)
    }

    /// The stroke being drawn right now (raw device units), for the trail.
    pub fn live_points(&self) -> Option<&[(f64, f64)]> {
        match &self.state {
            State::Drawing {
                points,
                aborted: false,
                ..
            } => Some(points),
            _ => None,
        }
    }

    /// When [`Tracker::on_timeout`] should be called, if at all.
    pub fn deadline(&self) -> Option<Instant> {
        match self.state {
            State::Pending { deadline, .. } => Some(deadline),
            _ => None,
        }
    }

    pub fn on_timeout(&mut self, now: Instant, out: &mut Vec<Output>) {
        if let State::Pending { deadline, .. } = self.state
            && now >= deadline
        {
            self.flush_pending(out);
            self.state = State::Held;
        }
    }

    pub fn on_frame(&mut self, frame: Frame, now: Instant, out: &mut Vec<Output>) {
        let frame = self.drop_swallowed_releases(frame);
        if frame.is_empty() {
            return;
        }
        let info = FrameInfo::of(&frame, self.cfg.button);

        match &mut self.state {
            State::Idle => {
                if info.gesture_press && self.cfg.enabled {
                    self.state = State::Pending {
                        press: frame,
                        buffered: Vec::new(),
                        pos: (0.0, 0.0),
                        points: vec![(0.0, 0.0)],
                        deadline: now + self.cfg.hold_timeout,
                    };
                } else {
                    out.push(Output::Forward(frame));
                }
            }

            State::Pending {
                press,
                buffered,
                pos,
                points,
                ..
            } => {
                if info.gesture_release {
                    // A plain click: replay it exactly as it happened.
                    out.push(Output::Forward(std::mem::take(press)));
                    out.extend(buffered.drain(..).map(Output::Forward));
                    out.push(Output::Forward(frame));
                    self.state = State::Idle;
                } else if info.other_key || info.scroll {
                    self.flush_pending(out);
                    out.push(Output::Forward(frame));
                    self.state = State::Held;
                } else {
                    if info.moved() {
                        pos.0 += info.dx;
                        pos.1 += info.dy;
                        points.push(*pos);
                    }
                    buffered.push(frame);
                    if pos.0.hypot(pos.1) > self.cfg.start_distance {
                        self.state = State::Drawing {
                            pos: *pos,
                            points: std::mem::take(points),
                            aborted: false,
                        };
                    }
                }
            }

            State::Drawing { pos, points, aborted } => {
                if info.moved() {
                    pos.0 += info.dx;
                    pos.1 += info.dy;
                    points.push(*pos);
                }
                // Other buttons pressed mid-gesture abort it; their presses
                // (and later releases) are swallowed. Releases of buttons
                // that were already down before the gesture pass through.
                let mut passthrough = Frame::new();
                for ev in &frame {
                    if ev.event_type() == EventType::KEY && ev.code() != self.cfg.button.code() {
                        if ev.value() == 0 {
                            passthrough.push(*ev);
                        } else {
                            self.swallowed.insert(ev.code());
                            *aborted = true;
                        }
                    }
                }
                if !passthrough.is_empty() {
                    out.push(Output::Forward(passthrough));
                }
                if info.gesture_release {
                    if *aborted {
                        out.push(Output::Cancelled);
                    } else {
                        out.push(Output::Stroke(std::mem::take(points)));
                    }
                    self.state = State::Idle;
                }
            }

            State::Held => {
                out.push(Output::Forward(frame));
                if info.gesture_release {
                    self.state = State::Idle;
                }
            }
        }
    }

    fn flush_pending(&mut self, out: &mut Vec<Output>) {
        if let State::Pending { press, buffered, .. } = &mut self.state {
            out.push(Output::Forward(std::mem::take(press)));
            out.extend(buffered.drain(..).map(Output::Forward));
        }
    }

    fn drop_swallowed_releases(&mut self, mut frame: Frame) -> Frame {
        if !self.swallowed.is_empty() {
            frame.retain(|ev| {
                !(ev.event_type() == EventType::KEY && ev.value() == 0 && self.swallowed.remove(&ev.code()))
            });
            // A frame that only had the scan code left is noise; drop it.
            if frame.iter().all(|ev| ev.event_type() == EventType::MISC) {
                frame.clear();
            }
        }
        frame
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use evdev::MiscCode;

    const BTN: KeyCode = KeyCode::BTN_RIGHT;

    fn tracker() -> Tracker {
        Tracker::new(TrackerConfig {
            button: BTN,
            start_distance: 10.0,
            hold_timeout: Duration::from_millis(250),
            enabled: true,
        })
    }

    fn key(code: KeyCode, v: i32) -> Frame {
        vec![
            InputEvent::new(EventType::MISC.0, MiscCode::MSC_SCAN.0, 90001),
            InputEvent::new(EventType::KEY.0, code.code(), v),
        ]
    }
    fn mv(dx: i32, dy: i32) -> Frame {
        let mut f = Frame::new();
        if dx != 0 {
            f.push(InputEvent::new(
                EventType::RELATIVE.0,
                RelativeAxisCode::REL_X.0,
                dx,
            ));
        }
        if dy != 0 {
            f.push(InputEvent::new(
                EventType::RELATIVE.0,
                RelativeAxisCode::REL_Y.0,
                dy,
            ));
        }
        f
    }
    fn wheel(v: i32) -> Frame {
        vec![InputEvent::new(
            EventType::RELATIVE.0,
            RelativeAxisCode::REL_WHEEL.0,
            v,
        )]
    }

    fn feed(t: &mut Tracker, frames: Vec<Frame>, now: Instant) -> Vec<Output> {
        let mut out = Vec::new();
        for f in frames {
            t.on_frame(f, now, &mut out);
        }
        out
    }

    fn forwarded(out: &[Output]) -> Vec<Frame> {
        out.iter()
            .filter_map(|o| match o {
                Output::Forward(f) => Some(f.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn idle_passes_everything_through() {
        let mut t = tracker();
        let frames = vec![
            mv(3, 4),
            key(KeyCode::BTN_LEFT, 1),
            key(KeyCode::BTN_LEFT, 0),
            wheel(-1),
        ];
        let out = feed(&mut t, frames.clone(), Instant::now());
        assert_eq!(forwarded(&out), frames);
    }

    #[test]
    fn click_without_movement_is_replayed_exactly() {
        let mut t = tracker();
        let frames = vec![key(BTN, 1), mv(1, 1), mv(-2, 0), key(BTN, 0)];
        let out = feed(&mut t, frames.clone(), Instant::now());
        assert_eq!(forwarded(&out), frames);
        assert!(t.is_idle());
    }

    #[test]
    fn press_is_withheld_while_pending() {
        let mut t = tracker();
        let out = feed(&mut t, vec![key(BTN, 1), mv(2, 0)], Instant::now());
        assert!(out.is_empty());
        assert!(t.deadline().is_some());
    }

    #[test]
    fn drawing_produces_a_stroke_and_forwards_nothing() {
        let mut t = tracker();
        let out = feed(
            &mut t,
            vec![key(BTN, 1), mv(5, 0), mv(5, 0), mv(5, 0), mv(0, 20), key(BTN, 0)],
            Instant::now(),
        );
        assert_eq!(
            out,
            vec![Output::Stroke(vec![
                (0.0, 0.0),
                (5.0, 0.0),
                (10.0, 0.0),
                (15.0, 0.0),
                (15.0, 20.0)
            ])]
        );
        assert!(t.is_idle());
    }

    #[test]
    fn x_and_y_in_one_frame_make_one_point() {
        let mut t = tracker();
        let out = feed(
            &mut t,
            vec![key(BTN, 1), mv(8, 8), mv(8, 8), key(BTN, 0)],
            Instant::now(),
        );
        assert_eq!(
            out,
            vec![Output::Stroke(vec![(0.0, 0.0), (8.0, 8.0), (16.0, 16.0)])]
        );
    }

    #[test]
    fn hold_timeout_replays_press_and_passes_through() {
        let mut t = tracker();
        let start = Instant::now();
        let mut out = feed(&mut t, vec![key(BTN, 1), mv(1, 0)], start);
        t.on_timeout(start + Duration::from_millis(100), &mut out);
        assert!(out.is_empty(), "not yet");
        t.on_timeout(start + Duration::from_millis(300), &mut out);
        assert_eq!(forwarded(&out), vec![key(BTN, 1), mv(1, 0)]);
        assert!(t.deadline().is_none());

        // Now a normal drag: motion and release pass straight through.
        let out = feed(&mut t, vec![mv(50, 0), key(BTN, 0)], start);
        assert_eq!(forwarded(&out), vec![mv(50, 0), key(BTN, 0)]);
        assert!(t.is_idle());
    }

    #[test]
    fn other_button_while_pending_flushes() {
        let mut t = tracker();
        let frames = vec![key(BTN, 1), mv(1, 0), key(KeyCode::BTN_LEFT, 1)];
        let out = feed(&mut t, frames.clone(), Instant::now());
        assert_eq!(forwarded(&out), frames);
        let out = feed(
            &mut t,
            vec![key(KeyCode::BTN_LEFT, 0), key(BTN, 0)],
            Instant::now(),
        );
        assert_eq!(forwarded(&out), vec![key(KeyCode::BTN_LEFT, 0), key(BTN, 0)]);
        assert!(t.is_idle());
    }

    #[test]
    fn scrolling_while_pending_flushes() {
        let mut t = tracker();
        let frames = vec![key(BTN, 1), wheel(1)];
        let out = feed(&mut t, frames.clone(), Instant::now());
        assert_eq!(forwarded(&out), frames);
    }

    #[test]
    fn other_button_during_drawing_cancels_and_is_swallowed() {
        let mut t = tracker();
        let out = feed(
            &mut t,
            vec![key(BTN, 1), mv(30, 0), key(KeyCode::BTN_LEFT, 1), key(BTN, 0)],
            Instant::now(),
        );
        assert_eq!(out, vec![Output::Cancelled]);
        // The swallowed button's release must not leak out later.
        let out = feed(&mut t, vec![key(KeyCode::BTN_LEFT, 0), mv(1, 0)], Instant::now());
        assert_eq!(forwarded(&out), vec![mv(1, 0)]);
    }

    #[test]
    fn release_of_button_held_before_gesture_passes_through() {
        let mut t = tracker();
        let mut out = feed(&mut t, vec![key(KeyCode::BTN_LEFT, 1)], Instant::now());
        out.extend(feed(&mut t, vec![key(BTN, 1), mv(30, 0)], Instant::now()));
        // BTN_LEFT press went through before the gesture started...
        assert_eq!(forwarded(&out), vec![key(KeyCode::BTN_LEFT, 1)]);
        // ...so its release mid-gesture must go through too.
        let out = feed(&mut t, vec![key(KeyCode::BTN_LEFT, 0)], Instant::now());
        assert_eq!(
            forwarded(&out),
            vec![vec![InputEvent::new(
                EventType::KEY.0,
                KeyCode::BTN_LEFT.code(),
                0
            )]]
        );
    }

    #[test]
    fn disabled_passes_the_gesture_button_through() {
        let mut t = tracker();
        let mut cfg = t.cfg.clone();
        cfg.enabled = false;
        t.set_config(cfg);
        let frames = vec![key(BTN, 1), mv(50, 0), mv(50, 0), key(BTN, 0)];
        let out = feed(&mut t, frames.clone(), Instant::now());
        assert_eq!(forwarded(&out), frames);
        assert!(t.deadline().is_none());
    }

    #[test]
    fn config_changes_wait_until_idle() {
        let mut t = tracker();
        let mut cfg = t.cfg.clone();
        cfg.button = KeyCode::BTN_MIDDLE;
        feed(&mut t, vec![key(BTN, 1)], Instant::now());
        assert!(!t.set_config(cfg.clone()));
        feed(&mut t, vec![key(BTN, 0)], Instant::now());
        assert!(t.set_config(cfg));
    }
}
