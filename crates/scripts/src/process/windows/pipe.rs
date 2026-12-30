// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    ffi::OsStr,
    io,
    os::windows::io::{AsRawHandle, OwnedHandle},
    ptr::{null, null_mut},
};

use windows_sys::Win32::{
    Foundation::{
        ERROR_BROKEN_PIPE, ERROR_IO_INCOMPLETE, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE,
        HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, OPEN_EXISTING,
        PIPE_ACCESS_INBOUND, PIPE_ACCESS_OUTBOUND, ReadFile, SECURITY_IDENTIFICATION,
        SECURITY_SQOS_PRESENT, WriteFile,
    },
    System::{
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        Pipes::{CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_REJECT_REMOTE_CLIENTS},
        Threading::{CreateEventW, WaitForSingleObject},
    },
};

use super::{POLL_MS, checked, owned, wide};
use crate::ScriptError;

pub(super) struct Pipe(OwnedHandle);

impl Pipe {
    pub(super) fn pair(parent_reads: bool) -> io::Result<(Self, OwnedHandle)> {
        let name = wide(OsStr::new(&format!(
            r"\\.\pipe\ndms-script-{}",
            uuid::Uuid::new_v4()
        )));
        let (server_access, client_access) = if parent_reads {
            (PIPE_ACCESS_INBOUND, GENERIC_WRITE)
        } else {
            (PIPE_ACCESS_OUTBOUND, GENERIC_READ)
        };
        // SAFETY: the NUL-terminated name identifies a new local, single-instance pipe.
        let server = unsafe {
            owned(CreateNamedPipeW(
                name.as_ptr(),
                server_access | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_REJECT_REMOTE_CLIENTS,
                1,
                65536,
                65536,
                0,
                null(),
            ))
        }?;
        // SAFETY: open only this pipe and disallow impersonation by its server.
        let client = unsafe {
            owned(CreateFileW(
                name.as_ptr(),
                client_access,
                0,
                null(),
                OPEN_EXISTING,
                SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                null_mut(),
            ))
        }?;
        let mut pid = 0;
        // SAFETY: the connected server is live and PID storage is writable.
        checked(unsafe { GetNamedPipeClientProcessId(server.as_raw_handle(), &mut pid) })?;
        if pid != std::process::id() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "unexpected script pipe peer",
            ));
        }
        Ok((Self(server), client))
    }

    pub(super) fn write_all(
        &self,
        mut bytes: &[u8],
        check: &impl Fn() -> Result<(), ScriptError>,
        terminate: &dyn Fn(),
    ) -> Result<(), ScriptError> {
        while !bytes.is_empty() {
            // SAFETY: the buffer remains live until the overlapped operation completes.
            let sent = self.transfer(check, terminate, |pipe, op| unsafe {
                WriteFile(pipe, bytes.as_ptr(), bytes.len() as u32, null_mut(), op)
            })?;
            if sent == 0 {
                return Err(io::Error::from(io::ErrorKind::WriteZero).into());
            }
            bytes = &bytes[sent..];
        }
        Ok(())
    }

    pub(super) fn read_bounded(
        &self,
        max: usize,
        check: &impl Fn() -> Result<(), ScriptError>,
        terminate: &dyn Fn(),
    ) -> Result<Vec<u8>, ScriptError> {
        let mut bytes = Vec::new();
        let mut buffer = [0u8; 8192];
        loop {
            let data = buffer.as_mut_ptr();
            let capacity = buffer.len() as u32;
            // SAFETY: the buffer remains exclusive until the transfer guard is disarmed or dropped.
            let received = self.transfer(check, terminate, |pipe, op| unsafe {
                ReadFile(pipe, data, capacity, null_mut(), op)
            });
            match received {
                Ok(0) => return Ok(bytes),
                Err(ScriptError::Host(error))
                    if error.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) =>
                {
                    return Ok(bytes);
                }
                Ok(count) => bytes.extend_from_slice(&buffer[..count]),
                Err(error) => return Err(error),
            }
            if bytes.len() > max {
                return Err(io::Error::other("message exceeded its size limit").into());
            }
        }
    }

    /// One message with its length in front. The pipe stays open for the next.
    pub(super) fn read_frame(
        &self,
        max: usize,
        check: &impl Fn() -> Result<(), ScriptError>,
        terminate: &dyn Fn(),
    ) -> Result<Vec<u8>, ScriptError> {
        let mut length = [0u8; 4];
        self.read_exact(&mut length, check, terminate)?;
        let length = u32::from_le_bytes(length) as usize;
        if length > max {
            return Err(io::Error::other("message exceeded its size limit").into());
        }
        let mut bytes = vec![0; length];
        self.read_exact(&mut bytes, check, terminate)?;
        Ok(bytes)
    }

    fn read_exact(
        &self,
        mut buffer: &mut [u8],
        check: &impl Fn() -> Result<(), ScriptError>,
        terminate: &dyn Fn(),
    ) -> Result<(), ScriptError> {
        while !buffer.is_empty() {
            let data = buffer.as_mut_ptr();
            let capacity = buffer.len() as u32;
            // SAFETY: the buffer remains exclusive until the transfer guard is disarmed or dropped.
            let received = self.transfer(check, terminate, |pipe, op| unsafe {
                ReadFile(pipe, data, capacity, null_mut(), op)
            })?;
            if received == 0 {
                return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
            }
            buffer = &mut buffer[received..];
        }
        Ok(())
    }

    fn transfer(
        &self,
        check: &impl Fn() -> Result<(), ScriptError>,
        terminate: &dyn Fn(),
        begin: impl FnOnce(HANDLE, *mut OVERLAPPED) -> i32,
    ) -> Result<usize, ScriptError> {
        check()?;
        // SAFETY: creates an unnamed, non-inheritable manual-reset event.
        let event = unsafe { owned(CreateEventW(null(), 1, 0, null())) }?;
        let pipe = self.0.as_raw_handle();
        let mut operation = OVERLAPPED {
            hEvent: event.as_raw_handle(),
            ..OVERLAPPED::default()
        };
        let operation = &raw mut operation;
        let mut pending = PendingTransfer {
            pipe,
            operation,
            terminate,
            armed: true,
        };
        if begin(pipe, operation) == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                pending.armed = false;
                return Err(error.into());
            }
            loop {
                check()?;
                // SAFETY: the transfer event remains live until the operation completes.
                match unsafe { WaitForSingleObject(event.as_raw_handle(), POLL_MS) } {
                    WAIT_TIMEOUT => continue,
                    WAIT_OBJECT_0 => break,
                    _ => return Err(io::Error::last_os_error().into()),
                }
            }
        }
        let mut count = 0;
        // SAFETY: the operation, output buffer and event remain live through the call.
        let result = checked(unsafe { GetOverlappedResult(pipe, operation, &mut count, 0) });
        pending.armed = matches!(&result, Err(error)
            if error.raw_os_error() == Some(ERROR_IO_INCOMPLETE as i32));
        result?;
        Ok(count as usize)
    }
}

struct PendingTransfer<'a> {
    pipe: HANDLE,
    operation: *mut OVERLAPPED,
    terminate: &'a dyn Fn(),
    armed: bool,
}

impl Drop for PendingTransfer<'_> {
    fn drop(&mut self) {
        if self.armed {
            (self.terminate)();
            let mut count = 0;
            // SAFETY: this guard drops before the operation, event and borrowed buffer.
            // Cancellation is asynchronous, so wait for completion even if it raced with cancellation.
            unsafe {
                CancelIoEx(self.pipe, self.operation);
                GetOverlappedResult(self.pipe, self.operation, &mut count, 1);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::Cell,
        panic::{AssertUnwindSafe, catch_unwind},
        time::{Duration, Instant},
    };

    use super::*;

    #[test]
    fn pending_read_timeout_is_preserved_when_shutdown_closes_the_pipe() {
        let (server, peer) = Pipe::pair(true).unwrap();
        let peer = Cell::new(Some(peer));
        let polling = Cell::new(false);
        let result = server.read_bounded(
            1,
            &|| {
                if polling.replace(true) {
                    return Err(ScriptError::Timeout);
                }
                Ok(())
            },
            &|| drop(peer.take()),
        );

        assert!(
            peer.take().is_none(),
            "timeout did not shut down the pipe peer"
        );
        assert!(matches!(result, Err(ScriptError::Timeout)));
    }

    #[test]
    fn frames_are_read_one_at_a_time_from_an_open_pipe() {
        let (server, peer) = Pipe::pair(true).unwrap();
        let mut bytes = Vec::new();
        for message in [&b"first"[..], b"", b"third"] {
            crate::process::write_frame(&mut bytes, message).unwrap();
        }
        let mut written = 0;
        // SAFETY: the peer is a synchronous writer and its buffer is live.
        checked(unsafe {
            WriteFile(
                peer.as_raw_handle(),
                bytes.as_ptr(),
                bytes.len() as u32,
                &mut written,
                null_mut(),
            )
        })
        .unwrap();
        for message in [&b"first"[..], b"", b"third"] {
            let frame = server.read_frame(8, &|| Ok(()), &|| panic!("read frame"));
            assert_eq!(frame.unwrap(), message);
        }
        drop(peer);
        assert!(server.read_frame(8, &|| Ok(()), &|| {}).is_err());
    }

    #[test]
    fn check_panic_leaves_pipe_ready_for_the_next_read() {
        let (server, peer) = Pipe::pair(true).unwrap();
        let started = Cell::new(false);
        let terminated = Cell::new(false);
        let result = catch_unwind(AssertUnwindSafe(|| {
            server.read_bounded(
                1,
                &|| {
                    assert!(!started.replace(true), "pending read check");
                    Ok(())
                },
                &|| terminated.set(true),
            )
        }));
        assert!(
            result.is_err(),
            "pending read must reach the panicking check"
        );

        assert!(terminated.get(), "panic did not request peer shutdown");

        let byte = b"x";
        let mut written = 0;
        // SAFETY: the peer is a synchronous writer and its buffer is live.
        checked(unsafe {
            WriteFile(
                peer.as_raw_handle(),
                byte.as_ptr(),
                1,
                &mut written,
                null_mut(),
            )
        })
        .unwrap();
        assert_eq!(written, 1);
        drop(peer);

        let deadline = Instant::now() + Duration::from_secs(2);
        let bytes = server
            .read_bounded(
                1,
                &|| {
                    if Instant::now() >= deadline {
                        Err(ScriptError::Timeout)
                    } else {
                        Ok(())
                    }
                },
                &|| panic!("completed pipe read requested peer shutdown"),
            )
            .unwrap();
        assert_eq!(bytes, byte);
    }
}
