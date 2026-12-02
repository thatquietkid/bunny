use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};

use crate::{
    cancellation::CancellationToken,
    capture_contract::{CaptureControl, CaptureEvent, CapturePort},
    session::{
        SessionEffect, SessionEvent, SessionId, SessionMachine, SessionPhase, SessionStatusSnapshot,
    },
};

pub trait SessionStatusPublisher: Send + Sync {
    fn publish(&self, status: SessionStatusSnapshot);
}

pub trait EscapeRegistrationPort: Send + Sync {
    fn set_escape_active(&self, active: bool) -> Result<(), String>;
}

#[derive(Clone)]
pub struct SessionController {
    inner: Arc<SessionControllerInner>,
}

pub(crate) struct SessionControllerInner {
    machine: Mutex<SessionMachine>,
    capture_port: RwLock<Option<Arc<dyn CapturePort>>>,
    status_publisher: Arc<dyn SessionStatusPublisher>,
    escape_registration: Arc<dyn EscapeRegistrationPort>,
    agent_cancellation: Mutex<Option<CancellationToken>>,
    dispatch_queue: Mutex<DispatchQueue>,
}

#[derive(Default)]
struct DispatchQueue {
    events: VecDeque<SessionEvent>,
    draining: bool,
}

impl SessionController {
    pub fn new(
        status_publisher: Arc<dyn SessionStatusPublisher>,
        escape_registration: Arc<dyn EscapeRegistrationPort>,
    ) -> Self {
        Self {
            inner: Arc::new(SessionControllerInner {
                machine: Mutex::new(SessionMachine::default()),
                capture_port: RwLock::new(None),
                status_publisher,
                escape_registration,
                agent_cancellation: Mutex::new(None),
                dispatch_queue: Mutex::new(DispatchQueue::default()),
            }),
        }
    }

    pub(crate) fn weak_inner(&self) -> std::sync::Weak<SessionControllerInner> {
        Arc::downgrade(&self.inner)
    }

    pub(crate) fn from_weak_inner(inner: &std::sync::Weak<SessionControllerInner>) -> Option<Self> {
        inner.upgrade().map(|inner| Self { inner })
    }

    pub fn attach_capture_port(&self, capture_port: Arc<dyn CapturePort>) -> Result<(), String> {
        let mut stored_port = self.inner.capture_port.write().unwrap();
        if stored_port.is_some() {
            return Err("Audio capture is already attached.".into());
        }
        *stored_port = Some(capture_port);
        Ok(())
    }

    pub fn ctrl_space_pressed(&self) {
        self.dispatch(SessionEvent::CtrlSpacePressed);
    }

    pub fn ctrl_space_released(&self) {
        self.dispatch(SessionEvent::CtrlSpaceReleased);
    }

    pub fn escape_pressed(&self) {
        if let Some(token) = self.inner.agent_cancellation.lock().unwrap().as_ref() {
            token.cancel();
        }
        self.dispatch(SessionEvent::EscapePressed);
    }

    /// Keeps Esc registered while an utterance is being classified, streamed,
    /// or dispatched after capture has ended.
    pub fn begin_agent_work(&self, token: CancellationToken) -> Result<(), String> {
        let previous = self.inner.agent_cancellation.lock().unwrap().replace(token.clone());
        if let Some(previous) = previous {
            previous.cancel();
        }
        if let Err(message) = self.inner.escape_registration.set_escape_active(true) {
            token.cancel();
            let mut active = self.inner.agent_cancellation.lock().unwrap();
            if active.as_ref().is_some_and(|current| current.id() == token.id()) {
                active.take();
            }
            return Err(message);
        }
        Ok(())
    }

    pub fn finish_agent_work(&self, token_id: u64) {
        let mut active = self.inner.agent_cancellation.lock().unwrap();
        if !active.as_ref().is_some_and(|token| token.id() == token_id) {
            return;
        }
        active.take();
        drop(active);
        if self.active_session_id().is_none() {
            let _ = self.inner.escape_registration.set_escape_active(false);
        }
    }

    pub fn watchdog_expired(&self, session_id: SessionId) {
        self.dispatch(SessionEvent::WatchdogExpired { session_id });
    }

    pub fn handle_capture_event(&self, event: CaptureEvent) {
        let event = match event {
            CaptureEvent::Started { session_id } => SessionEvent::CaptureStarted { session_id },
            CaptureEvent::Stopped {
                session_id,
                captured_for,
            } => SessionEvent::CaptureStopped {
                session_id,
                captured_for,
            },
            CaptureEvent::Failed {
                session_id,
                message,
            } => SessionEvent::CaptureFailed {
                session_id,
                message,
            },
            CaptureEvent::AudioLevel { session_id, level } => {
                SessionEvent::AudioLevel { session_id, level }
            }
        };
        self.dispatch(event);
    }

    fn dispatch(&self, event: SessionEvent) {
        let mut queue = self.inner.dispatch_queue.lock().unwrap();
        queue.events.push_back(event);
        if queue.draining {
            return;
        }
        queue.draining = true;
        drop(queue);

        loop {
            let event = {
                let mut queue = self.inner.dispatch_queue.lock().unwrap();
                match queue.events.pop_front() {
                    Some(event) => event,
                    None => {
                        queue.draining = false;
                        return;
                    }
                }
            };
            let effects = {
                let mut machine = self.inner.machine.lock().unwrap();
                machine.dispatch(event)
            };
            self.execute_effects(effects);
        }
    }

    fn execute_effects(&self, effects: Vec<SessionEffect>) {
        for effect in effects {
            match effect {
                SessionEffect::Capture(control) => self.execute_capture(control),
                SessionEffect::ArmWatchdog { session_id } => {
                    self.arm_watchdog(session_id);
                }
                SessionEffect::SetEscapeRegistration { active } => {
                    if !active && self.inner.agent_cancellation.lock().unwrap().is_some() {
                        continue;
                    }
                    self.execute_escape_registration(active)
                }
                SessionEffect::Publish(status) => {
                    let pending = !self.inner.dispatch_queue.lock().unwrap().events.is_empty();
                    if (!pending || status.phase == SessionPhase::Idle)
                        && self.inner.machine.lock().unwrap().phase() == status.phase
                    {
                        self.inner.status_publisher.publish(status);
                    }
                }
            };
        }
    }

    fn execute_capture(&self, control: CaptureControl) {
        let session_id = session_id_for(&control);
        let capture_port = self.inner.capture_port.read().unwrap().clone();
        let result = match capture_port {
            Some(capture_port) => capture_port.send(control.clone()),
            None => Err("Audio capture is not ready.".into()),
        };

        if let Err(message) = result {
            match control {
                CaptureControl::Cancel { .. } => self.dispatch(SessionEvent::TerminalPortFailed {
                    session_id,
                    message,
                }),
                _ => self.dispatch(SessionEvent::ControllerFailed {
                    session_id,
                    message,
                }),
            }
        }
    }

    fn execute_escape_registration(&self, active: bool) {
        let active_session_id = self.active_session_id();
        if let Err(message) = self.inner.escape_registration.set_escape_active(active) {
            if active {
                if let Some(session_id) = active_session_id {
                    self.dispatch(SessionEvent::EscapeRegistrationFailed {
                        session_id,
                        message,
                    });
                }
            } else {
                if let Some(session_id) = self.inner.machine.lock().unwrap().last_ended_session_id()
                {
                    self.dispatch(SessionEvent::TerminalPortFailed {
                        session_id,
                        message,
                    });
                }
            }
        }
    }

    fn active_session_id(&self) -> Option<SessionId> {
        self.inner.machine.lock().unwrap().active_session_id()
    }

    fn arm_watchdog(&self, session_id: SessionId) {
        let controller = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_secs(60)).await;
            controller.watchdog_expired(session_id);
        });
    }
}

fn session_id_for(control: &CaptureControl) -> SessionId {
    match control {
        CaptureControl::Start { session_id }
        | CaptureControl::Stop { session_id }
        | CaptureControl::Cancel { session_id } => *session_id,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use crate::{
        capture_contract::{CaptureControl, CaptureEvent, CapturePort},
        session::{SessionId, SessionPhase, SessionSeverity, SessionStatusSnapshot},
        session_controller::{EscapeRegistrationPort, SessionController, SessionStatusPublisher},
    };

    struct RecordingCapturePort {
        controls: Mutex<Vec<CaptureControl>>,
        error: Option<String>,
    }

    impl RecordingCapturePort {
        fn accepting() -> Self {
            Self {
                controls: Mutex::new(Vec::new()),
                error: None,
            }
        }

        fn failing(message: &str) -> Self {
            Self {
                controls: Mutex::new(Vec::new()),
                error: Some(message.into()),
            }
        }

        fn controls(&self) -> Vec<CaptureControl> {
            self.controls.lock().unwrap().clone()
        }
    }

    impl CapturePort for RecordingCapturePort {
        fn send(&self, control: CaptureControl) -> Result<(), String> {
            self.controls.lock().unwrap().push(control);
            self.error.clone().map_or(Ok(()), Err)
        }
    }

    #[derive(Default)]
    struct RecordingPublisher {
        statuses: Mutex<Vec<SessionStatusSnapshot>>,
    }

    impl RecordingPublisher {
        fn last(&self) -> SessionStatusSnapshot {
            self.statuses.lock().unwrap().last().unwrap().clone()
        }

        fn count(&self) -> usize {
            self.statuses.lock().unwrap().len()
        }

        fn statuses(&self) -> Vec<SessionStatusSnapshot> {
            self.statuses.lock().unwrap().clone()
        }
    }

    impl SessionStatusPublisher for RecordingPublisher {
        fn publish(&self, status: SessionStatusSnapshot) {
            self.statuses.lock().unwrap().push(status);
        }
    }

    struct AcceptingEscapeRegistration;

    impl EscapeRegistrationPort for AcceptingEscapeRegistration {
        fn set_escape_active(&self, _active: bool) -> Result<(), String> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct ReentrantStartPort {
        controller: Mutex<Option<SessionController>>,
    }

    impl CapturePort for ReentrantStartPort {
        fn send(&self, control: CaptureControl) -> Result<(), String> {
            if let CaptureControl::Start { session_id } = control {
                self.controller
                    .lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .handle_capture_event(CaptureEvent::Started { session_id });
            }
            Ok(())
        }
    }

    struct CancelFailPort;
    impl CapturePort for CancelFailPort {
        fn send(&self, control: CaptureControl) -> Result<(), String> {
            if matches!(control, CaptureControl::Cancel { .. }) {
                Err("cancel failed".into())
            } else {
                Ok(())
            }
        }
    }

    struct DeactivationFailEscape;
    impl EscapeRegistrationPort for DeactivationFailEscape {
        fn set_escape_active(&self, active: bool) -> Result<(), String> {
            if active {
                Ok(())
            } else {
                Err("escape cleanup failed".into())
            }
        }
    }

    struct ActivationFailEscape;

    impl EscapeRegistrationPort for ActivationFailEscape {
        fn set_escape_active(&self, active: bool) -> Result<(), String> {
            if active {
                Err("Esc cancellation is unavailable. Release Ctrl+Space to stop.".into())
            } else {
                Ok(())
            }
        }
    }

    struct Fixture {
        controller: SessionController,
        capture: Arc<RecordingCapturePort>,
        publisher: Arc<RecordingPublisher>,
    }

    impl Fixture {
        fn new() -> Self {
            let capture = Arc::new(RecordingCapturePort::accepting());
            let publisher = Arc::new(RecordingPublisher::default());
            let controller =
                SessionController::new(publisher.clone(), Arc::new(AcceptingEscapeRegistration));
            controller.attach_capture_port(capture.clone()).unwrap();

            Self {
                controller,
                capture,
                publisher,
            }
        }
    }

    #[test]
    fn controller_starts_capture_and_publishes_arming() {
        let fixture = Fixture::new();

        fixture.controller.ctrl_space_pressed();

        assert_eq!(
            fixture.capture.controls(),
            vec![CaptureControl::Start {
                session_id: SessionId(1)
            }]
        );
        assert_eq!(fixture.publisher.last().phase, SessionPhase::Arming);
    }

    #[test]
    fn watchdog_stops_the_current_session_only_once() {
        let fixture = Fixture::new();
        fixture.controller.ctrl_space_pressed();
        fixture
            .controller
            .handle_capture_event(CaptureEvent::Started {
                session_id: SessionId(1),
            });

        fixture.controller.watchdog_expired(SessionId(1));
        fixture.controller.watchdog_expired(SessionId(1));

        assert_eq!(
            fixture.capture.controls(),
            vec![
                CaptureControl::Start {
                    session_id: SessionId(1)
                },
                CaptureControl::Stop {
                    session_id: SessionId(1)
                },
            ]
        );
    }

    #[test]
    fn failed_escape_activation_keeps_the_session_armed_for_the_watchdog() {
        let capture = Arc::new(RecordingCapturePort::accepting());
        let publisher = Arc::new(RecordingPublisher::default());
        let controller = SessionController::new(publisher.clone(), Arc::new(ActivationFailEscape));
        controller.attach_capture_port(capture.clone()).unwrap();

        controller.ctrl_space_pressed();

        assert_eq!(publisher.last().phase, SessionPhase::Arming);
        assert_eq!(publisher.last().severity, SessionSeverity::Error);
        assert_eq!(
            publisher.last().message.as_deref(),
            Some("Esc cancellation is unavailable. Release Ctrl+Space to stop.")
        );

        controller.handle_capture_event(CaptureEvent::Started {
            session_id: SessionId(1),
        });
        controller.watchdog_expired(SessionId(1));

        assert_eq!(
            capture.controls(),
            vec![
                CaptureControl::Start {
                    session_id: SessionId(1)
                },
                CaptureControl::Stop {
                    session_id: SessionId(1)
                },
            ]
        );
    }

    #[test]
    fn capture_port_error_returns_to_idle_with_an_error_status() {
        let capture = Arc::new(RecordingCapturePort::failing("microphone disconnected"));
        let publisher = Arc::new(RecordingPublisher::default());
        let controller =
            SessionController::new(publisher.clone(), Arc::new(AcceptingEscapeRegistration));
        controller.attach_capture_port(capture).unwrap();

        controller.ctrl_space_pressed();

        assert_eq!(publisher.last().phase, SessionPhase::Idle);
        assert_eq!(publisher.last().severity, SessionSeverity::Error);
        assert_eq!(
            publisher.last().message.as_deref(),
            Some("microphone disconnected")
        );
    }

    #[test]
    fn escape_sends_precisely_one_cancel() {
        let fixture = Fixture::new();
        fixture.controller.ctrl_space_pressed();

        fixture.controller.escape_pressed();
        fixture.controller.escape_pressed();

        assert_eq!(
            fixture.capture.controls(),
            vec![
                CaptureControl::Start {
                    session_id: SessionId(1)
                },
                CaptureControl::Cancel {
                    session_id: SessionId(1)
                },
            ]
        );
    }

    #[test]
    fn late_capture_event_after_cancellation_does_not_publish_again() {
        let fixture = Fixture::new();
        fixture.controller.ctrl_space_pressed();
        fixture.controller.escape_pressed();
        let publishes_after_cancellation = fixture.publisher.count();

        fixture
            .controller
            .handle_capture_event(CaptureEvent::Started {
                session_id: SessionId(1),
            });

        assert_eq!(fixture.publisher.count(), publishes_after_cancellation);
    }

    #[test]
    fn missing_capture_port_returns_the_required_idle_error() {
        let publisher = Arc::new(RecordingPublisher::default());
        let controller =
            SessionController::new(publisher.clone(), Arc::new(AcceptingEscapeRegistration));

        controller.ctrl_space_pressed();

        assert_eq!(publisher.last().phase, SessionPhase::Idle);
        assert_eq!(publisher.last().severity, SessionSeverity::Error);
        assert_eq!(
            publisher.last().message.as_deref(),
            Some("Audio capture is not ready.")
        );
    }

    #[test]
    fn reentrant_started_publishes_recording_after_arming() {
        let publisher = Arc::new(RecordingPublisher::default());
        let controller =
            SessionController::new(publisher.clone(), Arc::new(AcceptingEscapeRegistration));
        let capture = Arc::new(ReentrantStartPort::default());
        *capture.controller.lock().unwrap() = Some(controller.clone());
        controller.attach_capture_port(capture).unwrap();
        controller.ctrl_space_pressed();
        assert_eq!(publisher.last().phase, SessionPhase::Recording);
        assert_eq!(
            publisher
                .statuses()
                .iter()
                .map(|status| status.phase)
                .collect::<Vec<_>>(),
            vec![SessionPhase::Recording]
        );
    }

    #[test]
    fn failed_cancel_keeps_cancellation_status_and_surfaces_error() {
        let publisher = Arc::new(RecordingPublisher::default());
        let controller =
            SessionController::new(publisher.clone(), Arc::new(AcceptingEscapeRegistration));
        controller
            .attach_capture_port(Arc::new(CancelFailPort))
            .unwrap();
        controller.ctrl_space_pressed();
        controller.escape_pressed();
        let statuses = publisher.statuses();
        assert!(statuses
            .iter()
            .any(|status| status.message.as_deref() == Some("Recording cancelled.")));
        assert_eq!(publisher.last().message.as_deref(), Some("cancel failed"));
    }

    #[test]
    fn failed_escape_deactivation_keeps_cancellation_status_and_surfaces_error() {
        let publisher = Arc::new(RecordingPublisher::default());
        let controller =
            SessionController::new(publisher.clone(), Arc::new(DeactivationFailEscape));
        controller
            .attach_capture_port(Arc::new(RecordingCapturePort::accepting()))
            .unwrap();
        controller.ctrl_space_pressed();
        controller.escape_pressed();
        let statuses = publisher.statuses();
        assert!(statuses
            .iter()
            .any(|status| status.message.as_deref() == Some("Recording cancelled.")));
        assert_eq!(
            publisher.last().message.as_deref(),
            Some("escape cleanup failed")
        );
    }
}
