// SPDX-License-Identifier: AGPL-3.0-only
// Windows ASIO transport for the Nota port. See AUTHORS.

mod abi;
mod session;
mod windows;

#[cfg(test)]
#[path = "driver/tests.rs"]
mod tests;

use std::time::Instant;

use session::{FAILED, RATE};
use windows::{Control, ROUTE};

#[derive(Debug, Clone)]
pub struct DriverInfo {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct DriverConfig {
    pub driver_name: String,
    pub sample_rate: u32,
    pub rate_refused: bool,
    pub buffer_frames: u32,
    pub input_latency: u32,
    pub output_latency: u32,
    pub input_channels: Vec<String>,
    pub output_channels: Vec<String>,
    pub supported_inputs: Vec<bool>,
    /// The driver may restrict buffered input channels to the requested pair.
    pub active_inputs: Vec<bool>,
    pub supported_outputs: Vec<bool>,
}

type Render = Box<dyn FnMut(Option<i64>, &[f32], &mut [f32]) + Send>;

pub(crate) fn enumerate() -> Result<Vec<DriverInfo>, String> {
    windows::enumerate()
}

pub(crate) struct Driver {
    control: Control,
    config: DriverConfig,
    running: bool,
}

impl Driver {
    pub(crate) fn open(
        id: &str,
        rate: Option<u32>,
        input_pair: u16,
        output_pair: u16,
    ) -> Result<Self, String> {
        let (control, config) = Control::open(id, rate, input_pair, output_pair)?;
        Ok(Self {
            control,
            config,
            running: false,
        })
    }

    pub(crate) fn config(&self) -> &DriverConfig {
        &self.config
    }

    pub(crate) fn start(&mut self, render: Render) -> Result<(), String> {
        if self.running {
            return Err("ASIO driver is already running".into());
        }
        self.control.start(render)?;
        ROUTE.arm_watchdog(Instant::now());
        self.running = true;
        Ok(())
    }

    pub(crate) fn stop(&mut self) -> Result<(), String> {
        self.running = false;
        ROUTE.disarm_watchdog();
        self.control.stop()
    }

    pub(crate) fn control_panel(&self) -> Result<(), String> {
        self.control.control_panel()
    }

    pub(crate) fn panel_open(&self) -> bool {
        self.control.panel_open()
    }

    pub(super) fn input_problem(
        &self,
    ) -> impl Fn() -> Option<crate::InputProblem> + Send + Sync + use<> {
        self.control.input_problem()
    }

    pub(super) fn problem(&self) -> Option<crate::OutputProblem> {
        self.poll_events();
        match ROUTE.faults() {
            faults if faults & FAILED != 0 => Some(crate::OutputProblem::DeviceUnavailable),
            0 => None,
            _ => Some(crate::OutputProblem::DeviceChanged),
        }
    }

    pub(super) fn sample_rate_changed(&self) -> bool {
        self.poll_events();
        ROUTE.faults() & RATE != 0
    }

    pub(super) fn xrun_count(&self) -> u64 {
        ROUTE.xrun_count()
    }

    fn poll_events(&self) {
        ROUTE.check_watchdog(Instant::now(), self.panel_open());
        if self.panel_open() {
            return;
        }
        if ROUTE.take_reset() && ROUTE.faults() & RATE == 0 {
            match self.control.current_rate() {
                Ok(Some(rate)) if rate != self.config.sample_rate => ROUTE.notify(RATE),
                Err(_) => ROUTE.notify(FAILED),
                _ => {}
            }
        }
    }
}
