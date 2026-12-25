// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    io::{self, Read, Write},
    os::{fd::OwnedFd, unix::net::UnixStream},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use crate::{
    AudioBlock, ParameterEvent, PluginDescriptor, PluginError, PluginId, PluginInfo, PluginState,
    wire::{self, MAX_EVENTS, Reply, Request, WORKER_ARGUMENT},
};

/// Runs discovery in the scanner worker for the approved set only.
pub fn scan(worker: &Path, timeout: Duration) -> Result<Vec<PluginDescriptor>, PluginError> {
    let mut process = Worker::spawn(worker, timeout)?;
    let Reply::Catalog(catalog) = process.request(&Request::Scan)? else {
        return Err(PluginError::Protocol("expected a catalog"));
    };
    process.finish()?;
    Ok(catalog)
}

/// Opens the selected plugin in the separate scanner worker at 48 kHz to inspect it.
pub fn probe(worker: &Path, id: PluginId, timeout: Duration) -> Result<PluginInfo, PluginError> {
    let mut process = Worker::spawn(worker, timeout)?;
    let Reply::Info(info) = process.request(&Request::Probe { id })? else {
        return Err(PluginError::Protocol("expected plugin information"));
    };
    process.finish()?;
    Ok(info)
}

/// An isolated plugin instance. Methods block and allocate, so use a control or offline thread.
pub struct PluginHost {
    process: Worker,
    info: PluginInfo,
}

impl PluginHost {
    pub fn open(
        worker: &Path,
        id: PluginId,
        sample_rate: u32,
        timeout: Duration,
    ) -> Result<Self, PluginError> {
        let mut process = Worker::spawn(worker, timeout)?;
        let Reply::Info(info) = process.request(&Request::Open { id, sample_rate })? else {
            return Err(PluginError::Protocol("expected plugin information"));
        };
        if info.descriptor.id != id || info.sample_rate != sample_rate {
            return Err(PluginError::Protocol(
                "worker opened a different plugin or sample rate",
            ));
        }
        Ok(Self { process, info })
    }

    pub fn info(&self) -> &PluginInfo {
        &self.info
    }

    pub fn process(
        &mut self,
        input: &AudioBlock,
        events: &[ParameterEvent],
    ) -> Result<AudioBlock, PluginError> {
        if events.iter().any(|event| event.frame_offset != 0) {
            return Err(PluginError::InvalidRequest(
                "parameter changes require a block boundary",
            ));
        }
        if events.len() > MAX_EVENTS
            || events.iter().any(|event| !event.value.is_finite())
            || input.iter().flatten().any(|sample| !sample.is_finite())
        {
            return Err(PluginError::InvalidRequest(
                "invalid audio or parameter events",
            ));
        }
        let Reply::Audio(output) = self.process.request(&Request::Process {
            input: input.to_vec(),
            events: events.to_vec(),
        })?
        else {
            return Err(PluginError::Protocol("expected rendered audio"));
        };
        output
            .try_into()
            .map_err(|_| PluginError::Protocol("invalid output block size"))
    }

    pub fn parameter(&mut self, id: u32) -> Result<f32, PluginError> {
        let Reply::Parameter(value) = self.process.request(&Request::GetParameter { id })? else {
            return Err(PluginError::Protocol("expected a parameter value"));
        };
        Ok(value)
    }

    pub fn set_parameter(&mut self, id: u32, value: f32) -> Result<(), PluginError> {
        if !value.is_finite() {
            return Err(PluginError::InvalidRequest(
                "parameter value must be finite",
            ));
        }
        self.process
            .expect_done(&Request::SetParameter { id, value })
    }

    pub fn save_state(&mut self) -> Result<PluginState, PluginError> {
        let Reply::State(state) = self.process.request(&Request::SaveState)? else {
            return Err(PluginError::Protocol("expected plugin state"));
        };
        state.validate_for(self.info.descriptor.id)?;
        Ok(state)
    }

    pub fn restore_state(&mut self, state: &PluginState) -> Result<(), PluginError> {
        state.validate_for(self.info.descriptor.id)?;
        self.process
            .expect_done(&Request::RestoreState(state.clone()))
    }

    pub fn close(mut self) -> Result<(), PluginError> {
        self.process.expect_done(&Request::Close)?;
        self.process.finish()
    }
}

struct Worker {
    socket: UnixStream,
    child: Child,
    timeout: Duration,
}

impl Worker {
    fn spawn(executable: &Path, timeout: Duration) -> Result<Self, PluginError> {
        let executable = executable.canonicalize()?;
        Self::launch(Command::new(executable).arg(WORKER_ARGUMENT), timeout)
    }

    fn launch(command: &mut Command, timeout: Duration) -> Result<Self, PluginError> {
        if timeout.is_zero() || Instant::now().checked_add(timeout).is_none() {
            return Err(PluginError::InvalidRequest("invalid worker timeout"));
        }
        let (socket, worker_socket) = UnixStream::pair()?;
        let stdin = Stdio::from(OwnedFd::from(worker_socket.try_clone()?));
        let stdout = Stdio::from(OwnedFd::from(worker_socket));
        let child = command
            .env_clear()
            .current_dir("/")
            .stdin(stdin)
            .stdout(stdout)
            .stderr(Stdio::null())
            .spawn()?;
        // Command retains owned descriptors for future spawns.
        command.stdin(Stdio::null()).stdout(Stdio::null());
        Ok(Self {
            socket,
            child,
            timeout,
        })
    }

    fn request(&mut self, request: &Request) -> Result<Reply, PluginError> {
        let mut socket = DeadlineSocket {
            io: &mut self.socket,
            deadline: Instant::now() + self.timeout,
        };
        let result = wire::write(&mut socket, request).and_then(|()| wire::read(&mut socket));
        match result {
            Ok(Some(Reply::Error(message))) => {
                self.finish()?;
                Err(PluginError::Worker(message))
            }
            Ok(Some(reply)) => Ok(reply),
            Err(PluginError::Io(ref error))
                if matches!(
                    error.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                self.terminate();
                Err(PluginError::Timeout)
            }
            Ok(None) => self.disconnected(PluginError::Protocol("worker closed the connection")),
            Err(error) => self.disconnected(error),
        }
    }

    fn expect_done(&mut self, request: &Request) -> Result<(), PluginError> {
        match self.request(request)? {
            Reply::Done => Ok(()),
            _ => Err(PluginError::Protocol("expected completion")),
        }
    }

    fn finish(&mut self) -> Result<(), PluginError> {
        let deadline = Instant::now() + self.timeout;
        loop {
            if let Some(status) = self.child.try_wait()? {
                return if status.success() {
                    Ok(())
                } else {
                    Err(PluginError::WorkerExit(status))
                };
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.terminate();
                return Err(PluginError::Timeout);
            }
            thread::sleep(remaining.min(Duration::from_millis(2)));
        }
    }

    fn disconnected(&mut self, error: PluginError) -> Result<Reply, PluginError> {
        // EOF may arrive before waitpid can observe the exit status.
        match self.finish() {
            Err(PluginError::WorkerExit(status)) => Err(PluginError::WorkerExit(status)),
            _ => Err(error),
        }
    }

    fn terminate(&mut self) {
        if matches!(self.child.try_wait(), Ok(None) | Err(_)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.terminate();
    }
}

struct DeadlineSocket<'a> {
    io: &'a mut UnixStream,
    deadline: Instant,
}

impl DeadlineSocket<'_> {
    fn remaining(&self) -> io::Result<Duration> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(remaining)
    }
}

impl Read for DeadlineSocket<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.io.set_read_timeout(Some(self.remaining()?))?;
        self.io.read(bytes)
    }
}

impl Write for DeadlineSocket<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.io.set_write_timeout(Some(self.remaining()?))?;
        self.io.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.io.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unresponsive_worker_is_terminated_and_reaped() {
        let mut sleeper = Command::new("/bin/sleep");
        let mut worker = Worker::launch(sleeper.arg("30"), Duration::from_millis(120)).unwrap();
        assert!(matches!(
            worker.request(&Request::Scan),
            Err(PluginError::Timeout)
        ));
        assert!(!worker.child.try_wait().unwrap().unwrap().success());
    }

    #[test]
    fn worker_failure_is_reported() {
        let mut failure = Command::new("/bin/sh");
        let mut worker =
            Worker::launch(failure.args(["-c", "exit 17"]), Duration::from_secs(1)).unwrap();
        assert!(matches!(
            worker.request(&Request::Scan),
            Err(PluginError::WorkerExit(status)) if status.code() == Some(17)
        ));
    }
}
