// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use super::*;
use ndms_io::asio::{self, DriverConfig};

#[derive(Default)]
pub(crate) struct Settings {
    pub(crate) selected: bool,
    pub(crate) id: String,
    pub(crate) input: i32,
    pub(crate) output: i32,
    pub(crate) skip_once: bool,
    pub(crate) active: Option<Running>,
}

pub(crate) struct Running {
    pub(super) config: DriverConfig,
    pub(super) input_id: Option<String>,
}

impl Settings {
    pub(crate) fn connected(&mut self, active: &asio::Active) {
        self.active = Some(Running {
            config: active.config().clone(),
            input_id: active.input().map(|config| config.device_id.clone()),
        });
    }
}

static DRIVERS: Mutex<Vec<(CString, CString)>> = Mutex::new(Vec::new());

pub(super) fn refresh() {
    let drivers = asio::drivers()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|driver| {
            Some((
                CString::new(driver.id).ok()?,
                CString::new(driver.name).ok()?,
            ))
        })
        .collect();
    if let Ok(mut entries) = DRIVERS.lock() {
        *entries = drivers;
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_system(engine: *const NotaEngine) -> i32 {
    access(engine, 0, 0, |e| i32::from(e.audio.asio.selected))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_active_system(engine: *const NotaEngine) -> i32 {
    access(engine, 0, 0, |e| i32::from(e.runtime.asio().is_some()))
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_set_system(engine: *mut NotaEngine, system: i32) -> NotaResult {
    change(engine, |e| {
        e.audio.asio.selected = system == 1;
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_asio_available() -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_asio_driver_count() -> i32 {
    guarded(0, || {
        DRIVERS.lock().map_or(0, |entries| entries.len() as i32)
    })
}

fn driver_field(index: i32, name: bool) -> *const c_char {
    guarded(ptr::null(), || {
        DRIVERS
            .lock()
            .ok()
            .and_then(|list| {
                list.get(index as usize).map(
                    |(id, display)| {
                        if name { display.as_ptr() } else { id.as_ptr() }
                    },
                )
            })
            .unwrap_or(ptr::null())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_asio_driver_id(index: i32) -> *const c_char {
    driver_field(index, false)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_asio_driver_name(index: i32) -> *const c_char {
    driver_field(index, true)
}

/// # Safety
/// A non-null driver id must point to a readable NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_audio_set_asio_driver(
    engine: *mut NotaEngine,
    driver: *const c_char,
) -> NotaResult {
    change(engine, |e| {
        let id = if driver.is_null() {
            ""
        } else {
            unsafe { utf8(driver)? }
        };
        if DRIVERS.lock().is_ok_and(|entries| entries.is_empty()) {
            refresh();
        }
        if e.audio.asio.id != id {
            e.audio.asio.skip_once = false;
        }
        e.audio.asio.id = id.to_owned();
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_asio_driver(engine: *const NotaEngine) -> *const c_char {
    access(engine, c"".as_ptr(), c"".as_ptr(), |e| {
        text(&e.audio.asio.id)
    })
}

fn channels(e: &crate::state::Engine, input: i32) -> &[String] {
    let Some(active) = e.runtime.asio() else {
        return &[];
    };
    if input != 0 {
        &active.config().input_channels
    } else {
        &active.config().output_channels
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_asio_channel_count(engine: *const NotaEngine, input: i32) -> i32 {
    access(engine, 0, 0, |e| channels(e, input).len() as i32)
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_asio_channel_name(
    engine: *const NotaEngine,
    input: i32,
    index: i32,
) -> *const c_char {
    access(engine, ptr::null(), ptr::null(), |e| {
        channels(e, input)
            .get(index as usize)
            .filter(|s| !s.is_empty())
            .map_or(ptr::null(), |s| text(s))
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_set_asio_pair(
    engine: *mut NotaEngine,
    input: i32,
    first_channel: i32,
) -> NotaResult {
    change(engine, |e| {
        if first_channel < 0 {
            return Err(NotaResult::InvalidArg);
        }
        if input != 0 {
            e.audio.asio.input = first_channel;
        } else {
            e.audio.asio.output = first_channel;
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_asio_pair(engine: *const NotaEngine, input: i32) -> i32 {
    access(engine, 0, 0, |e| {
        if input != 0 {
            e.audio.asio.input
        } else {
            e.audio.asio.output
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_asio_open_control_panel(engine: *mut NotaEngine) -> NotaResult {
    change(engine, |e| {
        e.runtime
            .asio()
            .ok_or(NotaResult::AudioDevice)?
            .control_panel()
            .map_err(|_| NotaResult::AudioDevice)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nota_audio_asio_panel_open(engine: *const NotaEngine) -> i32 {
    access(engine, 0, 0, |e| {
        i32::from(e.runtime.asio().is_some_and(asio::Active::panel_open))
    })
}

impl crate::state::Engine {
    pub(crate) fn start_windows_output(
        &mut self,
        mut settings: OutputSettings,
    ) -> Result<(), NotaResult> {
        use ndms_io::{ChannelPair, Output};
        if self.recording.active() || self.runtime.asio().is_some_and(asio::Active::panel_open) {
            return Err(NotaResult::AudioDevice);
        }
        let exclusive = self.audio.exclusive && !self.audio.asio.selected;
        // An exclusive open cannot succeed while our previous session holds the endpoint.
        if self.runtime.owns_windows_endpoint() || (exclusive && self.runtime.has_output()) {
            self.stop_runtime();
        }
        let mut reason = String::new();
        let selected = self.audio.asio.selected;
        if selected && std::mem::take(&mut self.audio.asio.skip_once) {
            reason = "The ASIO driver stopped sending audio".into();
        } else if selected {
            let input = u16::try_from(self.audio.asio.input).unwrap_or_default();
            let left = u16::try_from(self.audio.asio.output)
                .ok()
                .filter(|&i| i < u16::MAX - 1)
                .unwrap_or_default();
            let asio_settings = OutputSettings {
                sample_rate: settings.sample_rate,
                pair: ChannelPair {
                    left,
                    right: left + 1,
                },
                ..Default::default()
            };
            match Output::negotiate_asio(&self.audio.asio.id, input, &asio_settings) {
                Err(error) => reason = error.to_string(),
                Ok(negotiated) => match self.start_negotiated(negotiated) {
                    Ok(()) => {
                        let active = self.runtime.asio().ok_or(NotaResult::AudioDevice)?;
                        self.audio.asio.connected(active);
                        if active.config().rate_refused {
                            self.audio.sample_rate = 0.0;
                        }
                        return Ok(());
                    }
                    Err(NotaResult::AudioDevice) => {
                        reason = "ASIO streaming could not start".into()
                    }
                    Err(error) => return Err(error),
                },
            }
        }
        if selected {
            settings = OutputSettings::default();
        } else if exclusive {
            match Output::negotiate_wasapi_exclusive(&settings) {
                Ok(negotiated) => match self.start_negotiated(negotiated) {
                    Ok(()) => {
                        if let Some(actual) = self.runtime.running_config()
                            && let Some(requested) = settings.sample_rate
                            && requested != actual.sample_rate
                        {
                            self.audio.output_error = format!(
                                "WASAPI exclusive mode refused {requested} Hz. Using {} Hz.",
                                actual.sample_rate
                            );
                        }
                        return Ok(());
                    }
                    Err(NotaResult::AudioDevice) => {
                        reason = "WASAPI exclusive streaming could not start".into();
                    }
                    Err(error) => return Err(error),
                },
                Err(error) => reason = error.to_string(),
            }
        }
        let mut silent = false;
        loop {
            match Output::negotiate(&settings) {
                Ok(negotiation) => match self.start_negotiated(negotiation) {
                    Ok(()) => break,
                    Err(NotaResult::AudioDevice) => (),
                    Err(error) => return Err(error),
                },
                Err(error @ ndms_io::IoError::WasapiCleanupPending) => {
                    self.audio.set_output_state(
                        self.runtime.output_config(),
                        error.to_string(),
                        false,
                        false,
                    );
                    return Err(NotaResult::AudioDevice);
                }
                Err(error) => {
                    if reason.is_empty() {
                        reason = error.to_string();
                    }
                }
            }
            if settings == OutputSettings::default() {
                self.start_negotiated(Output::negotiate_silent())?;
                silent = true;
                break;
            }
            settings = OutputSettings::default();
        }
        self.audio
            .set_output_state(self.runtime.output_config(), reason, exclusive, silent);
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn staging_does_not_start_a_driver() {
    let e = crate::nota_engine_create();
    assert_eq!(nota_audio_asio_available(), 1);
    assert_eq!(nota_audio_active_system(e), 0);
    assert_eq!(nota_audio_set_system(e, 1), NotaResult::Ok);
    assert_eq!(nota_audio_system(e), 1);
    assert_eq!(nota_audio_set_asio_pair(e, 1, 3), NotaResult::Ok);
    assert_eq!(nota_audio_set_asio_pair(e, 0, -1), NotaResult::InvalidArg);
    assert_eq!(nota_audio_asio_pair(e, 1), 3);
    assert_eq!(nota_audio_asio_pair(e, 0), 0);
    assert_eq!(nota_audio_active_system(e), 0);
    assert_eq!(nota_audio_asio_channel_count(e, 1), 0);
    assert!(nota_audio_asio_channel_name(e, 0, 0).is_null());
    assert_eq!(
        nota_audio_asio_open_control_panel(e),
        NotaResult::AudioDevice
    );
    assert_eq!(nota_audio_set_system(e, 19), NotaResult::Ok);
    assert_eq!(nota_audio_system(e), 0);
    crate::nota_engine_destroy(e);
}
