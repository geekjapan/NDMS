// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(not(windows))]
use std::io;

#[cfg(not(windows))]
fn main() -> io::Result<()> {
    let listener = std::env::var_os(ndms_scripts::LISTENER_WORKER).is_some();
    let mut deadline = enter_sandbox(listener)?;
    let (input, output) = (io::stdin().lock(), io::stdout().lock());
    if listener {
        ndms_scripts::worker::serve_listener(input, output, |start| deadline.watch(start))
    } else {
        ndms_scripts::worker::serve(input, output)
    }
}

/// The host ends a run that does not answer. Only Linux also stops it from inside.
#[cfg(all(
    not(windows),
    not(all(
        target_os = "linux",
        target_pointer_width = "64",
        target_endian = "little",
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))
))]
struct Deadline;

#[cfg(all(
    not(windows),
    not(all(
        target_os = "linux",
        target_pointer_width = "64",
        target_endian = "little",
        any(target_arch = "aarch64", target_arch = "x86_64")
    ))
))]
impl Deadline {
    fn watch(&mut self, _start: bool) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(all(
    windows,
    not(any(
        all(
            target_arch = "x86_64",
            any(target_env = "msvc", all(target_env = "gnu", not(target_abi = "llvm")))
        ),
        all(target_arch = "aarch64", target_env = "msvc")
    ))
))]
fn main() -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "script sandbox unavailable on this platform",
    ))
}

#[cfg(target_os = "macos")]
fn enter_sandbox(_listener: bool) -> io::Result<Deadline> {
    use std::ffi::{c_char, c_int, c_void};

    #[derive(Clone, Copy, Default)]
    #[repr(C)]
    struct Descriptor {
        fd: i32,
        kind: u32,
    }

    unsafe extern "C" {
        fn proc_pidinfo(
            pid: c_int,
            flavor: c_int,
            arg: u64,
            buffer: *mut c_void,
            size: c_int,
        ) -> c_int;
        fn close(fd: c_int) -> c_int;
        fn sandbox_init(profile: *const c_char, flags: u64, error: *mut *mut c_char) -> c_int;
        fn sandbox_free_error(error: *mut c_char);
    }

    const PROC_PIDLISTFDS: c_int = 1;
    let mut descriptors = [Descriptor::default(); 1024];
    let capacity = std::mem::size_of_val(&descriptors);
    // libproc fills this buffer with the current process’s descriptor table.
    let length = unsafe {
        proc_pidinfo(
            std::process::id() as c_int,
            PROC_PIDLISTFDS,
            0,
            descriptors.as_mut_ptr().cast(),
            capacity as c_int,
        )
    };
    let length = usize::try_from(length).unwrap_or(0);
    let descriptor_size = std::mem::size_of::<Descriptor>();
    if length == 0 || length >= capacity || length % descriptor_size != 0 {
        return Err(io::Error::other(
            "could not enumerate inherited descriptors",
        ));
    }
    for descriptor in &descriptors[..length / descriptor_size] {
        if descriptor.fd > 2 && unsafe { close(descriptor.fd) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    let mut error = std::ptr::null_mut();
    // The profile is static and the diagnostic buffer, if returned, belongs to Seatbelt.
    let status = unsafe { sandbox_init(c"(version 1)(deny default)".as_ptr(), 0, &mut error) };
    if !error.is_null() {
        unsafe { sandbox_free_error(error) };
    }
    if status == 0 {
        Ok(Deadline)
    } else {
        Err(io::Error::other("could not enter the script sandbox"))
    }
}

#[cfg(all(
    target_os = "linux",
    target_pointer_width = "64",
    target_endian = "little",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
mod linux;

#[cfg(all(
    target_os = "linux",
    target_pointer_width = "64",
    target_endian = "little",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
use linux::enter_sandbox;

#[cfg(all(
    windows,
    any(
        all(
            target_arch = "x86_64",
            any(target_env = "msvc", all(target_env = "gnu", not(target_abi = "llvm")))
        ),
        all(target_arch = "aarch64", target_env = "msvc")
    )
))]
fn main() -> std::io::Result<()> {
    ndms_scripts::serve_windows_worker()
}

#[cfg(all(
    not(windows),
    not(any(
        target_os = "macos",
        all(
            target_os = "linux",
            target_pointer_width = "64",
            target_endian = "little",
            any(target_arch = "aarch64", target_arch = "x86_64")
        )
    ))
))]
fn enter_sandbox(_listener: bool) -> io::Result<Deadline> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "script sandbox unavailable on this platform",
    ))
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::fs::File;
    use std::net::TcpListener;
    use std::os::fd::IntoRawFd;
    use std::process::Command;

    #[test]
    fn native_sandbox_denies_io() {
        const TEST_FIXTURE: &str = "NDMS_SEATBELT_FIXTURE";
        if let Some(fixture) = std::env::var_os(TEST_FIXTURE) {
            let inherited = File::open(&fixture).unwrap().into_raw_fd();
            super::enter_sandbox(false).unwrap();
            unsafe extern "C" {
                fn fcntl(fd: i32, command: i32, ...) -> i32;
            }
            const F_GETFD: i32 = 1;
            assert_eq!(unsafe { fcntl(inherited, F_GETFD) }, -1);
            assert!(File::open(&fixture).is_err());
            assert!(TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).is_err());
            assert!(Command::new("/usr/bin/true").status().is_err());
            return;
        }
        let fixture = std::env::current_exe().unwrap();
        let result = Command::new(&fixture)
            .env(TEST_FIXTURE, &fixture)
            .args(["--exact", "tests::native_sandbox_denies_io"])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{} {}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }
}
