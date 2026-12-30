// SPDX-License-Identifier: AGPL-3.0-only
// Twin instrument action dispatch follows Nota ea4778c2.

use std::{
    collections::VecDeque,
    hash::{DefaultHasher, Hash, Hasher},
};

use ndms_instruments::twin_authoring::TwinProgram;
use ndms_project::ProjectDocument;
use ndms_racks::Payload;
use serde_json::json;

use crate::{NotaResult, rack, state::Engine};

use super::{BAD, matching_track};

pub(crate) fn replace_state(
    document: &ProjectDocument,
    track: usize,
    bytes: &[u8],
) -> Result<ProjectDocument, NotaResult> {
    let previous = document.manifest()["tracks"][track]["instrument"]["state"].as_str();
    document
        .with_replaced_plugin_state(previous, bytes, |manifest, reference| {
            manifest["tracks"][track]["instrument"]["state"] = json!(reference);
        })
        .map_err(|_| BAD)
}

const RECORD_CAPACITY: usize = 256;

#[derive(Default)]
pub(crate) struct Editor {
    pattern: usize,
    recorder: Option<Recorder>,
    motion_record_lane: Option<i32>,
    publications: Option<Publications>,
}

/// How often a track's Twin has published its patterns (`Twin::publishPatterns`, `rev_`): the
/// empty set when it is built, the saved one, then every edit. A change made elsewhere (undo,
/// a restored state, a preset) counts when it is next seen.
struct Publications {
    count: u32,
    /// The document's reference to the state, and a digest of the patterns in it.
    state: Option<String>,
    patterns: Option<u64>,
}

#[derive(Clone, Default)]
struct Recorder {
    cursor: usize,
    down: u128,
    chord: Vec<u8>,
    velocity: u8,
    events: VecDeque<(u8, u8, bool)>,
}

pub(crate) fn record_note(engine: &mut Engine, track: i32, pitch: u8, velocity: u8, down: bool) {
    if engine.twin_editors.is_empty() {
        return;
    }
    let identity = engine.routing_identities.query(track, -1, -1, 0, -1);
    if let Some(recorder) = identity
        .and_then(|identity| engine.twin_editors.get_mut(&identity))
        .and_then(|editor| editor.recorder.as_mut())
        && recorder.events.len() < RECORD_CAPACITY
    {
        recorder.events.push_back((pitch, velocity, down));
    }
}

pub(crate) fn replay_motion_arms(engine: &Engine, renderer: &ndms_engine::Renderer) {
    let Some(readback) = renderer.instrument_readback() else {
        return;
    };
    for index in 0..engine.track_count() as usize {
        let lane = engine
            .track_id(index)
            .and_then(|track| engine.routing_identities.query(track, -1, -1, 0, -1))
            .and_then(|identity| engine.twin_editors.get(&identity))
            .and_then(|editor| editor.motion_record_lane);
        if let Some(lane) = lane
            && let Some(sender) = readback.instrument_actions(index)
        {
            sender.enqueue(14, lane, 0.0);
        }
    }
}

pub(crate) fn record_cursor(engine: &Engine, track: i32) -> f32 {
    engine
        .routing_identities
        .query(track, -1, -1, 0, -1)
        .and_then(|identity| engine.twin_editors.get(&identity))
        .and_then(|editor| editor.recorder.as_ref())
        .map_or(-1.0, |recorder| recorder.cursor as f32)
}

/// The revision the card compares to reload its pattern view (`ScRevision`).
pub(crate) fn pattern_revision(engine: &mut Engine, track: i32) -> Option<f32> {
    let index = matching_track(engine, track, 18).ok()?;
    let identity = engine.routing_identities.query(track, -1, -1, 0, -1)?;
    let document = engine.document();
    let instrument = &document.manifest()["tracks"][index]["instrument"];
    let state = instrument["state"].as_str();
    let seen = engine
        .twin_editors
        .get(&identity)
        .and_then(|editor| editor.publications.as_ref());
    if let Some(seen) = seen
        && seen.state.as_deref() == state
    {
        return Some(seen.count as f32);
    }
    let patterns = TwinProgram::from_instrument(document, instrument)
        .and_then(|program| program.preset_patterns())
        .ok()
        .map(|patterns| {
            let mut digest = DefaultHasher::new();
            patterns.bytes().hash(&mut digest);
            digest.finish()
        });
    let count = match seen {
        None => 1 + u32::from(state.is_some()),
        // An edited control or a wider state leaves the patterns alone.
        Some(seen) => seen.count + u32::from(seen.patterns != patterns),
    };
    let state = state.map(str::to_owned);
    engine
        .twin_editors
        .entry(identity)
        .or_default()
        .publications = Some(Publications {
        count,
        state,
        patterns,
    });
    Some(count as f32)
}

impl Recorder {
    fn poll(&mut self, length: usize) -> Vec<(usize, Vec<u8>, u8)> {
        let mut steps = Vec::new();
        while let Some((pitch, velocity, down)) = self.events.pop_front() {
            let key = 1_u128 << pitch;
            if down {
                self.down |= key;
                if self.chord.len() < 6 && !self.chord.contains(&pitch) {
                    self.chord.push(pitch);
                }
                self.velocity = self.velocity.max(velocity);
            } else {
                self.down &= !key;
                if self.down == 0 && !self.chord.is_empty() {
                    steps.push((
                        self.cursor,
                        std::mem::take(&mut self.chord),
                        self.velocity.max(1),
                    ));
                    self.velocity = 0;
                    self.cursor = (self.cursor + 1) % length;
                }
            }
        }
        steps
    }
}

pub(crate) fn action(
    engine: &mut Engine,
    track: i32,
    host: i32,
    chain: i32,
    action: i32,
    arg: i32,
    value: f32,
) -> bool {
    let chain = usize::try_from(chain).ok();
    let (identity, program) = if let Some(chain) = chain {
        let Ok(rack) = rack::read_rack(engine, track, host) else {
            return false;
        };
        let Some(child) = rack.chains.get(chain).map(|chain| &chain.instrument) else {
            return false;
        };
        if child.kind != 18 {
            return false;
        }
        (
            engine
                .routing_identities
                .query(track, host, chain as i32, 0, -1),
            TwinProgram::read(child.payload.bytes().filter(|bytes| !bytes.is_empty())),
        )
    } else {
        let Ok(track_slot) = matching_track(engine, track, 18) else {
            return false;
        };
        let doc = engine.document();
        (
            engine.routing_identities.query(track, -1, -1, 0, -1),
            TwinProgram::from_instrument(doc, &doc.manifest()["tracks"][track_slot]["instrument"]),
        )
    };
    let (Some(identity), Ok(mut program)) = (identity, program) else {
        return true;
    };
    let editor = engine.twin_editors.entry(identity).or_default();
    if action == 14 {
        editor.motion_record_lane = (0..4).contains(&arg).then_some(arg);
        if let Ok(index) = matching_track(engine, track, 18)
            && let Some(sender) = engine
                .instrument_readback()
                .and_then(|readback| readback.instrument_actions(index))
        {
            sender.enqueue(action, arg, value);
        }
        return true;
    }
    if action == 0 {
        if (0..8).contains(&arg) {
            editor.pattern = arg as usize;
        }
        return true;
    }
    if action == 7 {
        editor.recorder = (arg != 0).then(Recorder::default);
        return true;
    }
    if chain.is_none() {
        // Know the patterns before this edit, so that it counts.
        pattern_revision(engine, track);
    }
    let editor = engine.twin_editors.entry(identity).or_default();
    let pattern = editor.pattern;
    let mut recorder = editor.recorder.clone();
    let mut arg = arg;
    if let Some(recorder) = &mut recorder {
        let Ok(pattern_state) = program.pattern(pattern as u8) else {
            return true;
        };
        let length = pattern_state.steps.len();
        match action {
            1 if recorder.cursor >= arg.clamp(1, 64) as usize => recorder.cursor = 0,
            8 => {
                arg = recorder.cursor as i32;
                recorder.cursor = (recorder.cursor + 1) % length;
            }
            16 if program
                .record_pattern_steps(pattern, recorder.poll(length))
                .is_err() =>
            {
                return true;
            }
            _ => {}
        }
    }
    if program
        .edit_pattern_action(pattern, action, arg, value)
        .is_err()
    {
        return true;
    }
    let Some(bytes) = program.edited_state() else {
        editor.recorder = recorder;
        return true;
    };
    let result = if let Some(chain) = chain {
        rack::edit_rack(engine, track, host, true, |rack| {
            rack.chains.get_mut(chain).ok_or(BAD)?.instrument.payload =
                Payload::Bytes(bytes.into());
            Ok(())
        })
    } else if let Ok(index) = matching_track(engine, track, 18) {
        engine.edit_document(true, |document| {
            Ok((replace_state(document, index, bytes)?, ()))
        })
    } else {
        Err(BAD)
    };
    if result.is_ok()
        && let Some(editor) = engine.twin_editors.get_mut(&identity)
    {
        editor.recorder = recorder;
    }
    true
}
