//! Listening sockets and processes from `libproc` and `sysctl`.
//!
//! `libc` has the calls but not `struct socket_fdinfo`, so its fields are read at their offsets
//! from `<sys/proc_info.h>` (stable since macOS 10.5, the same on Intel and Apple silicon).

use super::{Proc, Socket};
use std::ffi::{CStr, c_int, c_void};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

const PROC_PIDFDSOCKETINFO: c_int = 3;
const SOCKINFO_TCP: i32 = 2;
const TSI_S_LISTEN: i32 = 1;
const INI_IPV4: u8 = 0x1;
const INI_IPV6: u8 = 0x2;
// Offsets in `struct socket_fdinfo`: `proc_fileinfo` (24 bytes), then `socket_info`, whose
// `soi_proto` union starts at 240 and holds `tcp_sockinfo` = `in_sockinfo` (80 bytes) + state.
const SOI_KIND: usize = 24 + 232;
const INSI_LPORT: usize = 24 + 240 + 4;
const INSI_VFLAG: usize = 24 + 240 + 24;
const INSI_LADDR: usize = 24 + 240 + 48;
const TCPSI_STATE: usize = 24 + 240 + 80;

fn i32_at(b: &[u8], at: usize) -> i32 {
    i32::from_ne_bytes(b[at..at + 4].try_into().unwrap())
}

fn pids() -> Vec<i32> {
    // SAFETY: a null buffer asks for the size only.
    let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if n <= 0 {
        return vec![];
    }
    let mut buf = vec![0i32; n as usize + 64];
    let bytes = (buf.len() * size_of::<i32>()) as c_int;
    // SAFETY: the buffer is as long as said.
    let n = unsafe { libc::proc_listallpids(buf.as_mut_ptr().cast::<c_void>(), bytes) };
    buf.truncate(n.max(0) as usize);
    buf.retain(|p| *p > 0);
    buf
}

fn fds(pid: i32) -> Vec<libc::proc_fdinfo> {
    let size = size_of::<libc::proc_fdinfo>();
    // SAFETY: a null buffer asks for the size only.
    let n = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
    if n <= 0 {
        return vec![];
    }
    let mut buf: Vec<libc::proc_fdinfo> = Vec::with_capacity(n as usize / size + 16);
    let bytes = (buf.capacity() * size) as c_int;
    // SAFETY: the buffer has room for `bytes`; the kernel says how much it filled.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDLISTFDS,
            0,
            buf.as_mut_ptr().cast::<c_void>(),
            bytes,
        )
    };
    // SAFETY: the kernel wrote `n` bytes of whole entries.
    unsafe { buf.set_len(n.max(0) as usize / size) };
    buf
}

fn listening(pid: i32, fd: i32) -> Option<(IpAddr, u16)> {
    let mut buf = [0u64; 256]; // 2 KiB, aligned; the struct is smaller
    // SAFETY: the buffer is larger than `struct socket_fdinfo`.
    let n = unsafe {
        libc::proc_pidfdinfo(
            pid,
            fd,
            PROC_PIDFDSOCKETINFO,
            buf.as_mut_ptr().cast::<c_void>(),
            size_of_val(&buf) as c_int,
        )
    };
    if n <= 0 {
        return None;
    }
    // SAFETY: plain bytes of the buffer above.
    let b: &[u8] =
        unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), size_of_val(&buf)) };
    if i32_at(b, SOI_KIND) != SOCKINFO_TCP || i32_at(b, TCPSI_STATE) != TSI_S_LISTEN {
        return None;
    }
    // In network order, in an `int`.
    let port = u16::from_be(i32_at(b, INSI_LPORT) as u16);
    let raw: [u8; 16] = b[INSI_LADDR..INSI_LADDR + 16].try_into().ok()?;
    let addr = match b[INSI_VFLAG] {
        f if f & INI_IPV4 != 0 => IpAddr::V4(Ipv4Addr::new(raw[12], raw[13], raw[14], raw[15])),
        f if f & INI_IPV6 != 0 => {
            let v6 = Ipv6Addr::from(raw);
            v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4)
        }
        _ => return None,
    };
    Some((addr, port))
}

/// Who listens. No state is kept: `libproc` asks no walk through files.
#[derive(Default)]
pub struct Owners;

impl Owners {
    /// Chats have no network of their own on macOS: `_nets` is always empty.
    pub fn listeners(&mut self, _nets: &[u32]) -> Vec<Socket> {
        let mut out = Vec::new();
        for pid in pids() {
            for f in fds(pid) {
                if f.proc_fdtype != libc::PROX_FDTYPE_SOCKET as u32 {
                    continue;
                }
                if let Some((addr, port)) = listening(pid, f.proc_fd) {
                    out.push(Socket {
                        addr,
                        port,
                        pid: pid as u32,
                        net: None,
                    });
                }
            }
        }
        out
    }
}

fn bsd_info(pid: u32) -> Option<libc::proc_bsdinfo> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = size_of::<libc::proc_bsdinfo>() as c_int;
    // SAFETY: the buffer is one `proc_bsdinfo`.
    let n = unsafe {
        libc::proc_pidinfo(
            pid as c_int,
            libc::PROC_PIDTBSDINFO,
            0,
            (&raw mut info).cast::<c_void>(),
            size,
        )
    };
    (n == size).then_some(info)
}

pub fn process(pid: u32) -> Option<Proc> {
    let info = bsd_info(pid)?;
    let mut name = [0u8; 256];
    // SAFETY: the buffer is as long as said.
    let len = unsafe { libc::proc_name(pid as c_int, name.as_mut_ptr().cast(), name.len() as u32) };
    let name = match len > 0 {
        true => String::from_utf8_lossy(&name[..len as usize]).into_owned(),
        // SAFETY: `pbi_comm` is NUL-terminated.
        false => unsafe { CStr::from_ptr(info.pbi_comm.as_ptr()) }
            .to_string_lossy()
            .into_owned(),
    };
    Some(Proc {
        ppid: info.pbi_ppid,
        pgid: info.pbi_pgid,
        name,
    })
}

/// When `pid` started (seconds and microseconds since the epoch), to tell a process from a reused
/// PID when SIP hides its environment in `KERN_PROCARGS2`.
pub fn process_start_time(pid: u32) -> Option<(u64, u64)> {
    let info = bsd_info(pid)?;
    Some((info.pbi_start_tvsec, info.pbi_start_tvusec))
}

/// The value of `name` in the process's environment (`KERN_PROCARGS2`: argc, the executable,
/// the arguments, then the environment, all NUL-terminated).
pub fn env_var(pid: u32, name: &str) -> Option<String> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as c_int];
    let mut len: libc::size_t = 0;
    // SAFETY: asks for the size only.
    let r = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if r != 0 || len < 4 {
        return None;
    }
    let mut buf = vec![0u8; len];
    // SAFETY: the buffer is `len` long.
    let r = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if r != 0 {
        return None;
    }
    buf.truncate(len);
    let argc = i32::from_ne_bytes(buf[..4].try_into().ok()?).max(0) as usize;
    let mut parts = buf[4..].split(|b| *b == 0);
    // The executable, then NUL padding, then `argc` arguments.
    parts.next()?;
    let mut env = parts
        .skip_while(|p| p.is_empty())
        .skip(argc)
        .take_while(|e| !e.is_empty());
    env.find_map(|e| {
        let e = std::str::from_utf8(e).ok()?;
        let (k, v) = e.split_once('=')?;
        (k == name).then(|| v.to_owned())
    })
}
