// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(target_os = "macos")]
mod au;

#[cfg(target_os = "macos")]
mod macos {
    use std::{env, io, time::Duration};

    use ndms_plugins::{
        BLOCK_FRAMES, PluginError, PluginHost, probe, scan,
        wire::{self, Reply, Request, WORKER_ARGUMENT},
    };

    use crate::au::{self, Unit};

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
            _ => Err(PluginError::InvalidRequest(
                "usage: ndms-plugin-scan list | probe <id>",
            )),
        }
    }

    pub fn run_host() -> Result<(), PluginError> {
        let args: Vec<_> = env::args_os().skip(1).collect();
        let args: Vec<_> = args.iter().map(|arg| arg.to_str().unwrap_or("")).collect();
        match args.as_slice() {
            [WORKER_ARGUMENT] => host_worker(),
            ["impulse", id] => {
                let mut host =
                    PluginHost::open(&env::current_exe()?, id.parse()?, SAMPLE_RATE, TIMEOUT)?;
                let mut impulse = [[0.0; 2]; BLOCK_FRAMES];
                impulse[0] = [1.0, 0.0];
                let output = host.process(&impulse, &[])?;
                host.close()?;
                println!("{}", serde_json::to_string(output.as_slice())?);
                Ok(())
            }
            _ => Err(PluginError::InvalidRequest(
                "usage: ndms-plugin-host impulse <id>",
            )),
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
            _ => Err(PluginError::Protocol("expected a scan or probe request")),
        };
        send(&mut io::stdout().lock(), result)?;
        Ok(())
    }

    fn host_worker() -> Result<(), PluginError> {
        let mut input = io::stdin().lock();
        let mut output = io::stdout().lock();
        let Some(Request::Open { id, sample_rate }) = wire::read(&mut input)? else {
            send(
                &mut output,
                Err(PluginError::Protocol("expected an open request")),
            )?;
            return Ok(());
        };
        let mut unit = match Unit::open(id, sample_rate) {
            Ok(unit) => unit,
            Err(error) => {
                send(&mut output, Err(error))?;
                return Ok(());
            }
        };
        send(&mut output, Ok(Reply::Info(unit.info.clone())))?;
        while let Some(request) = wire::read(&mut input)? {
            let result = match request {
                Request::Process { input, events } => input
                    .try_into()
                    .map_err(|_| PluginError::InvalidRequest("expected exactly 64 stereo frames"))
                    .and_then(|input| unit.process(&input, &events))
                    .map(|output| Reply::Audio(output.to_vec())),
                Request::GetParameter { id } => unit.parameter(id).map(Reply::Parameter),
                Request::SetParameter { id, value } => {
                    unit.set_parameter(id, value).map(|()| Reply::Done)
                }
                Request::SaveState => unit.state().map(Reply::State),
                Request::RestoreState(state) => unit.restore(&state).map(|()| Reply::Done),
                Request::Close => {
                    send(&mut output, unit.close().map(|()| Reply::Done))?;
                    return Ok(());
                }
                _ => Err(PluginError::Protocol("unexpected host request")),
            };
            if !send(&mut output, result)? {
                // A failed native call may have changed the instance. Require a fresh worker.
                return Ok(());
            }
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
        "this Audio Unit backend requires macOS".to_owned(),
    ))
}

#[cfg(not(target_os = "macos"))]
pub use run_host as run_scanner;
