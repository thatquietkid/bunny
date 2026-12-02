//! `timer.set` and `timer.cancel`, on Tokio timers.
//!
//! The timer needs a Tokio runtime to run on, so `TimerTool::new` takes a
//! `tokio::runtime::Handle`. When a timer finishes, the `on_fire` function you
//! pass in is called (later: show a notification).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tokio::runtime::Handle;
use tokio::task::JoinHandle;

use super::{preview, ToolError, ToolResult, UndoAction, UndoToken};

const MAX_MINUTES: u32 = 24 * 60;
const MAX_LABEL_CHARS: usize = 100;

/// Passed to `on_fire` when a timer runs out.
#[derive(Debug, Clone, PartialEq)]
pub struct TimerFired {
    pub id: u64,
    pub label: Option<String>,
}

/// What the approval screen needs to know about a running timer.
#[derive(Debug, Clone, PartialEq)]
pub struct TimerInfo {
    pub id: u64,
    pub label: Option<String>,
    /// Seconds left, rounded up.
    pub remaining_secs: u64,
}

struct Running {
    label: Option<String>,
    started: Instant,
    duration: Duration,
    task: JoinHandle<()>,
}

impl Running {
    /// Seconds left, rounded up so "59.2 s left" is shown as 60.
    fn remaining_secs(&self) -> u64 {
        let remaining = self.duration.saturating_sub(self.started.elapsed());
        remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0)
    }
}

struct State {
    next_id: u64,
    running: HashMap<u64, Running>,
}

pub struct TimerTool {
    handle: Handle,
    state: Arc<Mutex<State>>,
    on_fire: Arc<dyn Fn(TimerFired) + Send + Sync>,
}

impl TimerTool {
    pub fn new(handle: Handle, on_fire: impl Fn(TimerFired) + Send + Sync + 'static) -> Self {
        Self {
            handle,
            state: Arc::new(Mutex::new(State {
                next_id: 1,
                running: HashMap::new(),
            })),
            on_fire: Arc::new(on_fire),
        }
    }

    /// `timer.set(minutes, label)`: starts a timer, returns its id (in the
    /// message) and an undo token that cancels it.
    pub fn set(&self, minutes: u32, label: Option<&str>) -> Result<ToolResult, ToolError> {
        if minutes == 0 || minutes > MAX_MINUTES {
            return Err(ToolError::InvalidArgs {
                field: "minutes",
                reason: format!("must be between 1 and {MAX_MINUTES}"),
            });
        }
        let label = clean_label(label)?;
        let id = self.start(Duration::from_secs(u64::from(minutes) * 60), label.clone())?;

        let unit = if minutes == 1 { "minute" } else { "minutes" };
        let display = match &label {
            Some(label) => format!("Timer #{id} set for {minutes} {unit}: {}", preview(label, 40)),
            None => format!("Timer #{id} set for {minutes} {unit}"),
        };
        Ok(ToolResult::success(
            display,
            Some(UndoToken::new("timer.set", UndoAction::CancelTimer { id })),
        ))
    }

    /// `timer.cancel(id)`. With `None` it cancels the most recent timer. The
    /// undo token holds the time that was left, so undo can start it again.
    pub fn cancel(&self, id: Option<u64>) -> Result<ToolResult, ToolError> {
        let running = {
            let mut state = self.lock()?;
            let id = match id {
                Some(id) => id,
                None => state
                    .running
                    .keys()
                    .copied()
                    .max()
                    .ok_or_else(|| ToolError::NotFound("no timer is running".to_string()))?,
            };
            let running = state
                .running
                .remove(&id)
                .ok_or_else(|| ToolError::NotFound(format!("timer #{id} is not running")))?;
            (id, running)
        };
        let (id, running) = running;
        running.task.abort();

        let remaining_secs = running.remaining_secs();
        let left = if remaining_secs >= 60 {
            format!("{} min left", remaining_secs.div_ceil(60))
        } else {
            format!("{remaining_secs} sec left")
        };
        Ok(ToolResult::success(
            format!("Cancelled timer #{id} ({left})"),
            Some(UndoToken::new(
                "timer.cancel",
                UndoAction::ResumeTimer {
                    label: running.label,
                    remaining_secs,
                },
            )),
        ))
    }

    /// Used by undo (Task 4): start a cancelled timer again with the time it
    /// had left. It gets a new id.
    pub fn resume(
        &self,
        label: Option<String>,
        remaining_secs: u64,
    ) -> Result<ToolResult, ToolError> {
        if remaining_secs == 0 {
            return Err(ToolError::InvalidArgs {
                field: "remaining_secs",
                reason: "must be at least 1".to_string(),
            });
        }
        let id = self.start(Duration::from_secs(remaining_secs), label)?;
        Ok(ToolResult::success(format!("Timer #{id} started again"), None))
    }

    /// Look at a running timer without changing it. With `None` it looks at
    /// the most recent one, the same timer `cancel(None)` would cancel.
    pub fn peek(&self, id: Option<u64>) -> Option<TimerInfo> {
        let state = self.lock().ok()?;
        let id = match id {
            Some(id) => id,
            None => state.running.keys().copied().max()?,
        };
        let running = state.running.get(&id)?;
        Some(TimerInfo {
            id,
            label: running.label.clone(),
            remaining_secs: running.remaining_secs(),
        })
    }

    pub fn is_running(&self, id: u64) -> bool {
        self.lock()
            .map(|state| state.running.contains_key(&id))
            .unwrap_or(false)
    }

    fn lock(&self) -> Result<MutexGuard<'_, State>, ToolError> {
        self.state
            .lock()
            .map_err(|_| ToolError::NotFound("timer list is unavailable".to_string()))
    }

    fn start(&self, duration: Duration, label: Option<String>) -> Result<u64, ToolError> {
        let mut state = self.lock()?;
        let id = state.next_id;
        state.next_id += 1;

        let task_state = Arc::clone(&self.state);
        let on_fire = Arc::clone(&self.on_fire);
        let task = self.handle.spawn(async move {
            tokio::time::sleep(duration).await;
            // `cancel` and this task race to remove the entry. Only the one
            // that removes it acts, so a timer never both fires and cancels.
            let finished = match task_state.lock() {
                Ok(mut state) => state.running.remove(&id),
                Err(_) => None,
            };
            if let Some(finished) = finished {
                on_fire(TimerFired {
                    id,
                    label: finished.label,
                });
            }
        });
        state.running.insert(
            id,
            Running {
                label,
                started: Instant::now(),
                duration,
                task,
            },
        );
        Ok(id)
    }
}

fn clean_label(label: Option<&str>) -> Result<Option<String>, ToolError> {
    let Some(label) = label.map(str::trim).filter(|l| !l.is_empty()) else {
        return Ok(None);
    };
    if label.chars().count() > MAX_LABEL_CHARS {
        return Err(ToolError::InvalidArgs {
            field: "label",
            reason: format!("must be at most {MAX_LABEL_CHARS} characters"),
        });
    }
    Ok(Some(label.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    type Fired = Arc<Mutex<Vec<TimerFired>>>;

    fn tool() -> (TimerTool, Fired) {
        let fired: Fired = Arc::default();
        let sink = Arc::clone(&fired);
        let tool = TimerTool::new(Handle::current(), move |event| {
            sink.lock().unwrap().push(event);
        });
        (tool, fired)
    }

    fn id_of(result: &ToolResult) -> u64 {
        match result.undo.as_ref().expect("timer.set gives an undo token").action {
            UndoAction::CancelTimer { id } => id,
            ref other => panic!("unexpected undo action {other:?}"),
        }
    }

    #[tokio::test]
    async fn set_starts_a_timer_and_returns_an_undo_that_cancels_it() {
        let (tool, _) = tool();
        let result = tool.set(10, Some("  tea  ")).unwrap();
        let id = id_of(&result);
        assert!(result.ok);
        assert!(result.display.contains("10 minutes"));
        assert!(result.display.contains("tea"));
        assert!(result.display.contains(&format!("#{id}")));
        assert_eq!(result.undo.as_ref().unwrap().tool, "timer.set");
        assert!(tool.is_running(id));
    }

    #[tokio::test]
    async fn one_minute_is_singular_and_ids_are_unique() {
        let (tool, _) = tool();
        let a = tool.set(1, None).unwrap();
        let b = tool.set(1, None).unwrap();
        assert!(a.display.ends_with("1 minute"));
        assert_ne!(id_of(&a), id_of(&b));
    }

    #[tokio::test]
    async fn bad_minutes_and_labels_are_rejected() {
        let (tool, _) = tool();
        for minutes in [0, MAX_MINUTES + 1] {
            let err = tool.set(minutes, None).unwrap_err();
            assert!(matches!(err, ToolError::InvalidArgs { field: "minutes", .. }));
        }
        assert!(tool.set(MAX_MINUTES, None).is_ok());
        let long = "x".repeat(MAX_LABEL_CHARS + 1);
        assert_eq!(tool.set(5, Some(&long)).unwrap_err().kind(), "invalid_args");
        assert!(tool.set(5, Some("   ")).is_ok(), "a blank label means no label");
    }

    #[tokio::test]
    async fn a_timer_fires_once_with_its_label_and_then_stops_running() {
        let (tool, fired) = tool();
        let id = tool
            .start(Duration::from_millis(30), Some("tea".to_string()))
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            *fired.lock().unwrap(),
            vec![TimerFired {
                id,
                label: Some("tea".to_string())
            }]
        );
        assert!(!tool.is_running(id));
        // Too late to cancel: it is a typed error, not a panic.
        assert_eq!(tool.cancel(Some(id)).unwrap_err().kind(), "not_found");
    }

    #[tokio::test]
    async fn a_cancelled_timer_never_fires() {
        let (tool, fired) = tool();
        let id = tool.start(Duration::from_millis(50), None).unwrap();
        tool.cancel(Some(id)).unwrap();
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert!(fired.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn cancel_returns_an_undo_with_the_time_left() {
        let (tool, _) = tool();
        let id = id_of(&tool.set(10, Some("tea")).unwrap());

        let result = tool.cancel(Some(id)).unwrap();
        assert!(!tool.is_running(id));
        assert!(result.display.contains(&format!("#{id}")));
        let token = result.undo.unwrap();
        assert_eq!(token.tool, "timer.cancel");
        match token.action {
            UndoAction::ResumeTimer {
                label,
                remaining_secs,
            } => {
                assert_eq!(label.as_deref(), Some("tea"));
                assert!((599..=600).contains(&remaining_secs), "{remaining_secs}");
            }
            other => panic!("unexpected undo action {other:?}"),
        }
    }

    #[tokio::test]
    async fn cancel_without_an_id_cancels_the_most_recent_timer() {
        let (tool, _) = tool();
        let older = id_of(&tool.set(5, None).unwrap());
        let newer = id_of(&tool.set(5, None).unwrap());
        tool.cancel(None).unwrap();
        assert!(tool.is_running(older));
        assert!(!tool.is_running(newer));
    }

    #[tokio::test]
    async fn cancel_with_nothing_running_is_a_typed_error() {
        let (tool, _) = tool();
        assert_eq!(
            tool.cancel(None).unwrap_err(),
            ToolError::NotFound("no timer is running".to_string())
        );
        assert_eq!(
            tool.cancel(Some(7)).unwrap_err(),
            ToolError::NotFound("timer #7 is not running".to_string())
        );
    }

    #[tokio::test]
    async fn peek_describes_a_timer_without_changing_it() {
        let (tool, _) = tool();
        assert_eq!(tool.peek(None), None);
        assert_eq!(tool.peek(Some(3)), None);

        let older = id_of(&tool.set(5, None).unwrap());
        let newer = id_of(&tool.set(10, Some("tea")).unwrap());

        let latest = tool.peek(None).unwrap();
        assert_eq!(latest.id, newer);
        assert_eq!(latest.label.as_deref(), Some("tea"));
        assert!((599..=600).contains(&latest.remaining_secs), "{}", latest.remaining_secs);

        let specific = tool.peek(Some(older)).unwrap();
        assert_eq!(specific.id, older);
        assert_eq!(specific.label, None);

        // Looking did not cancel anything.
        assert!(tool.is_running(older));
        assert!(tool.is_running(newer));
    }

    #[tokio::test]
    async fn resume_starts_the_timer_again_and_it_fires() {
        let (tool, fired) = tool();
        // The undo of a cancel would call this with the saved time left.
        let result = tool.resume(Some("tea".to_string()), 1).unwrap();
        assert!(result.display.contains("started again"));
        assert_eq!(tool.resume(None, 0).unwrap_err().kind(), "invalid_args");
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert_eq!(fired.lock().unwrap().len(), 1);
    }
}
