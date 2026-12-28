// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::HashMap;

use ndms_plugins::{PluginError, PluginHost, PluginId, PluginState};
use ndms_racks::{Child, Payload};

use crate::plugin_editor::{self, EditorLease};
use crate::rack::{Address, edit_rack, read_rack};
use crate::state::{Engine, MASTER_TRACK_ID};
use crate::{NotaEngine, NotaResult, access};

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
        if device.kind != -1 {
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
pub(super) struct Editors {
    active: HashMap<u64, Editor>,
    pending_changes: i32,
}

impl Editors {
    fn retain(&mut self, keep: impl Fn(u64, &Editor) -> bool) {
        self.active.retain(|identity, editor| {
            let retained = keep(*identity, editor);
            if !retained && editor.announced {
                self.pending_changes = self.pending_changes.saturating_add(1);
            }
            retained
        });
    }

    pub(super) fn retain_current(&mut self, keep: impl Fn(u64, PluginId) -> bool) {
        self.retain(|identity, editor| keep(identity, editor.id));
    }

    pub(super) fn discard_instruments(&mut self) {
        self.retain(|_, editor| editor.target.slot.is_some());
    }

    #[cfg(any(
        test,
        target_os = "linux",
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    pub(super) fn discard_binary_effects(&mut self) {
        self.retain(|_, editor| {
            editor.target.slot.is_none() || editor.id == PluginId::AppleLowPass
        });
    }

    pub(super) fn effect_open(&self, target: Target) -> bool {
        self.active.values().any(|editor| editor.target == target)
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
    if !engine.hosted.validate_rack_editor(target, id) {
        return Err(NotaResult::InvalidArg);
    }
    let claims = plugin_editor::claims();
    if let Some(editor) = engine.hosted.rack_editors.active.get_mut(&identity) {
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
    if engine.hosted.rack_editors.active.len() >= MAX_EDITORS {
        return Err(NotaResult::InvalidArg);
    }
    let rate = engine.sample_rate();
    let mut host = if target.slot.is_some() {
        engine.hosted.open_rack_effect(id, rate, &authored, true)?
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
    engine.hosted.rack_editors.active.insert(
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
        let effects = engine.hosted.rack_effect_ids().flat_map(move |id| {
            engine
                .routing_identities
                .rack_plugin_effects(track, &id.to_string())
                .map(|(host, chain, slot)| Target {
                    track,
                    host,
                    chain,
                    slot: Some(slot),
                })
                .collect::<Vec<_>>()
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

pub(crate) fn capture_rack(engine: &mut Engine, track: i32, host: i32) {
    capture(engine, |target, _| {
        target.track == track
            && (target.host == host
                || (host == -1 && matches!(Address::from_host(target.host), Ok(Address::Pad(_)))))
    });
}

pub(crate) fn capture_leaf(engine: &mut Engine, leaf: Target) {
    capture(engine, |target, _| {
        target == leaf
            || (leaf.slot.is_none()
                && leaf.host == -1
                && leaf.track == target.track
                && matches!(Address::from_host(target.host), Ok(Address::Pad(index)) if index == leaf.chain as usize))
    });
}

pub(super) fn capture_grant(engine: &mut Engine, instrument: bool) {
    capture(engine, |target, id| {
        if instrument {
            target.slot.is_none()
        } else {
            target.slot.is_some() && matches!(id, PluginId::Vst3(_))
        }
    });
}

fn capture(engine: &mut Engine, select: impl Fn(Target, PluginId) -> bool) {
    let changes = service_matching(engine, select, false);
    let pending = &mut engine.hosted.rack_editors.pending_changes;
    *pending = pending.saturating_add(changes);
}

pub(super) fn service(engine: &mut Engine) -> i32 {
    let pending = std::mem::take(&mut engine.hosted.rack_editors.pending_changes);
    pending.saturating_add(service_matching(engine, |_, _| true, true))
}

fn service_matching(
    engine: &mut Engine,
    select: impl Fn(Target, PluginId) -> bool,
    prune: bool,
) -> i32 {
    if engine.hosted.rack_editors.active.is_empty() {
        return 0;
    }
    let targets = current_targets(engine)
        .filter_map(|target| {
            let (identity, id, state) = target.resolve(engine)?;
            Some((identity, (target, id, state)))
        })
        .collect::<HashMap<_, _>>();
    let claims = plugin_editor::claims();
    let before = engine.hosted.rack_editors.active.len();
    let mut editors = std::mem::take(&mut engine.hosted.rack_editors.active);
    let mut changes = 0i32;
    editors.retain(|identity, editor| {
        if !prune
            && !targets
                .get(identity)
                .is_some_and(|(target, id, _)| select(*target, *id))
        {
            return true;
        }
        let was_announced = editor.announced;
        let keep = service_editor(engine, &targets, &claims, *identity, editor, &mut changes);
        if !keep && was_announced {
            changes = changes.saturating_add(1);
        }
        keep
    });
    let removed = before - editors.len();
    engine.hosted.rack_editors.active = editors;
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

    fn native_edit(engine: &mut Engine, target: Target, normalized: f32) -> (u64, Vec<u8>) {
        let (id, _, before) = target.resolve(engine).unwrap();
        let editor = engine
            .hosted
            .rack_editors
            .active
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
        (id, before)
    }

    fn confirm_and_edit(engine: &mut Engine, target: Target, normalized: f32) {
        let (id, before) = native_edit(engine, target, normalized);
        assert!(service(engine) > 0);
        let (_, _, after) = target.resolve(engine).unwrap();
        assert_ne!(before, after);
        let editor = engine.hosted.rack_editors.active.get_mut(&id).unwrap();
        editor.host.close_editor().unwrap();
        assert!(service(engine) > 0 && !engine.hosted.rack_editors.active.contains_key(&id));
    }

    const GAIN_ID: &std::ffi::CStr = c"vst3:4e444d53544553544741494e56335431";

    fn approve_gain(e: *mut NotaEngine, worker: &CString, fixture: &CString) {
        let mut receipt = MaybeUninit::uninit();
        assert_eq!(
            unsafe {
                rack_instrument::ndms_pluginhost_stage_rack_effect(
                    e,
                    worker.as_ptr(),
                    fixture.as_ptr(),
                    GAIN_ID.as_ptr(),
                    receipt.as_mut_ptr(),
                )
            },
            NotaResult::Ok
        );
        assert_eq!(
            unsafe {
                rack_instrument::ndms_pluginhost_approve_rack_effect(
                    e,
                    GAIN_ID.as_ptr(),
                    receipt.as_ptr(),
                )
            },
            NotaResult::Ok
        );
    }

    fn gain_rack(worker: &CString, fixture: &CString) -> (OwnedEngine, Target, Target) {
        let handle = OwnedEngine(crate::nota_engine_create());
        let e = handle.0;
        approve_gain(e, worker, fixture);
        let catalog =
            unsafe { super::super::catalog::nota_pluginhost_index_of_id(GAIN_ID.as_ptr()) };
        assert!(catalog >= 0);
        let track = access(e, 0, 0, |engine| make_rack(engine, 3));
        let root = Target {
            track,
            host: -1,
            chain: 0,
            slot: Some(0),
        };
        let nested = Target {
            host: -100_000,
            ..root
        };
        assert_eq!(crate::rack::nota_rack_add_chain(e, track, 4), 0);
        assert_eq!(
            crate::rack_dev::nota_rackdev_add_chain(e, track, nested.host, 0),
            0
        );
        assert_eq!(
            plugin::nota_rack_add_plugin_chain_device(e, track, root.chain, catalog),
            0
        );
        assert_eq!(
            plugin::nota_rackdev_add_plugin_chain_device(
                e,
                track,
                nested.host,
                nested.chain,
                catalog
            ),
            0
        );

        (handle, root, nested)
    }

    fn effect_state(e: *mut NotaEngine, target: Target) -> Vec<u8> {
        let mut bytes = vec![0; 32 * 1024];
        let len = unsafe {
            crate::rack_dev::nota_rackdev_chain_device_get_state(
                e,
                target.track,
                target.host,
                target.chain,
                target.slot.unwrap(),
                bytes.as_mut_ptr(),
                bytes.len() as i32,
            )
        };
        assert!(len > 0 && len as usize <= bytes.len());
        bytes.truncate(len as usize);
        bytes
    }

    fn effect_gain(e: *mut NotaEngine, target: Target) -> f32 {
        plugin::nota_rackdev_chain_device_plugin_param_get(
            e,
            target.track,
            target.host,
            target.chain,
            target.slot.unwrap(),
            0,
        )
    }

    fn captured_project(e: *mut NotaEngine, track: i32) -> RackState {
        let mut bytes = vec![0; 2 * 32 * 1024 + 4096];
        let len = unsafe {
            crate::plugin_host::device::nota_plugin_get_state_without_previews(
                e,
                track,
                -1,
                bytes.as_mut_ptr(),
                bytes.len() as i32,
            )
        };
        assert!(len > 0 && len as usize <= bytes.len());
        RackState::decode(RackKind::Instrument, &bytes[..len as usize]).unwrap()
    }

    #[test]
    #[ignore = "needs an explicitly selected synthetic gain VST3, without a native window"]
    fn headless_rack_effect_capture_commits_closed_worker_state_on_read() {
        let worker = path("NDMS_TEST_RACK_EFFECT_WORKER");
        let artifact = path("NDMS_TEST_RACK_EFFECT_VST3");
        let (handle, root, nested) = gain_rack(&worker, &artifact);
        let e = handle.0;
        let before = effect_state(e, nested);
        access(e, (), (), |engine| {
            let (identity, id, authored) = nested.resolve(engine).unwrap();
            let mut host = engine
                .hosted
                .open_rack_effect(id, engine.sample_rate(), &authored, false)
                .unwrap();
            let observed = host.save_state().unwrap();
            let parameter = host.info().parameters[0].id;
            host.set_parameter(parameter, 0.375).unwrap();
            engine.hosted.rack_editors.active.insert(
                identity,
                Editor {
                    target: nested,
                    id,
                    host,
                    keys: EditorLease::default(),
                    authored,
                    observed,
                    announced: true,
                },
            );
        });
        let _ = effect_state(e, root);
        assert!(access(e, false, false, |engine| {
            nested.resolve(engine).unwrap().2 == before
        }));
        assert_eq!(effect_gain(e, root), 0.5);
        let rack = captured_project(e, root.track);
        let saved = rack.chains[0].instrument.payload.rack().unwrap().chains[0].effects[0]
            .payload
            .bytes()
            .unwrap();
        assert_ne!(saved, before);
        assert_eq!(effect_state(e, nested), saved);
        assert_eq!(effect_gain(e, nested), 0.375);
        assert_eq!(access(e, -1, -1, service), 2);
        assert_eq!(access(e, -1, -1, service), 0);
    }

    #[cfg(any(
        target_os = "linux",
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64"))
    ))]
    #[test]
    #[ignore = "opens the approved synthetic VST3 effect fixture's native windows"]
    fn approved_rack_effect_editor_routes_root_and_nested_native_windows() {
        let worker = path("NDMS_TEST_RACK_EFFECT_WORKER");
        let fixture = path("NDMS_TEST_RACK_EFFECT_GUI_VST3");
        let (handle, root, nested) = gain_rack(&worker, &fixture);
        let e = handle.0;
        let root_before = effect_state(e, root);
        let nested_before = effect_state(e, nested);

        plugin::nota_rack_open_chain_device_editor(e, root.track, root.chain, 0);
        access(e, (), (), |engine| {
            native_edit(engine, root, 0.25);
        });
        assert_ne!(effect_state(e, root), root_before);
        assert_eq!(effect_gain(e, root), 0.25);
        assert_eq!(effect_gain(e, nested), 0.5);

        plugin::nota_rackdev_open_chain_device_editor(
            e,
            nested.track,
            nested.host,
            nested.chain,
            0,
        );
        access(e, (), (), |engine| {
            native_edit(engine, nested, 0.75);
        });
        let rack = captured_project(e, nested.track);
        let saved = rack.chains[0].instrument.payload.rack().unwrap().chains[0].effects[0]
            .payload
            .bytes()
            .unwrap();
        assert_ne!(saved, nested_before);
        assert_eq!(effect_state(e, nested), saved);
        assert_eq!(effect_gain(e, root), 0.25);
        assert_eq!(effect_gain(e, nested), 0.75);

        access(e, (), (), |engine| {
            let (id, _) = native_edit(engine, root, 0.375);
            engine
                .hosted
                .rack_editors
                .active
                .get_mut(&id)
                .unwrap()
                .host
                .close_editor()
                .unwrap();
        });
        assert_ne!(effect_state(e, root), root_before);
        assert_eq!(effect_gain(e, root), 0.375);

        access(e, (), (), |engine| {
            native_edit(engine, nested, 0.625);
        });
        approve_gain(e, &worker, &fixture);
        assert_eq!(effect_gain(e, nested), 0.625);

        plugin::nota_rackdev_open_chain_device_editor(
            e,
            nested.track,
            nested.host,
            nested.chain,
            0,
        );
        access(e, (), (), |engine| {
            native_edit(engine, nested, 0.875);
        });
        assert_eq!(
            rack_instrument::ndms_pluginhost_revoke_rack_effect(e),
            NotaResult::Ok
        );
        assert_eq!(effect_gain(e, nested), 0.0);
        approve_gain(e, &worker, &fixture);
        assert_eq!(effect_gain(e, nested), 0.875);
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
            let editor = engine
                .hosted
                .rack_editors
                .active
                .get_mut(&identity)
                .unwrap();
            assert!(!editor.announced);
            editor.host.close_editor().unwrap();
            assert_eq!(service(engine), 0);
            assert!(!engine.hosted.rack_editors.active.contains_key(&identity));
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
