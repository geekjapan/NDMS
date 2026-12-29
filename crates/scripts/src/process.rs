// SPDX-License-Identifier: AGPL-3.0-only

use std::io;
use std::io::Read;
use std::io::Write;
use std::path::Path;
#[cfg(not(windows))]
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
#[cfg(not(windows))]
use std::sync::mpsc;
#[cfg(not(windows))]
use std::thread;
#[cfg(not(windows))]
use std::time::{Duration, Instant};

use crate::ScriptError;
#[cfg(not(windows))]
use crate::wire::MAX_RESPONSE;
use crate::wire::{Failure, MAX_REQUEST, Outcome, Request};

/// Set for a worker that answers a listening script's events until its pipe closes.
pub const LISTENER_WORKER: &str = "NDMS_SCRIPT_LISTENER";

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
    let request = encode(request)?;
    #[cfg(windows)]
    let response = windows::run_worker(executable, &request, timeout, &check)?;
    #[cfg(not(windows))]
    let response = run_worker(executable, request, timeout, &check)?;
    decode(&response, check)
}

fn encode(request: &Request) -> Result<Vec<u8>, ScriptError> {
    let request = serde_json::to_vec(request)?;
    if request.len() > MAX_REQUEST {
        return Err(ScriptError::Input("script request exceeds its size limit"));
    }
    Ok(request)
}

fn decode(
    response: &[u8],
    check: impl Fn() -> Result<(), ScriptError>,
) -> Result<Outcome<Failure>, ScriptError> {
    check()?;
    // Tagged edits need the Value pass for arbitrary-precision JSON numbers.
    // Reject duplicate fields or lossy coercions before replaying the edits.
    let value: serde_json::Value = serde_json::from_slice(response)?;
    let outcome: Outcome<Failure> = serde_json::from_value(value)?;
    if outcome.as_ref().is_ok_and(|out| !out.edits.is_empty())
        && serde_json::to_vec(&outcome)? != response
    {
        return Err(ScriptError::Input("inconsistent worker edit response"));
    }
    check()?;
    Ok(outcome)
}

/// The sandboxed worker of one listening script. It starts with the first event and ends with the
/// session, or after any reply that it did not finish.
#[derive(Default)]
pub(crate) struct ListenerWorker(Option<Listening>);

#[cfg(windows)]
use windows::Listening;

impl ListenerWorker {
    pub(crate) fn evaluate(
        &mut self,
        executable: &Path,
        request: &Request,
        check: impl Fn() -> Result<(), ScriptError>,
    ) -> Result<Outcome<Failure>, ScriptError> {
        let timeout = crate::wire::WORKER_TIMEOUT;
        let request = encode(request)?;
        check()?;
        if let Some(mut worker) = self.0.take() {
            match worker.exchange(&request, timeout, &check) {
                Ok(response) => {
                    self.0 = Some(worker);
                    return decode(&response, check);
                }
                // The system ended an idle worker. Nothing was applied, so ask a new one.
                Err(ScriptError::Host(_)) => check()?,
                Err(error) => return Err(error),
            }
        }
        let mut worker = Listening::launch(executable)?;
        let response = worker.exchange(&request, timeout, &check)?;
        self.0 = Some(worker);
        decode(&response, check)
    }
}

#[cfg(not(windows))]
struct Listening {
    child: Worker,
    input: ChildStdin,
    output: ChildStdout,
}

#[cfg(not(windows))]
impl Listening {
    fn launch(executable: &Path) -> Result<Self, ScriptError> {
        let mut child = Worker::launch(executable, true)?;
        let input = child.0.stdin.take().unwrap();
        let output = child.0.stdout.take().unwrap();
        Ok(Self {
            child,
            input,
            output,
        })
    }

    /// Any error leaves a partial message in a pipe. The caller drops the worker.
    fn exchange(
        &mut self,
        request: &[u8],
        timeout: Duration,
        check: &impl Fn() -> Result<(), ScriptError>,
    ) -> Result<Vec<u8>, ScriptError> {
        let start = Instant::now();
        let Self {
            child,
            input,
            output,
        } = self;
        let (send, receive) = mpsc::channel();
        thread::scope(|scope| {
            let wait = || {
                // A worker that stops reading also stops answering, so the reply reports both.
                thread::Builder::new()
                    .spawn_scoped(scope, move || write_frame(input, request).ok())?;
                thread::Builder::new().spawn_scoped(scope, move || {
                    send.send(read_frame(output, MAX_RESPONSE)).ok()
                })?;
                loop {
                    check()?;
                    if start.elapsed() >= timeout {
                        return Err(ScriptError::Timeout);
                    }
                    match receive.recv_timeout(Duration::from_millis(5)) {
                        Ok(reply) => {
                            return reply?
                                .ok_or_else(|| io::Error::other("the script worker ended").into());
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => {
                            return Err(io::Error::other("the script worker reply was lost").into());
                        }
                    }
                }
            };
            let response = wait();
            if response.is_err() {
                // Close both pipes so their threads end.
                child.0.kill().ok();
            }
            response
        })
    }
}

#[cfg(not(windows))]
fn run_worker(
    executable: &Path,
    request: Vec<u8>,
    timeout: Duration,
    check: &impl Fn() -> Result<(), ScriptError>,
) -> Result<Vec<u8>, ScriptError> {
    let start = Instant::now();
    let mut child = Worker::launch(executable, false)?;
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
impl Worker {
    fn launch(executable: &Path, listener: bool) -> io::Result<Self> {
        let mut command = Command::new(executable);
        command
            .current_dir(executable.parent().unwrap())
            .env_clear();
        if listener {
            command.env(LISTENER_WORKER, "1");
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map(Self)
    }
}

#[cfg(not(windows))]
impl Drop for Worker {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            self.0.kill().ok();
            self.0.wait().ok();
        }
    }
}

/// A message with its length in front. The end of the input before a message is not an error.
pub(crate) fn read_frame(mut input: impl Read, max: usize) -> io::Result<Option<Vec<u8>>> {
    let mut length = [0; 4];
    let mut read = 0;
    while read < length.len() {
        match input.read(&mut length[read..]) {
            Ok(0) if read == 0 => return Ok(None),
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(count) => read += count,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    let length = u32::from_le_bytes(length) as usize;
    if length > max {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "script message exceeds its size limit",
        ));
    }
    let mut bytes = vec![0; length];
    input.read_exact(&mut bytes)?;
    Ok(Some(bytes))
}

pub(crate) fn write_frame(mut output: impl Write, bytes: &[u8]) -> io::Result<()> {
    output.write_all(&(bytes.len() as u32).to_le_bytes())?;
    output.write_all(bytes)?;
    output.flush()
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::{read_frame, write_frame};
    use crate::wire::MAX_REQUEST;

    #[test]
    fn a_frame_requires_exactly_the_declared_payload() {
        let mut frame = &b"\x02\x00\x00\x00{}after"[..];
        assert_eq!(read_frame(&mut frame, MAX_REQUEST).unwrap().unwrap(), b"{}");
        assert_eq!(frame, b"after");
        for partial in [&b"\x03\x00\x00\x00{}"[..], b"\x03\x00"] {
            assert_eq!(
                read_frame(partial, MAX_REQUEST).unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof,
            );
        }
        let oversized = (MAX_REQUEST as u32 + 1).to_le_bytes();
        assert_eq!(
            read_frame(oversized.as_slice(), MAX_REQUEST)
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData,
        );
    }

    #[test]
    fn frames_follow_each_other_until_the_pipe_closes() {
        let mut pipe = Vec::new();
        for message in [&b"first"[..], b"", b"third"] {
            write_frame(&mut pipe, message).unwrap();
        }
        let mut input = pipe.as_slice();
        for message in [&b"first"[..], b"", b"third"] {
            assert_eq!(
                read_frame(&mut input, MAX_REQUEST).unwrap().unwrap(),
                message
            );
        }
        assert!(read_frame(&mut input, MAX_REQUEST).unwrap().is_none());
    }
}
