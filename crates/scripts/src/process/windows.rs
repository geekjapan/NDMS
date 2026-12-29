// SPDX-License-Identifier: AGPL-3.0-only

mod pipe;
mod token;

use std::{
    ffi::OsStr,
    io,
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::Path,
    ptr::{null, null_mut},
    time::{Duration, Instant},
};

use windows_sys::Win32::{
    Foundation::{
        ERROR_INSUFFICIENT_BUFFER, HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE,
        SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Security::{
        FreeSid, Isolation::DeriveAppContainerSidFromAppContainerName, PSID, SECURITY_CAPABILITIES,
    },
    System::{
        JobObjects::{
            CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
            TerminateJobObject,
        },
        LibraryLoader::{GetModuleHandleW, GetProcAddress},
        Threading::{
            CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessW,
            DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetExitCodeProcess,
            INFINITE, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
            PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY,
            PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
            PROC_THREAD_ATTRIBUTE_JOB_LIST, PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES,
            PROCESS_INFORMATION, ResumeThread, STARTF_USESTDHANDLES, STARTUPINFOEXW,
            TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
        },
        WindowsProgramming::{
            PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT,
            PROCESS_CREATION_CHILD_PROCESS_RESTRICTED,
        },
    },
};

use crate::{ScriptError, wire::MAX_RESPONSE};

const JOB_LIMITS: u32 = JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
const POLL_MS: u32 = 5;

pub(super) fn run_worker(
    executable: &Path,
    request: &[u8],
    timeout: Duration,
    check: &impl Fn() -> Result<(), ScriptError>,
) -> Result<Vec<u8>, ScriptError> {
    let check = deadline_check(Instant::now() + timeout, check);
    check()?;
    native_windows()?;

    let Connected {
        worker,
        input,
        output,
        _diagnostic,
    } = Connected::launch(executable, false)?;

    let terminate = || worker.terminate();
    // Leave the pipe open until the response. Closing the server can discard unread bytes.
    input.write_all(&(request.len() as u32).to_le_bytes(), &check, &terminate)?;
    input.write_all(request, &check, &terminate)?;
    let response = output.read_bounded(MAX_RESPONSE, &check, &terminate)?;

    let process = worker.process.as_raw_handle();
    loop {
        check()?;
        // SAFETY: the process handle remains live until this function returns.
        match unsafe { WaitForSingleObject(process, POLL_MS) } {
            WAIT_TIMEOUT => continue,
            WAIT_OBJECT_0 => break,
            _ => return Err(io::Error::last_os_error().into()),
        }
    }
    let mut code = 0;
    // SAFETY: the process is signaled and code is writable.
    checked(unsafe { GetExitCodeProcess(process, &mut code) })?;
    if code != 0 {
        return Err(io::Error::other(format!("worker exited with status {code}")).into());
    }
    Ok(response)
}

struct Connected {
    worker: Worker,
    input: pipe::Pipe,
    output: pipe::Pipe,
    _diagnostic: pipe::Pipe,
}

impl Connected {
    fn launch(executable: &Path, listener: bool) -> Result<Self, ScriptError> {
        let (input, stdin) = pipe::Pipe::pair(false)?;
        let (output, stdout) = pipe::Pipe::pair(true)?;
        let (diagnostic, stderr) = pipe::Pipe::pair(true)?;
        let worker = Worker::launch(executable, [stdin, stdout, stderr], listener)
            .map_err(|error| unavailable(format!("isolated worker launch failed: {error}")))?;
        Ok(Self {
            worker,
            input,
            output,
            _diagnostic: diagnostic,
        })
    }
}

/// A worker that stays connected between a listening script's events.
pub(super) struct Listening(Connected);

impl Listening {
    pub(super) fn launch(executable: &Path) -> Result<Self, ScriptError> {
        native_windows()?;
        Connected::launch(executable, true).map(Self)
    }

    /// Any error leaves a partial message in a pipe. The caller drops the worker.
    pub(super) fn exchange(
        &mut self,
        request: &[u8],
        timeout: Duration,
        check: &impl Fn() -> Result<(), ScriptError>,
    ) -> Result<Vec<u8>, ScriptError> {
        let check = deadline_check(Instant::now() + timeout, check);
        let Connected {
            worker,
            input,
            output,
            ..
        } = &self.0;
        let terminate = || worker.terminate();
        input.write_all(&(request.len() as u32).to_le_bytes(), &check, &terminate)?;
        input.write_all(request, &check, &terminate)?;
        output.read_frame(MAX_RESPONSE, &check, &terminate)
    }
}

fn deadline_check(
    deadline: Instant,
    check: &impl Fn() -> Result<(), ScriptError>,
) -> impl Fn() -> Result<(), ScriptError> {
    move || {
        check()?;
        if Instant::now() >= deadline {
            return Err(ScriptError::Timeout);
        }
        Ok(())
    }
}

/// Serve one request, or one listening script, after independently verifying the isolation.
#[cfg(feature = "worker")]
pub fn serve_windows_worker() -> io::Result<()> {
    verify_windows_worker()?;
    if std::env::var_os(super::LISTENER_WORKER).is_some() {
        return crate::worker::serve_listener(io::stdin().lock(), io::stdout().lock(), |_| Ok(()));
    }
    let request = super::read_frame(io::stdin().lock(), crate::wire::MAX_REQUEST)?
        .ok_or(io::ErrorKind::UnexpectedEof)?;
    crate::worker::serve(request.as_slice(), io::stdout().lock())
}

#[cfg(feature = "worker")]
fn verify_windows_worker() -> io::Result<()> {
    native_windows()?;
    // SAFETY: the current-process pseudo-handle is valid and never closed.
    let process = unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() };
    token::verify(process, None)?;
    let mut in_job = 0;
    // SAFETY: a null job handle checks membership in any job.
    checked(unsafe { IsProcessInJob(process, null_mut(), &mut in_job) })?;
    if in_job == 0 {
        return Err(unavailable("worker has no confinement job"));
    }
    Ok(())
}

fn native_windows() -> io::Result<()> {
    if !cfg!(any(
        all(
            target_arch = "x86_64",
            any(
                target_env = "msvc",
                all(target_env = "gnu", not(target_abi = "llvm"))
            )
        ),
        all(target_arch = "aarch64", target_env = "msvc")
    )) {
        return Err(unavailable("unsupported worker target"));
    }
    let ntdll = wide(OsStr::new("ntdll.dll"));
    // SAFETY: the already-loaded NT system library is resident for the process lifetime.
    let ntdll = unsafe { GetModuleHandleW(ntdll.as_ptr()) };
    if ntdll.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: lookup of the Wine marker only. The function is never invoked.
    if unsafe { GetProcAddress(ntdll, c"wine_get_version".as_ptr().cast()) }.is_some() {
        return Err(unavailable("native Windows LPAC is required"));
    }
    Ok(())
}

struct Worker {
    process: OwnedHandle,
    job: OwnedHandle,
}

impl Worker {
    fn launch(
        executable: &Path,
        child_pipes: [OwnedHandle; 3],
        listener: bool,
    ) -> io::Result<Self> {
        let handles = child_pipes.each_ref().map(AsRawHandle::as_raw_handle);
        // SAFETY: the unnamed, non-inheritable job belongs to this launch only.
        let job = unsafe { owned(CreateJobObjectW(null(), null())) }?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_LIMITS;
        limits.BasicLimitInformation.ActiveProcessLimit = 1;
        // SAFETY: Windows reads a correctly sized job limits structure.
        checked(unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
        })?;

        let identity = Sid::derive()?;
        let security = SECURITY_CAPABILITIES {
            AppContainerSid: identity.0,
            ..SECURITY_CAPABILITIES::default()
        };
        let opt_out = PROCESS_CREATION_ALL_APPLICATION_PACKAGES_OPT_OUT;
        let child_policy = PROCESS_CREATION_CHILD_PROCESS_RESTRICTED;
        let jobs = [job.as_raw_handle()];
        // The declared attribute values remain live until DeleteProcThreadAttributeList.
        let mut attributes = Attributes::new(5)?;
        // SAFETY: each attribute has its documented type and all pointed-to storage outlives the list.
        unsafe {
            attributes.set(PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES, &security)?;
            attributes.set(
                PROC_THREAD_ATTRIBUTE_ALL_APPLICATION_PACKAGES_POLICY,
                &opt_out,
            )?;
            attributes.set(PROC_THREAD_ATTRIBUTE_CHILD_PROCESS_POLICY, &child_policy)?;
            attributes.set(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)?;
            attributes.set(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;
        }

        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = size_of::<STARTUPINFOEXW>() as u32;
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        [
            startup.StartupInfo.hStdInput,
            startup.StartupInfo.hStdOutput,
            startup.StartupInfo.hStdError,
        ] = handles;
        startup.lpAttributeList = attributes.as_mut_ptr();

        let parent = executable.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let parent = wide(parent.as_os_str());
        let executable = wide(executable.as_os_str());
        // Each entry and the whole block end with a NUL.
        let mut environment = if listener {
            wide(OsStr::new(&format!("{}=1", super::LISTENER_WORKER)))
        } else {
            vec![0]
        };
        environment.push(0);
        let mut info = PROCESS_INFORMATION::default();
        for handle in handles {
            // SAFETY: the owned pipe endpoints are on the startup handle allowlist.
            checked(unsafe {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT)
            })?;
        }
        // SAFETY: the absolute application path selects the installed executable directly.
        // The environment, working directory and allowlisted handles are kept alive for the call.
        checked(unsafe {
            CreateProcessW(
                executable.as_ptr(),
                null_mut(),
                null(),
                null(),
                1,
                CREATE_SUSPENDED
                    | CREATE_NO_WINDOW
                    | CREATE_UNICODE_ENVIRONMENT
                    | EXTENDED_STARTUPINFO_PRESENT,
                environment.as_ptr().cast(),
                parent.as_ptr(),
                &startup.StartupInfo,
                &mut info,
            )
        })?;
        // SAFETY: CreateProcessW returned unique process and initial thread handles.
        let thread = unsafe { owned(info.hThread) };
        let worker = Self {
            process: unsafe { owned(info.hProcess) }?,
            job,
        };
        drop(attributes);
        drop(child_pipes);
        let thread = thread?;
        let process = worker.process.as_raw_handle();
        let job = worker.job.as_raw_handle();

        let mut member = 0;
        let mut actual = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // SAFETY: the suspended process and private job are still live, and outputs are writable.
        unsafe {
            checked(IsProcessInJob(process, job, &mut member))?;
            checked(QueryInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&raw mut actual).cast(),
                size_of_val(&actual) as u32,
                null_mut(),
            ))?;
        }
        if member == 0
            || actual.BasicLimitInformation.LimitFlags != JOB_LIMITS
            || actual.BasicLimitInformation.ActiveProcessLimit != 1
        {
            return Err(unavailable("worker job confinement could not be verified"));
        }
        token::verify(process, Some(identity.0))?;
        // SAFETY: this is the verified process's suspended initial thread.
        if unsafe { ResumeThread(thread.as_raw_handle()) } != 1 {
            return Err(unavailable("could not resume the isolated worker"));
        }
        Ok(worker)
    }

    fn terminate(&self) {
        // SAFETY: the process and job handles refer only to this launch and remain live.
        unsafe {
            if WaitForSingleObject(self.process.as_raw_handle(), 0) != WAIT_OBJECT_0
                && TerminateProcess(self.process.as_raw_handle(), 1) == 0
            {
                TerminateJobObject(self.job.as_raw_handle(), 1);
            }
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.terminate();
        // SAFETY: the process handle is live. Keep the caller pending until exit is confirmed.
        while unsafe { WaitForSingleObject(self.process.as_raw_handle(), INFINITE) }
            != WAIT_OBJECT_0
        {
            std::thread::sleep(Duration::from_millis(u64::from(POLL_MS)));
            self.terminate();
        }
    }
}

struct Sid(PSID);

impl Sid {
    fn derive() -> io::Result<Self> {
        let name = wide(OsStr::new(&format!(
            "ndms.script.{}",
            uuid::Uuid::new_v4().simple()
        )));
        let mut sid = null_mut();
        // SAFETY: the moniker is NUL-terminated and Windows writes a newly allocated SID.
        let status = unsafe { DeriveAppContainerSidFromAppContainerName(name.as_ptr(), &mut sid) };
        // Registering a profile would grant access to its directory. Require a profile-free
        // launch and reject Windows installations that require a registered profile.
        if status < 0 || sid.is_null() {
            return Err(unavailable(
                "could not derive the ephemeral AppContainer identity",
            ));
        }
        Ok(Self(sid))
    }
}

impl Drop for Sid {
    fn drop(&mut self) {
        // SAFETY: this allocation came from DeriveAppContainerSidFromAppContainerName.
        unsafe { FreeSid(self.0) };
    }
}

struct Attributes(Vec<usize>);

impl Attributes {
    fn new(count: u32) -> io::Result<Self> {
        let mut size = 0;
        // SAFETY: the documented sizing call uses a null attribute list.
        unsafe { InitializeProcThreadAttributeList(null_mut(), count, 0, &mut size) };
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32)
            || !(1..=8192).contains(&size)
        {
            return Err(error);
        }
        let mut memory = vec![0usize; size.div_ceil(size_of::<usize>())];
        // SAFETY: this pointer-aligned buffer covers the requested size.
        checked(unsafe {
            InitializeProcThreadAttributeList(memory.as_mut_ptr().cast(), count, 0, &mut size)
        })?;
        Ok(Self(memory))
    }

    fn as_mut_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }

    unsafe fn set<T>(&mut self, attribute: u32, value: &T) -> io::Result<()> {
        checked(unsafe {
            UpdateProcThreadAttribute(
                self.as_mut_ptr(),
                0,
                attribute as usize,
                (value as *const T).cast(),
                size_of::<T>(),
                null_mut(),
                null_mut(),
            )
        })
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // SAFETY: the attribute list was initialized and its backing memory is still live.
        unsafe { DeleteProcThreadAttributeList(self.as_mut_ptr()) };
    }
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

fn checked(result: i32) -> io::Result<()> {
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

unsafe fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: each caller transfers a unique, valid handle produced by the OS.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn unavailable(reason: impl std::fmt::Display) -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        format!("script sandbox unavailable on this platform: {reason}"),
    )
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::wire::{Request, RunMode};

    #[test]
    #[ignore = "requires native Windows LPAC and NDMS_TEST_SCRIPT_HOST pointing to the installed worker"]
    fn native_cancel_reaps_pending_worker_before_next_run() {
        let executable = std::fs::canonicalize(
            std::env::var_os("NDMS_TEST_SCRIPT_HOST").expect("set NDMS_TEST_SCRIPT_HOST"),
        )
        .unwrap();
        super::super::probe_sandbox(&executable).unwrap();

        let (input, stdin) = pipe::Pipe::pair(false).unwrap();
        let (output, stdout) = pipe::Pipe::pair(true).unwrap();
        let (_diagnostic, stderr) = pipe::Pipe::pair(true).unwrap();
        let worker = Worker::launch(&executable, [stdin, stdout, stderr], false).unwrap();
        let process = worker.process.try_clone().unwrap();
        let terminate = || worker.terminate();
        // An open pipe with only the frame header keeps the child waiting for its request.
        input
            .write_all(&2u32.to_le_bytes(), &|| Ok(()), &terminate)
            .unwrap();
        let polling = Cell::new(false);
        let cancelled_at = Cell::new(None);
        let result = output.read_bounded(
            MAX_RESPONSE,
            &|| {
                if polling.replace(true) {
                    cancelled_at.set(Some(Instant::now()));
                    return Err(ScriptError::Cancelled);
                }
                Ok(())
            },
            &terminate,
        );
        drop(worker);
        let elapsed = cancelled_at.get().expect("read never pended").elapsed();
        assert!(matches!(result, Err(ScriptError::Cancelled)));
        // SAFETY: this is a live duplicate of the child process handle.
        assert_eq!(
            unsafe { WaitForSingleObject(process.as_raw_handle(), 0) },
            WAIT_OBJECT_0,
            "old child survived cancellation"
        );
        assert!(
            elapsed <= Duration::from_millis(500),
            "cancellation took {elapsed:?}"
        );

        let request = Request {
            mode: RunMode::Run,
            source: "tool({ can: 'change', run() { return 40 + 2; } });".into(),
            arguments: serde_json::json!({}),
            project: Default::default(),
            arrangement: Default::default(),
            new_track_ids: None,
            user_tools: Vec::new(),
        };
        let finished = super::super::evaluate(&executable, &request, || Ok(()))
            .unwrap()
            .unwrap();
        assert_eq!(finished.result, serde_json::json!(42));
        assert!(finished.edits.is_empty());
    }
}
