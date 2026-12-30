// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    fs::File,
    os::fd::IntoRawFd,
    process::{Command, Stdio},
};

fn denied(number: libc::c_long, args: [usize; 6]) {
    let [a, b, c, d, e, f] = args;
    let result = unsafe { libc::syscall(number, a, b, c, d, e, f) };
    assert_eq!(result, -1, "syscall {number}");
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM)
    );
}

#[test]
fn native_policy_closes_inheritance_and_denies_io() {
    const FIXTURE: &str = "NDMS_LINUX_SANDBOX_TEST_FIXTURE";
    const LISTENER: &str = "NDMS_LINUX_SANDBOX_TEST_LISTENER";
    if let Some(path) = std::env::var_os(FIXTURE) {
        let listener = std::env::var_os(LISTENER).is_some();
        let inherited = File::open(path).unwrap().into_raw_fd();
        assert!(inherited > 2);
        super::close_descriptors().unwrap();
        assert_eq!(unsafe { libc::fcntl(inherited, libc::F_GETFD) }, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::EBADF)
        );
        let mut deadline = super::enter_sandbox(listener).unwrap();
        assert_eq!(deadline.watch(true).is_ok(), listener);
        denied(
            libc::SYS_timer_settime,
            [deadline.0 as usize + 1, 0, 0, 0, 0, 0],
        );
        denied(
            libc::SYS_timer_settime,
            [deadline.0 as usize, 1, 0, 0, 0, 0],
        );
        denied(libc::SYS_timer_create, [0; 6]);
        denied(libc::SYS_timer_delete, [deadline.0 as usize, 0, 0, 0, 0, 0]);
        denied(
            libc::SYS_openat,
            [
                libc::AT_FDCWD as usize,
                c"/ndms-sandbox-file-probe".as_ptr() as usize,
                libc::O_RDONLY as usize,
                0,
                0,
                0,
            ],
        );
        denied(
            libc::SYS_socket,
            [
                libc::AF_INET as usize,
                libc::SOCK_STREAM as usize,
                0,
                0,
                0,
                0,
            ],
        );
        denied(libc::SYS_execve, [0; 6]);
        denied(libc::SYS_clone, [usize::MAX, 0, 0, 0, 0, 0]);
        denied(libc::SYS_memfd_create, [0; 6]);
        denied(libc::SYS_io_uring_setup, [0; 6]);
        denied(libc::SYS_futex, [0, libc::FUTEX_WAKE as usize, 0, 0, 0, 0]);
        denied(libc::SYS_kill, [0, 0, 0, 0, 0, 0]);
        denied(libc::SYS_write, [2, 0, 0, 0, 0, 0]);
        denied(libc::SYS_write, [0, 0, 0, 0, 0, 0]);
        denied(libc::SYS_read, [1, 0, 0, 0, 0, 0]);
        denied(
            libc::SYS_mmap,
            [
                0,
                4096,
                libc::PROT_EXEC as usize,
                (libc::MAP_ANONYMOUS | libc::MAP_PRIVATE) as usize,
                usize::MAX,
                0,
            ],
        );
        denied(
            libc::SYS_mmap,
            [
                0,
                4096,
                libc::PROT_READ as usize,
                libc::MAP_PRIVATE as usize,
                0,
                0,
            ],
        );
        denied(
            libc::SYS_mprotect,
            [0, 4096, libc::PROT_EXEC as usize, 0, 0, 0],
        );
        denied(
            libc::SYS_prctl,
            [libc::PR_SET_NO_NEW_PRIVS as usize, 0, 0, 0, 0, 0],
        );
        let mapping = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                super::ADDRESS_SPACE as usize + 4096,
                libc::PROT_NONE,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        assert_eq!(mapping, libc::MAP_FAILED);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ENOMEM)
        );
        unsafe { libc::_exit(0) }
    }
    let fixture = tempfile::NamedTempFile::new().unwrap();
    for listener in [false, true] {
        let mut command = Command::new(std::env::current_exe().unwrap());
        if listener {
            command.env(LISTENER, "1");
        }
        let result = command
            .env(FIXTURE, fixture.path())
            .stdin(Stdio::piped())
            .args([
                "--exact",
                "linux::tests::native_policy_closes_inheritance_and_denies_io",
                "--nocapture",
            ])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "listener {listener}: {} {} {}",
            result.status,
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }
}
