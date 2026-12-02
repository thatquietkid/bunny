//! Approval gate: a waiting room for actions that must be confirmed first.
//!
//! Approval is prevention: the action does not run until the user clicks
//! confirm. (Undo, in `undo.rs`, is recovery after it ran. We need both.)
//!
//! The gate only holds the waiting actions. It does not know what they do.
//! `executor.rs` puts tool calls in, and runs them when they come back out.

// Nothing calls this yet (the UI will), so silence "never used" warnings for
// now. Remove this line once it is wired in.
#![allow(dead_code)]

use std::fmt;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long the user has to confirm before the request lapses.
pub const APPROVAL_WINDOW: Duration = Duration::from_secs(30);

/// How many requests can wait at once. One sentence can ask for several
/// things ("delete the last note and cancel the timer"), so this is more than 1.
pub const MAX_PENDING: usize = 8;

/// Why an approval did not go through.
#[derive(Debug, Clone, PartialEq)]
pub enum ApprovalError {
    /// The request waited longer than `APPROVAL_WINDOW`. Nothing was run.
    Expired,
    /// No such request: it never existed, was already confirmed or cancelled.
    Unknown(u64),
    /// Too many requests are waiting. Confirm or cancel one first.
    TooManyPending,
}

impl ApprovalError {
    /// Short, stable code for the UI and for logs.
    pub fn kind(&self) -> &'static str {
        match self {
            ApprovalError::Expired => "approval_expired",
            ApprovalError::Unknown(_) => "approval_unknown",
            ApprovalError::TooManyPending => "too_many_pending",
        }
    }
}

impl fmt::Display for ApprovalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApprovalError::Expired => write!(
                f,
                "that request timed out after {} seconds, so nothing was done",
                APPROVAL_WINDOW.as_secs()
            ),
            ApprovalError::Unknown(_) => write!(f, "that request is no longer waiting"),
            ApprovalError::TooManyPending => write!(
                f,
                "too many requests are waiting for approval, confirm or cancel one first"
            ),
        }
    }
}

impl std::error::Error for ApprovalError {}

/// What the UI shows in the confirm / cancel box.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingApproval {
    /// Pass this to `confirm` or `cancel`.
    pub id: u64,
    /// The tool waiting to run, e.g. "notes.delete".
    pub tool: &'static str,
    /// A plain sentence saying exactly what will happen on confirm.
    pub summary: String,
    /// How long until the request lapses.
    pub expires_in: Duration,
}

struct Slot<T> {
    id: u64,
    tool: &'static str,
    summary: String,
    payload: T,
    requested_at: Instant,
}

struct State<T> {
    next_id: u64,
    slots: Vec<Slot<T>>,
}

/// Holds up to `max_pending` waiting actions, each for `window`.
pub struct ApprovalGate<T> {
    state: Mutex<State<T>>,
    window: Duration,
    max_pending: usize,
    now: Box<dyn Fn() -> Instant + Send + Sync>,
}

impl<T> Default for ApprovalGate<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> ApprovalGate<T> {
    pub fn new() -> Self {
        Self::with_clock(MAX_PENDING, APPROVAL_WINDOW, Instant::now)
    }

    /// Like `new`, with your own clock. Tests use this to move time forward
    /// without waiting.
    pub fn with_clock(
        max_pending: usize,
        window: Duration,
        clock: impl Fn() -> Instant + Send + Sync + 'static,
    ) -> Self {
        Self {
            state: Mutex::new(State {
                next_id: 1,
                slots: Vec::new(),
            }),
            window,
            max_pending: max_pending.max(1),
            now: Box::new(clock),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State<T>> {
        // Plain data, so it is safe to keep using even if another thread
        // panicked while holding the lock.
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn is_fresh(&self, slot: &Slot<T>, now: Instant) -> bool {
        now.duration_since(slot.requested_at) < self.window
    }

    /// Put an action in the waiting room. `summary` is what the user reads.
    /// `payload` is what comes back out on `approve`.
    pub fn request(
        &self,
        tool: &'static str,
        summary: String,
        payload: T,
    ) -> Result<PendingApproval, ApprovalError> {
        let now = (self.now)();
        let mut state = self.lock();
        // Lapsed requests make room first.
        let window = self.window;
        state
            .slots
            .retain(|slot| now.duration_since(slot.requested_at) < window);
        if state.slots.len() >= self.max_pending {
            return Err(ApprovalError::TooManyPending);
        }
        let id = state.next_id;
        state.next_id += 1;
        let pending = PendingApproval {
            id,
            tool,
            summary: summary.clone(),
            expires_in: self.window,
        };
        state.slots.push(Slot {
            id,
            tool,
            summary,
            payload,
            requested_at: now,
        });
        Ok(pending)
    }

    /// The user clicked confirm: take the action out so it can run. It can
    /// only come out once, and never after it lapsed.
    pub fn approve(&self, id: u64) -> Result<T, ApprovalError> {
        let now = (self.now)();
        let mut state = self.lock();
        let position = state
            .slots
            .iter()
            .position(|slot| slot.id == id)
            .ok_or(ApprovalError::Unknown(id))?;
        let slot = state.slots.remove(position);
        if !self.is_fresh(&slot, now) {
            return Err(ApprovalError::Expired);
        }
        Ok(slot.payload)
    }

    /// The user clicked cancel: throw the action away without running it.
    pub fn reject(&self, id: u64) -> Result<(), ApprovalError> {
        let mut state = self.lock();
        let position = state
            .slots
            .iter()
            .position(|slot| slot.id == id)
            .ok_or(ApprovalError::Unknown(id))?;
        state.slots.remove(position);
        Ok(())
    }

    /// Everything still waiting, oldest first. Lapsed requests are left out.
    pub fn pending(&self) -> Vec<PendingApproval> {
        let now = (self.now)();
        let state = self.lock();
        state
            .slots
            .iter()
            .filter(|slot| self.is_fresh(slot, now))
            .map(|slot| PendingApproval {
                id: slot.id,
                tool: slot.tool,
                summary: slot.summary.clone(),
                expires_in: self
                    .window
                    .saturating_sub(now.duration_since(slot.requested_at)),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[derive(Clone)]
    struct FakeClock {
        base: Instant,
        offset: Arc<Mutex<Duration>>,
    }

    impl FakeClock {
        fn new() -> Self {
            FakeClock {
                base: Instant::now(),
                offset: Arc::default(),
            }
        }
        fn now(&self) -> Instant {
            self.base + *self.offset.lock().unwrap()
        }
        fn advance(&self, by: Duration) {
            *self.offset.lock().unwrap() += by;
        }
        fn gate(&self, max_pending: usize) -> ApprovalGate<&'static str> {
            let clock = self.clone();
            ApprovalGate::with_clock(max_pending, APPROVAL_WINDOW, move || clock.now())
        }
    }

    #[test]
    fn a_request_waits_and_nothing_comes_out_until_it_is_approved() {
        let clock = FakeClock::new();
        let gate = clock.gate(8);
        let pending = gate
            .request("notes.delete", "Delete note #1: milk".to_string(), "payload")
            .unwrap();
        assert_eq!(pending.tool, "notes.delete");
        assert_eq!(pending.summary, "Delete note #1: milk");
        assert_eq!(pending.expires_in, APPROVAL_WINDOW);
        assert_eq!(gate.pending(), vec![pending.clone()]);

        assert_eq!(gate.approve(pending.id).unwrap(), "payload");
        assert!(gate.pending().is_empty());
    }

    #[test]
    fn an_approval_can_only_be_used_once() {
        let clock = FakeClock::new();
        let gate = clock.gate(8);
        let id = gate.request("t", "s".to_string(), "p").unwrap().id;
        assert!(gate.approve(id).is_ok());
        assert_eq!(gate.approve(id).unwrap_err(), ApprovalError::Unknown(id));
    }

    #[test]
    fn cancel_throws_the_request_away() {
        let clock = FakeClock::new();
        let gate = clock.gate(8);
        let id = gate.request("t", "s".to_string(), "p").unwrap().id;
        gate.reject(id).unwrap();
        assert!(gate.pending().is_empty());
        assert_eq!(gate.approve(id).unwrap_err(), ApprovalError::Unknown(id));
        assert_eq!(gate.reject(id).unwrap_err(), ApprovalError::Unknown(id));
    }

    #[test]
    fn a_request_lapses_after_thirty_seconds() {
        let clock = FakeClock::new();
        let gate = clock.gate(8);
        let id = gate.request("t", "s".to_string(), "p").unwrap().id;

        clock.advance(Duration::from_millis(29_900));
        assert_eq!(gate.pending().len(), 1, "still waiting at 29.9 seconds");

        clock.advance(Duration::from_millis(100));
        assert!(gate.pending().is_empty(), "lapsed at exactly 30 seconds");
        assert_eq!(gate.approve(id).unwrap_err(), ApprovalError::Expired);
        // Having been told once, it is gone.
        assert_eq!(gate.approve(id).unwrap_err(), ApprovalError::Unknown(id));
    }

    #[test]
    fn expires_in_counts_down() {
        let clock = FakeClock::new();
        let gate = clock.gate(8);
        gate.request("t", "s".to_string(), "p").unwrap();
        clock.advance(Duration::from_secs(10));
        assert_eq!(gate.pending()[0].expires_in, Duration::from_secs(20));
    }

    #[test]
    fn several_requests_can_wait_at_once_and_are_independent() {
        let clock = FakeClock::new();
        let gate = clock.gate(8);
        let a = gate.request("notes.delete", "a".to_string(), "A").unwrap();
        let b = gate.request("timer.cancel", "b".to_string(), "B").unwrap();
        assert_ne!(a.id, b.id);
        let ids: Vec<u64> = gate.pending().iter().map(|p| p.id).collect();
        assert_eq!(ids, vec![a.id, b.id], "oldest first");

        assert_eq!(gate.approve(b.id).unwrap(), "B");
        assert_eq!(gate.pending().len(), 1);
        assert_eq!(gate.approve(a.id).unwrap(), "A");
    }

    #[test]
    fn the_waiting_room_is_bounded() {
        let clock = FakeClock::new();
        let gate = clock.gate(3);
        for _ in 0..3 {
            gate.request("t", "s".to_string(), "p").unwrap();
        }
        let err = gate.request("t", "s".to_string(), "p").unwrap_err();
        assert_eq!(err, ApprovalError::TooManyPending);
        assert_eq!(err.kind(), "too_many_pending");
        assert_eq!(gate.pending().len(), 3, "the waiting ones are not dropped");
    }

    #[test]
    fn lapsed_requests_make_room() {
        let clock = FakeClock::new();
        let gate = clock.gate(2);
        gate.request("t", "s".to_string(), "p").unwrap();
        gate.request("t", "s".to_string(), "p").unwrap();
        clock.advance(Duration::from_secs(31));
        assert!(gate.request("t", "s".to_string(), "p").is_ok());
        assert_eq!(gate.pending().len(), 1);
    }

    #[test]
    fn ids_never_repeat() {
        let clock = FakeClock::new();
        let gate = clock.gate(8);
        let first = gate.request("t", "s".to_string(), "p").unwrap().id;
        gate.reject(first).unwrap();
        let second = gate.request("t", "s".to_string(), "p").unwrap().id;
        assert!(second > first);
    }
}
