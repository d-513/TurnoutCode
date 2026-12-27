//! How Turnout's own options are named and layered (`docs/CONFIG.md`), shared by the Hub, the
//! node, the desktop app and the CLI.
//!
//! One strict rule everywhere, later wins: **built-in default < config file (TOML / UI-saved) <
//! environment variable (`TURNOUT_*`) < command-line flag (`--*`)**. An option has one snake_case
//! name `x`: the file key is `x`, the environment variable `TURNOUT_X`, the flag `--x` with `-`
//! for `_`.
//!
//! The config file's values become the defaults of the clap arguments ([`apply_file`]), so clap's
//! own order (flag > env > default) enforces the hierarchy automatically.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Prefix of every environment variable Turnout reads for itself.
pub const ENV_PREFIX: &str = "TURNOUT_";

/// Our folder inside each XDG base directory.
pub const APP_DIR: &str = "turnout";

/// `TURNOUT_<NAME>` for option `name`.
pub fn env_name(name: &str) -> String {
    format!("{ENV_PREFIX}{}", name.to_ascii_uppercase())
}

/// `--<name>` with `-` for `_`, without the dashes.
pub fn flag_name(name: &str) -> String {
    name.replace('_', "-")
}

/// `$HOME`, else `/`.
pub fn home_dir() -> PathBuf {
    std::env::home_dir()
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// `<$var>/turnout`, else `<home>/<fallback>/turnout` (an XDG base directory; the spec ignores
/// relative values, which covers empty ones too).
pub fn xdg_dir(var: &str, fallback: &str) -> PathBuf {
    xdg_dir_with(&home_dir(), var, fallback, |k| std::env::var_os(k))
}

pub fn xdg_dir_with(
    home: &Path,
    var: &str,
    fallback: &str,
    get: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> PathBuf {
    get(var)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(fallback))
        .join(APP_DIR)
}

/// `$XDG_CONFIG_HOME/turnout` (`~/.config/turnout`).
pub fn config_home() -> PathBuf {
    xdg_dir("XDG_CONFIG_HOME", ".config")
}

/// `$XDG_DATA_HOME/turnout` (`~/.local/share/turnout`).
pub fn data_home() -> PathBuf {
    xdg_dir("XDG_DATA_HOME", ".local/share")
}

/// `$XDG_STATE_HOME/turnout` (`~/.local/state/turnout`).
pub fn state_home() -> PathBuf {
    xdg_dir("XDG_STATE_HOME", ".local/state")
}

/// Read a TOML config file. A missing file is an empty one unless `required` (a path the user
/// named).
pub fn read_file(path: &Path, required: bool) -> Result<toml::Table, String> {
    match std::fs::read_to_string(path) {
        Ok(s) => s
            .parse::<toml::Table>()
            .map_err(|e| format!("{}: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !required => Ok(toml::Table::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// A scalar TOML value as the text a flag or variable would carry.
pub fn scalar(v: &toml::Value) -> Option<String> {
    match v {
        toml::Value::String(s) => Some(s.clone()),
        toml::Value::Integer(i) => Some(i.to_string()),
        toml::Value::Float(f) => Some(f.to_string()),
        toml::Value::Boolean(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Make the file's values the defaults of `cmd`'s arguments (argument id = file key), so the
/// environment and flags still win. Keys in `extra` (exact, or a prefix ending in `_`) are options
/// read with [`Lookup`] instead; `not_in_file` are arguments only env or a flag may set (e.g. the
/// file's own path). Anything else is an error, so a typo doesn't pass silently.
pub fn apply_file(
    mut cmd: clap::Command,
    file: &toml::Table,
    extra: &[&str],
    not_in_file: &[&str],
) -> Result<clap::Command, String> {
    for (key, value) in file {
        if not_in_file.contains(&key.as_str()) {
            return Err(format!(
                "`{key}` can't be set in the config file, only as {} or --{}",
                env_name(key),
                flag_name(key)
            ));
        }
        if cmd.get_arguments().any(|a| a.get_id() == key.as_str()) {
            let values: Vec<String> = match value {
                toml::Value::Array(items) => items.iter().map(scalar).collect::<Option<_>>(),
                v => scalar(v).map(|s| vec![s]),
            }
            .ok_or_else(|| format!("`{key}`: not a string, number, boolean or list of them"))?;
            cmd = cmd.mut_arg(key.as_str(), |a| a.required(false).default_values(values));
        } else if is_extra(extra, key) {
            if scalar(value).is_none() {
                return Err(format!("`{key}`: not a string, number or boolean"));
            }
        } else {
            return Err(format!("unknown option `{key}`"));
        }
    }
    Ok(cmd)
}

pub fn is_extra(extra: &[&str], key: &str) -> bool {
    extra.iter().any(|e| {
        if e.ends_with('_') {
            key.starts_with(e) && key.len() > e.len()
        } else {
            *e == key
        }
    })
}

/// Option names currently overridden by an environment variable or command-line flag (including
/// any `TURNOUT_*` variables matching `extra`). Sorted and deduplicated.
pub fn env_overrides(
    cmd: &clap::Command,
    matches: &clap::ArgMatches,
    extra: &[&str],
) -> Vec<String> {
    let mut out = BTreeSet::new();
    for a in cmd.get_arguments() {
        let id = a.get_id().as_str();
        if matches!(
            matches.value_source(id),
            Some(clap::parser::ValueSource::EnvVariable | clap::parser::ValueSource::CommandLine)
        ) {
            out.insert(id.to_owned());
        }
    }
    if !extra.is_empty() {
        for (k, v) in std::env::vars() {
            if v.trim().is_empty() {
                continue;
            }
            if let Some(rest) = k.strip_prefix(ENV_PREFIX) {
                let name = rest.to_ascii_lowercase();
                if is_extra(extra, &name) {
                    out.insert(name);
                }
            }
        }
    }
    out.into_iter().collect()
}

/// True when `TURNOUT_<NAME>` is set in the environment to a non-empty value.
pub fn env_is_set(name: &str) -> bool {
    std::env::var(env_name(name))
        .ok()
        .is_some_and(|v| !v.trim().is_empty())
}

/// Parse a boolean switch from `TURNOUT_<NAME>` using [`parse_switch`]. Returns `None` when
/// unset, empty, or invalid.
pub fn env_switch(name: &str) -> Option<bool> {
    std::env::var(env_name(name))
        .ok()
        .filter(|v| !v.trim().is_empty())
        .and_then(|v| parse_switch(&v).ok())
}

/// The id of the config file's argument, read before the real parse (env or flag only).
pub fn pre_scan(cmd: clap::Command, args: &[std::ffi::OsString], id: &str) -> Option<PathBuf> {
    let m = cmd.ignore_errors(true).try_get_matches_from(args).ok()?;
    m.try_get_one::<PathBuf>(id)
        .ok()
        .flatten()
        .filter(|p| !p.as_os_str().is_empty())
        .cloned()
}

/// Options (arguments with an environment variable) whose variable or flag isn't derived from
/// their id, for tests.
pub fn misnamed(cmd: &clap::Command) -> Vec<String> {
    let mut bad = Vec::new();
    for a in cmd.get_arguments() {
        let id = a.get_id().as_str();
        let Some(env) = a.get_env() else { continue };
        if env.to_str() != Some(env_name(id).as_str()) {
            bad.push(format!("{id}: env {env:?}"));
        }
        if let Some(long) = a.get_long()
            && long != flag_name(id)
        {
            bad.push(format!("{id}: --{long}"));
        }
    }
    for sub in cmd.get_subcommands() {
        bad.extend(misnamed(sub));
    }
    bad
}

/// Options without a flag (read where they are used): `TURNOUT_<NAME>`, else the config file.
#[derive(Clone, Debug, Default)]
pub struct Lookup {
    file: toml::Table,
}

impl Lookup {
    pub fn new(file: toml::Table) -> Self {
        Self { file }
    }

    pub fn table(&self) -> &toml::Table {
        &self.file
    }

    /// Option `name`: a non-empty `TURNOUT_<NAME>`, else the file's value.
    pub fn get(&self, name: &str) -> Option<String> {
        std::env::var(env_name(name))
            .ok()
            .filter(|v| !v.trim().is_empty())
            .or_else(|| self.file.get(name).and_then(scalar))
    }
}

/// On/off values: `1 true yes on` and `0 false no off` (empty = off). clap's own bool parser
/// rejects `1`, its lenient one reads typos as "on".
pub fn parse_switch(s: &str) -> Result<bool, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "" | "0" | "false" | "no" | "off" => Ok(false),
        _ => Err("use on or off (1 or 0)".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{CommandFactory, FromArgMatches, Parser};

    #[derive(Parser, Debug)]
    struct T {
        #[arg(long, env = "TURNOUT_LAYERED_TEST_PATH")]
        layered_test_path: Option<PathBuf>,
        #[arg(long, env = "TURNOUT_LAYERED_TEST_PORT", default_value_t = 1)]
        layered_test_port: u16,
        #[arg(long, env = "TURNOUT_LAYERED_TEST_NAME")]
        layered_test_name: String,
        #[arg(long, env = "TURNOUT_LAYERED_TEST_LIST", value_delimiter = ',')]
        layered_test_list: Vec<String>,
        #[arg(long, env = "TURNOUT_LAYERED_TEST_ON", value_parser = parse_switch,
              default_value = "on", num_args = 0..=1, default_missing_value = "on",
              action = clap::ArgAction::Set)]
        layered_test_on: bool,
    }

    fn parse(file: &str, args: &[&str]) -> Result<T, String> {
        let table: toml::Table = file.parse().unwrap();
        let cmd = apply_file(
            T::command(),
            &table,
            &["layered_x_"],
            &["layered_test_path"],
        )?;
        let m = cmd.try_get_matches_from(args).map_err(|e| e.to_string())?;
        T::from_arg_matches(&m).map_err(|e| e.to_string())
    }

    #[test]
    fn file_sits_between_defaults_and_flags() {
        let t = parse(
            "layered_test_port = 7\nlayered_test_name = \"f\"\nlayered_test_list = [\"a\", \"b\"]\n\
             layered_test_on = false\nlayered_x_codex = \"c\"",
            &["t"],
        )
        .unwrap();
        assert_eq!(t.layered_test_port, 7);
        assert_eq!(t.layered_test_name, "f");
        assert_eq!(t.layered_test_list, ["a", "b"]);
        assert!(!t.layered_test_on);
        let t = parse(
            "layered_test_port = 7\nlayered_test_name = \"f\"",
            &["t", "--layered-test-port", "9", "--layered-test-on"],
        )
        .unwrap();
        assert_eq!(t.layered_test_port, 9);
        assert!(t.layered_test_on);
    }

    #[test]
    fn unknown_and_forbidden_keys_are_errors() {
        assert!(
            parse("nope = 1", &["t"])
                .unwrap_err()
                .contains("unknown option `nope`")
        );
        assert!(parse("layered_x_ = 1", &["t"]).is_err());
        assert!(
            parse("layered_test_path = \"/x\"", &["t"])
                .unwrap_err()
                .contains("TURNOUT_LAYERED_TEST_PATH")
        );
        assert!(parse("layered_test_port = [[1]]", &["t"]).is_err());
    }

    #[test]
    fn names_follow_the_rule() {
        assert!(misnamed(&T::command()).is_empty());
        #[derive(Parser)]
        struct Bad {
            #[arg(long = "other", env = "TURNOUT_WRONG")]
            right: Option<String>,
        }
        assert_eq!(misnamed(&Bad::command()).len(), 2);
    }

    #[test]
    fn xdg_dirs_ignore_relative_values() {
        let home = Path::new("/h");
        let env = |v: &'static str| move |_: &str| Some(std::ffi::OsString::from(v));
        assert_eq!(
            xdg_dir_with(home, "X", ".local/share", env("/d")),
            Path::new("/d/turnout")
        );
        assert_eq!(
            xdg_dir_with(home, "X", ".local/share", env("rel")),
            Path::new("/h/.local/share/turnout")
        );
    }

    #[test]
    fn switches() {
        assert_eq!(parse_switch("1"), Ok(true));
        assert_eq!(parse_switch(" Off "), Ok(false));
        assert_eq!(parse_switch(""), Ok(false));
        assert!(parse_switch("maybe").is_err());
    }
}
