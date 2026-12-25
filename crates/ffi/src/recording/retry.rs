// SPDX-License-Identifier: AGPL-3.0-only
// Discard scope and transport semantics follow Nota's EngineTakeRetry.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::NotaResult;
use crate::state::Engine;
use crate::transport::placement::{flat_bpm, place_audio_track};

use super::Take;

pub(crate) struct Attempt {
    undo_boundary: usize,
    bpm: f64,
    tracks: BTreeMap<i32, Value>,
    automation: Vec<crate::automation::write::TakeAutomation>,
}

impl Attempt {
    pub(super) fn begin(engine: &Engine, take: &Take) -> Self {
        let manifest = engine.document().manifest();
        let tracks = take
            .audio
            .iter()
            .map(|lane| lane.track)
            .chain(take.midi.iter().map(|lane| lane.track))
            .filter_map(|id| Some((id, manifest["tracks"][engine.track_index(id)?].clone())))
            .collect();
        Self {
            undo_boundary: engine.history.undo_boundary(),
            bpm: flat_bpm(manifest),
            tracks,
            automation: Vec::new(),
        }
    }

    pub(super) fn keep_track(&mut self, track: i32) {
        self.tracks.remove(&track);
    }

    pub(super) fn remember_automation(&mut self, base: crate::automation::write::TakeAutomation) {
        if !self.automation.iter().any(|saved| saved.same_lane(&base)) {
            self.automation.push(base);
        }
    }

    pub(crate) fn restore(
        &self,
        manifest: &mut Value,
        ids: &[i32],
        routes: &crate::tracks::identity::RoutingIdentities,
    ) {
        let bpm = flat_bpm(manifest);
        for (index, id) in ids.iter().enumerate() {
            let Some(base) = self.tracks.get(id) else {
                continue;
            };
            let mut base = base.clone();
            place_audio_track(&mut base, self.bpm, bpm, false);
            let track = &mut manifest["tracks"][index];
            let Some(track) = track.as_object_mut() else {
                continue;
            };
            for key in ["audioClips", "midiClips", "takes"] {
                if let Some(value) = base.get(key) {
                    track.insert(key.to_owned(), value.clone());
                } else {
                    track.remove(key);
                }
            }
        }
        self.restore_automation(manifest, ids, routes);
    }

    pub(crate) fn restore_automation(
        &self,
        manifest: &mut Value,
        ids: &[i32],
        routes: &crate::tracks::identity::RoutingIdentities,
    ) {
        for written in &self.automation {
            written.restore(manifest, ids, routes);
        }
    }
}

pub(super) fn arrangement(engine: &mut Engine, take: &Take) -> Result<(), NotaResult> {
    if let Some(attempt) = &take.attempt {
        crate::automation::write::finish(engine)?;
        engine.restore_recording_attempt(attempt.undo_boundary, attempt)?;
    }
    let restart = if take.started_transport {
        take.return_to
    } else {
        engine.transport_anchor()
    };
    engine.set_playing(!take.counted_in);
    engine.seek(restart)
}
