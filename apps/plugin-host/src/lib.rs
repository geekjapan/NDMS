// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(target_os = "macos")]
mod au;
#[cfg(target_os = "macos")]
mod backend;
#[cfg(target_os = "macos")]
mod editor;
#[cfg(target_os = "macos")]
mod vst2;
#[cfg(target_os = "macos")]
mod vst3;

#[cfg(target_os = "macos")]
mod macos {
    use std::{
        env, io,
        path::Path,
        sync::mpsc,
        thread,
        time::{Duration, Instant},
    };

    use ndms_plugins::{
        BLOCK_FRAMES, BinaryFormat, PluginError, PluginHost, PluginId, StagedBinary, probe,
        probe_binary, scan, scan_binary,
        wire::{self, Reply, Request, WORKER_ARGUMENT},
    };

    use crate::{
        au::{self, Unit},
        backend::PluginBackend,
        editor::Editor,
        vst2, vst3,
    };

    const TIMEOUT: Duration = Duration::from_secs(5);
    const SAMPLE_RATE: u32 = 48_000;

    pub fn run_scanner() -> Result<(), PluginError> {
        let args: Vec<_> = env::args_os().skip(1).collect();
        let args: Vec<_> = args.iter().map(|arg| arg.to_str().unwrap_or("")).collect();
        match args.as_slice() {
            [WORKER_ARGUMENT] => scan_worker(),
            ["list"] => {
                let descriptors = scan(&env::current_exe()?, TIMEOUT)?;
                println!("{}", serde_json::to_string(&descriptors)?);
                Ok(())
            }
            ["probe", id] => {
                let info = probe(&env::current_exe()?, id.parse()?, TIMEOUT)?;
                println!("{}", serde_json::to_string(&info)?);
                Ok(())
            }
            ["list", format, path] => {
                let approval = StagedBinary::stage(format.parse()?, Path::new(path))?.approve();
                let descriptors = scan_binary(&env::current_exe()?, &approval, TIMEOUT)?;
                println!("{}", serde_json::to_string(&descriptors)?);
                Ok(())
            }
            ["probe", id, path] => {
                let id: PluginId = id.parse()?;
                let format = id
                    .binary_format()
                    .ok_or(PluginError::InvalidRequest("expected a binary plugin ID"))?;
                let approval = StagedBinary::stage(format, Path::new(path))?.approve();
                let info = probe_binary(&env::current_exe()?, id, &approval, TIMEOUT)?;
                println!("{}", serde_json::to_string(&info)?);
                Ok(())
            }
            _ => Err(PluginError::InvalidRequest(
                "usage: ndms-plugin-scan list [<format> <path>] | probe <id> [<path>]",
            )),
        }
    }

    pub fn run_host() -> Result<(), PluginError> {
        let args: Vec<_> = env::args_os().skip(1).collect();
        let args: Vec<_> = args.iter().map(|arg| arg.to_str().unwrap_or("")).collect();
        match args.as_slice() {
            [WORKER_ARGUMENT] => host_worker(),
            ["impulse", id] => impulse(PluginHost::open(
                &env::current_exe()?,
                id.parse()?,
                SAMPLE_RATE,
                TIMEOUT,
            )?),
            ["impulse", id, path] => {
                let id: PluginId = id.parse()?;
                let format = id
                    .binary_format()
                    .ok_or(PluginError::InvalidRequest("expected a binary plugin ID"))?;
                let approval = StagedBinary::stage(format, Path::new(path))?.approve();
                impulse(PluginHost::open_binary(
                    &env::current_exe()?,
                    id,
                    &approval,
                    SAMPLE_RATE,
                    TIMEOUT,
                )?)
            }
            ["editor", id] => {
                let mut host =
                    PluginHost::open(&env::current_exe()?, id.parse()?, SAMPLE_RATE, TIMEOUT)?;
                println!("{}", serde_json::to_string(&host.open_editor()?)?);
                while host.editor_status()?.is_some() {
                    thread::sleep(Duration::from_millis(60));
                }
                host.close()
            }
            _ => Err(PluginError::InvalidRequest(
                "usage: ndms-plugin-host impulse <id> [<path>] | editor <id>",
            )),
        }
    }

    fn impulse(mut host: PluginHost) -> Result<(), PluginError> {
        let mut input = [[0.0; 2]; BLOCK_FRAMES];
        input[0] = [1.0, 0.0];
        let output = host.process(&input, &[])?;
        host.close()?;
        println!("{}", serde_json::to_string(output.as_slice())?);
        Ok(())
    }

    fn open_binary(
        id: PluginId,
        path: &Path,
        sample_rate: u32,
    ) -> Result<Box<dyn PluginBackend>, PluginError> {
        let format = id
            .binary_format()
            .ok_or(PluginError::InvalidRequest("expected a binary plugin ID"))?;
        let path = wire::select_binary(format, path)?;
        match format {
            BinaryFormat::Vst2 => vst2::Vst2Unit::open(&path, id, sample_rate)
                .map(|unit| Box::new(unit) as Box<dyn PluginBackend>),
            BinaryFormat::Vst3 => vst3::Vst3Unit::open(&path, id, sample_rate)
                .map(|unit| Box::new(unit) as Box<dyn PluginBackend>),
        }
    }

    fn scan_worker() -> Result<(), PluginError> {
        let request = wire::read(&mut io::stdin().lock())?;
        let result = match request {
            Some(Request::Scan) => au::scan().map(Reply::Catalog),
            Some(Request::Probe { id }) => Unit::open(id, SAMPLE_RATE).and_then(|unit| {
                let info = unit.info.clone();
                unit.close()?;
                Ok(Reply::Info(info))
            }),
            Some(Request::ScanBinary { format, path }) => wire::select_binary(format, &path)
                .and_then(|path| match format {
                    BinaryFormat::Vst2 => vst2::scan(&path),
                    BinaryFormat::Vst3 => vst3::scan(&path),
                })
                .map(Reply::Catalog),
            Some(Request::ProbeBinary { id, path }) => open_binary(id, &path, SAMPLE_RATE)
                .and_then(|unit| {
                    let info = unit.info().clone();
                    unit.close()?;
                    Ok(Reply::Info(info))
                }),
            _ => Err(PluginError::Protocol("expected a scan or probe request")),
        };
        send(&mut io::stdout().lock(), result)?;
        Ok(())
    }

    fn host_worker() -> Result<(), PluginError> {
        let (sender, requests) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("ndms-plugin-requests".into())
            .spawn(move || {
                let mut input = io::stdin().lock();
                loop {
                    let request = wire::read(&mut input);
                    let finished = !matches!(request, Ok(Some(_)));
                    if sender.send(request).is_err() || finished {
                        break;
                    }
                }
            })?;
        let mut output = io::stdout().lock();
        let request = requests.recv().ok().transpose()?.flatten();
        let opened = match request {
            Some(Request::Open { id, sample_rate }) => {
                Unit::open(id, sample_rate).map(|unit| Box::new(unit) as Box<dyn PluginBackend>)
            }
            Some(Request::OpenBinary {
                id,
                path,
                sample_rate,
            }) => open_binary(id, &path, sample_rate),
            _ => Err(PluginError::Protocol("expected an open request")),
        };
        let mut unit = match opened {
            Ok(unit) => unit,
            Err(error) => {
                send(&mut output, Err(error))?;
                return Ok(());
            }
        };
        send(&mut output, Ok(Reply::Info(unit.info().clone())))?;
        let mut editor = Editor::default();
        let close = host_requests(unit.as_mut(), &mut editor, requests, &mut output);
        // Detach the native view before releasing its window on every exit path.
        editor.close(unit.as_mut());
        if close? {
            send(&mut output, unit.close().map(|()| Reply::Done))?;
        }
        Ok(())
    }

    fn host_requests(
        unit: &mut dyn PluginBackend,
        editor: &mut Editor,
        requests: mpsc::Receiver<Result<Option<Request>, PluginError>>,
        output: &mut impl io::Write,
    ) -> Result<bool, PluginError> {
        // Run AppKit at display cadence, not once per 64-frame audio request.
        const FRAME: Duration = Duration::from_millis(16);
        let mut refresh = Instant::now();
        let mut editor_hold = false;
        loop {
            let request = if editor.has_window() {
                match requests.recv_timeout(refresh.saturating_duration_since(Instant::now())) {
                    Ok(request) => request?,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        editor.pump(unit);
                        refresh = Instant::now() + FRAME;
                        continue;
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(false),
                }
            } else {
                requests.recv().ok().transpose()?.flatten()
            };
            let Some(request) = request else {
                return Ok(false);
            };
            unit.set_editor_visible(editor_hold || editor.has_window());
            let serviced = matches!(request, Request::OpenEditor | Request::ServiceEditor { .. });
            let result = match request {
                Request::Process {
                    input,
                    events,
                    midi,
                } => input
                    .try_into()
                    .map_err(|_| PluginError::InvalidRequest("expected exactly 64 stereo frames"))
                    .and_then(|input| unit.process_with_midi(&input, &events, &midi))
                    .map(|output| Reply::Audio(output.to_vec())),
                Request::GetParameter { id } => unit.parameter(id).map(Reply::Parameter),
                Request::ParameterText { id } => unit.parameter_text(id).map(Reply::ParameterText),
                Request::TakeLastTouched => Ok(Reply::LastTouched(unit.take_last_touched())),
                Request::SetSleepMode { automatic } => {
                    unit.set_automatic_sleep(automatic).map(|()| Reply::Done)
                }
                Request::SetParameter { id, value } => unit
                    .set_parameter(id, value)
                    .and_then(|()| notify_editor(unit, editor, Some(id)))
                    .map(|()| Reply::Done),
                Request::SaveState => unit.state().map(Reply::State),
                Request::RestoreState(state) => unit
                    .restore(&state)
                    .and_then(|()| notify_editor(unit, editor, None))
                    .map(|()| Reply::Done),
                Request::Reset => unit.reset().map(|()| Reply::Done),
                Request::SetOffline { offline } => unit.set_offline(offline).map(|()| Reply::Done),
                Request::OpenEditor => match objc2::rc::autoreleasepool(|_| editor.open(unit)) {
                    Ok(info) => Ok(Reply::Editor(Some(info))),
                    Err(error) => Ok(Reply::Rejected(error.to_string())),
                },
                Request::EditorStatus => Ok(Reply::Editor(editor.status())),
                Request::SetEditorHold { held } => {
                    if unit.processing_status().is_none() {
                        Err(PluginError::InvalidRequest(
                            "backend has no editor hold policy",
                        ))
                    } else {
                        editor_hold = held;
                        unit.set_editor_visible(editor_hold || editor.has_window());
                        Ok(Reply::Done)
                    }
                }
                Request::ProcessingStatus => {
                    unit.processing_status().map(Reply::ProcessingStatus).ok_or(
                        PluginError::InvalidRequest("backend has no processing status"),
                    )
                }
                Request::ServiceEditor { claimed } => {
                    if claimed.len() > ndms_plugins::MAX_EDITOR_KEYS {
                        Err(PluginError::InvalidRequest("too many editor key claims"))
                    } else {
                        let (window, events) = editor.service(unit, &claimed);
                        Ok(Reply::EditorEvents { window, events })
                    }
                }
                Request::CloseEditor => {
                    editor.close(unit);
                    Ok(Reply::Done)
                }
                Request::Close => return Ok(true),
                _ => Err(PluginError::Protocol("unexpected host request")),
            };
            if !send(output, result)? {
                // A failed native call may have changed the instance. Require a fresh worker.
                return Ok(false);
            }
            if serviced {
                refresh = Instant::now() + FRAME;
            } else if editor.has_window() && Instant::now() >= refresh {
                editor.pump(unit);
                refresh = Instant::now() + FRAME;
            }
        }
    }

    fn notify_editor(
        unit: &dyn PluginBackend,
        editor: &Editor,
        id: Option<u32>,
    ) -> Result<(), PluginError> {
        if editor.has_window() {
            unit.notify_editor(id)?;
        }
        Ok(())
    }

    fn send(
        out: &mut impl io::Write,
        result: Result<Reply, PluginError>,
    ) -> Result<bool, PluginError> {
        match result {
            Ok(reply) => {
                wire::write(out, &reply)?;
                Ok(true)
            }
            Err(PluginError::Rejected(message)) => {
                wire::write(out, &Reply::Rejected(message))?;
                Ok(true)
            }
            Err(error) => {
                let message = match error {
                    PluginError::Worker(message) => message,
                    error => error.to_string(),
                };
                wire::write(out, &Reply::Error(message))?;
                Ok(false)
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub use macos::{run_host, run_scanner};

#[cfg(not(target_os = "macos"))]
pub fn run_host() -> Result<(), ndms_plugins::PluginError> {
    Err(ndms_plugins::PluginError::Worker(
        "this plugin worker currently requires macOS".to_owned(),
    ))
}

#[cfg(not(target_os = "macos"))]
pub use run_host as run_scanner;
