use tauri::{
    menu::{MenuBuilder, MenuItemBuilder},
    tray::TrayIconBuilder,
    AppHandle, Emitter, Manager, Result,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayAction {
    ToggleIsland,
    OpenSettings,
    Quit,
}

impl TrayAction {
    pub(crate) fn from_menu_id(id: &str) -> Option<Self> {
        match id {
            "toggle-island" => Some(Self::ToggleIsland),
            "open-settings" => Some(Self::OpenSettings),
            "quit" => Some(Self::Quit),
            _ => None,
        }
    }
}

pub(crate) fn install_tray(app: &AppHandle) -> Result<()> {
    let toggle = MenuItemBuilder::with_id("toggle-island", "Show / Hide").build(app)?;
    let settings = MenuItemBuilder::with_id("open-settings", "Settings").build(app)?;
    let quit = MenuItemBuilder::with_id("quit", "Quit").build(app)?;
    let menu = MenuBuilder::new(app)
        .items(&[&toggle, &settings, &quit])
        .build()?;
    let icon = app
        .default_window_icon()
        .cloned()
        .expect("Island requires its configured application icon");

    TrayIconBuilder::with_id("island-tray")
        .icon(icon)
        .menu(&menu)
        .tooltip("Island")
        .on_menu_event(|app, event| match TrayAction::from_menu_id(event.id.as_ref()) {
            Some(TrayAction::ToggleIsland) => log_result("toggle Island", toggle_island(app)),
            Some(TrayAction::OpenSettings) => {
                log_result("open Island settings", emit_open_settings(app))
            }
            Some(TrayAction::Quit) => app.exit(0),
            None => {}
        })
        .build(app)?;

    Ok(())
}

fn toggle_island(app: &AppHandle) -> Result<()> {
    let Some(window) = app.get_webview_window("main") else {
        return Ok(());
    };

    if window.is_visible()? {
        window.hide()?;
    } else {
        window.show()?;
        window.set_focus()?;
    }

    Ok(())
}

fn emit_open_settings(app: &AppHandle) -> Result<()> {
    if let Some(window) = app.get_webview_window("settings") {
        window.show()?;
        window.set_focus()?;
        window.emit("island://open-settings", ())?;
    }
    Ok(())
}

fn log_result(action: &str, result: Result<()>) {
    if let Err(error) = result {
        eprintln!("Failed to {action}: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::TrayAction;

    #[test]
    fn recognises_every_supported_menu_id() {
        assert_eq!(
            TrayAction::from_menu_id("toggle-island"),
            Some(TrayAction::ToggleIsland)
        );
        assert_eq!(
            TrayAction::from_menu_id("open-settings"),
            Some(TrayAction::OpenSettings)
        );
        assert_eq!(TrayAction::from_menu_id("quit"), Some(TrayAction::Quit));
    }

    #[test]
    fn ignores_unknown_menu_ids() {
        assert_eq!(TrayAction::from_menu_id("unexpected"), None);
    }
}
