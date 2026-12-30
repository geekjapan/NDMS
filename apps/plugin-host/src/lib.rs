// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(target_os = "macos")]
mod au;
#[cfg(any(
    target_os = "macos",
    all(
        test,
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
#[path = "au/buses.rs"]
mod au_buses;
#[cfg(any(target_os = "macos", test))]
#[path = "au/registry.rs"]
mod au_registry;
#[cfg(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
mod backend;
#[cfg(target_os = "macos")]
mod editor;
#[cfg(all(
    any(windows, target_os = "linux"),
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
#[path = "portable_editor.rs"]
mod editor;
#[cfg(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
mod editor_moves;
#[cfg(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
mod editor_preview;
#[cfg(target_os = "macos")]
mod mac_bundle;
#[cfg(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
mod vst2;
#[cfg(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
mod vst3;
#[cfg(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")))]
mod windows;

#[cfg(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
mod hosted {
    use std::{env, io, path::Path, sync::mpsc, thread, time::Duration};

    use std::time::Instant;

    use ndms_plugins::{
        BLOCK_FRAMES, BinaryFormat, PluginError, PluginHost, PluginId, StagedBinary, UnitKey,
        probe, probe_binary, registered_units as list_registered, scan, scan_binary,
        wire::{self, Reply, Request, WORKER_ARGUMENT},
    };

    #[cfg(target_os = "macos")]
    use crate::au::{self, Unit};
    use crate::{backend::PluginBackend, editor::Editor, editor_moves::Known, vst2, vst3};

    const TIMEOUT: Duration = Duration::from_secs(5);
    const SAMPLE_RATE: u32 = 48_000;

    pub fn run_scanner() -> Result<(), PluginError> {
        #[cfg(windows)]
        crate::windows::restrict_dll_search()?;
        let args: Vec<_> = env::args_os().skip(1).collect();
        let args: Vec<_> = args.iter().map(|arg| arg.to_str().unwrap_or("")).collect();
        match args.as_slice() {
            [WORKER_ARGUMENT] => scan_worker(),
            ["list"] => {
                let descriptors = scan(&env::current_exe()?, TIMEOUT)?;
                println!("{}", serde_json::to_string(&descriptors)?);
                Ok(())
            }
            // Prints what macOS lists. This loads none of the units.
            ["registered"] => {
                let units = list_registered(&env::current_exe()?, TIMEOUT)?;
                println!("{}", serde_json::to_string(&units)?);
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
                "usage: ndms-plugin-scan list [<format> <path>] | registered | probe <id> [<path>]",
            )),
        }
    }

    pub fn run_host() -> Result<(), PluginError> {
        #[cfg(windows)]
        crate::windows::restrict_dll_search()?;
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
            #[cfg(target_os = "macos")]
            ["editor", id] => {
                let mut host =
                    PluginHost::open(&env::current_exe()?, id.parse()?, SAMPLE_RATE, TIMEOUT)?;
                println!("{}", serde_json::to_string(&host.open_editor()?)?);
                while host.editor_status()?.is_some() {
                    thread::sleep(Duration::from_millis(60));
                }
                host.close()
            }
            _ => Err(PluginError::InvalidRequest(if cfg!(target_os = "macos") {
                "usage: ndms-plugin-host impulse <id> [<path>] | editor <id>"
            } else {
                "usage: ndms-plugin-host impulse <id> <path>"
            })),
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
        sample_rate: f64,
    ) -> Result<Box<dyn PluginBackend>, PluginError> {
        let format = id
            .binary_format()
            .ok_or(PluginError::InvalidRequest("expected a binary plugin ID"))?;
        let path = wire::select_binary(format, path)?;
        match format {
            #[cfg(target_os = "macos")]
            BinaryFormat::Au => Unit::open_bundle(&path, id, sample_rate)
                .map(|unit| Box::new(unit) as Box<dyn PluginBackend>),
            #[cfg(not(target_os = "macos"))]
            BinaryFormat::Au => Err(PluginError::Rejected("Audio Units require macOS".into())),
            BinaryFormat::Vst2 => vst2::Vst2Unit::open(&path, id, sample_rate)
                .map(|unit| Box::new(unit) as Box<dyn PluginBackend>),
            BinaryFormat::Vst3 => vst3::Vst3Unit::open(&path, id, sample_rate)
                .map(|unit| Box::new(unit) as Box<dyn PluginBackend>),
        }
    }

    #[cfg(target_os = "macos")]
    fn stock_catalog() -> Result<Reply, PluginError> {
        au::scan().map(Reply::Catalog)
    }

    #[cfg(not(target_os = "macos"))]
    fn stock_catalog() -> Result<Reply, PluginError> {
        Err(PluginError::Rejected(
            "VST scanning requires an explicitly approved binary path".into(),
        ))
    }

    #[cfg(target_os = "macos")]
    fn open_stock(id: PluginId, sample_rate: f64) -> Result<Box<dyn PluginBackend>, PluginError> {
        Unit::open(id, sample_rate).map(|unit| Box::new(unit) as Box<dyn PluginBackend>)
    }

    #[cfg(not(target_os = "macos"))]
    fn open_stock(_id: PluginId, _sample_rate: f64) -> Result<Box<dyn PluginBackend>, PluginError> {
        Err(PluginError::Rejected("Audio Units require macOS".into()))
    }

    #[cfg(target_os = "macos")]
    fn registered_units(skip: usize) -> Result<Reply, PluginError> {
        let units = au::registered_units();
        let page = units.into_iter().skip(skip).take(wire::MAX_LISTED_UNITS);
        Ok(Reply::Registered(page.collect()))
    }

    #[cfg(not(target_os = "macos"))]
    fn registered_units(_skip: usize) -> Result<Reply, PluginError> {
        Err(PluginError::Rejected("Audio Units require macOS".into()))
    }

    #[cfg(target_os = "macos")]
    fn open_registered(
        unit: UnitKey,
        sample_rate: f64,
    ) -> Result<Box<dyn PluginBackend>, PluginError> {
        Unit::open_registered(unit, sample_rate)
            .map(|unit| Box::new(unit) as Box<dyn PluginBackend>)
    }

    #[cfg(not(target_os = "macos"))]
    fn open_registered(
        _unit: UnitKey,
        _sample_rate: f64,
    ) -> Result<Box<dyn PluginBackend>, PluginError> {
        Err(PluginError::Rejected("Audio Units require macOS".into()))
    }

    fn info(unit: Box<dyn PluginBackend>) -> Result<Reply, PluginError> {
        let info = unit.info().clone();
        unit.close()?;
        Ok(Reply::Info(info))
    }

    fn scan_worker() -> Result<(), PluginError> {
        let request = wire::read(&mut io::stdin().lock())?;
        let result = match request {
            Some(Request::Scan) => stock_catalog(),
            Some(Request::Probe { id }) => open_stock(id, f64::from(SAMPLE_RATE)).and_then(info),
            Some(Request::ListRegistered { skip }) => registered_units(skip),
            Some(Request::ProbeRegistered { unit }) => {
                open_registered(unit, f64::from(SAMPLE_RATE)).and_then(info)
            }
            Some(Request::ScanBinary { format, path }) => wire::select_binary(format, &path)
                .and_then(|path| match format {
                    #[cfg(target_os = "macos")]
                    BinaryFormat::Au => au::scan_bundle(&path, f64::from(SAMPLE_RATE)),
                    #[cfg(not(target_os = "macos"))]
                    BinaryFormat::Au => {
                        Err(PluginError::Rejected("Audio Units require macOS".into()))
                    }
                    BinaryFormat::Vst2 => vst2::scan(&path),
                    BinaryFormat::Vst3 => vst3::scan(&path),
                })
                .map(Reply::Catalog),
            Some(Request::ProbeBinary { id, path }) => {
                open_binary(id, &path, f64::from(SAMPLE_RATE)).and_then(info)
            }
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
            Some(Request::Open { id, sample_rate }) => open_stock(id, sample_rate),
            Some(Request::OpenBinary {
                id,
                path,
                sample_rate,
            }) => open_binary(id, &path, sample_rate),
            Some(Request::OpenRegistered { unit, sample_rate }) => {
                open_registered(unit, sample_rate)
            }
            _ => Err(PluginError::Protocol("expected an open request")),
        };
        let mut unit = match opened {
            Ok(unit) => unit,
            Err(error) => {
                send(&mut output, Err(error))?;
                return Ok(());
            }
        };
        let info = unit.info().clone();
        #[cfg(target_os = "macos")]
        let supports_au_workgroup =
            objc2::available!(macos = 11.0) && info.descriptor.id.audio_unit_codes().is_some();
        #[cfg(not(target_os = "macos"))]
        let supports_au_workgroup = false;
        wire::write(
            &mut output,
            &wire::OpenReply::Info(wire::OpenInfo {
                info,
                supports_au_workgroup,
            }),
        )?;
        let mut editor = Editor::default();
        let close = host_requests(unit.as_mut(), &mut editor, requests, &mut output);
        // Detach the native view before releasing its window on every exit path.
        editor.preview.set_enabled(false);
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
        // Pump native window events at display cadence, independent of audio requests.
        const FRAME: Duration = Duration::from_millis(16);
        let mut refresh = Instant::now();
        let mut editor_hold = false;
        let mut known = Known::default();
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
                    sidechain,
                    events,
                    midi,
                    transport,
                } => input
                    .try_into()
                    .map_err(|_| PluginError::InvalidRequest("expected exactly 64 stereo frames"))
                    .and_then(|input| {
                        if let Some(position) = transport {
                            position.validate()?;
                        }
                        let sidechain = sidechain
                            .as_deref()
                            .map(|frames| {
                                if unit.info().descriptor.sidechain.is_none()
                                    || frames.iter().flatten().any(|v| !v.is_finite())
                                {
                                    return Err(PluginError::InvalidRequest(
                                        "invalid sidechain input",
                                    ));
                                }
                                frames.try_into().map_err(|_| {
                                    PluginError::InvalidRequest(
                                        "expected exactly 64 sidechain frames",
                                    )
                                })
                            })
                            .transpose()?;
                        unit.set_transport(transport);
                        unit.process(&input, sidechain, &events, &midi)
                    })
                    .map(|output| Reply::Audio(output.to_vec())),
                Request::GetParameter { id } => unit.parameter(id).map(Reply::Parameter),
                Request::ParameterText { id } => unit.parameter_text(id).map(Reply::ParameterText),
                Request::TakeLastTouched => Ok(Reply::LastTouched(unit.take_last_touched())),
                Request::SetSleepMode { automatic } => {
                    unit.set_automatic_sleep(automatic).map(|()| Reply::Done)
                }
                Request::SetParameter { id, value } => {
                    let result = unit.set_parameter(id, value);
                    let result = result.and_then(|()| notify_editor(unit, editor, Some(id)));
                    known.set(unit, id);
                    result.map(|()| Reply::Done)
                }
                Request::SaveState => unit.state().map(Reply::State),
                Request::RestoreState(state) => {
                    let result = unit.restore(&state);
                    let result = result.and_then(|()| notify_editor(unit, editor, None));
                    known = Known::default();
                    if editor.has_window() {
                        known.settle(unit);
                    }
                    result.map(|()| Reply::Done)
                }
                Request::Reset => unit.reset().map(|()| Reply::Done),
                Request::SetAudioWorkgroup { device_uid } => {
                    unit.set_audio_workgroup(device_uid);
                    Ok(Reply::Done)
                }
                Request::SetOffline {
                    offline,
                    return_info,
                } => unit.set_offline(offline).map(|()| {
                    if return_info {
                        Reply::Info(unit.info().clone())
                    } else {
                        Reply::Done
                    }
                }),
                Request::OpenEditor => {
                    #[cfg(target_os = "macos")]
                    let opened = objc2::rc::autoreleasepool(|_| editor.open(unit));
                    #[cfg(not(target_os = "macos"))]
                    let opened = editor.open(unit);
                    match opened {
                        Ok(info) => {
                            known.start(unit);
                            Ok(Reply::Editor(Some(info)))
                        }
                        Err(error) => {
                            editor.preview.set_enabled(false);
                            Ok(Reply::Rejected(error.to_string()))
                        }
                    }
                }
                Request::EditorStatus => Ok(Reply::Editor(editor.status())),
                Request::SetEditorPreviewCapture { enabled } => {
                    editor.preview.set_enabled(enabled);
                    Ok(Reply::Done)
                }
                Request::TakeEditorPreview => Ok(Reply::EditorPreview(editor.preview.take())),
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
                Request::TakeEditorMoves => Ok(Reply::EditorMoves(known.take(unit))),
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

#[cfg(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
))]
pub use hosted::{run_host, run_scanner};

#[cfg(not(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
pub fn run_host() -> Result<(), ndms_plugins::PluginError> {
    Err(ndms_plugins::PluginError::Worker(
        "this plugin worker requires macOS or x86_64/aarch64 Linux".to_owned(),
    ))
}

#[cfg(not(any(
    target_os = "macos",
    all(
        any(windows, target_os = "linux"),
        any(target_arch = "x86_64", target_arch = "aarch64")
    )
)))]
pub use run_host as run_scanner;
