//! What the system takes away from the helper before it reads a word of the script, so that a hole in
//! QuickJS is not one in the Hub. Everywhere: no files but stdin and stdout, and rlimits for CPU,
//! memory, processes and files. Linux also: no new privileges and a seccomp filter that leaves reading,
//! writing, memory and the clock. There is no way to open anything then, so no landlock either.

use super::CPU;
use anyhow::{Context, Result};
use std::io::Error;

pub fn enter() -> Result<()> {
    std::env::set_current_dir("/")?;
    // SAFETY: the only thread. Dates are UTC on every Hub, and no time zone file is looked for.
    unsafe { std::env::set_var("TZ", "UTC") };
    close_files()?;
    // A second more than QuickJS gets, which stops by itself and says where. Then SIGXCPU.
    let cpu = CPU.as_secs() + 1;
    limit(libc::RLIMIT_CPU, cpu, cpu + 1)?;
    limit(libc::RLIMIT_CORE, 0, 0)?;
    limit(libc::RLIMIT_FSIZE, 0, 0)?;
    limit(libc::RLIMIT_NPROC, 0, 0)?;
    #[cfg(target_os = "linux")]
    linux::limit_space()?;
    // 0, 1 and 2 are open: no more.
    limit(libc::RLIMIT_NOFILE, 3, 3)?;
    #[cfg(target_os = "linux")]
    linux::filter_calls()?;
    Ok(())
}

/// glibc gives the kinds a type of their own.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
type Kind = libc::__rlimit_resource_t;
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
type Kind = libc::c_int;

fn limit(kind: Kind, soft: u64, hard: u64) -> Result<()> {
    let to = libc::rlimit {
        rlim_cur: soft,
        rlim_max: hard,
    };
    // SAFETY: `to` is a valid rlimit.
    if unsafe { libc::setrlimit(kind, &to) } != 0 {
        return Err(Error::last_os_error()).context("setrlimit");
    }
    Ok(())
}

/// Everything but stdin, stdout and stderr (`/dev/null`).
fn close_files() -> Result<()> {
    #[cfg(target_os = "linux")]
    // SAFETY: this process has nothing open that it uses. Linux 5.9; without it, one by one.
    if unsafe { libc::syscall(libc::SYS_close_range, 3, libc::c_uint::MAX, 0) } == 0 {
        return Ok(());
    }
    let open = std::fs::read_dir("/dev/fd").context("/dev/fd")?;
    let open: Vec<i32> = open
        .filter_map(|e| e.ok()?.file_name().to_str()?.parse().ok())
        .collect();
    for fd in open.into_iter().filter(|fd| *fd > 2) {
        // SAFETY: as above. The one of the listing is closed already: an error we don't need.
        unsafe { libc::close(fd) };
    }
    Ok(())
}

#[cfg(target_os = "linux")]
mod linux {
    use super::super::MEMORY_BYTES;
    use super::*;

    /// What the program itself takes, plus QuickJS's share, plus copies on their way in or out.
    pub fn limit_space() -> Result<()> {
        let now = std::fs::read_to_string("/proc/self/statm").ok();
        let pages = now.and_then(|s| s.split(' ').next()?.parse::<u64>().ok());
        // SAFETY: no arguments that could be wrong.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64;
        let own = pages.context("/proc/self/statm")? * page;
        let space = own + 3 * MEMORY_BYTES as u64;
        limit(libc::RLIMIT_AS, space, space)
    }

    pub fn filter_calls() -> Result<()> {
        // SAFETY: as documented, all arguments given.
        if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
            return Err(Error::last_os_error()).context("no_new_privs");
        }
        filter()
    }

    /// All the helper still needs. Anything else fails with EPERM, as if it weren't allowed.
    const CALLS: &[libc::c_long] = &[
        libc::SYS_read,
        libc::SYS_write,
        libc::SYS_brk,
        libc::SYS_mmap,
        libc::SYS_munmap,
        libc::SYS_mremap,
        libc::SYS_madvise,
        libc::SYS_futex,
        libc::SYS_clock_gettime,
        libc::SYS_gettimeofday,
        libc::SYS_getrandom,
        libc::SYS_rt_sigreturn,
        libc::SYS_exit,
        libc::SYS_exit_group,
    ];

    /// AUDIT_ARCH_*: the numbers above mean something else in a 32-bit call.
    #[cfg(target_arch = "x86_64")]
    const ARCH: u32 = 0xC000_003E;
    #[cfg(target_arch = "aarch64")]
    const ARCH: u32 = 0xC000_00B7;

    fn filter() -> Result<()> {
        use libc::{BPF_ABS, BPF_JEQ, BPF_JMP, BPF_K, BPF_LD, BPF_RET, BPF_W};
        let op = |code: u32, k: u32, jt: usize, jf: usize| libc::sock_filter {
            code: code as u16,
            jt: jt as u8,
            jf: jf as u8,
            k,
        };
        // Offsets in `seccomp_data`: the call's number at 0, the architecture at 4.
        let mut program = vec![
            op(BPF_LD | BPF_W | BPF_ABS, 4, 0, 0),
            op(BPF_JMP | BPF_JEQ | BPF_K, ARCH, 1, 0),
            op(BPF_RET | BPF_K, libc::SECCOMP_RET_KILL_PROCESS, 0, 0),
            op(BPF_LD | BPF_W | BPF_ABS, 0, 0, 0),
        ];
        for (i, call) in CALLS.iter().enumerate() {
            let to_allow = CALLS.len() - i;
            program.push(op(BPF_JMP | BPF_JEQ | BPF_K, *call as u32, to_allow, 0));
        }
        let refuse = libc::SECCOMP_RET_ERRNO | libc::EPERM as u32;
        program.push(op(BPF_RET | BPF_K, refuse, 0, 0));
        program.push(op(BPF_RET | BPF_K, libc::SECCOMP_RET_ALLOW, 0, 0));
        let program = libc::sock_fprog {
            len: program.len() as u16,
            filter: program.as_mut_ptr(),
        };
        let mode = libc::SECCOMP_MODE_FILTER;
        // SAFETY: `program` lives through the call, and the kernel copies it.
        if unsafe { libc::prctl(libc::PR_SET_SECCOMP, mode, &program) } != 0 {
            return Err(Error::last_os_error()).context("seccomp");
        }
        Ok(())
    }
}
