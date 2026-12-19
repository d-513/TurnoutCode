//! Listening sockets and processes from `/proc`.

use super::{Proc, Socket};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// `LISTEN` rows of `/proc/net/tcp` or `tcp6`: address, port and socket inode.
pub fn parse_net(text: &str, v6: bool) -> Vec<(IpAddr, u16, u64)> {
    text.lines()
        .skip(1)
        .filter_map(|line| {
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 10 || f[3] != "0A" {
                return None;
            }
            let (addr, port) = f[1].split_once(':')?;
            let port = u16::from_str_radix(port, 16).ok()?;
            let inode = f[9].parse::<u64>().ok().filter(|i| *i != 0)?;
            Some((parse_addr(addr, v6)?, port, inode))
        })
        .collect()
}

/// The kernel prints each 32-bit word of the address as the number it is in memory.
fn parse_addr(hex: &str, v6: bool) -> Option<IpAddr> {
    let words: Vec<[u8; 4]> = (0..hex.len() / 8)
        .map(|i| u32::from_str_radix(&hex[i * 8..i * 8 + 8], 16).map(u32::to_ne_bytes))
        .collect::<Result<_, _>>()
        .ok()?;
    match (v6, words.as_slice()) {
        (false, [w]) => Some(IpAddr::V4(Ipv4Addr::from(*w))),
        (true, [a, b, c, d]) => {
            let mut o = [0u8; 16];
            for (i, w) in [a, b, c, d].into_iter().enumerate() {
                o[i * 4..i * 4 + 4].copy_from_slice(w);
            }
            let v6 = Ipv6Addr::from(o);
            Some(match v6.to_ipv4_mapped() {
                Some(v4) => IpAddr::V4(v4),
                None => IpAddr::V6(v6),
            })
        }
        _ => None,
    }
}

/// `pid (comm) state ppid pgrp …`; the name may hold spaces and parentheses.
pub fn parse_stat(text: &str) -> Option<Proc> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    let name = text.get(open + 1..close)?.to_owned();
    let rest: Vec<&str> = text.get(close + 1..)?.split_whitespace().collect();
    Some(Proc {
        ppid: rest.get(1)?.parse().ok()?,
        pgid: rest.get(2)?.parse().ok()?,
        name,
    })
}

pub fn process(pid: u32) -> Option<Proc> {
    parse_stat(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?)
}

/// The value of `name` in the process's environment, as it was started.
pub fn env_var(pid: u32, name: &str) -> Option<String> {
    let bytes = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    find_var(&bytes, name)
}

/// `name=value` among NUL-separated entries.
pub fn find_var(entries: &[u8], name: &str) -> Option<String> {
    entries.split(|b| *b == 0).find_map(|e| {
        let e = std::str::from_utf8(e).ok()?;
        let (k, v) = e.split_once('=')?;
        (k == name).then(|| v.to_owned())
    })
}

/// Who owns which socket: `(pid, fd)` per inode, `None` for sockets of processes this daemon
/// can't look into (other users'). Kept between scans, so only new sockets cost a walk.
#[derive(Default)]
pub struct Owners(HashMap<u64, Option<(u32, String)>>);

impl Owners {
    /// This computer's listening sockets, and those in the networks of chats that have one of
    /// their own (`nets`: a process in each, read through its `/proc/<pid>/net`).
    pub fn listeners(&mut self, nets: &[u32]) -> Vec<Socket> {
        let mut found = Vec::new();
        let places = std::iter::once((None, "/proc".to_owned()))
            .chain(nets.iter().map(|p| (Some(*p), format!("/proc/{p}"))));
        for (net, dir) in places {
            for (file, v6) in [("net/tcp", false), ("net/tcp6", true)] {
                if let Ok(text) = std::fs::read_to_string(format!("{dir}/{file}")) {
                    found.extend(
                        parse_net(&text, v6)
                            .into_iter()
                            .map(|(a, p, i)| (a, p, i, net)),
                    );
                }
            }
        }
        // Closed sockets, and ones whose owner went (a child may have them now).
        self.0.retain(|inode, owner| {
            found.iter().any(|(_, _, i, _)| i == inode)
                && owner.as_ref().is_none_or(|(pid, fd)| {
                    std::fs::read_link(format!("/proc/{pid}/fd/{fd}"))
                        .is_ok_and(|l| l.to_string_lossy() == format!("socket:[{inode}]"))
                })
        });
        let mut wanted: HashMap<u64, ()> = found
            .iter()
            .filter(|(_, _, i, _)| !self.0.contains_key(i))
            .map(|(_, _, i, _)| (*i, ()))
            .collect();
        if !wanted.is_empty() {
            self.walk(&mut wanted);
            for i in wanted.into_keys() {
                self.0.insert(i, None);
            }
        }
        found
            .into_iter()
            .filter_map(|(addr, port, inode, net)| {
                let (pid, _) = self.0.get(&inode)?.as_ref()?;
                Some(Socket {
                    addr,
                    port,
                    pid: *pid,
                    net,
                })
            })
            .collect()
    }

    /// Look through every process's descriptors until all `wanted` sockets are found.
    fn walk(&mut self, wanted: &mut HashMap<u64, ()>) {
        let Ok(procs) = std::fs::read_dir("/proc") else {
            return;
        };
        for p in procs.flatten() {
            let Some(pid) = p.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
                continue;
            };
            let Ok(fds) = std::fs::read_dir(p.path().join("fd")) else {
                continue;
            };
            for fd in fds.flatten() {
                let Ok(link) = std::fs::read_link(fd.path()) else {
                    continue;
                };
                let link = link.to_string_lossy();
                let Some(inode) = link
                    .strip_prefix("socket:[")
                    .and_then(|s| s.strip_suffix(']'))
                    .and_then(|s| s.parse::<u64>().ok())
                else {
                    continue;
                };
                if wanted.remove(&inode).is_some() {
                    let fd = fd.file_name().to_string_lossy().into_owned();
                    self.0.insert(inode, Some((pid, fd)));
                    if wanted.is_empty() {
                        return;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TCP: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 123456 1 0000000000000000 100 0 0 10 0
   1: 00000000:4E20 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 123457 1 0000000000000000 100 0 0 10 0
   2: 0100007F:1F90 0100007F:D2F0 01 00000000:00000000 00:00000000 00000000  1000        0 123458 1 0000000000000000 20 4 30 10 -1
   3: 0100007F:0016 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 0 1 0000000000000000 100 0 0 10 0
";
    const TCP6: &str = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000000000000000000001000000:1435 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 222 1 0000000000000000 100 0 0 10 0
   1: 00000000000000000000000000000000:0BB8 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 223 1 0000000000000000 100 0 0 10 0
   2: 0000000000000000FFFF00000100007F:0050 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 224 1 0000000000000000 100 0 0 10 0
";

    #[test]
    #[cfg(target_endian = "little")]
    fn listening_rows_only() {
        let v4 = parse_net(TCP, false);
        assert_eq!(
            v4,
            vec![
                ("127.0.0.1".parse().unwrap(), 8080, 123456),
                ("0.0.0.0".parse().unwrap(), 20000, 123457),
            ]
        );
        let v6 = parse_net(TCP6, true);
        assert_eq!(
            v6,
            vec![
                ("::1".parse().unwrap(), 5173, 222),
                ("::".parse().unwrap(), 3000, 223),
                ("127.0.0.1".parse().unwrap(), 80, 224),
            ]
        );
    }

    #[test]
    fn stat_lines() {
        let p = parse_stat("4242 (my (odd) name) S 17 4240 4240 0 -1 4194560 …").unwrap();
        assert_eq!(
            (p.ppid, p.pgid, p.name.as_str()),
            (17, 4240, "my (odd) name")
        );
        assert!(parse_stat("garbage").is_none());
    }

    #[test]
    fn environment() {
        let env = b"PATH=/bin\0TURNOUT_CHAT_ID=abc\0EMPTY=\0";
        assert_eq!(find_var(env, "TURNOUT_CHAT_ID").as_deref(), Some("abc"));
        assert_eq!(find_var(env, "EMPTY").as_deref(), Some(""));
        assert_eq!(find_var(env, "TURNOUT"), None);
    }

    #[test]
    fn this_process_is_found() {
        let me = process(std::process::id()).unwrap();
        assert!(me.ppid > 0 && !me.name.is_empty());
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let mut owners = Owners::default();
        let found = owners.listeners(&[]);
        let s = found.iter().find(|s| s.port == port).expect("own listener");
        assert_eq!(s.pid, std::process::id());
        // Known now: found again without a walk.
        assert!(owners.listeners(&[]).iter().any(|s| s.port == port));
        drop(l);
        assert!(!owners.listeners(&[]).iter().any(|s| s.port == port));
    }
}
