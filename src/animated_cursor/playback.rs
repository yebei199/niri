//! Sample motion on a monotonic clock without accumulating frame delays.
use std::time::{Duration, Instant};

use super::{Layout, Motion};
const SECOND: usize = 1_000_000_000;

#[derive(Clone, Copy)]
pub enum Input {
    Move(f64),
    Press,
}

#[derive(Clone, Copy)]
enum Action {
    Sleep,
    Lie,
    Rise(usize),
    Idle,
    Tap,
    Sit,
    Stand(usize),
    Run(usize),
    Pivot(usize),
}

/// One pointer's animation state. Only input handlers write it.
#[derive(Clone, Copy)]
pub struct Player {
    layout: Layout,
    epoch: Instant,
    start: usize,
    last: usize,
    action: Action,
    left: bool,
    target_left: bool,
    opposite: f64,
}
impl Player {
    pub(super) fn new(layout: Layout, now: Instant) -> Self {
        Self {
            epoch: now,
            layout,
            start: 0,
            last: 0,
            action: Action::Sleep,
            left: true,
            target_left: true,
            opposite: 0.,
        }
    }
    fn tick(&self, now: Instant) -> usize {
        let hz = usize::from(self.layout.fps);
        let d = now.saturating_duration_since(self.epoch);
        d.as_secs() as usize * hz + d.subsec_nanos() as usize * hz / SECOND
    }
    fn deadline(&self, tick: usize) -> Instant {
        let hz = usize::from(self.layout.fps);
        self.epoch
            + Duration::new(
                (tick / hz) as u64,
                ((tick % hz * SECOND).div_ceil(hz)) as u32,
            )
    }
    fn enter(&mut self, action: Action, start: usize) {
        self.action = action;
        self.start = start;
    }
    /// Preserve stride across bursts and finish a committed turn before changing direction.
    pub fn react(&mut self, input: Input, now: Instant) {
        let Some(m) = self.layout.motion else { return };
        let tick = self.tick(now);
        self.advance(tick);
        let elapsed = tick - self.start;
        self.last = tick;
        if matches!(input, Input::Press) {
            self.enter(Action::Tap, tick);
            return;
        }
        let Input::Move(dx) = input else { return };
        if dx != 0. {
            if (dx < 0.) == self.target_left {
                self.opposite = 0.;
            } else {
                self.opposite += dx.abs();
                if self.opposite >= 3. || matches!(self.action, Action::Sleep | Action::Idle) {
                    self.target_left = dx < 0.;
                    self.opposite = 0.;
                }
            }
        }
        match self.action {
            Action::Sleep => self.enter(Action::Rise(usize::from(m.relax) - 1), tick),
            Action::Lie => self.enter(Action::Rise(elapsed), tick),
            Action::Idle => self.enter(Action::Stand(usize::from(m.settle) - 1), tick),
            Action::Sit => self.enter(Action::Stand(elapsed), tick),
            _ => {}
        }
    }
    fn next_action(&self) -> Option<(usize, Action)> {
        let m = self.layout.motion?;
        let entry = usize::from(m.stride / m.entries);
        let start = self.start;
        Some(match self.action {
            Action::Sleep => return None,
            Action::Lie => (start + usize::from(m.relax), Action::Sleep),
            Action::Idle => (
                start.max(self.last + usize::from(m.rest_after)),
                Action::Lie,
            ),
            Action::Sit => (start + usize::from(m.settle), Action::Idle),
            Action::Rise(from) => (
                start + from.div_ceil(4),
                Action::Stand(usize::from(m.settle) - 1),
            ),
            Action::Stand(from) => (start + from.div_ceil(3), Action::Run(0)),
            Action::Tap => {
                let next = if self.last + usize::from(m.brake_after) >= start + usize::from(m.press)
                {
                    Action::Stand(usize::from(m.settle) - 1)
                } else {
                    Action::Idle
                };
                (start + usize::from(m.press), next)
            }
            Action::Pivot(i) => (
                start + usize::from(m.turn),
                Action::Run(i * entry + usize::from(m.turn)),
            ),
            Action::Run(phase) => {
                if self.target_left != self.left {
                    let step = phase + (self.last.max(start) - start);
                    let boundary = step.div_ceil(entry) * entry;
                    (
                        start + boundary - phase,
                        Action::Pivot(boundary % usize::from(m.stride) / entry),
                    )
                } else {
                    let end = self.last.saturating_sub(start) + usize::from(m.brake_after);
                    let boundary =
                        (phase + end).div_ceil(usize::from(m.stride)) * usize::from(m.stride);
                    (start + boundary - phase, Action::Sit)
                }
            }
        })
    }
    fn advance(&mut self, tick: usize) {
        while let Some((at, next)) = self.next_action() {
            if at > tick {
                break;
            }
            if matches!(self.action, Action::Pivot(_)) {
                self.left = !self.left;
            }
            self.enter(next, at);
        }
    }
    fn pose(&self, m: Motion, i: usize) -> (usize, f64) {
        let sleep = usize::from(self.layout.idle);
        let relax = sleep + usize::from(m.sleep);
        let settle = relax + usize::from(m.relax);
        let press = settle + usize::from(m.settle);
        let approach = press + usize::from(m.press);
        let angles = usize::from(m.angles);
        let stride = approach + 2 * angles;
        let turn = stride + usize::from(m.stride);
        let rest = self.layout.anchor[0] - 0.5;
        let frame = match self.action {
            Action::Sleep => sleep + (i / usize::from(m.sleep_step)) % usize::from(m.sleep),
            Action::Lie => relax + i,
            Action::Rise(from) => relax + from.saturating_sub(i * 4),
            Action::Idle => (i / usize::from(m.idle_step)) % sleep,
            Action::Tap => press + i,
            Action::Sit => settle + i,
            Action::Stand(from) => settle + from.saturating_sub(i * 3),
            Action::Pivot(entry) => {
                let t = i as f64 / f64::from(m.turn - 1);
                return (
                    turn + entry * usize::from(m.turn) + i,
                    m.reach * (t * std::f64::consts::PI).cos(),
                );
            }
            Action::Run(phase) => {
                let index = (phase + i) % usize::from(m.stride);
                let braking = self.start + i >= self.last + usize::from(m.brake_after);
                let angle = if self.left != self.target_left {
                    angles
                } else if braking {
                    usize::from(m.stride) - 1 - index
                } else if phase == 0 {
                    i
                } else {
                    angles
                };
                return if angle < angles {
                    (
                        approach + 2 * angle + usize::from(braking),
                        rest + (m.reach - rest) * angle as f64 / angles as f64,
                    )
                } else {
                    (stride + index, m.reach)
                };
            }
        };
        (frame, rest)
    }

    /// Round up to an output boundary without accumulating per-frame rounding error.
    pub fn repaint_at(&self, now: Instant, period: Option<Duration>) -> Instant {
        let next = self.sample(now).deadline;
        let Some(period) = period.filter(|p| !p.is_zero()) else {
            return next;
        };
        let grid = period.as_nanos();
        let offset = (next - self.epoch).as_nanos();
        let delay = (grid - offset % grid) % grid;
        next + Duration::from_nanos(delay as u64)
    }

    pub fn sample(&self, now: Instant) -> Sample {
        let mut state = *self;
        let tick = self.tick(now);
        let [x, y] = self.layout.anchor;
        let Some(m) = self.layout.motion else {
            return Sample {
                frame: tick % usize::from(self.layout.idle),
                mirror: false,
                anchor: [x, y],
                deadline: self.deadline(tick + 1),
            };
        };
        state.advance(tick);
        let i = tick - state.start;
        let stride = match state.action {
            Action::Sleep => usize::from(m.sleep_step),
            Action::Idle => usize::from(m.idle_step),
            _ => 1,
        };
        let mut next = tick + stride - i % stride;
        if let Some((at, _)) = state.next_action() {
            next = next.min(at);
        }
        let (frame, reach) = state.pose(m, i);
        Sample {
            frame,
            mirror: state.left,
            anchor: [if state.left { 0.5 - reach } else { 0.5 + reach }, y],
            deadline: self.deadline(next),
        }
    }

    pub fn animated(&self) -> bool {
        self.layout.motion.is_some() || self.layout.idle > 1
    }
}

pub struct Sample {
    pub frame: usize,
    pub mirror: bool,
    pub anchor: [f64; 2],
    deadline: Instant,
}
