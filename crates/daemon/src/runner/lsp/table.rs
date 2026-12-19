//! Which programs may be a language server. The node's own table: the browser names a kind, never a command.

use std::path::{Path, PathBuf};
use turnout_protocol::lsp::LspServer;

/// A program and its arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub program: String,
    pub args: Vec<String>,
}

fn c(program: &str, args: &[&str]) -> Command {
    Command {
        program: program.into(),
        args: args.iter().map(|a| (*a).into()).collect(),
    }
}

/// The commands that serve a language, best first. The first one that is installed is used.
pub fn candidates(server: LspServer) -> Vec<Command> {
    match server {
        LspServer::Rust => vec![c("rust-analyzer", &[])],
        LspServer::Typescript => vec![
            c("typescript-language-server", &["--stdio"]),
            c("vtsls", &["--stdio"]),
        ],
        LspServer::Go => vec![c("gopls", &[])],
        LspServer::Python => vec![
            c("basedpyright-langserver", &["--stdio"]),
            c("pyright-langserver", &["--stdio"]),
            c("pylsp", &[]),
            c("jedi-language-server", &[]),
        ],
        LspServer::Clang => vec![c("clangd", &[])],
        LspServer::Nix => vec![c("nixd", &[]), c("nil", &[])],
        LspServer::Zig => vec![c("zls", &[])],
        LspServer::Lua => vec![c("lua-language-server", &[])],
        LspServer::Bash => vec![c("bash-language-server", &["start"])],
        LspServer::Json => vec![c("vscode-json-language-server", &["--stdio"])],
        LspServer::Css => vec![c("vscode-css-language-server", &["--stdio"])],
        LspServer::Html => vec![c("vscode-html-language-server", &["--stdio"])],
        LspServer::Yaml => vec![c("yaml-language-server", &["--stdio"])],
        LspServer::Toml => vec![c("taplo", &["lsp", "stdio"])],
        LspServer::Markdown => vec![c("marksman", &["server"])],
    }
}

/// `TURNOUT_LSP_CMD_<KIND>` (e.g. `TURNOUT_LSP_CMD_RUST="ra-multiplex client"`): the user's own command
/// line for a language, instead of the table's.
pub fn override_var(server: LspServer) -> String {
    format!("TURNOUT_LSP_CMD_{}", server.as_str().to_ascii_uppercase())
}

/// What to try for `server`: the override if there is one, else the table.
pub fn commands(server: LspServer, overridden: Option<&str>) -> Vec<Command> {
    match overridden.map(str::trim).filter(|s| !s.is_empty()) {
        Some(line) => {
            let mut words = line.split_whitespace();
            let program = words.next().unwrap_or_default().to_owned();
            vec![Command {
                program,
                args: words.map(str::to_owned).collect(),
            }]
        }
        None => candidates(server),
    }
}

/// The file `program` is in `path` (a `PATH` value), or itself if it has a directory part.
pub fn which(program: &str, path: &str) -> Option<PathBuf> {
    let is_program = |p: &Path| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        }
        #[cfg(not(unix))]
        p.is_file()
    };
    if program.contains('/') {
        let p = PathBuf::from(program);
        return is_program(&p).then_some(p);
    }
    path.split(':')
        .filter(|d| !d.is_empty())
        .map(|d| Path::new(d).join(program))
        .find(|p| is_program(p))
}

/// The first command of `list` that is installed, with where it is.
pub fn find(list: &[Command], path: &str) -> Option<(Command, PathBuf)> {
    list.iter()
        .find_map(|cmd| which(&cmd.program, path).map(|p| (cmd.clone(), p)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_has_a_command_and_no_two_servers_share_one() {
        let mut seen = std::collections::HashSet::new();
        for k in LspServer::ALL {
            let list = candidates(k);
            assert!(!list.is_empty(), "{k:?}");
            for cmd in list {
                assert!(!cmd.program.contains('/'), "{cmd:?}: PATH only");
                assert!(seen.insert(cmd.program.clone()), "{} twice", cmd.program);
            }
        }
    }

    #[test]
    fn the_first_installed_one_wins_and_an_override_replaces_the_list() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let make = |name: &str, mode: u32| {
            use std::os::unix::fs::PermissionsExt;
            let p = bin.join(name);
            std::fs::write(&p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        make("pylsp", 0o755);
        make("pyright-langserver", 0o644); // not executable
        let path = format!("/nonexistent:{}", bin.display());
        let (cmd, at) = find(&candidates(LspServer::Python), &path).unwrap();
        assert_eq!(cmd.program, "pylsp");
        assert_eq!(at, bin.join("pylsp"));
        assert!(find(&candidates(LspServer::Rust), &path).is_none());

        let mine = commands(LspServer::Rust, Some("  my-ra --flag x "));
        assert_eq!(
            mine,
            vec![Command {
                program: "my-ra".into(),
                args: vec!["--flag".into(), "x".into()]
            }]
        );
        assert_eq!(
            commands(LspServer::Rust, Some("   ")),
            candidates(LspServer::Rust)
        );
        assert_eq!(
            which(bin.join("pylsp").to_str().unwrap(), "").unwrap(),
            bin.join("pylsp")
        );
    }
}
