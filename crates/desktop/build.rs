fn main() {
    // They are compiled in.
    println!("cargo:rerun-if-changed=icons");
    // Listing the commands makes each one need an `allow-…` permission, which is what lets
    // the Hub's UI (a remote origin to Tauri) call some of them and not others.
    let commands = &[
        "connect_hub",
        "hub_address",
        "daemon_status",
        "get_local_settings",
        "update_local_settings",
        "inspect_local_dir",
        "pick_folder",
        "window_buttons",
    ];
    tauri_build::try_build(
        tauri_build::Attributes::new()
            .app_manifest(tauri_build::AppManifest::new().commands(commands)),
    )
    .expect("tauri build script failed");
}
