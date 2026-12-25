// SPDX-License-Identifier: AGPL-3.0-only

mod filter;

use std::{io, mem::MaybeUninit};

const ADDRESS_SPACE: libc::rlim_t = 256 * 1024 * 1024;
const CPU_SECONDS: libc::rlim_t = 3;
const WALL_SECONDS: libc::time_t = 5;

pub(super) fn enter_sandbox() -> io::Result<()> {
    // This is the standalone process, before unpacking any request or starting QuickJS.
    if unsafe { libc::geteuid() } == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "script worker must run as an unprivileged user",
        ));
    }
    require_pipe(0, libc::O_RDONLY)?;
    require_pipe(1, libc::O_WRONLY)?;
    close_descriptors()?;
    check(unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) })?;
    check(unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) })?;
    drop_capabilities()?;
    limit(libc::RLIMIT_AS, ADDRESS_SPACE)?;
    limit(libc::RLIMIT_CPU, CPU_SECONDS)?;
    limit(libc::RLIMIT_CORE, 0)?;
    limit(libc::RLIMIT_FSIZE, 0)?;
    limit(libc::RLIMIT_NOFILE, 2)?;
    arm_deadline()?;
    filter::install()
}

fn require_pipe(fd: libc::c_int, access: libc::c_int) -> io::Result<()> {
    let mut info = MaybeUninit::<libc::stat>::uninit();
    check(unsafe { libc::fstat(fd, info.as_mut_ptr()) })?;
    let info = unsafe { info.assume_init() };
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }
    if info.st_mode & libc::S_IFMT != libc::S_IFIFO || flags & libc::O_ACCMODE != access {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "script IPC requires one-way pipes",
        ));
    }
    Ok(())
}

fn close_descriptors() -> io::Result<()> {
    const UNSHARE: libc::c_uint = 1 << 1;
    // Do not fall back to scanning /proc or to the current RLIMIT_NOFILE.
    let result = unsafe { libc::syscall(libc::SYS_close_range, 2u32, u32::MAX, UNSHARE) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

fn drop_capabilities() -> io::Result<()> {
    #[repr(C)]
    struct Header {
        version: u32,
        pid: i32,
    }
    #[repr(C)]
    struct Sets {
        effective: u32,
        permitted: u32,
        inheritable: u32,
    }
    let header = Header {
        version: 0x2008_0522,
        pid: 0,
    };
    let sets = [const {
        Sets {
            effective: 0,
            permitted: 0,
            inheritable: 0,
        }
    }; 2];
    let result = unsafe { libc::syscall(libc::SYS_capset, &header, sets.as_ptr()) };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    check(unsafe {
        libc::prctl(
            libc::PR_CAP_AMBIENT,
            libc::PR_CAP_AMBIENT_CLEAR_ALL,
            0,
            0,
            0,
        )
    })
}

#[cfg(target_env = "gnu")]
type Resource = libc::__rlimit_resource_t;
#[cfg(not(target_env = "gnu"))]
type Resource = libc::c_int;

fn limit(resource: Resource, ceiling: libc::rlim_t) -> io::Result<()> {
    let mut limits = MaybeUninit::<libc::rlimit>::uninit();
    check(unsafe { libc::getrlimit(resource, limits.as_mut_ptr()) })?;
    let mut limits = unsafe { limits.assume_init() };
    limits.rlim_cur = limits.rlim_cur.min(ceiling);
    limits.rlim_max = limits.rlim_max.min(ceiling);
    check(unsafe { libc::setrlimit(resource, &limits) })
}

fn arm_deadline() -> io::Result<()> {
    let mut timer = MaybeUninit::<libc::timer_t>::uninit();
    let mut event: libc::sigevent = unsafe { std::mem::zeroed() };
    event.sigev_notify = libc::SIGEV_SIGNAL;
    event.sigev_signo = libc::SIGKILL;
    check(unsafe { libc::timer_create(libc::CLOCK_MONOTONIC, &mut event, timer.as_mut_ptr()) })?;
    let timer = unsafe { timer.assume_init() };
    let deadline = libc::itimerspec {
        it_interval: libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        },
        it_value: libc::timespec {
            tv_sec: WALL_SECONDS,
            tv_nsec: 0,
        },
    };
    // SIGKILL cannot be blocked or handled. The timer lasts until worker exit.
    check(unsafe { libc::timer_settime(timer, 0, &deadline, std::ptr::null_mut()) })
}

fn check(result: libc::c_int) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests;
