//! Ports of chats. Every node hands out its own port blocks: each chat gets [`BLOCK_SIZE`] ports
//! from the node's pool ([`POOL_START`]..=[`POOL_END`]) for its agent, terminals, setup and check
//! ([`block_env`]). Chats on one branch share the folder, not the ports. What really listens is
//! found by the node and reported as [`ChatPorts`].

/// First port of a node's pool.
pub const POOL_START: u16 = 20000;
/// Last port of a node's pool, inclusive. Below Linux's ephemeral ports (32768–60999), which
/// outgoing connections take.
pub const POOL_END: u16 = 32759;
/// Ports per chat.
pub const BLOCK_SIZE: u16 = 10;

/// The block that starts at `start`, if it is one of the pool's.
pub fn block(start: u16) -> Option<std::ops::RangeInclusive<u16>> {
    let ok =
        (POOL_START..=POOL_END).contains(&start) && (start - POOL_START).is_multiple_of(BLOCK_SIZE);
    ok.then(|| start..=start + BLOCK_SIZE - 1)
}

/// Every block of the pool, by its first port.
pub fn starts() -> impl Iterator<Item = u16> {
    (POOL_START..=POOL_END - (BLOCK_SIZE - 1)).step_by(usize::from(BLOCK_SIZE))
}

/// Variables of every process of a chat whose block starts at `start`: `PORT` (its dev server),
/// `API_PORT` = `PORT + 1`, `DB_PORT` = `PORT + 2`, `TURNOUT_PORT_OFFSET` = `PORT`,
/// `TURNOUT_PORT_RANGE_START`/`_END` (the whole block) and `TURNOUT_VNC_PORT` (its last port).
pub fn block_env(start: u16) -> Vec<(String, String)> {
    let end = start + BLOCK_SIZE - 1;
    [
        ("PORT", start),
        ("API_PORT", start + 1),
        ("DB_PORT", start + 2),
        ("TURNOUT_PORT_OFFSET", start),
        ("TURNOUT_PORT_RANGE_START", start),
        ("TURNOUT_PORT_RANGE_END", end),
        ("TURNOUT_VNC_PORT", end),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_string()))
    .collect()
}

/// A port a chat's processes listen on, as the node found it (not as anybody said).
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, specta::Type)]
pub struct OpenPort {
    pub port: u16,
    /// What it is bound to: `127.0.0.1`, `::1`, `0.0.0.0`, `::` or another address.
    pub addr: String,
    pub pid: u32,
    /// The process's name (`node`, `vite`, `postgres`).
    pub process: String,
    /// Answers HTTP (a page can be opened).
    pub web: bool,
    /// The page's `<title>`, when it is a web page with one.
    pub title: Option<String>,
    /// Still listening after its chat stopped: something left running.
    pub left_running: bool,
    /// The port inside the chat's own network (`isolate_network`) when it differs from `port`,
    /// the one this computer reaches it on: a port bound outside the block, forwarded from a
    /// free one of the block.
    pub inner: Option<u16>,
}

/// The ports of one chat on its node: the block Turnout gave it, and what is actually open.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize, specta::Type)]
pub struct ChatPorts {
    /// First port of the chat's block (`PORT`).
    pub start: u16,
    /// Last port of the block, inclusive.
    pub end: u16,
    /// Listening now, inside the block or not, lowest first.
    pub open: Vec<OpenPort>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks() {
        assert_eq!(block(POOL_START), Some(20000..=20009));
        assert_eq!(block(20010), Some(20010..=20019));
        assert_eq!(block(20005), None);
        assert_eq!(block(10000), None);
        let last = starts().last().unwrap();
        assert_eq!(block(last).unwrap().end(), &POOL_END);
        assert_eq!(starts().count(), 1276);
        let env = block_env(20010);
        let get = |k: &str| env.iter().find(|(n, _)| n == k).unwrap().1.clone();
        assert_eq!(
            (get("PORT"), get("API_PORT")),
            ("20010".into(), "20011".into())
        );
        assert_eq!(get("TURNOUT_PORT_RANGE_END"), "20019");
        assert_eq!(get("TURNOUT_VNC_PORT"), "20019");
    }
}
