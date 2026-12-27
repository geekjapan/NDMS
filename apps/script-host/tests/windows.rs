// SPDX-License-Identifier: AGPL-3.0-only

#![cfg(windows)]

use std::{
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[test]
fn worker_refuses_before_reading_script_input() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ndms-script-host"))
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() >= Duration::from_secs(5) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("unsupported script worker waited for input");
        }
        // Leave the pipe open with no bytes available until the worker exits.
        thread::sleep(Duration::from_millis(10));
    }
    let result = child.wait_with_output().unwrap();
    assert!(!result.status.success());
    assert!(result.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&result.stderr)
            .contains("script sandbox unavailable on this platform")
    );
}

#[cfg(any(
    all(
        target_arch = "x86_64",
        any(target_env = "msvc", all(target_env = "gnu", not(target_abi = "llvm")))
    ),
    all(target_arch = "aarch64", target_env = "msvc")
))]
mod launcher {
    use ndms_scripts::{Cancellation, ScriptError, ScriptHost};

    fn host() -> ScriptHost {
        let path = std::fs::canonicalize(env!("CARGO_BIN_EXE_ndms-script-host")).unwrap();
        ScriptHost::new(&path).unwrap()
    }

    #[test]
    #[ignore = "requires a Wine prefix"]
    fn wine_declines_before_starting_a_script_worker() {
        let Err(ScriptError::Host(error)) = host().verify_sandbox() else {
            panic!("expected Wine to reject LPAC launch");
        };
        assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
        assert!(
            error
                .to_string()
                .contains("native Windows LPAC is required")
        );
    }

    #[test]
    #[ignore = "requires native Windows with LPAC and an executable accessible to AppContainers"]
    fn native_worker_probes_and_checks_a_script() {
        let host = host();
        host.verify_sandbox().unwrap();
        host.check_javascript("const value = 40 + 2;".into(), &Cancellation::default())
            .unwrap();
    }
}
