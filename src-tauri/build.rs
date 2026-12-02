fn main() {
    tauri_build::try_build(
        tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(&[
            "session_status",
            "get_diagnostics",
            "demo_transcript",
            "approve_action",
            "reject_action",
            "set_demo_layout",
            "get_settings",
            "save_settings",
            "test_connection",
            "microphone_status",
            "open_help_url",
            "hide_settings_window",
        ])),
    )
    .expect("failed to run tauri-build");
}
