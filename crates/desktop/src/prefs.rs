//! The app's own settings (not the node's): `<config_dir>/desktop.json`, next to the node's
//! `node.toml`. Settings → This computer edits them (`get_app_settings`,
//! `update_app_settings`). Strict precedence: `TURNOUT_DESKTOP_NODE` (env) > `desktop.json` > default.
//!
//! | Field | Default | Applies |
//! |---|---|---|
//! | `desktop_node` (`auto` \| `external` \| `off`; `node` in the UI) | `TURNOUT_DESKTOP_NODE`, else `desktop.json`, else `auto` | next start of the app |
//! | `close_to_tray` | `true` | live |
//! | `start_hidden` | `false` | next start at login |
//! | `autostart` (not stored here: the login item itself, [`crate::autostart`]) | off | live |

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use turnout_daemon::attach::NodeMode;

pub const FILE: &str = "desktop.json";

/// What `desktop.json` holds. `None` = default.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedPrefs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_node: Option<NodeMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close_to_tray: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_hidden: Option<bool>,
}

/// The app's settings as Settings → This computer shows them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct AppSettings {
    /// What the app does about the node (see `turnout_daemon::attach::NodeMode`).
    pub node: NodeMode,
    /// True when `node` is pinned by `TURNOUT_DESKTOP_NODE` (env beats `desktop.json`).
    pub node_from_env: bool,
    /// Closing the window keeps the app (and an in-app node) running in the tray; off = quit.
    pub close_to_tray: bool,
    /// Started at login, the app stays in the tray instead of opening its window.
    pub start_hidden: bool,
    /// The app starts at login.
    pub autostart: bool,
    /// Why `autostart` can't be changed here (not supported, or set up outside the app).
    pub autostart_note: Option<String>,
    pub settings_path: String,
    /// `node` differs from what this run started with: quit and open the app again.
    pub restart_required: bool,
}

/// Omitted fields are unchanged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct AppSettingsPatch {
    #[serde(default)]
    pub node: Option<NodeMode>,
    #[serde(default)]
    pub close_to_tray: Option<bool>,
    #[serde(default)]
    pub start_hidden: Option<bool>,
    #[serde(default)]
    pub autostart: Option<bool>,
}

pub struct Prefs {
    dir: PathBuf,
    /// Explicit `TURNOUT_DESKTOP_NODE` env override (`None` = not pinned by env).
    env_node: Option<NodeMode>,
    saved: Mutex<SavedPrefs>,
    /// The node mode this run started with.
    pub started_with: NodeMode,
}

/// `TURNOUT_DESKTOP_URL`: show the UI from there (development) instead of the bundled one.
pub fn desktop_url() -> Option<String> {
    std::env::var("TURNOUT_DESKTOP_URL")
        .ok()
        .filter(|u| !u.trim().is_empty())
}

impl Prefs {
    pub fn load(config_dir: &Path) -> Self {
        let env_node = std::env::var("TURNOUT_DESKTOP_NODE")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .and_then(|v| {
                v.parse()
                    .map_err(|e| tracing::warn!(error = %e, "ignoring TURNOUT_DESKTOP_NODE"))
                    .ok()
            });
        Self::load_with(config_dir, env_node)
    }

    fn load_with(config_dir: &Path, env_node: Option<NodeMode>) -> Self {
        let saved = read(&config_dir.join(FILE));
        let started_with = env_node.or(saved.desktop_node).unwrap_or_default();
        Self {
            dir: config_dir.to_path_buf(),
            env_node,
            saved: Mutex::new(saved),
            started_with,
        }
    }

    fn saved(&self) -> SavedPrefs {
        self.saved.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn close_to_tray(&self) -> bool {
        self.saved().close_to_tray.unwrap_or(true)
    }

    pub fn start_hidden(&self) -> bool {
        self.saved().start_hidden.unwrap_or(false)
    }

    pub fn get(&self) -> AppSettings {
        let saved = self.saved();
        let node = self.env_node.or(saved.desktop_node).unwrap_or_default();
        let login = crate::autostart::status();
        AppSettings {
            node,
            node_from_env: self.env_node.is_some(),
            close_to_tray: saved.close_to_tray.unwrap_or(true),
            start_hidden: saved.start_hidden.unwrap_or(false),
            autostart: login.enabled,
            autostart_note: login.note,
            settings_path: self.dir.join(FILE).display().to_string(),
            restart_required: node != self.started_with,
        }
    }

    pub fn update(&self, patch: &AppSettingsPatch) -> Result<AppSettings, String> {
        if let Some(n) = patch.node
            && let Some(env_n) = self.env_node
            && n != env_n
        {
            return Err(
                "`desktop_node` is set by TURNOUT_DESKTOP_NODE and cannot be overridden from the UI"
                    .into(),
            );
        }
        if let Some(on) = patch.autostart {
            crate::autostart::set(on)?;
        }
        {
            let mut g = self.saved.lock().unwrap_or_else(|e| e.into_inner());
            // Start from the file: another instance (another TURNOUT_HOME) may share it.
            let mut next = read(&self.dir.join(FILE));
            if let Some(n) = patch.node
                && self.env_node.is_none()
            {
                next.desktop_node = (n != NodeMode::default()).then_some(n);
            }
            if let Some(v) = patch.close_to_tray {
                next.close_to_tray = (!v).then_some(false);
            }
            if let Some(v) = patch.start_hidden {
                next.start_hidden = v.then_some(true);
            }
            write(&self.dir, &next)
                .map_err(|e| format!("cannot save {}: {e:#}", self.dir.join(FILE).display()))?;
            *g = next;
        }
        Ok(self.get())
    }
}

fn read(path: &Path) -> SavedPrefs {
    match std::fs::read_to_string(path) {
        Ok(s) if s.trim().is_empty() => SavedPrefs::default(),
        Ok(s) => serde_json::from_str(&s).unwrap_or_else(|e| {
            tracing::warn!(error = %e, path = %path.display(), "ignoring unreadable desktop.json");
            SavedPrefs::default()
        }),
        Err(_) => SavedPrefs::default(),
    }
}

fn write(dir: &Path, saved: &SavedPrefs) -> anyhow::Result<()> {
    turnout_daemon::config::create_private_dir(dir)?;
    let tmp = dir.join(format!(".{FILE}.tmp"));
    let mut body = serde_json::to_string_pretty(saved)?;
    body.push('\n');
    std::fs::write(&tmp, body)?;
    std::fs::rename(&tmp, dir.join(FILE))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_overrides_and_restart() {
        let dir = tempfile::tempdir().unwrap();
        let p = Prefs::load_with(dir.path(), None);
        assert_eq!(p.started_with, NodeMode::Auto);
        assert!(p.close_to_tray() && !p.start_hidden());
        let s = p.get();
        assert_eq!(
            (s.node, s.node_from_env, s.restart_required),
            (NodeMode::Auto, false, false)
        );

        let s = p
            .update(&AppSettingsPatch {
                node: Some(NodeMode::Off),
                close_to_tray: Some(false),
                start_hidden: Some(true),
                autostart: None,
            })
            .unwrap();
        assert_eq!(s.node, NodeMode::Off);
        assert!(s.restart_required && !s.close_to_tray && s.start_hidden);
        assert!(!p.close_to_tray() && p.start_hidden());
        let file: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.path().join(FILE)).unwrap()).unwrap();
        assert_eq!(
            file,
            serde_json::json!({"desktop_node": "off", "close_to_tray": false, "start_hidden": true})
        );

        // Env strictly wins over desktop.json!
        let env_pinned = Prefs::load_with(dir.path(), Some(NodeMode::External));
        assert_eq!(env_pinned.started_with, NodeMode::External);
        assert!(env_pinned.get().node_from_env);
        assert!(
            env_pinned
                .update(&AppSettingsPatch {
                    node: Some(NodeMode::Off),
                    ..Default::default()
                })
                .is_err()
        );

        // Without env, the next start begins with what was saved in desktop.json.
        let again = Prefs::load_with(dir.path(), None);
        assert_eq!(again.started_with, NodeMode::Off);
        // Back to the defaults: nothing stays in the file.
        let s = again
            .update(&AppSettingsPatch {
                node: Some(NodeMode::Auto),
                close_to_tray: Some(true),
                start_hidden: Some(false),
                autostart: None,
            })
            .unwrap();
        assert!(s.restart_required);
        assert_eq!(
            std::fs::read_to_string(dir.path().join(FILE))
                .unwrap()
                .trim(),
            "{}"
        );
    }
}
