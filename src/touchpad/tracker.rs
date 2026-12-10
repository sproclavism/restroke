//! Touchpad gesture state machine: "tap with N fingers, then touch again
//! and draw" (by default a two-finger tap, i.e. a right-click tap).
//!
//! Pure logic, no I/O. Raw multitouch frames come in; frames for the
//! virtual mirror touchpad and recognised strokes come out. libinput (in the
//! compositor) still does all normal touchpad processing on the mirror; we
//! only hold back touch sequences long enough to recognise the trigger:
//!
//! * Every touch sequence is buffered until it's clearly not an N-finger tap
//!   (it moved, lasted too long, used other finger counts or clicked), then
//!   flushed. In practice that costs a few milliseconds.
//! * An N-finger tap is held back for `tap_wait`. If no touch follows, it is
//!   replayed (libinput turns it into a click).
//! * If a touch follows and moves `start_distance_mm`, the tap and the touch
//!   are swallowed and the finger's path becomes a stroke. If it holds still
//!   for `hold_timeout` or lifts, everything is replayed (libinput's
//!   tap-and-drag or double tap).
//!
//! Because the kernel only reports *changed* values, the mirror's view of the
//! touchpad goes stale when we swallow a sequence. We therefore model both
//! the physical device's state and the mirror's state, and re-synchronise the
//! mirror before emitting anything after a swallowed sequence.

use std::collections::{BTreeSet, HashMap};
use std::time::{Duration, Instant};

use evdev::{AbsoluteAxisCode, EventType, InputEvent, KeyCode, MiscCode};

pub type Frame = Vec<InputEvent>;

const MT_FIRST: u16 = AbsoluteAxisCode::ABS_MT_TOUCH_MAJOR.0; // 0x30
const MT_LAST: u16 = AbsoluteAxisCode::ABS_MT_TOOL_Y.0; // 0x3d
const MT_COUNT: usize = (MT_LAST - MT_FIRST + 1) as usize;
const TRACKING: usize = (AbsoluteAxisCode::ABS_MT_TRACKING_ID.0 - MT_FIRST) as usize;
const POS_X: usize = (AbsoluteAxisCode::ABS_MT_POSITION_X.0 - MT_FIRST) as usize;
const POS_Y: usize = (AbsoluteAxisCode::ABS_MT_POSITION_Y.0 - MT_FIRST) as usize;
const SLOT: u16 = AbsoluteAxisCode::ABS_MT_SLOT.0;
const ABS_SINGLE: usize = SLOT as usize; // ABS codes below ABS_MT_SLOT

/// Same limits libinput uses to decide what's a tap.
pub const TAP_TIMEOUT: Duration = Duration::from_millis(180);
pub const TAP_MOVE_MM: f64 = 1.3;

#[derive(Clone, Debug, PartialEq)]
pub struct TpConfig {
    /// Number of fingers of the triggering tap (2 = right-click tap).
    pub tap_fingers: usize,
    /// How long after the tap the drawing touch may start.
    pub tap_wait: Duration,
    /// Distance the drawing finger must move before it's a gesture.
    pub start_distance_mm: f64,
    /// Holding the second touch still this long = libinput's tap-and-drag.
    pub hold_timeout: Duration,
    /// `false` in apps where gestures are turned off: no probing at all.
    pub enabled: bool,
}

/// Touchpad resolution in device units per millimetre.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    pub res_x: f64,
    pub res_y: f64,
}

/// The evdev-visible state of a multitouch touchpad.
#[derive(Clone, Debug, PartialEq)]
pub struct TpState {
    pub cur_slot: i32,
    pub slots: Vec<[i32; MT_COUNT]>,
    pub abs: [i32; ABS_SINGLE],
    pub keys: BTreeSet<u16>,
}

const CLICK_KEYS: [KeyCode; 3] = [KeyCode::BTN_LEFT, KeyCode::BTN_RIGHT, KeyCode::BTN_MIDDLE];
const TOOL_KEYS: [(KeyCode, usize); 5] = [
    (KeyCode::BTN_TOOL_FINGER, 1),
    (KeyCode::BTN_TOOL_DOUBLETAP, 2),
    (KeyCode::BTN_TOOL_TRIPLETAP, 3),
    (KeyCode::BTN_TOOL_QUADTAP, 4),
    (KeyCode::BTN_TOOL_QUINTTAP, 5),
];

impl TpState {
    pub fn new(num_slots: usize) -> TpState {
        let mut slot = [0; MT_COUNT];
        slot[TRACKING] = -1;
        TpState {
            cur_slot: 0,
            slots: vec![slot; num_slots.max(1)],
            abs: [0; ABS_SINGLE],
            keys: BTreeSet::new(),
        }
    }

    pub fn apply(&mut self, ev: &InputEvent) {
        match ev.event_type() {
            EventType::ABSOLUTE => {
                let code = ev.code();
                if code == SLOT {
                    if ev.value() >= 0 && (ev.value() as usize) < self.slots.len() {
                        self.cur_slot = ev.value();
                    }
                } else if (MT_FIRST..=MT_LAST).contains(&code) {
                    if let Some(slot) = self.slots.get_mut(self.cur_slot as usize) {
                        slot[(code - MT_FIRST) as usize] = ev.value();
                    }
                } else if (code as usize) < ABS_SINGLE {
                    self.abs[code as usize] = ev.value();
                }
            }
            EventType::KEY => {
                if ev.value() == 0 {
                    self.keys.remove(&ev.code());
                } else {
                    self.keys.insert(ev.code());
                }
            }
            _ => {}
        }
    }

    fn apply_all(&mut self, frame: &[InputEvent]) {
        for ev in frame {
            self.apply(ev);
        }
    }

    pub fn fingers(&self) -> usize {
        let slots = self.slots.iter().filter(|s| s[TRACKING] >= 0).count();
        let tools = TOOL_KEYS
            .iter()
            .filter(|(k, _)| self.keys.contains(&k.code()))
            .map(|(_, n)| *n)
            .max()
            .unwrap_or(0);
        slots.max(tools)
    }

    fn clicked(&self) -> bool {
        CLICK_KEYS.iter().any(|k| self.keys.contains(&k.code()))
    }

    /// Finished: no fingers on the pad and no button held.
    fn released(&self) -> bool {
        self.fingers() == 0 && !self.clicked()
    }

    /// Active touches as (slot, tracking id, x, y).
    fn touches(&self) -> impl Iterator<Item = (usize, i32, i32, i32)> + '_ {
        self.slots
            .iter()
            .enumerate()
            .filter(|(_, s)| s[TRACKING] >= 0)
            .map(|(i, s)| (i, s[TRACKING], s[POS_X], s[POS_Y]))
    }

    /// Position of the first active touch, falling back to ABS_X/ABS_Y.
    fn position(&self) -> (i32, i32) {
        self.touches().next().map(|(_, _, x, y)| (x, y)).unwrap_or((
            self.abs[AbsoluteAxisCode::ABS_X.0 as usize],
            self.abs[AbsoluteAxisCode::ABS_Y.0 as usize],
        ))
    }

    /// Events that turn `self` into `target`.
    pub fn diff_to(&self, target: &TpState) -> Frame {
        let abs = |code: u16, v: i32| InputEvent::new(EventType::ABSOLUTE.0, code, v);
        let mut out = Frame::new();
        let mut slot = self.cur_slot;
        for (i, (have, want)) in self.slots.iter().zip(&target.slots).enumerate() {
            if have == want {
                continue;
            }
            out.push(abs(SLOT, i as i32));
            slot = i as i32;
            for (k, (h, w)) in have.iter().zip(want).enumerate() {
                if h != w {
                    out.push(abs(MT_FIRST + k as u16, *w));
                }
            }
        }
        if slot != target.cur_slot {
            out.push(abs(SLOT, target.cur_slot));
        }
        for (code, (h, w)) in self.abs.iter().zip(&target.abs).enumerate() {
            if h != w {
                out.push(abs(code as u16, *w));
            }
        }
        for k in self.keys.difference(&target.keys) {
            out.push(InputEvent::new(EventType::KEY.0, *k, 0));
        }
        for k in target.keys.difference(&self.keys) {
            out.push(InputEvent::new(EventType::KEY.0, *k, 1));
        }
        out
    }
}

#[derive(Debug, PartialEq)]
pub enum TpOutput {
    /// Write this frame (followed by SYN_REPORT) to the mirror.
    Emit(Frame),
    /// A gesture was drawn; points in millimetres, y pointing down.
    Stroke(Vec<(f64, f64)>),
    Cancelled,
}

#[derive(Debug)]
enum State {
    Idle,
    /// Forwarding a sequence until all fingers lift.
    Passthrough,
    /// Buffering a sequence until we know whether it's a trigger tap.
    Probe {
        base: TpState,
        frames: Vec<Frame>,
        start: Instant,
        max_fingers: usize,
        starts: HashMap<(usize, i32), (i32, i32)>,
    },
    /// Trigger tap seen and held back; waiting for the drawing touch.
    TapWait {
        base: TpState,
        frames: Vec<Frame>,
        deadline: Instant,
    },
    /// Touch after the trigger tap; gesture if it moves far enough.
    Second {
        base: TpState,
        frames: Vec<Frame>,
        start: Instant,
        origin: (f64, f64),
    },
    /// Swallowing the sequence and recording the stroke.
    Drawing {
        points: Vec<(f64, f64)>,
        aborted: bool,
    },
}

#[derive(Debug)]
pub struct TpTracker {
    cfg: TpConfig,
    geo: Geometry,
    /// What the physical touchpad has reported.
    pub phys: TpState,
    /// What the mirror has been told.
    pub mirror: TpState,
    state: State,
}

impl TpTracker {
    /// `initial` is the device's current state, which the mirror was created
    /// with.
    pub fn new(cfg: TpConfig, geo: Geometry, initial: TpState) -> TpTracker {
        TpTracker {
            cfg,
            geo,
            phys: initial.clone(),
            mirror: initial,
            state: State::Idle,
        }
    }

    pub fn set_config(&mut self, cfg: TpConfig) -> bool {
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

    fn mm(&self, (x, y): (i32, i32)) -> (f64, f64) {
        (x as f64 / self.geo.res_x, y as f64 / self.geo.res_y)
    }

    /// The stroke being drawn right now (millimetres), for the trail.
    pub fn live_points(&self) -> Option<&[(f64, f64)]> {
        match &self.state {
            State::Drawing {
                points,
                aborted: false,
            } => Some(points),
            _ => None,
        }
    }

    pub fn deadline(&self) -> Option<Instant> {
        match &self.state {
            State::Probe { start, .. } => Some(*start + TAP_TIMEOUT),
            State::TapWait { deadline, .. } => Some(*deadline),
            State::Second { start, .. } => Some(*start + self.cfg.hold_timeout),
            _ => None,
        }
    }

    pub fn on_timeout(&mut self, now: Instant, out: &mut Vec<TpOutput>) {
        if self.deadline().is_none_or(|d| now < d) {
            return;
        }
        match std::mem::replace(&mut self.state, State::Idle) {
            State::Probe { base, frames, .. } | State::Second { base, frames, .. } => {
                self.emit(&base, frames, out);
                self.state = if self.phys.released() {
                    State::Idle
                } else {
                    State::Passthrough
                };
            }
            State::TapWait { base, frames, .. } => self.emit(&base, frames, out),
            other => self.state = other,
        }
    }

    /// Writes `frames` to the mirror, first bringing it to `base` (the
    /// physical state right before the first frame) if it fell behind.
    fn emit(&mut self, base: &TpState, frames: Vec<Frame>, out: &mut Vec<TpOutput>) {
        let sync = self.mirror.diff_to(base);
        if !sync.is_empty() {
            self.mirror.apply_all(&sync);
            out.push(TpOutput::Emit(sync));
        }
        for f in frames {
            self.mirror.apply_all(&f);
            out.push(TpOutput::Emit(f));
        }
    }

    pub fn on_frame(&mut self, mut frame: Frame, now: Instant, out: &mut Vec<TpOutput>) {
        // MSC_TIMESTAMP would be stale after buffering; the mirror doesn't
        // advertise it, so libinput simply doesn't use it.
        frame.retain(|ev| !(ev.event_type() == EventType::MISC && ev.code() == MiscCode::MSC_TIMESTAMP.0));
        if frame.is_empty() {
            return;
        }
        let before = self.phys.clone();
        self.phys.apply_all(&frame);
        let fingers = self.phys.fingers();

        match std::mem::replace(&mut self.state, State::Idle) {
            State::Idle => {
                if self.cfg.enabled
                    && before.fingers() == 0
                    && fingers > 0
                    && fingers <= self.cfg.tap_fingers
                    && !self.phys.clicked()
                {
                    let mut starts = HashMap::new();
                    for (slot, id, x, y) in self.phys.touches() {
                        starts.insert((slot, id), (x, y));
                    }
                    self.state = State::Probe {
                        base: before,
                        frames: vec![frame],
                        start: now,
                        max_fingers: fingers,
                        starts,
                    };
                } else {
                    self.emit(&before, vec![frame], out);
                    if !self.phys.released() {
                        self.state = State::Passthrough;
                    }
                }
            }

            State::Passthrough => {
                self.emit(&before, vec![frame], out);
                if !self.phys.released() {
                    self.state = State::Passthrough;
                }
            }

            State::Probe {
                base,
                mut frames,
                start,
                mut max_fingers,
                mut starts,
            } => {
                frames.push(frame);
                max_fingers = max_fingers.max(fingers);
                let mut moved = false;
                for (slot, id, x, y) in self.phys.touches() {
                    let (sx, sy) = *starts.entry((slot, id)).or_insert((x, y));
                    let (dx, dy) = ((x - sx) as f64 / self.geo.res_x, (y - sy) as f64 / self.geo.res_y);
                    moved |= dx.hypot(dy) > TAP_MOVE_MM;
                }
                let not_a_tap = moved
                    || self.phys.clicked()
                    || max_fingers > self.cfg.tap_fingers
                    || now >= start + TAP_TIMEOUT;
                if not_a_tap {
                    self.emit(&base, frames, out);
                    if !self.phys.released() {
                        self.state = State::Passthrough;
                    }
                } else if fingers == 0 {
                    if max_fingers == self.cfg.tap_fingers {
                        self.state = State::TapWait {
                            base,
                            frames,
                            deadline: now + self.cfg.tap_wait,
                        };
                    } else {
                        self.emit(&base, frames, out); // some other tap
                    }
                } else {
                    self.state = State::Probe {
                        base,
                        frames,
                        start,
                        max_fingers,
                        starts,
                    };
                }
            }

            State::TapWait {
                base,
                mut frames,
                deadline,
            } => {
                frames.push(frame);
                if fingers == 1 && !self.phys.clicked() && now < deadline {
                    let origin = self.mm(self.phys.position());
                    self.state = State::Second {
                        base,
                        frames,
                        start: now,
                        origin,
                    };
                } else {
                    self.emit(&base, frames, out);
                    if !self.phys.released() {
                        self.state = State::Passthrough;
                    }
                }
            }

            State::Second {
                base,
                mut frames,
                start,
                origin,
            } => {
                frames.push(frame);
                let pos = self.mm(self.phys.position());
                if fingers > 1 || self.phys.clicked() || now >= start + self.cfg.hold_timeout {
                    self.emit(&base, frames, out);
                    if !self.phys.released() {
                        self.state = State::Passthrough;
                    }
                } else if fingers == 0 {
                    self.emit(&base, frames, out); // tap, then another tap
                } else if (pos.0 - origin.0).hypot(pos.1 - origin.1) > self.cfg.start_distance_mm {
                    // A gesture: the tap and this touch never reach the mirror.
                    self.state = State::Drawing {
                        points: vec![origin, pos],
                        aborted: false,
                    };
                } else {
                    self.state = State::Second {
                        base,
                        frames,
                        start,
                        origin,
                    };
                }
            }

            State::Drawing {
                mut points,
                mut aborted,
            } => {
                aborted |= fingers > 1 || self.phys.clicked();
                if fingers >= 1 {
                    let pos = self.mm(self.phys.position());
                    if points.last() != Some(&pos) {
                        points.push(pos);
                    }
                }
                if self.phys.released() {
                    out.push(if aborted {
                        TpOutput::Cancelled
                    } else {
                        TpOutput::Stroke(points)
                    });
                } else {
                    self.state = State::Drawing { points, aborted };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RES: f64 = 10.0; // units per mm

    fn tracker() -> TpTracker {
        TpTracker::new(
            TpConfig {
                tap_fingers: 2,
                tap_wait: Duration::from_millis(200),
                start_distance_mm: 3.0,
                hold_timeout: Duration::from_millis(250),
                enabled: true,
            },
            Geometry {
                res_x: RES,
                res_y: RES,
            },
            TpState::new(4),
        )
    }

    fn ts() -> InputEvent {
        InputEvent::new(EventType::MISC.0, MiscCode::MSC_TIMESTAMP.0, 1234)
    }

    /// A tiny touchpad simulator producing kernel-style (filtered) frames.
    struct Pad {
        state: TpState,
        next_id: i32,
    }

    impl Pad {
        fn new() -> Pad {
            Pad {
                state: TpState::new(4),
                next_id: 100,
            }
        }

        /// Builds a frame from the desired touches [(slot, x, y)], emitting
        /// only changed values, like the kernel does.
        fn frame(&mut self, touches: &[(usize, i32, i32)], click: bool) -> Frame {
            let mut target = self.state.clone();
            for (slot, s) in target.slots.iter_mut().enumerate() {
                match touches.iter().find(|t| t.0 == slot) {
                    Some(&(_, x, y)) => {
                        if s[TRACKING] < 0 {
                            s[TRACKING] = self.next_id;
                            self.next_id += 1;
                        }
                        s[POS_X] = x;
                        s[POS_Y] = y;
                    }
                    None => s[TRACKING] = -1,
                }
            }
            if let Some(&(_, x, y)) = touches.first() {
                target.abs[AbsoluteAxisCode::ABS_X.0 as usize] = x;
                target.abs[AbsoluteAxisCode::ABS_Y.0 as usize] = y;
            }
            target.keys.clear();
            if !touches.is_empty() {
                target.keys.insert(KeyCode::BTN_TOUCH.code());
                target.keys.insert(TOOL_KEYS[touches.len() - 1].0.code());
            }
            if click {
                target.keys.insert(KeyCode::BTN_LEFT.code());
            }
            // Kernel-style slot handling: the slot event is only sent with data.
            let mut f = self.state.diff_to(&target);
            if f.last()
                .is_some_and(|e| e.event_type() == EventType::ABSOLUTE && e.code() == SLOT)
            {
                f.pop();
                target.cur_slot = self.state.cur_slot;
                for e in &f {
                    if e.code() == SLOT {
                        target.cur_slot = e.value();
                    }
                }
            }
            f.push(ts());
            self.state = target;
            f
        }
    }

    struct Run {
        t: TpTracker,
        pad: Pad,
        now: Instant,
        out: Vec<TpOutput>,
    }

    impl Run {
        fn new() -> Run {
            Run {
                t: tracker(),
                pad: Pad::new(),
                now: Instant::now(),
                out: Vec::new(),
            }
        }
        fn send(&mut self, touches: &[(usize, i32, i32)]) {
            self.send_click(touches, false);
        }
        fn send_click(&mut self, touches: &[(usize, i32, i32)], click: bool) {
            let f = self.pad.frame(touches, click);
            self.t.on_frame(f, self.now, &mut self.out);
            self.now += Duration::from_millis(10);
        }
        fn wait(&mut self, ms: u64) {
            self.now += Duration::from_millis(ms);
            self.t.on_timeout(self.now, &mut self.out);
        }
        fn take(&mut self) -> Vec<TpOutput> {
            std::mem::take(&mut self.out)
        }
        fn emitted(&mut self) -> usize {
            self.take()
                .iter()
                .filter(|o| matches!(o, TpOutput::Emit(_)))
                .count()
        }
        fn two_finger_tap(&mut self) {
            self.send(&[(0, 300, 300)]);
            self.send(&[(0, 300, 300), (1, 450, 300)]);
            self.send(&[]);
        }
        /// The mirror must end up in the same state as the touchpad.
        fn assert_in_sync(&self) {
            assert_eq!(self.t.mirror.slots, self.t.phys.slots);
            assert_eq!(self.t.mirror.keys, self.t.phys.keys);
            assert_eq!(self.t.mirror.abs, self.t.phys.abs);
        }
    }

    #[test]
    fn pointer_motion_is_forwarded_once_it_moves() {
        let mut r = Run::new();
        r.send(&[(0, 100, 100)]);
        assert_eq!(r.emitted(), 0, "touch start is held back");
        r.send(&[(0, 140, 100)]); // 4 mm: not a tap
        assert!(r.emitted() >= 2, "buffer flushed");
        r.send(&[(0, 180, 100)]);
        assert_eq!(r.emitted(), 1, "then passthrough");
        r.send(&[]);
        assert_eq!(r.emitted(), 1);
        assert!(r.t.is_idle());
        r.assert_in_sync();
    }

    #[test]
    fn timestamps_are_stripped() {
        let mut r = Run::new();
        r.send(&[(0, 100, 100)]);
        r.send(&[(0, 200, 100)]);
        for o in r.take() {
            if let TpOutput::Emit(f) = o {
                assert!(f.iter().all(|e| e.event_type() != EventType::MISC));
            }
        }
    }

    #[test]
    fn one_finger_tap_is_replayed_immediately() {
        let mut r = Run::new();
        r.send(&[(0, 100, 100)]);
        r.send(&[]);
        assert_eq!(r.emitted(), 2);
        assert!(r.t.is_idle());
        r.assert_in_sync();
    }

    #[test]
    fn two_finger_tap_alone_is_replayed_after_the_wait() {
        let mut r = Run::new();
        r.two_finger_tap();
        assert_eq!(r.emitted(), 0, "held back");
        r.wait(100);
        assert_eq!(r.emitted(), 0);
        r.wait(150);
        assert_eq!(r.emitted(), 3, "replayed for libinput's right click");
        assert!(r.t.is_idle());
        r.assert_in_sync();
    }

    #[test]
    fn two_finger_scroll_passes_through() {
        let mut r = Run::new();
        r.send(&[(0, 300, 300), (1, 450, 300)]);
        r.send(&[(0, 300, 340), (1, 450, 340)]);
        assert_eq!(r.emitted(), 2);
        r.send(&[(0, 300, 380), (1, 450, 380)]);
        r.send(&[]);
        assert_eq!(r.emitted(), 2);
        r.assert_in_sync();
    }

    #[test]
    fn long_touch_is_not_a_tap() {
        let mut r = Run::new();
        r.send(&[(0, 100, 100)]);
        r.wait(200);
        assert_eq!(r.emitted(), 1, "flushed on timeout");
        r.send(&[]);
        assert_eq!(r.emitted(), 1);
        assert!(r.t.is_idle());
    }

    #[test]
    fn tap_then_draw_is_a_gesture() {
        let mut r = Run::new();
        r.two_finger_tap();
        r.wait(50);
        r.send(&[(0, 200, 200)]);
        r.send(&[(0, 220, 200)]); // 2 mm: not yet
        r.send(&[(0, 260, 200)]); // 6 mm: gesture
        r.send(&[(0, 400, 200)]);
        r.send(&[]);
        let out = r.take();
        assert_eq!(out.len(), 1, "nothing reaches the mirror: {out:?}");
        match &out[0] {
            TpOutput::Stroke(p) => {
                assert_eq!(p.first(), Some(&(20.0, 20.0)));
                assert_eq!(p.last(), Some(&(40.0, 20.0)));
            }
            o => panic!("expected stroke, got {o:?}"),
        }
        assert!(r.t.is_idle());
    }

    #[test]
    fn tap_then_hold_is_replayed_as_tap_and_drag() {
        let mut r = Run::new();
        r.two_finger_tap();
        r.send(&[(0, 200, 200)]);
        r.wait(300);
        assert_eq!(r.emitted(), 4, "tap + touch replayed");
        r.send(&[(0, 300, 200)]);
        assert_eq!(r.emitted(), 1, "then passthrough");
        r.send(&[]);
        assert_eq!(r.emitted(), 1);
        assert!(r.t.is_idle());
        r.assert_in_sync();
    }

    #[test]
    fn tap_then_tap_is_replayed() {
        let mut r = Run::new();
        r.two_finger_tap();
        r.send(&[(0, 200, 200)]);
        r.send(&[]);
        assert_eq!(r.emitted(), 5);
        assert!(r.t.is_idle());
    }

    #[test]
    fn extra_finger_during_drawing_cancels() {
        let mut r = Run::new();
        r.two_finger_tap();
        r.send(&[(0, 200, 200)]);
        r.send(&[(0, 300, 200)]);
        r.send(&[(0, 320, 200), (1, 500, 500)]);
        r.send(&[]);
        assert_eq!(r.take(), vec![TpOutput::Cancelled]);
    }

    #[test]
    fn click_while_probing_flushes() {
        let mut r = Run::new();
        r.send(&[(0, 100, 100)]);
        r.send_click(&[(0, 100, 100)], true);
        assert_eq!(r.emitted(), 2);
        r.send_click(&[(0, 100, 100)], false);
        r.send(&[]);
        assert_eq!(r.emitted(), 2);
        r.assert_in_sync();
    }

    #[test]
    fn mirror_is_resynced_after_a_swallowed_gesture() {
        let mut r = Run::new();
        // Leave slot 1 with a known position via a normal two-finger scroll.
        r.send(&[(0, 300, 300), (1, 450, 300)]);
        r.send(&[(0, 300, 350), (1, 450, 350)]);
        r.send(&[]);
        r.take();
        r.assert_in_sync();

        // A gesture whose touches the mirror never sees.
        r.send(&[(0, 600, 600)]);
        r.send(&[(0, 600, 600), (1, 700, 600)]);
        r.send(&[]);
        r.send(&[(0, 610, 610)]);
        r.send(&[(0, 700, 610)]);
        r.send(&[]);
        assert!(matches!(r.take().as_slice(), [TpOutput::Stroke(_)]));
        assert_ne!(r.t.mirror.slots, r.t.phys.slots, "mirror is stale now");

        // Next touch lands where the swallowed one ended in slot 0: the
        // kernel won't repeat the unchanged X, so the mirror must be synced.
        r.send(&[(0, 700, 650)]);
        r.send(&[(0, 760, 650)]);
        let out = r.take();
        // The first thing the mirror gets is a sync frame restoring slot 0's
        // X position from the swallowed touch.
        match out.first() {
            Some(TpOutput::Emit(sync)) => assert!(
                sync.iter()
                    .any(|e| e.code() == AbsoluteAxisCode::ABS_MT_POSITION_X.0 && e.value() == 700),
                "{sync:?}"
            ),
            o => panic!("expected sync frame, got {o:?}"),
        }
        r.send(&[]);
        r.take();
        r.assert_in_sync();
    }

    #[test]
    fn disabled_forwards_taps_immediately() {
        let mut r = Run::new();
        let mut cfg = r.t.cfg.clone();
        cfg.enabled = false;
        r.t.set_config(cfg);
        r.send(&[(0, 300, 300)]);
        r.send(&[(0, 300, 300), (1, 450, 300)]);
        r.send(&[]);
        assert_eq!(r.emitted(), 3, "nothing held back");
        r.assert_in_sync();
    }

    #[test]
    fn diff_round_trip() {
        let mut a = TpState::new(3);
        let mut b = TpState::new(3);
        b.cur_slot = 2;
        b.slots[1][POS_X] = 55;
        b.slots[2][TRACKING] = 7;
        b.abs[0] = 9;
        b.keys.insert(KeyCode::BTN_LEFT.code());
        a.keys.insert(KeyCode::BTN_TOUCH.code());
        let d = a.diff_to(&b);
        a.apply_all(&d);
        assert_eq!(a, b);
        assert!(a.diff_to(&b).is_empty());
    }
}
