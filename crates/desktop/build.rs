fn main() {
    // They are compiled in.
    println!("cargo:rerun-if-changed=icons");
    // Listing the commands makes each one need an `allow-…` permission
    // (`capabilities/default.json`, and `src/connect.rs` for the Vite dev server).
    let commands = &[
        "hub_address",
        "local_view",
        "daemon_status",
        "get_local_settings",
        "update_local_settings",
        "get_app_settings",
        "update_app_settings",
        "inspect_local_dir",
        "get_project_folders",
        "set_project_folder",
        "pick_folder",
        "dashboard_frame_url",
        "window_buttons",
    ];
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(commands)),
    )
    .expect("tauri build script failed");
}
