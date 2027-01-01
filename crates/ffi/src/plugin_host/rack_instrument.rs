// SPDX-License-Identifier: AGPL-3.0-only

use std::ffi::{CStr, c_char};
use std::path::Path;
#[cfg(any(
    test,
    target_os = "linux",
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
use std::sync::Weak;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ndms_plugins::{
    ApprovedBinary, PluginControl, PluginEffect, PluginHost, PluginId, PluginState, StagedBinary,
};

use super::runtime::{LiveStart, TrustedWorker, parse_live_state};
use crate::{NotaEngine, NotaResult, change};

const TIMEOUT: Duration = Duration::from_secs(2);
static NEXT_SELECTION: AtomicU64 = AtomicU64::new(1);

#[cfg(any(
    test,
    target_os = "linux",
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
static DIAGNOSTIC_EFFECT: Mutex<Option<Weak<Approved>>> = Mutex::new(None);

/// Receipt for one pending VST3 rack plugin selection on this engine.
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct RackInstrumentSelection {
    pub token: u64,
    pub digest: [u8; 32],
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(
        size_of::<RackInstrumentSelection>() == 40 && align_of::<RackInstrumentSelection>() == 8
    );
    assert!(offset_of!(RackInstrumentSelection, token) == 0);
    assert!(offset_of!(RackInstrumentSelection, digest) == 8);
};

#[cfg(any(
    test,
    target_os = "linux",
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub type RackEffectSelection = RackInstrumentSelection;

struct Pending {
    receipt: RackInstrumentSelection,
    id: PluginId,
    binary: StagedBinary,
    worker: TrustedWorker,
}

pub(super) struct Approved {
    pub(super) id: PluginId,
    pub(super) binary: ApprovedBinary,
    pub(super) worker: TrustedWorker,
}

#[derive(Default)]
pub(super) struct Permission<const INSTRUMENT: bool> {
    pending: Option<Pending>,
    pub(super) approved: Option<Arc<Approved>>,
}

impl<const INSTRUMENT: bool> Permission<INSTRUMENT> {
    pub(super) fn id(&self) -> Option<PluginId> {
        Some(self.approved.as_ref()?.id)
    }

    pub(super) fn worker_allowed(&self, id: PluginId) -> bool {
        self.approved
            .as_ref()
            .is_some_and(|grant| grant.id == id && grant.worker.check())
    }

    pub(super) fn open(
        &self,
        id: PluginId,
        rate: f64,
        bytes: &[u8],
        editor: bool,
    ) -> Result<PluginHost, NotaResult> {
        let approved = self
            .approved
            .as_ref()
            .filter(|grant| grant.id == id)
            .ok_or(NotaResult::InvalidArg)?;
        approved.open::<INSTRUMENT>(rate, bytes, editor)
    }

    pub(super) fn start_live(
        &self,
        start: LiveStart,
        id: PluginId,
        bytes: &[u8],
        editor_hold: bool,
    ) -> Result<(PluginEffect, Arc<Mutex<PluginControl>>), NotaResult> {
        let grant = self
            .approved
            .as_ref()
            .filter(|grant| grant.id == id)
            .ok_or(NotaResult::InvalidArg)?;
        start.start::<INSTRUMENT>(
            &grant.worker,
            id,
            Some(&grant.binary),
            parse_live_state(id, bytes)?,
            None,
            editor_hold,
        )
    }

    fn stage(
        &mut self,
        worker: &Path,
        artifact: &Path,
        id: PluginId,
    ) -> Result<RackInstrumentSelection, NotaResult> {
        let format = id.binary_format().ok_or(NotaResult::InvalidArg)?;
        if !artifact.is_absolute() {
            return Err(NotaResult::InvalidArg);
        }
        let worker = TrustedWorker::new(worker)?;
        let binary = StagedBinary::stage(format, artifact).map_err(|_| NotaResult::InvalidArg)?;
        let token = NEXT_SELECTION
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .map_err(|_| NotaResult::Unknown)?;
        let receipt = RackInstrumentSelection {
            token,
            digest: binary.digest(),
        };
        self.pending = Some(Pending {
            receipt,
            id,
            binary,
            worker,
        });
        Ok(receipt)
    }

    fn approve(
        &mut self,
        selection: RackInstrumentSelection,
        id: PluginId,
        rate: f64,
        remember: bool,
    ) -> Result<Arc<Approved>, NotaResult> {
        if self
            .pending
            .as_ref()
            .is_none_or(|pending| pending.receipt != selection || pending.id != id)
        {
            return Err(NotaResult::InvalidArg);
        }
        let pending = self.pending.take().expect("matching pending selection");
        let approved = Approved {
            id,
            binary: pending.binary.approve(),
            worker: pending.worker,
        };
        let host = approved.open::<INSTRUMENT>(rate, &[], false)?;
        if remember {
            super::catalog::remember_verified_binary(&host.info().descriptor)?;
        }
        let approved = Arc::new(approved);
        Ok(approved)
    }

    fn install(&mut self, approved: Arc<Approved>) -> Result<(), NotaResult> {
        #[cfg(any(
            test,
            target_os = "linux",
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        if !INSTRUMENT {
            let mut diagnostic = DIAGNOSTIC_EFFECT.lock().map_err(|_| NotaResult::Unknown)?;
            *diagnostic = Some(Arc::downgrade(&approved));
        }
        self.approved = Some(approved);
        Ok(())
    }
}

impl Approved {
    pub(super) fn open<const INSTRUMENT: bool>(
        &self,
        rate: f64,
        bytes: &[u8],
        editor: bool,
    ) -> Result<PluginHost, NotaResult> {
        let state = (!bytes.is_empty())
            .then(|| PluginState::from_bytes(self.id, bytes.to_vec()))
            .transpose()
            .map_err(|_| NotaResult::InvalidArg)?;
        let mut host = self
            .worker
            .open_binary(self.id, &self.binary, rate, TIMEOUT, editor)
            .map_err(|_| NotaResult::InvalidArg)?;
        if host.info().instrument != INSTRUMENT {
            return Err(NotaResult::InvalidArg);
        }
        if let Some(state) = state {
            host.restore_state(&state)
                .map_err(|_| NotaResult::InvalidArg)?;
        }
        Ok(host)
    }
}

unsafe fn text<'a>(input: *const c_char) -> Result<&'a str, NotaResult> {
    if input.is_null() {
        return Err(NotaResult::InvalidArg);
    }
    unsafe { CStr::from_ptr(input) }
        .to_str()
        .map_err(|_| NotaResult::InvalidArg)
}

pub(super) unsafe fn stage<const INSTRUMENT: bool>(
    grant: &mut Permission<INSTRUMENT>,
    worker: *const c_char,
    artifact: *const c_char,
    id: *const c_char,
    output: *mut RackInstrumentSelection,
    allow_vst2: bool,
) -> Result<(), NotaResult> {
    if output.is_null() || !output.is_aligned() {
        return Err(NotaResult::InvalidArg);
    }
    let worker = Path::new(unsafe { text(worker) }?);
    let artifact = Path::new(unsafe { text(artifact) }?);
    let id = unsafe { text(id) }?
        .parse()
        .map_err(|_| NotaResult::InvalidArg)?;
    if !allow_vst2 && !matches!(id, PluginId::Vst3(_)) {
        return Err(NotaResult::InvalidArg);
    }
    let receipt = grant.stage(worker, artifact, id)?;
    unsafe { output.write(receipt) };
    Ok(())
}

pub(super) unsafe fn approve<const INSTRUMENT: bool>(
    grant: &mut Permission<INSTRUMENT>,
    id: *const c_char,
    receipt: *const RackInstrumentSelection,
    rate: f64,
    remember: bool,
) -> Result<Arc<Approved>, NotaResult> {
    if receipt.is_null() || !receipt.is_aligned() {
        return Err(NotaResult::InvalidArg);
    }
    let id = unsafe { text(id) }?
        .parse()
        .map_err(|_| NotaResult::InvalidArg)?;
    grant.approve(unsafe { receipt.read() }, id, rate, remember)
}

/// Stages one explicit VST3 instrument selection without loading the binary.
///
/// # Safety
/// The paths and ID are NUL-terminated UTF-8. The output points to a writable receipt.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ndms_pluginhost_stage_rack_instrument(
    engine: *mut NotaEngine,
    worker: *const c_char,
    artifact: *const c_char,
    id: *const c_char,
    output: *mut RackInstrumentSelection,
) -> NotaResult {
    change(engine, |engine| {
        if engine.runtime.running() {
            return Err(NotaResult::InvalidArg);
        }
        unsafe {
            stage(
                &mut engine.hosted.rack_instrument,
                worker,
                artifact,
                id,
                output,
                false,
            )
        }
    })
}

/// Grants one exact staged instrument after verifying the owner-confirmed receipt.
///
/// # Safety
/// The ID is NUL-terminated UTF-8. The receipt points to a readable selection.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ndms_pluginhost_approve_rack_instrument(
    engine: *mut NotaEngine,
    id: *const c_char,
    receipt: *const RackInstrumentSelection,
) -> NotaResult {
    change(engine, |engine| {
        if engine.runtime.running() {
            return Err(NotaResult::InvalidArg);
        }
        let rate = engine.sample_rate();
        let remember = cfg!(any(
            test,
            target_os = "linux",
            all(
                windows,
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ));
        let approved = unsafe {
            approve(
                &mut engine.hosted.rack_instrument,
                id,
                receipt,
                rate,
                remember,
            )
        }?;
        super::rack_editor::capture_grant(engine, true);
        engine.hosted.rack_instrument.install(approved)?;
        engine.hosted.refresh_rack_instrument();
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn ndms_pluginhost_cancel_rack_instrument_selection(
    engine: *mut NotaEngine,
) -> NotaResult {
    change(engine, |engine| {
        engine.hosted.rack_instrument.pending = None;
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn ndms_pluginhost_revoke_rack_instrument(engine: *mut NotaEngine) -> NotaResult {
    change(engine, |engine| {
        super::rack_editor::capture_grant(engine, true);
        if engine.hosted.rack_instrument.id().is_some() {
            engine.stop_hosted_output();
        }
        engine.hosted.revoke_rack_instrument();
        Ok(())
    })
}

/// Stages one explicit VST3 effect selection without loading the binary.
///
/// # Safety
/// The paths and ID are NUL-terminated UTF-8. The output points to a writable receipt.
#[cfg(any(
    test,
    target_os = "linux",
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ndms_pluginhost_stage_rack_effect(
    engine: *mut NotaEngine,
    worker: *const c_char,
    artifact: *const c_char,
    id: *const c_char,
    output: *mut RackEffectSelection,
) -> NotaResult {
    change(engine, |engine| {
        if engine.runtime.running() {
            return Err(NotaResult::InvalidArg);
        }
        unsafe {
            stage(
                &mut engine.hosted.rack_effect,
                worker,
                artifact,
                id,
                output,
                false,
            )
        }
    })
}

/// Grants one exact staged effect after verifying the owner-confirmed receipt.
///
/// # Safety
/// The ID is NUL-terminated UTF-8. The receipt points to a readable selection.
#[cfg(any(
    test,
    target_os = "linux",
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ndms_pluginhost_approve_rack_effect(
    engine: *mut NotaEngine,
    id: *const c_char,
    receipt: *const RackEffectSelection,
) -> NotaResult {
    change(engine, |engine| {
        if engine.runtime.running() {
            return Err(NotaResult::InvalidArg);
        }
        let rate = engine.sample_rate();
        let approved = unsafe { approve(&mut engine.hosted.rack_effect, id, receipt, rate, true) }?;
        super::rack_editor::capture_grant(engine, false);
        engine.hosted.rack_effect.install(approved)?;
        engine.hosted.refresh_rack_effect();
        Ok(())
    })
}

#[cfg(any(
    test,
    target_os = "linux",
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[unsafe(no_mangle)]
pub extern "C" fn ndms_pluginhost_cancel_rack_effect_selection(
    engine: *mut NotaEngine,
) -> NotaResult {
    change(engine, |engine| {
        engine.hosted.rack_effect.pending = None;
        Ok(())
    })
}

#[cfg(any(
    test,
    target_os = "linux",
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[unsafe(no_mangle)]
pub extern "C" fn ndms_pluginhost_revoke_rack_effect(engine: *mut NotaEngine) -> NotaResult {
    change(engine, |engine| {
        super::rack_editor::capture_grant(engine, false);
        if engine.hosted.rack_effect.id().is_some() {
            engine.stop_hosted_output();
        }
        engine.hosted.rack_effect = Permission::default();
        engine.hosted.refresh_rack_effect();
        Ok(())
    })
}

#[cfg(any(
    test,
    target_os = "linux",
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
pub(crate) fn rack_diagnostic_host(catalog_index: i32) -> Option<PluginHost> {
    let id = super::catalog_rack_effect(catalog_index)?;
    let grant = DIAGNOSTIC_EFFECT.lock().ok()?.as_ref()?.upgrade()?;
    if grant.id != id || !matches!(id, PluginId::Vst3(_)) {
        return None;
    }
    grant.open::<false>(48_000.0, &[], false).ok()
}

#[cfg(test)]
#[path = "rack_effect_test.rs"]
mod rack_effect_test;
