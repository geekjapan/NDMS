// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    ffi::{OsStr, OsString},
    io::{self, Read, Write},
    mem::{size_of, size_of_val},
    os::windows::{
        io::{AsRawHandle, OwnedHandle},
        process::ExitStatusExt,
    },
    path::Path,
    process::{Command, ExitStatus},
    ptr::{null, null_mut},
};

use windows_sys::Win32::{
    Foundation::{
        ERROR_BROKEN_PIPE, ERROR_INSUFFICIENT_BUFFER, ERROR_IO_PENDING, GENERIC_READ,
        GENERIC_WRITE, HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation, WAIT_OBJECT_0,
        WAIT_TIMEOUT,
    },
    Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING, PIPE_ACCESS_INBOUND, PIPE_ACCESS_OUTBOUND, ReadFile,
        SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
    },
    System::{
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject, TerminateJobObject,
        },
        Pipes::{CreateNamedPipeW, GetNamedPipeClientProcessId, PIPE_REJECT_REMOTE_CLIENTS},
        Threading::{
            CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateEventW,
            CreateProcessW, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
            GetExitCodeProcess, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, ResetEvent, ResumeThread,
            STARTF_USESTDHANDLES, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute,
            WaitForSingleObject,
        },
    },
};

use super::Deadline;
use crate::windows_support::{PrivateAttributes, checked, owned, random_name, wide};

pub(super) struct Pipe {
    input: OwnedHandle,
    output: OwnedHandle,
    event: OwnedHandle,
    job: OwnedHandle,
}

impl Pipe {
    pub(super) fn launch(command: &Command) -> io::Result<(Self, Process)> {
        let (output, stdin) = pipe_pair(false)?;
        let (input, stdout) = pipe_pair(true)?;
        // SAFETY: null creates an unnamed, non-inheritable manual-reset event.
        let event = unsafe { owned(CreateEventW(null(), 1, 0, null())) }?;
        // SAFETY: null creates an unnamed, non-inheritable job.
        let job = unsafe { owned(CreateJobObjectW(null(), null())) }?;
        let mut job_info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        job_info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: the kernel reads a complete initialized job information structure.
        checked(unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const job_info).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        })?;
        let child = Process::launch(command, &stdin, &stdout, &job)?;
        Ok((
            Self {
                input,
                output,
                event,
                job,
            },
            child,
        ))
    }

    pub(super) fn terminate(&self) {
        // SAFETY: the job remains open and contains only the worker tree.
        unsafe { TerminateJobObject(self.job.as_raw_handle(), 1) };
    }

    pub(super) fn deadline<'a>(&'a mut self, deadline: Deadline<'a>) -> DeadlinePipe<'a> {
        DeadlinePipe {
            pipe: self,
            deadline,
        }
    }
}

pub(super) struct Process {
    handle: OwnedHandle,
    id: u32,
}

impl Process {
    fn launch(
        command: &Command,
        stdin: &OwnedHandle,
        stdout: &OwnedHandle,
        job: &OwnedHandle,
    ) -> io::Result<Self> {
        let executable = Path::new(command.get_program());
        let work_dir = executable.parent().ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "worker path lacks a parent")
        })?;
        // Both production and the timeout fixture take at most one known literal argument.
        let mut args = command.get_args();
        let argument = args.next();
        if args.next().is_some() || argument.is_some_and(|arg| arg != crate::wire::WORKER_ARGUMENT)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unexpected worker argument",
            ));
        }
        let mut line = OsString::from("\"");
        line.push(executable.as_os_str());
        line.push("\"");
        if let Some(argument) = argument {
            line.push(" ");
            line.push(argument);
        }
        let mut line = wide(&line);
        let executable = wide(executable.as_os_str());
        let work_dir = wide(work_dir.as_os_str());
        let null_device = wide(OsStr::new("NUL"));
        // SAFETY: NUL is the Windows null device. stderr never exposes the wire stream.
        let stderr = unsafe {
            owned(CreateFileW(
                null_device.as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null(),
                OPEN_EXISTING,
                0,
                null_mut(),
            ))
        }?;
        let handles = [
            stdin.as_raw_handle(),
            stdout.as_raw_handle(),
            stderr.as_raw_handle(),
        ];
        for &handle in &handles {
            // SAFETY: the attribute list below admits only these owned handles.
            checked(unsafe {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT)
            })?;
        }
        let mut attributes = ChildAttributes::new(&handles)?;
        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        [
            startup.StartupInfo.hStdInput,
            startup.StartupInfo.hStdOutput,
            startup.StartupInfo.hStdError,
        ] = handles;
        startup.lpAttributeList = attributes.as_mut_ptr();
        let mut info = PROCESS_INFORMATION::default();
        let empty_environment = [0u16; 2];
        // SAFETY: the executable is explicit, inputs are NUL-terminated, and startup
        // attributes, command buffer and output info remain live for process creation.
        checked(unsafe {
            CreateProcessW(
                executable.as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                1,
                CREATE_NO_WINDOW
                    | CREATE_SUSPENDED
                    | CREATE_UNICODE_ENVIRONMENT
                    | EXTENDED_STARTUPINFO_PRESENT,
                empty_environment.as_ptr().cast(),
                work_dir.as_ptr(),
                &startup.StartupInfo,
                &mut info,
            )
        })?;
        // SAFETY: successful creation returned handles uniquely owned by the caller.
        let process = Self {
            handle: unsafe { owned(info.hProcess) }?,
            id: info.dwProcessId,
        };
        let thread = unsafe { owned(info.hThread) }?;
        // SAFETY: user code cannot run until this suspended process belongs to the job.
        let assigned = checked(unsafe {
            AssignProcessToJobObject(job.as_raw_handle(), process.handle.as_raw_handle())
        });
        if let Err(error) = assigned {
            let _ = process.kill();
            return Err(error);
        }
        // SAFETY: the thread is the primary user thread of our one suspended process.
        if unsafe { ResumeThread(thread.as_raw_handle()) } != 1 {
            let _ = process.kill();
            return Err(io::Error::other("could not resume isolated plugin worker"));
        }
        Ok(process)
    }

    pub(super) fn id(&self) -> u32 {
        self.id
    }

    pub(super) fn try_wait(&self) -> io::Result<Option<ExitStatus>> {
        self.status(0)
    }

    pub(super) fn wait(&self) -> io::Result<ExitStatus> {
        self.status(2_000)?
            .ok_or_else(|| io::ErrorKind::TimedOut.into())
    }

    fn status(&self, milliseconds: u32) -> io::Result<Option<ExitStatus>> {
        let handle = self.handle.as_raw_handle();
        // SAFETY: this is the owned worker process handle.
        match unsafe { WaitForSingleObject(handle, milliseconds) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_OBJECT_0 => {
                let mut code = 0;
                // SAFETY: the worker already exited and the output is writable.
                checked(unsafe { GetExitCodeProcess(handle, &mut code) })?;
                Ok(Some(ExitStatus::from_raw(code)))
            }
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub(super) fn kill(&self) -> io::Result<()> {
        // SAFETY: handle is exclusively the worker process.
        checked(unsafe { TerminateProcess(self.handle.as_raw_handle(), 1) })
    }
}

struct ChildAttributes(Vec<usize>);

impl ChildAttributes {
    fn new(handles: &[HANDLE; 3]) -> io::Result<Self> {
        let mut size = 0;
        // SAFETY: documented null sizing call.
        unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size) };
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32)
            || !(1..=8192).contains(&size)
        {
            return Err(error);
        }
        let mut buffer = vec![0usize; size.div_ceil(size_of::<usize>())];
        // SAFETY: pointer-aligned buffer has the size requested by the API.
        checked(unsafe {
            InitializeProcThreadAttributeList(buffer.as_mut_ptr().cast(), 1, 0, &mut size)
        })?;
        let mut attributes = Self(buffer);
        // SAFETY: both the attribute list and handle array remain live through CreateProcessW.
        checked(unsafe {
            UpdateProcThreadAttribute(
                attributes.as_mut_ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                size_of_val(handles),
                null_mut(),
                null(),
            )
        })?;
        Ok(attributes)
    }

    fn as_mut_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }
}

impl Drop for ChildAttributes {
    fn drop(&mut self) {
        // SAFETY: initialization succeeded and the backing memory still belongs to self.
        unsafe { DeleteProcThreadAttributeList(self.as_mut_ptr()) };
    }
}

fn pipe_pair(parent_reads: bool) -> io::Result<(OwnedHandle, OwnedHandle)> {
    let name = random_name(r"\\.\pipe\ndms-plugin-")?;
    let name = wide(std::ffi::OsStr::new(&name));
    let security = PrivateAttributes::new(false)?;
    let (server_access, client_access) = if parent_reads {
        (PIPE_ACCESS_INBOUND, GENERIC_WRITE)
    } else {
        (PIPE_ACCESS_OUTBOUND, GENERIC_READ)
    };
    // SAFETY: names are local and NUL-terminated. Only one private endpoint can connect.
    let server = unsafe {
        owned(CreateNamedPipeW(
            name.as_ptr(),
            server_access | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_REJECT_REMOTE_CLIENTS,
            1,
            65_536,
            65_536,
            0,
            &security.attributes,
        ))
    }?;
    // SAFETY: we open the peer before spawning, with no impersonation or inheritance.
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
    // SAFETY: pid is writable and the connected server handle remains live.
    checked(unsafe { GetNamedPipeClientProcessId(server.as_raw_handle(), &mut pid) })?;
    if pid != std::process::id() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "unexpected pipe peer",
        ));
    }
    Ok((server, client))
}

pub(super) struct DeadlinePipe<'a> {
    pipe: &'a mut Pipe,
    deadline: Deadline<'a>,
}

impl DeadlinePipe<'_> {
    fn transfer(
        &mut self,
        pipe: HANDLE,
        start: impl FnOnce(*mut OVERLAPPED) -> i32,
    ) -> io::Result<usize> {
        self.deadline.remaining()?;
        let event = self.pipe.event.as_raw_handle();
        // SAFETY: one transfer at a time; no prior operation still uses this event.
        checked(unsafe { ResetEvent(event) })?;
        let mut op = OVERLAPPED {
            hEvent: event,
            ..OVERLAPPED::default()
        };
        let mut transferred = 0;
        if start(&mut op) == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
                return Err(error);
            }
            let waited = loop {
                let millis = match self.deadline.remaining() {
                    Ok(left) => left.as_millis().saturating_add(1),
                    Err(error) => break Err(error),
                };
                let millis = millis.min(u128::from(u32::MAX - 1)) as u32;
                // SAFETY: op and the transfer buffer remain valid while the local I/O is outstanding.
                match unsafe { WaitForSingleObject(event, millis) } {
                    WAIT_OBJECT_0 => break Ok(()),
                    WAIT_TIMEOUT => {}
                    _ => break Err(io::Error::last_os_error()),
                }
            };
            if let Err(error) = waited {
                // SAFETY: cancel this local pipe operation and reap its completion before
                // letting the OS-visible op or the caller's buffer go out of scope.
                unsafe {
                    CancelIoEx(pipe, &op);
                    GetOverlappedResult(pipe, &op, &mut transferred, 1);
                }
                return Err(error);
            }
        }
        // SAFETY: completed operation, all handles and output pointers remain live.
        checked(unsafe { GetOverlappedResult(pipe, &op, &mut transferred, 0) })?;
        Ok(transferred as usize)
    }
}

impl Read for DeadlinePipe<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let pipe = self.pipe.input.as_raw_handle();
        let size = buffer.len().min(u32::MAX as usize) as u32;
        // SAFETY: the buffer is held exclusively until transfer has completed or been canceled.
        match self.transfer(pipe, |op| unsafe {
            ReadFile(pipe, buffer.as_mut_ptr(), size, null_mut(), op)
        }) {
            Err(error) if error.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) => Ok(0),
            result => result,
        }
    }
}

impl Write for DeadlinePipe<'_> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        let pipe = self.pipe.output.as_raw_handle();
        let size = buffer.len().min(u32::MAX as usize) as u32;
        // SAFETY: buffer remains valid until transfer has completed or been canceled.
        self.transfer(pipe, |op| unsafe {
            WriteFile(pipe, buffer.as_ptr(), size, null_mut(), op)
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        // A completed byte-mode pipe write is visible to the peer. FlushFileBuffers waits
        // for peer consumption, which would add an unbounded blocking path.
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    #[ignore = "requires the synthetic Windows pipe peer executable"]
    fn reads_and_writes_expire_when_peer_stops_consuming() {
        let fixture = std::env::var_os("NDMS_TEST_PIPE_PEER").unwrap();
        let command = Command::new(fixture);
        let (mut pipe, child) = Pipe::launch(&command).unwrap();
        let budget = Duration::from_millis(200);
        let limit = |start: Instant| Deadline {
            at: Some(start + budget),
            cancelled: None,
        };
        let mut buffer = [0; 4];
        let start = Instant::now();
        let read = pipe
            .deadline(limit(start))
            .read_exact(&mut buffer)
            .unwrap_err();
        assert_eq!(read.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(5));
        let bytes = vec![0; 256 * 1024];
        let start = Instant::now();
        let write = pipe.deadline(limit(start)).write_all(&bytes).unwrap_err();
        assert_eq!(write.kind(), io::ErrorKind::TimedOut);
        assert!(start.elapsed() < Duration::from_secs(5));
        pipe.terminate();
        assert!(!child.wait().unwrap().success());
    }
}
