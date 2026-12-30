// SPDX-License-Identifier: AGPL-3.0-only

use std::io;

#[cfg(target_arch = "x86_64")]
const AUDIT_ARCH: u32 = 0xc000_003e;
#[cfg(target_arch = "aarch64")]
const AUDIT_ARCH: u32 = 0xc000_00b7;
const NR: u32 = 0;
const ARCH: u32 = 4;
const ARGS: u32 = 16;
const ALLOW: u32 = libc::SECCOMP_RET_ALLOW;
const DENY: u32 = libc::SECCOMP_RET_ERRNO | libc::EPERM as u32;

/// `timer` is the one timer that a listening worker may set again.
pub(super) fn install(timer: Option<libc::c_int>) -> io::Result<()> {
    let mut filter = program(timer);
    let descriptor = libc::sock_fprog {
        len: filter.len().try_into().expect("bounded syscall table"),
        filter: filter.as_mut_ptr(),
    };
    // TSYNC also rejects an unexpected incompatible thread state rather than
    // leaving part of the process unfiltered.
    let result = unsafe {
        libc::syscall(
            libc::SYS_seccomp,
            libc::SECCOMP_SET_MODE_FILTER,
            libc::SECCOMP_FILTER_FLAG_TSYNC,
            &descriptor,
        )
    };
    match result {
        0 => Ok(()),
        -1 => Err(io::Error::last_os_error()),
        _ => Err(io::Error::other(
            "could not enforce the script sandbox on every thread",
        )),
    }
}

fn program(timer: Option<libc::c_int>) -> Vec<libc::sock_filter> {
    let mut filter = vec![
        load(ARCH),
        equal(AUDIT_ARCH, 1, 0),
        verdict(libc::SECCOMP_RET_KILL_PROCESS),
        load(NR),
    ];
    rule(&mut filter, libc::SYS_read, &guard(arg(0), !0, 0));
    rule(&mut filter, libc::SYS_write, &guard(arg(0), !0, 1));

    // libc uses private wait/wake to initialize process-local runtime state.
    // Permit only those operations, which cannot address another process.
    let private_wait_or_wake = guard(arg(1), !1, libc::FUTEX_PRIVATE_FLAG as u32);
    let futex_op_high = guard(arg(1) + 4, !0, 0);
    rule(
        &mut filter,
        libc::SYS_futex,
        &[private_wait_or_wake, futex_op_high].concat(),
    );

    let memory = (libc::PROT_READ | libc::PROT_WRITE) as u32;
    let anonymous = (libc::MAP_PRIVATE | libc::MAP_ANONYMOUS) as u32;
    let no_reserve = libc::MAP_NORESERVE as u32;
    let flags = guard(arg(3), !no_reserve, anonymous);
    let protection = guard(arg(2), !memory, 0);
    let protection_high = guard(arg(2) + 4, !0, 0);
    let flags_high = guard(arg(3) + 4, !0, 0);
    rule(
        &mut filter,
        libc::SYS_mmap,
        &[protection, protection_high, flags, flags_high].concat(),
    );
    rule(
        &mut filter,
        libc::SYS_mprotect,
        &[protection, protection_high].concat(),
    );
    for syscall in [
        libc::SYS_brk,
        libc::SYS_munmap,
        libc::SYS_mremap,
        libc::SYS_madvise,
        libc::SYS_clock_gettime,
        libc::SYS_getrandom,
        libc::SYS_exit,
        libc::SYS_exit_group,
    ] {
        rule(&mut filter, syscall, &[]);
    }
    if let Some(timer) = timer {
        let own_timer = guard(arg(0), !0, timer as u32);
        let relative = guard(arg(1), !0, 0);
        rule(
            &mut filter,
            libc::SYS_timer_settime,
            &[own_timer, relative].concat(),
        );
    }
    filter.push(verdict(DENY));
    filter
}

const fn arg(index: u32) -> u32 {
    ARGS + 8 * index
}

fn rule(filter: &mut Vec<libc::sock_filter>, syscall: libc::c_long, guards: &[libc::sock_filter]) {
    let skip = (guards.len() + 1).try_into().expect("bounded guard");
    filter.push(equal(syscall as u32, 0, skip));
    filter.extend_from_slice(guards);
    filter.push(verdict(ALLOW));
}

fn guard(offset: u32, mask: u32, expected: u32) -> [libc::sock_filter; 4] {
    [
        load(offset),
        instruction(libc::BPF_ALU | libc::BPF_AND | libc::BPF_K, 0, 0, mask),
        equal(expected, 1, 0),
        verdict(DENY),
    ]
}

fn instruction(code: u32, jt: u8, jf: u8, value: u32) -> libc::sock_filter {
    libc::sock_filter {
        code: code as u16,
        jt,
        jf,
        k: value,
    }
}

fn load(offset: u32) -> libc::sock_filter {
    instruction(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, 0, 0, offset)
}

fn equal(value: u32, yes: u8, no: u8) -> libc::sock_filter {
    instruction(libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K, yes, no, value)
}

fn verdict(result: u32) -> libc::sock_filter {
    instruction(libc::BPF_RET | libc::BPF_K, 0, 0, result)
}
