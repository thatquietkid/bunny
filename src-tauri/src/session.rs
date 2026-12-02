#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::{
        capture_contract::CaptureControl,
        session::{
            SessionEffect, SessionEvent, SessionId, SessionMachine, SessionPhase, SessionSeverity,
            SessionStatusSnapshot,
        },
    };

    fn status(
        phase: SessionPhase,
        severity: SessionSeverity,
        message: Option<&str>,
    ) -> SessionEffect {
        SessionEffect::Publish(SessionStatusSnapshot {
            phase,
            severity,
            message: message.map(str::to_owned),
        })
    }

    #[test]
    fn starts_and_stops_a_300_ms_recording_without_claiming_transcription() {
        let mut machine = SessionMachine::default();

        assert_eq!(
            machine.dispatch(SessionEvent::CtrlSpacePressed),
            vec![
                SessionEffect::Capture(CaptureControl::Start {
                    session_id: SessionId(1),
                }),
                SessionEffect::ArmWatchdog {
                    session_id: SessionId(1),
                },
                SessionEffect::SetEscapeRegistration { active: true },
                status(SessionPhase::Arming, SessionSeverity::None, None),
            ]
        );
        assert_eq!(
            machine.dispatch(SessionEvent::CaptureStarted {
                session_id: SessionId(1),
            }),
            vec![status(SessionPhase::Recording, SessionSeverity::None, None)]
        );
        assert_eq!(
            machine.dispatch(SessionEvent::CtrlSpaceReleased),
            vec![
                SessionEffect::Capture(CaptureControl::Stop {
                    session_id: SessionId(1),
                }),
                status(
                    SessionPhase::Stopping,
                    SessionSeverity::None,
                    Some("Finishing capture…")
                ),
            ]
        );
        assert_eq!(
            machine.dispatch(SessionEvent::CaptureStopped {
                session_id: SessionId(1),
                captured_for: Duration::from_millis(300),
            }),
            vec![
                SessionEffect::SetEscapeRegistration { active: false },
                status(SessionPhase::Idle, SessionSeverity::None, None),
            ]
        );
        assert_eq!(machine.phase(), SessionPhase::Idle);
    }

    #[test]
    fn discards_a_299_ms_recording_with_the_required_notice() {
        let mut machine = SessionMachine::default();
        machine.dispatch(SessionEvent::CtrlSpacePressed);
        machine.dispatch(SessionEvent::CaptureStarted {
            session_id: SessionId(1),
        });
        machine.dispatch(SessionEvent::CtrlSpaceReleased);

        assert_eq!(
            machine.dispatch(SessionEvent::CaptureStopped {
                session_id: SessionId(1),
                captured_for: Duration::from_millis(299),
            }),
            vec![
                SessionEffect::SetEscapeRegistration { active: false },
                status(
                    SessionPhase::Idle,
                    SessionSeverity::Notice,
                    Some("Recording was too short."),
                ),
            ]
        );
    }

    #[test]
    fn release_while_arming_stops_a_late_started_session_once() {
        let mut machine = SessionMachine::default();
        machine.dispatch(SessionEvent::CtrlSpacePressed);
        machine.dispatch(SessionEvent::CtrlSpaceReleased);

        let effects = machine.dispatch(SessionEvent::CaptureStarted {
            session_id: SessionId(1),
        });

        assert_eq!(machine.phase(), SessionPhase::Stopping);
        assert_eq!(
            effects,
            vec![SessionEffect::Capture(CaptureControl::Stop {
                session_id: SessionId(1),
            })]
        );
        assert!(machine
            .dispatch(SessionEvent::CaptureStarted {
                session_id: SessionId(1),
            })
            .is_empty());
    }

    #[test]
    fn duplicate_press_and_release_are_idempotent() {
        let mut machine = SessionMachine::default();
        machine.dispatch(SessionEvent::CtrlSpacePressed);

        assert!(machine.dispatch(SessionEvent::CtrlSpacePressed).is_empty());
        assert_eq!(machine.active_session_id(), Some(SessionId(1)));

        machine.dispatch(SessionEvent::CaptureStarted {
            session_id: SessionId(1),
        });
        machine.dispatch(SessionEvent::CtrlSpaceReleased);
        assert!(machine.dispatch(SessionEvent::CtrlSpaceReleased).is_empty());
    }

    #[test]
    fn escape_cancels_each_active_phase() {
        for event in [
            None,
            Some(SessionEvent::CaptureStarted {
                session_id: SessionId(1),
            }),
            Some(SessionEvent::CtrlSpaceReleased),
        ] {
            let mut machine = SessionMachine::default();
            machine.dispatch(SessionEvent::CtrlSpacePressed);
            if let Some(event) = event {
                machine.dispatch(event);
            }

            assert_eq!(
                machine.dispatch(SessionEvent::EscapePressed),
                vec![
                    SessionEffect::Capture(CaptureControl::Cancel {
                        session_id: SessionId(1),
                    }),
                    SessionEffect::SetEscapeRegistration { active: false },
                    status(
                        SessionPhase::Idle,
                        SessionSeverity::Notice,
                        Some("Recording cancelled."),
                    ),
                ]
            );
            assert_eq!(machine.phase(), SessionPhase::Idle);
        }
    }

    #[test]
    fn watchdog_stops_only_the_current_recording() {
        let mut machine = SessionMachine::default();
        machine.dispatch(SessionEvent::CtrlSpacePressed);
        machine.dispatch(SessionEvent::CaptureStarted {
            session_id: SessionId(1),
        });

        assert_eq!(
            machine.dispatch(SessionEvent::WatchdogExpired {
                session_id: SessionId(1),
            }),
            vec![
                SessionEffect::Capture(CaptureControl::Stop {
                    session_id: SessionId(1),
                }),
                status(
                    SessionPhase::Stopping,
                    SessionSeverity::None,
                    Some("Finishing capture…")
                ),
            ]
        );
        assert!(machine
            .dispatch(SessionEvent::WatchdogExpired {
                session_id: SessionId(1),
            })
            .is_empty());
    }

    #[test]
    fn old_capture_failure_cannot_break_a_new_session() {
        let mut machine = SessionMachine::default();
        machine.dispatch(SessionEvent::CtrlSpacePressed);
        machine.dispatch(SessionEvent::EscapePressed);
        machine.dispatch(SessionEvent::CtrlSpacePressed);

        assert!(machine
            .dispatch(SessionEvent::CaptureFailed {
                session_id: SessionId(1),
                message: "old device failure".into(),
            })
            .is_empty());
        assert_eq!(machine.active_session_id(), Some(SessionId(2)));
        assert_eq!(machine.phase(), SessionPhase::Arming);
    }

    #[test]
    fn current_capture_failure_returns_to_idle_with_a_recoverable_error() {
        let mut machine = SessionMachine::default();
        machine.dispatch(SessionEvent::CtrlSpacePressed);

        assert_eq!(
            machine.dispatch(SessionEvent::CaptureFailed {
                session_id: SessionId(1),
                message: "microphone disconnected".into(),
            }),
            vec![
                SessionEffect::SetEscapeRegistration { active: false },
                status(
                    SessionPhase::Idle,
                    SessionSeverity::Error,
                    Some("microphone disconnected"),
                ),
            ]
        );
        assert_eq!(machine.phase(), SessionPhase::Idle);
    }

    #[test]
    fn escape_registration_failure_keeps_the_session_recoverable() {
        let mut machine = SessionMachine::default();
        machine.dispatch(SessionEvent::CtrlSpacePressed);

        assert_eq!(
            machine.dispatch(SessionEvent::EscapeRegistrationFailed {
                session_id: SessionId(1),
                message: "Esc cancellation is unavailable. Release Ctrl+Space to stop.".into(),
            }),
            vec![status(
                SessionPhase::Arming,
                SessionSeverity::Error,
                Some("Esc cancellation is unavailable. Release Ctrl+Space to stop."),
            )]
        );
        assert_eq!(machine.active_session_id(), Some(SessionId(1)));
    }
}

use std::time::Duration;

use serde::Serialize;

use crate::capture_contract::CaptureControl;

pub const RECORDING_MINIMUM_DURATION: Duration = Duration::from_millis(300);
pub const RECORDING_WATCHDOG_DURATION: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SessionId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionPhase {
    Idle,
    Arming,
    Recording,
    Stopping,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionSeverity {
    None,
    Notice,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionStatusSnapshot {
    pub phase: SessionPhase,
    pub severity: SessionSeverity,
    pub message: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionEvent {
    CtrlSpacePressed,
    CtrlSpaceReleased,
    EscapePressed,
    CaptureStarted {
        session_id: SessionId,
    },
    CaptureStopped {
        session_id: SessionId,
        captured_for: Duration,
    },
    CaptureFailed {
        session_id: SessionId,
        message: String,
    },
    EscapeRegistrationFailed {
        session_id: SessionId,
        message: String,
    },
    ControllerFailed {
        session_id: SessionId,
        message: String,
    },
    TerminalPortFailed {
        session_id: SessionId,
        message: String,
    },
    WatchdogExpired {
        session_id: SessionId,
    },
    AudioLevel {
        session_id: SessionId,
        level: u8,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionEffect {
    Capture(CaptureControl),
    ArmWatchdog { session_id: SessionId },
    SetEscapeRegistration { active: bool },
    Publish(SessionStatusSnapshot),
}

#[derive(Clone, Copy, Debug)]
struct ActiveSession {
    id: SessionId,
    phase: SessionPhase,
    stop_sent: bool,
}

#[derive(Debug)]
pub struct SessionMachine {
    next_session_id: u64,
    active: Option<ActiveSession>,
    last_ended_session_id: Option<SessionId>,
}

impl Default for SessionMachine {
    fn default() -> Self {
        Self {
            next_session_id: 1,
            active: None,
            last_ended_session_id: None,
        }
    }
}

impl SessionMachine {
    pub fn dispatch(&mut self, event: SessionEvent) -> Vec<SessionEffect> {
        match event {
            SessionEvent::CtrlSpacePressed => self.start_session(),
            SessionEvent::CtrlSpaceReleased => self.stop_current_session(),
            SessionEvent::EscapePressed => self.cancel_current_session(),
            SessionEvent::CaptureStarted { session_id } => self.capture_started(session_id),
            SessionEvent::CaptureStopped {
                session_id,
                captured_for,
            } => self.capture_stopped(session_id, captured_for),
            SessionEvent::CaptureFailed {
                session_id,
                message,
            } => self.capture_failed(session_id, message),
            SessionEvent::EscapeRegistrationFailed {
                session_id,
                message,
            } => self.escape_registration_failed(session_id, message),
            SessionEvent::ControllerFailed {
                session_id,
                message,
            } => self.controller_failed(session_id, message),
            SessionEvent::TerminalPortFailed {
                session_id,
                message,
            } => {
                if self.active.is_none() && self.last_ended_session_id == Some(session_id) {
                    vec![Self::status(
                        SessionPhase::Idle,
                        SessionSeverity::Error,
                        Some(&message),
                    )]
                } else {
                    Vec::new()
                }
            }
            SessionEvent::WatchdogExpired { session_id } => {
                if self.is_current(session_id) {
                    self.stop_current_session()
                } else {
                    Vec::new()
                }
            }
            SessionEvent::AudioLevel { .. } => Vec::new(),
        }
    }

    pub fn phase(&self) -> SessionPhase {
        self.active
            .map_or(SessionPhase::Idle, |session| session.phase)
    }

    pub fn active_session_id(&self) -> Option<SessionId> {
        self.active.map(|session| session.id)
    }
    pub fn last_ended_session_id(&self) -> Option<SessionId> {
        self.last_ended_session_id
    }

    fn start_session(&mut self) -> Vec<SessionEffect> {
        if self.active.is_some() {
            return Vec::new();
        }

        let session_id = SessionId(self.next_session_id);
        self.next_session_id += 1;
        self.active = Some(ActiveSession {
            id: session_id,
            phase: SessionPhase::Arming,
            stop_sent: false,
        });

        vec![
            SessionEffect::Capture(CaptureControl::Start { session_id }),
            SessionEffect::ArmWatchdog { session_id },
            SessionEffect::SetEscapeRegistration { active: true },
            Self::status(SessionPhase::Arming, SessionSeverity::None, None),
        ]
    }

    fn stop_current_session(&mut self) -> Vec<SessionEffect> {
        let Some(session) = self.active.as_mut() else {
            return Vec::new();
        };

        match session.phase {
            SessionPhase::Arming => {
                session.phase = SessionPhase::Stopping;
                vec![Self::status(
                    SessionPhase::Stopping,
                    SessionSeverity::None,
                    Some("Finishing capture…"),
                )]
            }
            SessionPhase::Recording => {
                session.phase = SessionPhase::Stopping;
                session.stop_sent = true;
                vec![
                    SessionEffect::Capture(CaptureControl::Stop {
                        session_id: session.id,
                    }),
                    Self::status(
                        SessionPhase::Stopping,
                        SessionSeverity::None,
                        Some("Finishing capture…"),
                    ),
                ]
            }
            SessionPhase::Stopping | SessionPhase::Idle => Vec::new(),
        }
    }

    fn cancel_current_session(&mut self) -> Vec<SessionEffect> {
        let Some(session) = self.active.take() else {
            return Vec::new();
        };
        self.last_ended_session_id = Some(session.id);

        vec![
            SessionEffect::Capture(CaptureControl::Cancel {
                session_id: session.id,
            }),
            SessionEffect::SetEscapeRegistration { active: false },
            Self::status(
                SessionPhase::Idle,
                SessionSeverity::Notice,
                Some("Recording cancelled."),
            ),
        ]
    }

    fn capture_started(&mut self, session_id: SessionId) -> Vec<SessionEffect> {
        let Some(session) = self.active.as_mut() else {
            return Vec::new();
        };
        if session.id != session_id {
            return Vec::new();
        }

        match session.phase {
            SessionPhase::Arming => {
                session.phase = SessionPhase::Recording;
                vec![Self::status(
                    SessionPhase::Recording,
                    SessionSeverity::None,
                    None,
                )]
            }
            SessionPhase::Stopping if !session.stop_sent => {
                session.stop_sent = true;
                vec![SessionEffect::Capture(CaptureControl::Stop { session_id })]
            }
            SessionPhase::Idle | SessionPhase::Recording | SessionPhase::Stopping => Vec::new(),
        }
    }

    fn capture_stopped(
        &mut self,
        session_id: SessionId,
        captured_for: Duration,
    ) -> Vec<SessionEffect> {
        if !self.is_current(session_id) {
            return Vec::new();
        }
        self.active = None;
        self.last_ended_session_id = Some(session_id);

        let status = if captured_for < RECORDING_MINIMUM_DURATION {
            Self::status(
                SessionPhase::Idle,
                SessionSeverity::Notice,
                Some("Recording was too short."),
            )
        } else {
            Self::status(SessionPhase::Idle, SessionSeverity::None, None)
        };

        vec![
            SessionEffect::SetEscapeRegistration { active: false },
            status,
        ]
    }

    fn capture_failed(&mut self, session_id: SessionId, message: String) -> Vec<SessionEffect> {
        if !self.is_current(session_id) {
            return Vec::new();
        }
        self.active = None;
        self.last_ended_session_id = Some(session_id);

        vec![
            SessionEffect::SetEscapeRegistration { active: false },
            Self::status(SessionPhase::Idle, SessionSeverity::Error, Some(&message)),
        ]
    }

    fn escape_registration_failed(
        &mut self,
        session_id: SessionId,
        message: String,
    ) -> Vec<SessionEffect> {
        if !self.is_current(session_id) {
            return Vec::new();
        }

        vec![Self::status(
            self.phase(),
            SessionSeverity::Error,
            Some(&message),
        )]
    }

    fn controller_failed(&mut self, session_id: SessionId, message: String) -> Vec<SessionEffect> {
        if self.is_current(session_id) {
            return self.capture_failed(session_id, message);
        }
        Vec::new()
    }

    fn is_current(&self, session_id: SessionId) -> bool {
        self.active_session_id() == Some(session_id)
    }

    fn status(
        phase: SessionPhase,
        severity: SessionSeverity,
        message: Option<&str>,
    ) -> SessionEffect {
        SessionEffect::Publish(SessionStatusSnapshot {
            phase,
            severity,
            message: message.map(str::to_owned),
        })
    }
}
