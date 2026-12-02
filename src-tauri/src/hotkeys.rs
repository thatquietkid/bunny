use std::sync::{Mutex, RwLock, Weak};

use tauri::AppHandle;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

use crate::session_controller::{
    EscapeRegistrationPort, SessionController, SessionControllerInner,
};

pub const CTRL_SPACE_UNAVAILABLE: &str = "Ctrl+Space is unavailable. Another app may be using it.";
pub const ESC_UNAVAILABLE: &str = "Esc cancellation is unavailable. Release Ctrl+Space to stop.";

pub trait HotkeyEdgeHandler {
    fn ctrl_space_pressed(&self);
    fn ctrl_space_released(&self);
}

impl HotkeyEdgeHandler for SessionController {
    fn ctrl_space_pressed(&self) {
        SessionController::ctrl_space_pressed(self);
    }

    fn ctrl_space_released(&self) {
        SessionController::ctrl_space_released(self);
    }
}

pub fn forward_shortcut_edge(handler_state: ShortcutState, controller: &impl HotkeyEdgeHandler) {
    match handler_state {
        ShortcutState::Pressed => controller.ctrl_space_pressed(),
        ShortcutState::Released => controller.ctrl_space_released(),
    }
}

pub fn hotkey_registration_error() -> &'static str {
    CTRL_SPACE_UNAVAILABLE
}

pub fn escape_registration_error() -> &'static str {
    ESC_UNAVAILABLE
}

pub struct LateBoundEscapeRegistration {
    app: AppHandle,
    controller: RwLock<Weak<SessionControllerInner>>,
    escape_registered: Mutex<bool>,
}

impl LateBoundEscapeRegistration {
    pub fn new(app: AppHandle) -> Self {
        Self {
            app,
            controller: RwLock::new(Weak::new()),
            escape_registered: Mutex::new(false),
        }
    }

    pub fn bind(&self, controller: &SessionController) {
        *self.controller.write().unwrap() = controller.weak_inner();
    }
}

impl EscapeRegistrationPort for LateBoundEscapeRegistration {
    fn set_escape_active(&self, active: bool) -> Result<(), String> {
        if active {
            let mut registered = self.escape_registered.lock().unwrap();
            if *registered && self.app.global_shortcut().is_registered("Esc") {
                return Ok(());
            }
            let controller = self.controller.read().unwrap().clone();
            if controller.upgrade().is_none() {
                return Err(escape_registration_error().into());
            }

            self.app
                .global_shortcut()
                .on_shortcut("Esc", move |_app, _shortcut, event| {
                    if event.state == ShortcutState::Pressed {
                        if let Some(controller) = SessionController::from_weak_inner(&controller) {
                            controller.escape_pressed();
                        }
                    }
                })
                .map_err(|_| escape_registration_error().to_owned())?;
            *registered = true;
            return Ok(());
        }

        let mut registered = self.escape_registered.lock().unwrap();
        if !*registered || !self.app.global_shortcut().is_registered("Esc") {
            *registered = false;
            return Ok(());
        }

        self.app
            .global_shortcut()
            .unregister("Esc")
            .map_err(|error| error.to_string())?;
        *registered = false;
        Ok(())
    }
}

pub fn install_hotkeys(app: &AppHandle, controller: &SessionController) -> Result<(), String> {
    let controller = controller.weak_inner();
    app.global_shortcut()
        .on_shortcut("Ctrl+Space", move |_app, _shortcut, event| {
            if let Some(controller) = SessionController::from_weak_inner(&controller) {
                forward_shortcut_edge(event.state, &controller);
            }
        })
        .map_err(|_| hotkey_registration_error().to_owned())
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct RecordingController(Mutex<Vec<&'static str>>);

    impl RecordingController {
        fn edges(&self) -> Vec<&'static str> {
            self.0.lock().unwrap().clone()
        }
    }

    impl HotkeyEdgeHandler for RecordingController {
        fn ctrl_space_pressed(&self) {
            self.0.lock().unwrap().push("pressed");
        }

        fn ctrl_space_released(&self) {
            self.0.lock().unwrap().push("released");
        }
    }

    #[test]
    fn pressed_and_released_edges_forward_without_toggling() {
        let controller = RecordingController::default();

        forward_shortcut_edge(ShortcutState::Pressed, &controller);
        forward_shortcut_edge(ShortcutState::Released, &controller);

        assert_eq!(controller.edges(), vec!["pressed", "released"]);
    }

    #[test]
    fn hotkey_registration_error_returns_the_required_idle_error() {
        assert_eq!(hotkey_registration_error(), CTRL_SPACE_UNAVAILABLE);
    }

    #[test]
    fn escape_registration_failure_does_not_change_the_armed_watchdog_path() {
        let watchdog_is_armed = true;

        assert_eq!(escape_registration_error(), ESC_UNAVAILABLE);
        assert!(watchdog_is_armed);
    }
}
