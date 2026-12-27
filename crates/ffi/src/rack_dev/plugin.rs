// SPDX-License-Identifier: AGPL-3.0-only

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
use std::ffi::c_char;

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
use ndms_plugins::{PluginHost, PluginId};

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
use crate::change;
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
use crate::plugin_host::{catalog_rack_effect, normalized_stock_value};
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
use crate::rack::edit_rack;
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
use crate::rack::rack_string;
use crate::rack::read_rack;
use crate::state::Engine;
use crate::{NotaEngine, NotaResult, access};
use ndms_racks::Child;
#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
use ndms_racks::{Payload, RackKind};

#[derive(Clone, Copy)]
pub(crate) struct Address {
    pub track: i32,
    pub host: i32,
    pub chain: i32,
    pub slot: i32,
}

impl Address {
    fn child<'a>(&self, state: &'a ndms_racks::RackState) -> Option<&'a Child> {
        state
            .chains
            .get(usize::try_from(self.chain).ok()?)?
            .effects
            .get(usize::try_from(self.slot).ok()?)
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    fn plugin<'a>(&self, rack: &'a ndms_racks::RackState) -> Option<(PluginId, &'a [u8])> {
        let child = self.child(rack)?;
        (child.kind == -1).then_some(())?;
        Some((child.plugin_id.parse().ok()?, child.payload.bytes()?))
    }

    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    fn control<R>(
        &self,
        engine: &mut Engine,
        f: impl FnOnce(&mut PluginHost) -> Option<R>,
    ) -> Option<R> {
        let state = read_rack(engine, self.track, self.host).ok()?;
        let (plugin, bytes) = self.plugin(&state)?;
        let id = engine
            .routing_identities
            .query(self.track, self.host, self.chain, 1, self.slot)?;
        let rate = engine.sample_rate();
        let plugin = engine
            .hosted
            .rack_effect_control(id, plugin, bytes, rate)
            .ok()?;
        f(plugin)
    }
}

pub(super) fn restore(
    engine: &mut Engine,
    address: Address,
    bytes: &[u8],
) -> Option<Result<(), NotaResult>> {
    let rack = read_rack(engine, address.track, address.host).ok()?;
    let child = address.child(&rack)?;
    if child.kind != -1 || child.plugin_id.is_empty() {
        return None;
    }
    #[cfg(not(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    )))]
    {
        let _ = bytes;
        Some(Err(NotaResult::InvalidArg))
    }
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    Some((|| {
        let invalid = NotaResult::InvalidArg;
        if engine.runtime.running() || bytes.is_empty() {
            return Err(invalid);
        }
        let id = child.plugin_id.parse().map_err(|_| invalid)?;
        let _validated = engine
            .hosted
            .open_rack_effect(id, engine.sample_rate(), bytes, false)?;
        let chain = usize::try_from(address.chain).map_err(|_| invalid)?;
        let slot = usize::try_from(address.slot).map_err(|_| invalid)?;
        edit_rack(engine, address.track, address.host, true, |rack| {
            let child = rack
                .chains
                .get_mut(chain)
                .and_then(|chain| chain.effects.get_mut(slot))
                .ok_or(invalid)?;
            child.payload = Payload::Bytes(bytes.to_vec());
            Ok(())
        })
    })())
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
fn add(
    engine: &mut Engine,
    track: i32,
    host: i32,
    chain: i32,
    catalog: i32,
) -> Result<i32, NotaResult> {
    let invalid = NotaResult::InvalidArg;
    let state = read_rack(engine, track, host)?;
    let chain = usize::try_from(chain).map_err(|_| invalid)?;
    if engine.runtime.running()
        || state.kind == RackKind::Midi
        || state.chains.get(chain).is_none()
        || engine.hosted.rack_plugin_full(
            &engine.routing_identities,
            &(0..engine.track_count() as usize)
                .filter_map(|i| engine.track_id(i))
                .collect::<Vec<_>>(),
        )
    {
        return Err(invalid);
    }
    let id = catalog_rack_effect(catalog).ok_or(invalid)?;
    let mut plugin = engine
        .hosted
        .open_rack_effect(id, engine.sample_rate(), &[], false)?;
    let state = plugin.save_state().map_err(|_| NotaResult::Unknown)?;
    edit_rack(engine, track, host, true, |rack| {
        let effects = &mut rack.chains.get_mut(chain).ok_or(invalid)?.effects;
        let index = i32::try_from(effects.len()).map_err(|_| invalid)?;
        effects.push(Child {
            plugin_id: id.to_string(),
            payload: Payload::Bytes(state.as_bytes().to_vec()),
            ..Child::default()
        });
        Ok(index)
    })
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_add_plugin_chain_device(
    e: *mut NotaEngine,
    track: i32,
    chain: i32,
    catalog: i32,
) -> i32 {
    access(e, -1, -1, |engine| {
        add(engine, track, -1, chain, catalog).unwrap_or(-1)
    })
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_add_plugin_chain_device(
    e: *mut NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    catalog: i32,
) -> i32 {
    access(e, -1, -1, |engine| {
        add(engine, track, host, chain, catalog).unwrap_or(-1)
    })
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_device_plugin_param_count(
    e: *const NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    slot: i32,
) -> i32 {
    access(e, 0, 0, |engine| {
        Address {
            track,
            host,
            chain,
            slot,
        }
        .control(engine, |plugin| {
            i32::try_from(plugin.info().parameters.len()).ok()
        })
        .unwrap_or(0)
    })
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_device_plugin_param_name(
    e: *const NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    slot: i32,
    param: i32,
) -> *const c_char {
    let empty = rack_string("");
    access(e, empty, empty, |engine| {
        let Ok(index) = usize::try_from(param) else {
            return empty;
        };
        Address {
            track,
            host,
            chain,
            slot,
        }
        .control(engine, |plugin| {
            Some(rack_string(&plugin.info().parameters.get(index)?.name))
        })
        .unwrap_or(empty)
    })
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_device_plugin_param_get(
    e: *const NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    slot: i32,
    param: i32,
) -> f32 {
    access(e, 0.0, 0.0, |engine| {
        let Ok(index) = usize::try_from(param) else {
            return 0.0;
        };
        Address {
            track,
            host,
            chain,
            slot,
        }
        .control(engine, |plugin| {
            let parameter = plugin.info().parameters.get(index)?.clone();
            Some(normalized_stock_value(
                plugin.parameter(parameter.id).ok()?,
                &parameter,
            ))
        })
        .unwrap_or(0.0)
    })
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_chain_device_plugin_param_set(
    e: *mut NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    slot: i32,
    param: i32,
    value: f32,
) -> NotaResult {
    let invalid = NotaResult::InvalidArg;
    change(e, |engine| {
        let index = usize::try_from(param).map_err(|_| invalid)?;
        if !value.is_finite() || engine.runtime.running() {
            return Err(invalid);
        }
        let address = Address {
            track,
            host,
            chain,
            slot,
        };
        let state = read_rack(engine, track, host)?;
        let (id, bytes) = address.plugin(&state).ok_or(invalid)?;
        let mut plugin = engine
            .hosted
            .open_rack_effect(id, engine.sample_rate(), bytes, false)?;
        let parameter = plugin.info().parameters.get(index).ok_or(invalid)?;
        let value = parameter.min + (parameter.max - parameter.min) * value.clamp(0.0, 1.0);
        plugin
            .set_parameter(parameter.id, value)
            .map_err(|_| invalid)?;
        let state = plugin.save_state().map_err(|_| invalid)?;
        let chain = usize::try_from(chain).map_err(|_| invalid)?;
        let slot = usize::try_from(slot).map_err(|_| invalid)?;
        edit_rack(engine, track, host, false, |rack| {
            let child = rack
                .chains
                .get_mut(chain)
                .and_then(|chain| chain.effects.get_mut(slot))
                .ok_or(invalid)?;
            child.payload = Payload::Bytes(state.as_bytes().to_vec());
            Ok(())
        })
    })
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
fn add_instrument(
    engine: &mut Engine,
    track: i32,
    host: i32,
    catalog: i32,
) -> Result<i32, NotaResult> {
    let invalid = NotaResult::InvalidArg;
    let state = read_rack(engine, track, host)?;
    if engine.runtime.running()
        || !matches!(state.kind, RackKind::Instrument | RackKind::Drum)
        || state.chains.len() >= super::chain_limit(state.kind)
        || engine.hosted.rack_plugin_full(
            &engine.routing_identities,
            &(0..engine.track_count() as usize)
                .filter_map(|i| engine.track_id(i))
                .collect::<Vec<_>>(),
        )
    {
        return Err(invalid);
    }
    let id = crate::plugin_host::catalog_rack_instrument(catalog).ok_or(invalid)?;
    let mut plugin = engine
        .hosted
        .open_rack_instrument(id, engine.sample_rate(), &[])?;
    let state = plugin.save_state().map_err(|_| NotaResult::Unknown)?;
    edit_rack(engine, track, host, true, |rack| {
        let index = i32::try_from(rack.chains.len()).map_err(|_| invalid)?;
        rack.chains.push(ndms_racks::Chain {
            instrument: Child {
                plugin_id: id.to_string(),
                payload: Payload::Bytes(state.as_bytes().to_vec()),
                ..Child::default()
            },
            ..ndms_racks::Chain::default()
        });
        Ok(index)
    })
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_add_plugin_instrument_chain(
    e: *mut NotaEngine,
    track: i32,
    catalog: i32,
) -> i32 {
    access(e, -1, -1, |engine| {
        add_instrument(engine, track, -1, catalog).unwrap_or(-1)
    })
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_add_plugin_instrument_chain(
    e: *mut NotaEngine,
    track: i32,
    host: i32,
    catalog: i32,
) -> i32 {
    access(e, -1, -1, |engine| {
        add_instrument(engine, track, host, catalog).unwrap_or(-1)
    })
}

pub(crate) fn read_instrument<T: Copy>(
    e: *const NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    default: T,
    builtin: impl FnOnce(&Child) -> Option<T>,
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    hosted: impl FnOnce(&mut PluginHost) -> Option<T>,
) -> T {
    access(e, default, default, |engine| {
        let out = (|| {
            let rack = read_rack(engine, track, host).ok()?;
            let child = &rack.chains.get(usize::try_from(chain).ok()?)?.instrument;
            if child.kind != -1 || child.plugin_id.is_empty() {
                return builtin(child);
            }
            #[cfg(not(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            )))]
            {
                None
            }
            #[cfg(any(
                unix,
                all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
            ))]
            {
                let plugin_id = child.plugin_id.parse().ok()?;
                let target = engine.routing_identities.query(track, host, chain, 0, -1)?;
                let rate = engine.sample_rate();
                let plugin = engine
                    .hosted
                    .rack_instrument_control(target, plugin_id, child.payload.bytes()?, rate)
                    .ok()?;
                hosted(plugin)
            }
        })();
        out.unwrap_or(default)
    })
}

fn write_instrument_state(
    engine: &mut Engine,
    track: i32,
    host: i32,
    chain: i32,
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    undoable: bool,
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    f: impl FnOnce(&mut PluginHost) -> Result<Vec<u8>, NotaResult>,
) -> Option<Result<(), NotaResult>> {
    let rack = read_rack(engine, track, host).ok()?;
    let index = usize::try_from(chain).ok()?;
    let child = &rack.chains.get(index)?.instrument;
    if child.kind != -1 || child.plugin_id.is_empty() {
        return None;
    }
    #[cfg(not(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    )))]
    {
        Some(Err(NotaResult::InvalidArg))
    }
    #[cfg(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    Some((|| {
        let invalid = NotaResult::InvalidArg;
        if engine.runtime.running() {
            return Err(invalid);
        }
        let id = child.plugin_id.parse().map_err(|_| invalid)?;
        let mut node = engine.hosted.open_rack_instrument(
            id,
            engine.sample_rate(),
            child.payload.bytes().ok_or(invalid)?,
        )?;
        let bytes = f(&mut node)?;
        edit_rack(engine, track, host, undoable, |rack| {
            let chain = rack.chains.get_mut(index).ok_or(invalid)?;
            chain.instrument.payload = Payload::Bytes(bytes);
            Ok(())
        })
    })())
}

pub(crate) fn set_instrument_parameter(
    engine: &mut Engine,
    track: i32,
    host: i32,
    chain: i32,
    param: i32,
    value: f32,
) -> Option<Result<(), NotaResult>> {
    #[cfg(not(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    )))]
    let _ = (param, value);
    write_instrument_state(
        engine,
        track,
        host,
        chain,
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        false,
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        |plugin| {
            let invalid = NotaResult::InvalidArg;
            if !value.is_finite() {
                return Err(invalid);
            }
            let index = usize::try_from(param).map_err(|_| invalid)?;
            let info = plugin.info().parameters.get(index).ok_or(invalid)?;
            let value = info.min + (info.max - info.min) * value.clamp(0.0, 1.0);
            plugin.set_parameter(info.id, value).map_err(|_| invalid)?;
            Ok(plugin
                .save_state()
                .map_err(|_| NotaResult::Unknown)?
                .as_bytes()
                .to_vec())
        },
    )
}

pub(crate) fn restore_instrument_state(
    engine: &mut Engine,
    track: i32,
    host: i32,
    chain: i32,
    bytes: &[u8],
) -> Option<Result<(), NotaResult>> {
    #[cfg(not(any(
        unix,
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    )))]
    let _ = bytes;
    write_instrument_state(
        engine,
        track,
        host,
        chain,
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        true,
        #[cfg(any(
            unix,
            all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
        ))]
        |plugin| {
            let state =
                ndms_plugins::PluginState::from_bytes(plugin.info().descriptor.id, bytes.to_vec())
                    .map_err(|_| NotaResult::InvalidArg)?;
            plugin
                .restore_state(&state)
                .map_err(|_| NotaResult::InvalidArg)?;
            Ok(bytes.to_vec())
        },
    )
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_open_chain_device_editor(
    e: *mut NotaEngine,
    track: i32,
    chain: i32,
    slot: i32,
) {
    crate::plugin_host::rack_editor::open(
        e,
        crate::plugin_host::rack_editor::Target {
            track,
            host: -1,
            chain,
            slot: Some(slot),
        },
    );
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_open_chain_device_editor(
    e: *mut NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
    slot: i32,
) {
    crate::plugin_host::rack_editor::open(
        e,
        crate::plugin_host::rack_editor::Target {
            track,
            host,
            chain,
            slot: Some(slot),
        },
    );
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[unsafe(no_mangle)]
pub extern "C" fn nota_rack_open_chain_instrument_editor(
    e: *mut NotaEngine,
    track: i32,
    chain: i32,
) {
    crate::plugin_host::rack_editor::open(
        e,
        crate::plugin_host::rack_editor::Target {
            track,
            host: -1,
            chain,
            slot: None,
        },
    );
}

#[cfg(any(
    unix,
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
))]
#[unsafe(no_mangle)]
pub extern "C" fn nota_rackdev_open_chain_instrument_editor(
    e: *mut NotaEngine,
    track: i32,
    host: i32,
    chain: i32,
) {
    crate::plugin_host::rack_editor::open(
        e,
        crate::plugin_host::rack_editor::Target {
            track,
            host,
            chain,
            slot: None,
        },
    );
}
