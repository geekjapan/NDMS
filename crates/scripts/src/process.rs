// SPDX-License-Identifier: AGPL-3.0-only

use std::io;
use std::io::Read;
#[cfg(not(windows))]
use std::io::Write;
use std::path::Path;
#[cfg(not(windows))]
use std::process::{Child, Command, Stdio};
#[cfg(not(windows))]
use std::thread;
#[cfg(not(windows))]
use std::time::{Duration, Instant};

use crate::ScriptError;
#[cfg(not(windows))]
use crate::wire::MAX_RESPONSE;
use crate::wire::{Failure, MAX_REQUEST, Outcome, Request};

#[cfg(windows)]
pub(crate) mod windows;

pub(crate) fn evaluate(
    executable: &Path,
    request: &Request,
    check: impl Fn() -> Result<(), ScriptError>,
) -> Result<Outcome<Failure>, ScriptError> {
    // The worker enforces the 50 ms event limit inside the interpreter.
    // Include sandbox startup and both pipe transfers in the outer watchdog.
    let timeout = crate::wire::WORKER_TIMEOUT;
    let request = serde_json::to_vec(request)?;
    if request.len() > MAX_REQUEST {
        return Err(ScriptError::Input("script request exceeds its size limit"));
    }
    #[cfg(windows)]
    let response = windows::run_worker(executable, &request, timeout, &check)?;
    #[cfg(not(windows))]
    let response = run_worker(executable, request, timeout, &check)?;
    check()?;
    // Tagged edits need the Value pass for arbitrary-precision JSON numbers.
    // Reject duplicate fields or lossy coercions before replaying the edits.
    let value: serde_json::Value = serde_json::from_slice(&response)?;
    let outcome: Outcome<Failure> = serde_json::from_value(value)?;
    if outcome.as_ref().is_ok_and(|out| !out.edits.is_empty())
        && serde_json::to_vec(&outcome)? != response
    {
        return Err(ScriptError::Input("inconsistent worker edit response"));
    }
    check()?;
    Ok(outcome)
}

#[cfg(not(windows))]
fn run_worker(
    executable: &Path,
    request: Vec<u8>,
    timeout: Duration,
    check: &impl Fn() -> Result<(), ScriptError>,
) -> Result<Vec<u8>, ScriptError> {
    let start = Instant::now();
    let mut child = Worker(
        Command::new(executable)
            .current_dir(executable.parent().unwrap())
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?,
    );
    let mut stdin = child.0.stdin.take().unwrap();
    let stdout = child.0.stdout.take().unwrap();
    thread::scope(|scope| {
        let write =
            thread::Builder::new().spawn_scoped(scope, move || stdin.write_all(&request))?;
        let read = match thread::Builder::new()
            .spawn_scoped(scope, move || read_bounded(stdout, MAX_RESPONSE))
        {
            Ok(read) => read,
            Err(error) => {
                child.0.kill().ok();
                return Err(error.into());
            }
        };
        let status = loop {
            if let Err(error) = check() {
                child.0.kill().ok();
                return Err(error);
            }
            if start.elapsed() >= timeout {
                child.0.kill().ok();
                return Err(ScriptError::Timeout);
            }
            match child.0.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => thread::sleep(Duration::from_millis(5)),
                Err(error) => {
                    child.0.kill().ok();
                    return Err(error.into());
                }
            }
        };
        if !status.success() {
            return Err(io::Error::other(format!("worker exited with {status}")).into());
        }
        write
            .join()
            .map_err(|_| io::Error::other("request writer panicked"))??;
        Ok(read
            .join()
            .map_err(|_| io::Error::other("response reader panicked"))??)
    })
}

pub(crate) fn probe_sandbox(executable: &Path) -> Result<(), ScriptError> {
    use crate::wire::RunMode;

    let request = Request {
        mode: RunMode::Inspect,
        source: "void 0;".into(),
        arguments: serde_json::json!({}),
        project: Default::default(),
        arrangement: Default::default(),
        new_track_ids: None,
        user_tools: Vec::new(),
    };
    match evaluate(executable, &request, || Ok(())) {
        Ok(Ok(output))
            if output.result.is_null()
                && output.edits.is_empty()
                && output.granted_edits.is_empty()
                && output.version_request.is_none()
                && output.history.is_none()
                && output.draft.is_none()
                && output.transport_action.is_none()
                && output.used_user_tools.is_none()
                && output.log.is_empty()
                && output.declaration.is_none()
                && output.listeners.is_empty()
                && output.stop_mode.is_none() =>
        {
            Ok(())
        }
        Err(error) => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("script sandbox probe failed: {error}"),
        )
        .into()),
        _ => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "invalid script sandbox probe response",
        )
        .into()),
    }
}

pub(crate) fn read_bounded(reader: impl Read, max: usize) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(max as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > max {
        return Err(io::Error::other("message exceeded its size limit"));
    }
    Ok(bytes)
}

#[cfg(not(windows))]
struct Worker(Child);

#[cfg(not(windows))]
impl Drop for Worker {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            self.0.kill().ok();
            self.0.wait().ok();
        }
    }
}

#[cfg(any(test, all(windows, feature = "worker")))]
fn read_windows_frame(mut input: impl Read) -> io::Result<Vec<u8>> {
    let mut length = [0; 4];
    input.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length) as usize;
    if length > MAX_REQUEST {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "script request exceeds its size limit",
        ));
    }
    let mut bytes = vec![0; length];
    input.read_exact(&mut bytes)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::read_windows_frame;

    #[test]
    fn windows_request_frame_requires_exactly_the_declared_payload() {
        let mut frame = &b"\x02\x00\x00\x00{}after"[..];
        assert_eq!(read_windows_frame(&mut frame).unwrap(), b"{}");
        assert_eq!(frame, b"after");
        assert_eq!(
            read_windows_frame(&b"\x03\x00\x00\x00{}"[..])
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof,
        );
        let oversized = (crate::wire::MAX_REQUEST as u32 + 1).to_le_bytes();
        assert_eq!(
            read_windows_frame(oversized.as_slice()).unwrap_err().kind(),
            io::ErrorKind::InvalidData,
        );
    }
}
