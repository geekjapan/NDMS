// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::HashMap;

use ndms_plugins::{PluginError, PluginHost, PluginId, PluginState};
use ndms_racks::{Child, Payload};

use crate::plugin_editor::{self, EditorLease};
use crate::rack::{edit_rack, read_rack};
use crate::state::{Engine, MASTER_TRACK_ID};
use crate::{NotaEngine, NotaResult, access};

use super::runtime::STOCK_ID;

const MAX_EDITORS: usize = 8;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Target {
    pub track: i32,
    pub host: i32,
    pub chain: i32,
    pub slot: Option<i32>,
}

impl Target {
    fn resolve(self, engine: &Engine) -> Option<(u64, PluginId, Vec<u8>)> {
        let rack = read_rack(engine, self.track, self.host).ok()?;
        let chain = rack.chains.get(usize::try_from(self.chain).ok()?)?;
        let (device, kind, slot) = if let Some(slot) = self.slot {
            (chain.effects.get(usize::try_from(slot).ok()?)?, 1, slot)
        } else {
            (&chain.instrument, 0, -1)
        };
        if device.kind != -1 || (self.slot.is_some() && device.plugin_id != STOCK_ID) {
            return None;
        }
        let id = engine
            .routing_identities
            .query(self.track, self.host, self.chain, kind, slot)?;
        Some((
            id,
            device.plugin_id.parse().ok()?,
            device.payload.bytes()?.to_vec(),
        ))
    }

    fn set_state(self, engine: &mut Engine, state: Vec<u8>) -> Result<(), NotaResult> {
        let chain = usize::try_from(self.chain).map_err(|_| NotaResult::InvalidArg)?;
        edit_rack(engine, self.track, self.host, false, |rack| {
            let chain = rack.chains.get_mut(chain).ok_or(NotaResult::InvalidArg)?;
            let device: &mut Child = if let Some(slot) = self.slot {
                chain
                    .effects
                    .get_mut(slot as usize)
                    .ok_or(NotaResult::InvalidArg)?
            } else {
                &mut chain.instrument
            };
            device.payload = Payload::Bytes(state);
            Ok(())
        })
    }
}

struct Editor {
    target: Target,
    id: PluginId,
    host: PluginHost,
    keys: EditorLease,
    authored: Vec<u8>,
    observed: PluginState,
    announced: bool,
}

impl Editor {
    fn inspect(
        &mut self,
        authored: Vec<u8>,
        claims: &[i32],
    ) -> Result<(bool, Option<PluginState>), PluginError> {
        if self.authored != authored {
            let state = PluginState::from_bytes(self.id, authored.clone())?;
            self.host.restore_state(&state)?;
            self.observed = self.host.save_state()?;
            self.authored = authored;
        }
        let (window, keys) = self.host.service_editor(claims)?;
        self.keys.deliver(keys);
        if window.is_none() {
            self.keys.release();
        }
        let state = self.host.save_state()?;
        let dirty = state.as_bytes() != self.observed.as_bytes();
        Ok((window.is_some(), dirty.then_some(state)))
    }
}

#[derive(Default)]
pub(super) struct Editors(HashMap<u64, Editor>);

impl Editors {
    pub(super) fn discard_instruments(&mut self) {
        self.0.retain(|_, editor| editor.target.slot.is_some());
    }

    pub(super) fn effect_open(&self, target: Target) -> bool {
        self.0.values().any(|editor| editor.target == target)
    }
}

pub(crate) fn open(handle: *mut NotaEngine, target: Target) {
    access(handle, (), (), |engine| {
        let _ = open_editor(engine, target);
    });
}

fn open_editor(engine: &mut Engine, target: Target) -> Result<(), NotaResult> {
    if engine.runtime.running() {
        return Err(NotaResult::InvalidArg);
    }
    let (identity, id, authored) = target.resolve(engine).ok_or(NotaResult::InvalidArg)?;
    let claims = plugin_editor::claims();
    if let Some(editor) = engine.hosted.rack_editors.0.get_mut(&identity) {
        editor
            .host
            .service_editor(&claims)
            .and_then(|(_, events)| {
                editor.keys.deliver(events);
                editor.host.open_editor()
            })
            .map_err(|_| NotaResult::Unknown)?;
        return Ok(());
    }
    if engine.hosted.rack_editors.0.len() >= MAX_EDITORS {
        return Err(NotaResult::InvalidArg);
    }
    let rate = engine.sample_rate();
    let mut host = if target.slot.is_some() {
        engine.hosted.open_stock_rack(rate, &authored)?
    } else {
        engine
            .hosted
            .rack_instrument
            .open(id, rate, &authored, true)?
    };
    let observed = host.save_state().map_err(|_| NotaResult::Unknown)?;
    let (_, events) = host
        .service_editor(&claims)
        .map_err(|_| NotaResult::Unknown)?;
    host.open_editor().map_err(|_| NotaResult::Unknown)?;
    let mut keys = EditorLease::default();
    keys.deliver(events);
    engine.hosted.rack_editors.0.insert(
        identity,
        Editor {
            target,
            id,
            host,
            keys,
            authored,
            observed,
            announced: false,
        },
    );
    engine.hosted.invalidate();
    Ok(())
}

fn current_targets(engine: &Engine) -> impl Iterator<Item = Target> + '_ {
    let voice = engine.hosted.rack_instrument.id().map(|id| id.to_string());
    let tracks = std::iter::once(MASTER_TRACK_ID)
        .chain((0..engine.track_count() as usize).filter_map(|index| engine.track_id(index)));
    tracks.flat_map(move |track| {
        let effects = engine
            .routing_identities
            .rack_plugin_effects(track, STOCK_ID)
            .map(move |(host, chain, slot)| Target {
                track,
                host,
                chain,
                slot: Some(slot),
            });
        let instruments = voice.clone().into_iter().flat_map(move |id| {
            engine
                .routing_identities
                .rack_plugin_instruments(track, &id)
                .map(move |(host, chain)| Target {
                    track,
                    host,
                    chain,
                    slot: None,
                })
                .collect::<Vec<_>>()
        });
        effects.chain(instruments)
    })
}

pub(super) fn service(engine: &mut Engine) -> i32 {
    if engine.hosted.rack_editors.0.is_empty() {
        return 0;
    }
    let targets = current_targets(engine)
        .filter_map(|target| {
            let (identity, id, state) = target.resolve(engine)?;
            Some((identity, (target, id, state)))
        })
        .collect::<HashMap<_, _>>();
    let claims = plugin_editor::claims();
    let before = engine.hosted.rack_editors.0.len();
    let mut editors = std::mem::take(&mut engine.hosted.rack_editors.0);
    let mut changes = 0i32;
    editors.retain(|identity, editor| {
        let was_announced = editor.announced;
        let keep = service_editor(engine, &targets, &claims, *identity, editor, &mut changes);
        if !keep && was_announced {
            changes = changes.saturating_add(1);
        }
        keep
    });
    let removed = before - editors.len();
    engine.hosted.rack_editors.0 = editors;
    if removed > 0 {
        engine.hosted.invalidate();
    }
    changes
}

fn service_editor(
    engine: &mut Engine,
    targets: &HashMap<u64, (Target, PluginId, Vec<u8>)>,
    claims: &[i32],
    identity: u64,
    editor: &mut Editor,
    changes: &mut i32,
) -> bool {
    let Some((target, id, authored)) = targets.get(&identity) else {
        return false;
    };
    if editor.id != *id || !engine.hosted.validate_rack_editor(*target, *id) {
        return false;
    }
    editor.target = *target;
    let (visible, state) = match editor.inspect(authored.clone(), claims) {
        Ok(result) => result,
        Err(error) => {
            editor.keys.release();
            return matches!(error, PluginError::Rejected(_) | PluginError::InvalidState);
        }
    };
    if visible && !editor.announced {
        editor.announced = true;
        *changes = changes.saturating_add(1);
    }
    if let Some(state) = state {
        let bytes = state.as_bytes().to_vec();
        if target.set_state(engine, bytes.clone()).is_err() {
            return true;
        }
        editor.authored = bytes;
        editor.observed = state;
        if editor.announced {
            *changes = changes.saturating_add(1);
        }
    }
    visible
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_host::rack_instrument;
    #[cfg(target_os = "macos")]
    use crate::plugin_host::runtime;
    use crate::rack_dev::plugin;
    use ndms_racks::{Chain, RackKind, RackState};
    use serde_json::json;
    use std::ffi::CString;
    use std::mem::MaybeUninit;

    struct OwnedEngine(*mut NotaEngine);

    impl Drop for OwnedEngine {
        fn drop(&mut self) {
            crate::nota_engine_destroy(self.0);
        }
    }

    fn path(name: &str) -> CString {
        CString::new(std::env::var(name).expect("an explicitly selected local fixture")).unwrap()
    }

    fn make_rack(engine: &mut Engine, kind: i32) -> i32 {
        engine
            .add_track_row(json!({
                "type": 1, "instrument": {"kind": kind}, "volume": 1, "pan": 0,
            }))
            .unwrap()
    }

    fn append(engine: &mut Engine, target: Target, id: PluginId) {
        let rate = engine.sample_rate();
        let mut node = if target.slot.is_some() {
            engine.hosted.open_stock_rack(rate, &[]).unwrap()
        } else {
            engine.hosted.open_rack_instrument(id, rate, &[]).unwrap()
        };
        let state = node.save_state().unwrap().as_bytes().to_vec();
        edit_rack(engine, target.track, target.host, true, |rack| {
            let mut leaf = Chain::default();
            let child = Child {
                plugin_id: id.to_string(),
                payload: Payload::Bytes(state),
                ..Child::default()
            };
            if target.slot.is_some() {
                leaf.effects.push(child);
            } else {
                leaf.instrument = child;
            }
            rack.chains.push(leaf);
            Ok(())
        })
        .unwrap();
    }

    fn confirm_and_edit(engine: &mut Engine, target: Target, normalized: f32) {
        let (id, _, before) = target.resolve(engine).unwrap();
        let editor = engine
            .hosted
            .rack_editors
            .0
            .get_mut(&id)
            .expect("owned rack editor worker");
        let window = editor
            .host
            .editor_status()
            .unwrap()
            .expect("real native window");
        assert!(window.window_number > 0 && window.width > 0 && window.height > 0);
        let parameter = editor.host.info().parameters[0].clone();
        let native = parameter.min + (parameter.max - parameter.min) * normalized;
        editor.host.set_parameter(parameter.id, native).unwrap();
        assert!(service(engine) > 0);
        let (_, _, after) = target.resolve(engine).unwrap();
        assert_ne!(before, after);
        let editor = engine.hosted.rack_editors.0.get_mut(&id).unwrap();
        editor.host.close_editor().unwrap();
        assert!(service(engine) > 0 && !engine.hosted.rack_editors.0.contains_key(&id));
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "opens only the explicitly selected AULowpass worker's owned window"]
    fn stock_rack_device_editor_routes_actual_window_and_state() {
        let worker = path("NDMS_TEST_STOCK_GUI_WORKER");
        let handle = OwnedEngine(crate::nota_engine_create());
        assert!(!handle.0.is_null());
        assert!(matches!(
            unsafe { runtime::ndms_pluginhost_allow_stock_au(handle.0, worker.as_ptr()) },
            NotaResult::Ok
        ));
        let target = access(handle.0, None, None, |engine| {
            let track = make_rack(engine, 3);
            let target = Target {
                track,
                host: -1,
                chain: 0,
                slot: Some(0),
            };
            append(engine, target, PluginId::AppleLowPass);
            Some(target)
        })
        .unwrap();

        plugin::nota_rack_open_chain_device_editor(handle.0, target.track, target.chain, 0);
        access(handle.0, (), (), |engine| {
            confirm_and_edit(engine, target, 0.3)
        });
        assert!(
            (plugin::nota_rackdev_chain_device_plugin_param_get(
                handle.0,
                target.track,
                -1,
                0,
                0,
                0
            ) - 0.3)
                .abs()
                < 0.001
        );
        plugin::nota_rackdev_open_chain_device_editor(
            handle.0,
            target.track,
            target.host,
            target.chain,
            0,
        );
        access(handle.0, (), (), |engine| {
            confirm_and_edit(engine, target, 0.7)
        });
        assert!(
            (plugin::nota_rackdev_chain_device_plugin_param_get(
                handle.0,
                target.track,
                -1,
                0,
                0,
                0
            ) - 0.7)
                .abs()
                < 0.001
        );

        plugin::nota_rack_open_chain_device_editor(handle.0, target.track, target.chain, 0);
        access(handle.0, (), (), |engine| {
            let (identity, _, committed) = target.resolve(engine).unwrap();
            let editor = engine.hosted.rack_editors.0.get_mut(&identity).unwrap();
            assert!(!editor.announced);
            editor.host.close_editor().unwrap();
            assert_eq!(service(engine), 0);
            assert!(!engine.hosted.rack_editors.0.contains_key(&identity));
            assert_eq!(target.resolve(engine).unwrap().2, committed);
        });
    }

    #[test]
    #[ignore = "opens only the approved self-built VST3 instrument fixture's owned window"]
    fn rack_instrument_editor_routes_root_and_nested_pad_native_windows() {
        let worker = path("NDMS_TEST_VST3_GUI_WORKER");
        let fixture = path("NDMS_TEST_VST3_GUI_FIXTURE");
        let identifier = c"vst3:4e444d53544553544e4f544556335431";
        let id: PluginId = identifier.to_str().unwrap().parse().unwrap();
        let handle = OwnedEngine(crate::nota_engine_create());
        assert!(!handle.0.is_null());
        let mut receipt = MaybeUninit::uninit();
        assert!(matches!(
            unsafe {
                rack_instrument::ndms_pluginhost_stage_rack_instrument(
                    handle.0,
                    worker.as_ptr(),
                    fixture.as_ptr(),
                    identifier.as_ptr(),
                    receipt.as_mut_ptr(),
                )
            },
            NotaResult::Ok
        ));
        assert!(matches!(
            unsafe {
                rack_instrument::ndms_pluginhost_approve_rack_instrument(
                    handle.0,
                    identifier.as_ptr(),
                    receipt.as_ptr(),
                )
            },
            NotaResult::Ok
        ));
        let targets = access(handle.0, None, None, |engine| {
            let root = Target {
                track: make_rack(engine, 3),
                host: -1,
                chain: 0,
                slot: None,
            };
            append(engine, root, id);
            let nested = Target {
                track: make_rack(engine, 3),
                host: -100_000,
                chain: 0,
                slot: None,
            };
            edit_rack(engine, nested.track, -1, true, |rack| {
                rack.chains.push(Chain {
                    instrument: Child {
                        kind: 4,
                        payload: Payload::Rack(Box::new(RackState::empty(RackKind::Drum))),
                        ..Child::default()
                    },
                    ..Chain::default()
                });
                Ok(())
            })
            .unwrap();
            append(engine, nested, id);
            Some((root, nested))
        })
        .unwrap();

        plugin::nota_rack_open_chain_instrument_editor(handle.0, targets.0.track, targets.0.chain);
        access(handle.0, (), (), |engine| {
            confirm_and_edit(engine, targets.0, 0.3)
        });
        assert!(
            (crate::rack::nota_rack_chain_instrument_param_get(handle.0, targets.0.track, 0, 0)
                - 0.3)
                .abs()
                < 0.001
        );
        plugin::nota_rackdev_open_chain_instrument_editor(
            handle.0,
            targets.1.track,
            targets.1.host,
            targets.1.chain,
        );
        access(handle.0, (), (), |engine| {
            confirm_and_edit(engine, targets.1, 0.7)
        });
        assert!(
            (crate::rack_dev::instrument::nota_rackdev_chain_instrument_param_get(
                handle.0,
                targets.1.track,
                targets.1.host,
                0,
                0
            ) - 0.7)
                .abs()
                < 0.001
        );
    }
}
