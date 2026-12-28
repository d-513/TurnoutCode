//! The processes of chats. Everything Turnout starts for a chat (its agent, terminals, setup and
//! the check) gets its command line from [`launch`] and runs in a process group of its own, with
//! the chat's variables. One of them, [`CHAT_VAR`], tells its processes apart later, also those
//! that left the group (`ports.rs`). The groups are remembered per chat ([`Groups`]) and stopped
//! with it.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;
use turnout_protocol::ids::BlockId;

/// Set in every process of a chat: the chat's id.
pub const CHAT_VAR: &str = "TURNOUT_CHAT_ID";

/// How long a group has after `SIGTERM` before it gets `SIGKILL`.
pub const GRACE: Duration = Duration::from_secs(3);

/// The command line a chat's process runs in `cwd` with `env`: `argv`, joined to the chat's own
/// network when it has one (`isolate_network`, [`super::netns`]), for every kind of process at
/// once. The chat is the one [`CHAT_VAR`] in `env` names.
pub fn launch(argv: Vec<String>, cwd: &Path, env: &[(String, String)]) -> Vec<String> {
    let chat = env
        .iter()
        .find(|(k, _)| k == CHAT_VAR)
        .and_then(|(_, v)| v.parse::<BlockId>().ok());
    match chat.and_then(super::netns::joined) {
        Some((nsenter, holder)) => super::netns::join_argv(&nsenter, holder, cwd, argv),
        None => argv,
    }
}

/// A chat's process: [`launch`]ed, in `cwd`, without Turnout's own variables, with `env`, in a
/// process group of its own and killed when dropped.
pub fn command(argv: Vec<String>, cwd: &Path, env: &[(String, String)]) -> tokio::process::Command {
    let argv = launch(argv, cwd, env);
    let mut c = tokio::process::Command::new(&argv[0]);
    c.args(&argv[1..]);
    for k in crate::child_env::chat_private_names() {
        c.env_remove(k);
    }
    c.current_dir(cwd)
        .envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(std::process::Stdio::null())
        .process_group(0)
        .kill_on_drop(true);
    c
}

/// The process groups each chat started.
#[derive(Default)]
pub struct Groups(Mutex<HashMap<BlockId, HashSet<i32>>>);

impl Groups {
    pub fn add(&self, chat: BlockId, pgid: i32) {
        if pgid > 1 {
            self.0.lock().unwrap().entry(chat).or_default().insert(pgid);
        }
    }

    /// Every chat's groups that still have a process.
    pub fn alive(&self) -> HashMap<i32, BlockId> {
        let mut all = self.0.lock().unwrap();
        all.retain(|_, gs| {
            gs.retain(|g| group_alive(*g));
            !gs.is_empty()
        });
        all.iter()
            .flat_map(|(c, gs)| gs.iter().map(move |g| (*g, *c)))
            .collect()
    }

    /// Forget the chat's groups and stop them.
    pub fn stop(&self, chat: BlockId) {
        let Some(groups) = self.0.lock().unwrap().remove(&chat) else {
            return;
        };
        for g in groups {
            tokio::spawn(stop_group(g));
        }
    }
}

/// Whether a process of group `pgid` is still there.
pub fn group_alive(pgid: i32) -> bool {
    // SAFETY: signal 0 only checks; nothing is sent.
    pgid > 1 && unsafe { libc::kill(-pgid, 0) } == 0
}

/// `SIGTERM` to the group, `SIGKILL` to what is left of it after [`GRACE`]. Never this daemon's
/// own group.
pub async fn stop_group(pgid: i32) {
    // SAFETY: plain syscall.
    if pgid <= 1 || pgid == unsafe { libc::getpgrp() } {
        return;
    }
    // SAFETY: plain syscalls on a group that is a chat's.
    unsafe { libc::kill(-pgid, libc::SIGTERM) };
    let until = tokio::time::Instant::now() + GRACE;
    while group_alive(pgid) && tokio::time::Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if group_alive(pgid) {
        // SAFETY: as above.
        unsafe { libc::kill(-pgid, libc::SIGKILL) };
        let kill_until = tokio::time::Instant::now() + Duration::from_secs(2);
        while group_alive(pgid) && tokio::time::Instant::now() < kill_until {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// Stop `pid`, and with `group` everything of its process group (unless that is this daemon's).
pub async fn stop_process(pid: u32, group: bool) {
    let Ok(pid) = i32::try_from(pid) else { return };
    // SAFETY: plain syscalls.
    let (pgid, ours) = unsafe { (libc::getpgid(pid), libc::getpgrp()) };
    if group && pgid > 1 && pgid != ours {
        return stop_group(pgid).await;
    }
    // SAFETY: plain syscall, on a process that listens for a chat.
    unsafe { libc::kill(pid, libc::SIGTERM) };
    let alive = || unsafe { libc::kill(pid, 0) } == 0;
    let until = tokio::time::Instant::now() + GRACE;
    while alive() && tokio::time::Instant::now() < until {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if alive() {
        // SAFETY: as above.
        unsafe { libc::kill(pid, libc::SIGKILL) };
        let kill_until = tokio::time::Instant::now() + Duration::from_secs(2);
        while alive() && tokio::time::Instant::now() < kill_until {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_chats_groups_are_stopped_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let argv = ["sh", "-c", "sleep 30 & sleep 30"]
            .map(String::from)
            .to_vec();
        let mut child = command(argv, dir.path(), &[]).spawn().unwrap();
        let pgid = child.id().unwrap() as i32;
        let groups = Groups::default();
        let chat = BlockId::new();
        groups.add(chat, pgid);
        assert_eq!(groups.alive().get(&pgid), Some(&chat));
        groups.stop(chat);
        let _ = tokio::time::timeout(GRACE * 2, child.wait()).await.unwrap();
        // The background `sleep` went too.
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!group_alive(pgid));
        assert!(groups.alive().is_empty());
    }
}
