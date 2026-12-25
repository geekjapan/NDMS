// SPDX-License-Identifier: AGPL-3.0-only
// ABI follows Nota's public nota_engine.h.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::{cell::RefCell, collections::HashMap, sync::Arc};

use ndms_engine::{
    ActivityEndpoint, ActivityStripPlan, RoutingActivityPlan, RoutingActivityRequest,
    RoutingEndpointSerials,
};

use crate::{NotaEngine, access, state::MASTER_TRACK_ID, tracks::identity::RoutingIdentities};

#[derive(Default)]
pub(crate) struct RoutingActivity {
    requested: Arc<RoutingActivityRequest>,
    serials: RefCell<HashMap<u64, Arc<RoutingEndpointSerials>>>,
}

impl RoutingActivity {
    pub(crate) fn prepare(
        &self,
        identities: &RoutingIdentities,
        ids: &[i32],
    ) -> RoutingActivityPlan {
        let mut serials = self.serials.borrow_mut();
        let mut strip = |id| {
            let (audio, midi) = identities.activity_slots(id);
            let mut endpoint = |kind, slot| -> ActivityEndpoint {
                let identity = identities.query(id, -1, -1, kind, slot)?;
                let serials = Arc::clone(serials.entry(identity).or_default());
                Some((identity, serials))
            };
            ActivityStripPlan {
                boundary: endpoint(4, -1),
                instrument: endpoint(0, -1),
                audio: (0..audio).map(|slot| endpoint(1, slot as i32)).collect(),
                midi: (0..midi).map(|slot| endpoint(2, slot as i32)).collect(),
            }
        };
        RoutingActivityPlan {
            requested: Arc::clone(&self.requested),
            master: strip(MASTER_TRACK_ID),
            tracks: ids.iter().copied().map(strip).collect(),
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_routing_request_key_activity(handle: *mut NotaEngine) {
    access(handle, (), (), |engine| {
        engine.routing_activity.requested.request();
    });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_routing_midi_output_serial(
    handle: *const NotaEngine,
    track: i32,
    identity: u64,
) -> u64 {
    access(handle, 0, 0, |engine| {
        if identity == 0 || engine.routing_identities.query(track, -1, -1, 4, -1) != Some(identity)
        {
            return 0;
        }
        engine
            .routing_activity
            .serials
            .borrow()
            .get(&identity)
            .map_or(0, |state| state.midi_output_serial())
    })
}

type Address = (i32, i32, i32, i32, i32);

fn activity(handle: *const NotaEngine, address: Address, identity: u64, key: bool) -> (f32, u64) {
    let (track, rack, chain, kind, slot) = address;
    if identity == 0
        || !(if key {
            matches!(kind, 0 | 1)
        } else {
            matches!(kind, 0 | 1 | 2 | 4)
        })
    {
        return (0.0, 0);
    }
    access(handle, (0.0, 0), (0.0, 0), |engine| {
        if engine
            .routing_identities
            .query(track, rack, chain, kind, slot)
            != Some(identity)
        {
            return (0.0, 0);
        }
        let midi = engine
            .routing_activity
            .serials
            .borrow()
            .get(&identity)
            .map_or(0, |state| state.activity_serial(key));
        let peak = engine
            .routing_activity_readback()
            .map_or(0.0, |readback| readback.peak(identity, key));
        (peak, midi)
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_routing_key_activity(
    handle: *const NotaEngine,
    track: i32,
    rack: i32,
    chain: i32,
    kind: i32,
    slot: i32,
    identity: u64,
    peak: *mut f32,
    midi: *mut u64,
) {
    if !peak.is_null() && !midi.is_null() {
        let (value, serial) = activity(handle, (track, rack, chain, kind, slot), identity, true);
        // SAFETY: The caller supplies writable scalar result pointers.
        unsafe {
            peak.write(value);
            midi.write(serial);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn nota_routing_output_activity(
    handle: *const NotaEngine,
    track: i32,
    rack: i32,
    chain: i32,
    kind: i32,
    slot: i32,
    identity: u64,
    peak: *mut f32,
    midi: *mut u64,
) {
    if !peak.is_null() && !midi.is_null() {
        let (value, serial) = activity(handle, (track, rack, chain, kind, slot), identity, false);
        // SAFETY: The caller supplies writable scalar result pointers.
        unsafe {
            peak.write(value);
            midi.write(serial);
        }
    }
}
