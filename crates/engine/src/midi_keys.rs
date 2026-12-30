// SPDX-License-Identifier: AGPL-3.0-only
// MIDI keys follow Nota MidiTypes.h, RenderBlockLoop.cpp and Shifter.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_effects::{AutoShiftScale, MidiKey, MidiKeyMode, MidiNoteKey, MidiTuningInput};
use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_mixer::{EffectId, NodeId};
use ndms_project::ProjectDocument;
use ndms_racks::MacroMapping;
use serde_json::Value;

use crate::{MIX_FRAMES, RenderError};

impl crate::Renderer {
    /// Post-MIDI-effect sources feeding an insert's key input.
    pub fn midi_key_sources(&self) -> impl Iterator<Item = usize> + '_ {
        self.effects.midi_keys.sources()
    }
}

/// How an insert or rack child listens to MIDI while the song plays. A control that a lane, macro,
/// CV link or controller can move counts as on, so its key is there when the switch arrives.
pub(crate) fn key_mode(
    doc: &ProjectDocument,
    owner: &Value,
    (slot, child): (Option<usize>, Option<(usize, usize)>),
    kind: u32,
    parameter: impl Fn(usize) -> Option<f32>,
    mappings: &[MacroMapping],
) -> Option<MidiKeyMode> {
    let controls = ndms_effects::builtin_midi_key_controls(kind);
    let saved = ndms_effects::builtin_midi_key_mode(kind, &parameter);
    if saved.is_some() || controls.is_empty() {
        return saved;
    }
    let rows = |bus: &Value, field: &str| bus[field].as_array().cloned().unwrap_or_default();
    let index = |value: &Value| value.as_u64().and_then(|index| usize::try_from(index).ok());
    let manifest = doc.manifest();
    let patched = std::iter::once(&manifest["master"])
        .chain(manifest["tracks"].as_array().into_iter().flatten())
        .any(|bus| !rows(bus, "cvLinks").is_empty());
    let moves = |control: usize| {
        patched
            || rows(owner, "automation").iter().any(|lane| {
                index(&lane["paramIndex"]) == Some(control)
                    && index(&lane["deviceIndex"]) == slot
                    && child.is_none_or(|(chain, child)| {
                        index(&lane["chain"]) == Some(chain) && index(&lane["slot"]) == Some(child)
                    })
            })
            || rows(owner, "midiEffects")
                .iter()
                .any(|arp| index(&arp["ccDestParam"]) == Some(control))
            || rows(owner, "nestedCcRoutes")
                .iter()
                .any(|route| index(&route["param"]) == Some(control))
            || mappings.iter().any(|mapping| {
                usize::try_from(mapping.parameter) == Ok(control)
                    && child.is_some_and(|(chain, slot)| {
                        usize::try_from(mapping.chain) == Ok(chain)
                            && usize::try_from(mapping.device) == Ok(slot)
                    })
            })
    };
    ndms_effects::builtin_midi_key_mode(kind, |index| {
        if controls.contains(&index) && moves(index) {
            Some(1.0)
        } else {
            parameter(index)
        }
    })
}

#[derive(Default)]
pub(crate) struct MidiKeys {
    notes: Vec<Key>,
    scales: Vec<ScaleRoute>,
}

struct ScaleRoute {
    target: EffectId,
    child: Option<(usize, usize)>,
    source: ScaleSource,
    // Root and degrees at every frame of this span, once the source has run.
    window: Vec<(u8, u16)>,
    live: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScaleSource {
    pub track: usize,
    pub slot: usize,
    pub scale: Option<AutoShiftScale>,
}

/// AutoShiftDeviceBody.FindScaleDevice looks at the first top-level Scale
/// even when bypassed or empty. An empty mask leaves the previous key intact.
pub fn auto_shift_scale_source(
    manifest: &Value,
    owner: Option<usize>,
    midi_source: Option<usize>,
) -> Option<ScaleSource> {
    let tracks = manifest["tracks"].as_array()?;
    let (track, slot, device) = owner
        .into_iter()
        .chain(midi_source)
        .chain(0..tracks.len())
        .find_map(|track| {
            let (slot, device) = tracks.get(track)?["midiEffects"]
                .as_array()?
                .iter()
                .enumerate()
                .find(|(_, row)| {
                    row["kind"].as_u64() == Some(ndms_midi_effects::MidiEffectKind::Scale as u64)
                })?;
            Some((track, slot, device))
        })?;
    let params = ndms_midi_effects::parameter_values(device).ok()?;
    Some(ScaleSource {
        track,
        slot,
        scale: ndms_midi_effects::followed_scale(&params)
            .and_then(|(root, mask)| AutoShiftScale::new(root, mask)),
    })
}

impl ScaleRoute {
    fn capture(&mut self, tracks: &[crate::TrackSource], frames: usize) {
        self.live = false;
        if let Some(crate::TrackSource::Instrument(source)) = tracks.get(self.source.track)
            && let Some((chain, slot)) = source.chain.leaf_at(self.source.slot)
            && let Some(window) = chain.scale_window(slot, frames)
        {
            self.window[..frames].copy_from_slice(window);
            self.live = true;
        }
    }

    fn span(&self, offset: usize, span: &mut usize) -> Option<AutoShiftScale> {
        if !self.live {
            return self.source.scale;
        }
        let window = &self.window[offset..];
        let (root, mask) = window[0];
        if let Some(change) = window[..*span]
            .iter()
            .position(|value| *value != (root, mask))
        {
            *span = change;
        }
        AutoShiftScale::new(root, mask)
    }
}

pub(crate) struct Key {
    target: EffectId,
    pub(crate) child: Option<(usize, usize)>,
    source: usize,
    /// The last graph change kept the notes of this key.
    continued: bool,
    held: [u16; 128],
    order: [u8; 128],
    order_len: usize,
    current: MidiKey,
    values: [MidiKey; MIX_FRAMES],
    struck: bool,
}

impl MidiKeys {
    pub fn connect(
        &mut self,
        target: EffectId,
        child: Option<(usize, usize)>,
        row: &Value,
        doc: &ProjectDocument,
        mode: MidiKeyMode,
    ) -> Result<(), RenderError> {
        let (source, part) = if child.is_some() {
            ("source", "part")
        } else {
            ("sidechainSource", "sidechainPart")
        };
        if mode == MidiKeyMode::Tuning {
            let owner = match target.node {
                NodeId::Track(index) => Some(index),
                NodeId::Master => None,
            };
            let midi = row[source]
                .as_u64()
                .and_then(|index| usize::try_from(index).ok());
            if let Some(source) = auto_shift_scale_source(doc.manifest(), owner, midi) {
                self.scales.push(ScaleRoute {
                    target,
                    child,
                    source,
                    window: vec![(0, 0); MIX_FRAMES],
                    live: false,
                });
            }
        }
        let source = match row[source].as_u64() {
            Some(source) => usize::try_from(source)
                .map_err(|_| RenderError::InvalidSetting("MIDI key source".into()))?,
            None => match (mode, target.node) {
                (MidiKeyMode::Trigger, NodeId::Track(track))
                    if doc.manifest()["tracks"][track]["type"].as_i64() == Some(1) =>
                {
                    track
                }
                _ => return Ok(()),
            },
        };
        let part = row[part].as_i64().unwrap_or(-1) != -1;
        if doc.manifest()["tracks"].get(source).is_none()
            || part && mode != MidiKeyMode::Trigger
            || self.at(target).any(|key| key.child == child)
        {
            return Err(RenderError::InvalidSetting(
                "invalid MIDI key address".into(),
            ));
        }
        // A pad, chain or voice keys the detector. The notes still come from its whole track, and
        // the master hears none (EngineRouting.cpp:118, RenderSessionAndMonitor.cpp:481).
        if part && target.node == NodeId::Master {
            return Ok(());
        }
        self.notes.push(Key::new(target, child, source, mode));
        Ok(())
    }

    pub fn sources(&self) -> impl Iterator<Item = usize> + '_ {
        self.notes.iter().map(|key| key.source)
    }

    pub fn processing_sources(&self) -> impl Iterator<Item = usize> + '_ {
        self.sources()
            .chain(self.scales.iter().map(|route| route.source.track))
    }

    pub fn connected(&self, target: EffectId) -> bool {
        self.at(target).next().is_some() || self.scales.iter().any(|route| route.target == target)
    }

    /// Whether a note key or a followed scale ties the track to another device.
    pub fn reaches(&self, track: usize) -> bool {
        let node = NodeId::Track(track);
        self.processing_sources().any(|source| source == track)
            || self.notes.iter().any(|key| key.target.node == node)
            || self.scales.iter().any(|route| route.target.node == node)
    }

    pub fn prepare_scales(&self, tracks: &mut [crate::TrackSource]) {
        for route in &self.scales {
            let source = route.source;
            if let Some(crate::TrackSource::Instrument(track)) = tracks.get_mut(source.track)
                && let Some((chain, slot)) = track.chain.leaf_mut_at(source.slot)
            {
                chain.capture_scale(slot, MIX_FRAMES);
            }
        }
    }

    pub fn send(
        &self,
        target: EffectId,
        offset: usize,
        span: &mut usize,
        mut set: impl FnMut(Option<(usize, usize)>, MidiKey),
    ) {
        for route in self.at(target) {
            set(route.child, route.span(offset, span));
        }
        for route in self.scales.iter().filter(|route| route.target == target) {
            set(route.child, MidiKey::Scale(route.span(offset, span)));
        }
    }

    pub fn at(&self, target: EffectId) -> impl Iterator<Item = &Key> {
        self.notes.iter().filter(move |key| key.target == target)
    }

    // A MIDI wire has no audio latency and creates no mixer dependency. A trigger comes beside the
    // detector's audio key, which stays (RenderSessionAndMonitor.cpp:475).
    pub fn mixer_document(
        &self,
        doc: &ProjectDocument,
    ) -> Result<Option<ProjectDocument>, RenderError> {
        let mut wires = self
            .notes
            .iter()
            .filter(|key| !matches!(key.current, MidiKey::Trigger(_)))
            .peekable();
        if wires.peek().is_none() {
            return Ok(None);
        }
        let mut manifest = doc.manifest().clone();
        for key in wires {
            let bus = match key.target.node {
                NodeId::Master => &mut manifest["master"],
                NodeId::Track(index) => &mut manifest["tracks"][index],
            };
            let slot = key.target.slot.expect("insert key") as u64;
            if let Some((chain, device)) = key.child {
                if let Some(rows) = bus["nestedSidechains"].as_array_mut() {
                    rows.retain(|row| {
                        row["host"].as_u64() != Some(slot)
                            || row["chain"].as_u64() != Some(chain as u64)
                            || row["slot"].as_u64() != Some(device as u64)
                    });
                }
            } else {
                bus["devices"][slot as usize]["sidechainSource"] = Value::from(-1);
            }
        }
        doc.with_manifest(manifest)
            .map(Some)
            .map_err(|error| RenderError::InvalidSetting(error.to_string()))
    }

    pub fn continue_matching_layout(&mut self, previous: &mut Self) {
        if self.notes.len() == previous.notes.len()
            && self.notes.iter().zip(&previous.notes).all(|(next, old)| {
                next.target == old.target
                    && next.child == old.child
                    && next.source == old.source
                    && std::mem::discriminant(&next.current) == std::mem::discriminant(&old.current)
            })
        {
            std::mem::swap(&mut self.notes, &mut previous.notes);
        }
    }

    /// Keep the notes held on every key input whose device and source are in both graphs.
    pub fn continue_from(&mut self, previous: &mut Self, map: &crate::GraphMap) {
        for (index, key) in self.notes.iter_mut().enumerate() {
            key.continued = false;
            let Some((target, child)) = map.device_before(key.target, key.child) else {
                continue;
            };
            let source = map.tracks().previous(key.source);
            let same = |old: &Key| {
                old.target == target
                    && old.child == child
                    && Some(old.source) == source
                    && std::mem::discriminant(&old.current) == std::mem::discriminant(&key.current)
            };
            let old = &mut previous.notes;
            // An unmoved key is at the same index.
            let from = Some(index).filter(|&index| old.get(index).is_some_and(same));
            if let Some(from) = from.or_else(|| old.iter().position(same)) {
                std::mem::swap(key, &mut old[from]);
                std::mem::swap(&mut key.target, &mut old[from].target);
                std::mem::swap(&mut key.child, &mut old[from].child);
                std::mem::swap(&mut key.source, &mut old[from].source);
                key.continued = true;
            }
        }
    }

    /// Give a key that was connected by the last edit the notes that its source already holds.
    /// Nota keeps the held keys with the source (render/RenderMidiAndSynth.cpp 758-790).
    pub fn join_held(&mut self, tracks: &[crate::TrackSource]) {
        for key in self.notes.iter_mut().filter(|key| !key.continued) {
            let Some(crate::TrackSource::Instrument(source)) = tracks.get(key.source) else {
                continue;
            };
            for event in source.wire.held() {
                key.apply(event.kind);
            }
            match &mut key.current {
                // The notes started before this block.
                MidiKey::Note(note) => note.onset = None,
                MidiKey::Trigger(trigger) => *trigger = false,
                _ => {}
            }
            key.continued = true;
        }
    }

    pub fn reset(&mut self) {
        for key in &mut self.notes {
            key.held.fill(0);
            key.order_len = 0;
            key.current = match key.current {
                MidiKey::PitchClasses(_) => MidiKey::PitchClasses(0),
                MidiKey::Note(_) => MidiKey::Note(MidiNoteKey::default()),
                MidiKey::TuningInput(_) => MidiKey::TuningInput(MidiTuningInput::default()),
                MidiKey::Trigger(_) => MidiKey::Trigger(false),
                MidiKey::Scale(_) | MidiKey::Tuning { .. } => unreachable!(),
            };
            key.values.fill(key.current);
        }
    }

    pub fn capture(&mut self, wires: &[Option<Vec<MidiEvent>>], frames: usize) {
        for key in &mut self.notes {
            let mut cursor = 0;
            let events = wires[key.source].as_deref().unwrap_or_default();
            key.struck = events.iter().any(crate::instrument::is_activity_event);
            for event in events {
                let offset = (event.frame_offset as usize).clamp(cursor, frames);
                key.fill(cursor, offset);
                cursor = offset;
                key.apply(event.kind);
            }
            key.fill(cursor, frames);
        }
    }

    /// Inserts then follow a Scale from any thread.
    pub fn capture_scales(&mut self, tracks: &[crate::TrackSource], frames: usize) {
        for route in &mut self.scales {
            route.capture(tracks, frames);
        }
    }
}

impl Key {
    fn new(
        target: EffectId,
        child: Option<(usize, usize)>,
        source: usize,
        mode: MidiKeyMode,
    ) -> Self {
        let current = match mode {
            MidiKeyMode::PitchClasses => MidiKey::PitchClasses(0),
            MidiKeyMode::Note => MidiKey::Note(MidiNoteKey::default()),
            MidiKeyMode::Tuning => MidiKey::TuningInput(MidiTuningInput::default()),
            MidiKeyMode::Trigger => MidiKey::Trigger(false),
        };
        Self {
            target,
            child,
            source,
            continued: false,
            held: [0; 128],
            order: [0; 128],
            order_len: 0,
            current,
            values: [current; MIX_FRAMES],
            struck: false,
        }
    }

    pub fn child(&self) -> Option<(usize, usize)> {
        self.child
    }

    /// Whether the last captured span brought any MIDI.
    pub fn struck(&self) -> bool {
        self.struck
    }

    pub fn span(&self, offset: usize, span: &mut usize) -> MidiKey {
        let value = self.values[offset];
        if value == MidiKey::Trigger(true) {
            *span = 1;
            return value;
        }
        if let Some(change) = self.values[offset..offset + *span]
            .iter()
            .position(|candidate| *candidate != value)
        {
            *span = change;
        }
        value
    }

    fn fill(&mut self, start: usize, end: usize) {
        if start == end {
            return;
        }
        self.values[start] = self.current;
        match &mut self.current {
            MidiKey::Note(note) => note.onset = None,
            MidiKey::Trigger(trigger) => *trigger = false,
            _ => {}
        }
        self.values[start + 1..end].fill(self.current);
    }

    fn apply(&mut self, event: MidiEventKind) {
        if let MidiKey::Trigger(trigger) = &mut self.current {
            match event {
                MidiEventKind::NoteOn { velocity, .. } if velocity > 0.0 => *trigger = true,
                MidiEventKind::AllNotesOff => *trigger = false,
                _ => {}
            }
            return;
        }
        let (pitch, down) = match event.with_normalized_controller() {
            MidiEventKind::AllNotesOff => {
                self.held.fill(0);
                self.order_len = 0;
                match &mut self.current {
                    MidiKey::PitchClasses(mask) => *mask = 0,
                    MidiKey::Note(note) => {
                        note.pitch = None;
                        note.onset = None;
                    }
                    MidiKey::TuningInput(input) => {
                        input.pitch = None;
                        input.mask = 0;
                        input.held = 0;
                        input.velocity = 0;
                    }
                    MidiKey::Scale(_) | MidiKey::Tuning { .. } | MidiKey::Trigger(_) => {
                        unreachable!()
                    }
                }
                return;
            }
            MidiEventKind::Controller {
                controller: 128,
                value,
                ..
            } => {
                if let MidiKey::Note(note) = &mut self.current {
                    note.wheel = value;
                }
                return;
            }
            MidiEventKind::NoteOn {
                pitch, velocity, ..
            } => (pitch, velocity > 0.0),
            MidiEventKind::NoteOff { pitch, .. } => (pitch, false),
            _ => return,
        };
        let index = usize::from(pitch);
        let Some(count) = self.held.get_mut(index) else {
            return;
        };
        if let MidiKey::TuningInput(input) = &mut self.current {
            // Nota's Auto Shift stores velocities by pitch, not a stack of
            // retrigger counts. Order chooses the most recent held key.
            if let Some(pos) = self.order[..self.order_len]
                .iter()
                .position(|&note| note == pitch)
            {
                self.order.copy_within(pos + 1..self.order_len, pos);
                self.order_len -= 1;
            }
            *count = 0;
            if let MidiEventKind::NoteOn { velocity, .. } = event
                && down
            {
                *count = u16::from(ndms_midi::velocity_byte(velocity).max(1));
                self.order[self.order_len] = pitch;
                self.order_len += 1;
                input.last_pitch = Some(pitch);
                input.last_velocity = *count as u8;
            }
            let held = &self.order[..self.order_len];
            input.pitch = held.last().copied();
            input.velocity = input.pitch.map_or(0, |p| self.held[usize::from(p)] as u8);
            input.held = held.len() as u8;
            input.mask = held.iter().fold(0, |mask, note| mask | (1 << (note % 12)));
            return;
        }
        if down {
            *count = count.saturating_add(1);
        } else if *count > 0 {
            *count -= 1;
        } else {
            return;
        }
        match &mut self.current {
            MidiKey::PitchClasses(mask) => {
                let class = index % 12;
                if down {
                    *mask |= 1 << class;
                } else if *count == 0
                    && self.held[class..]
                        .iter()
                        .step_by(12)
                        .all(|count| *count == 0)
                {
                    *mask &= !(1 << class);
                }
            }
            MidiKey::TuningInput(_)
            | MidiKey::Scale(_)
            | MidiKey::Tuning { .. }
            | MidiKey::Trigger(_) => unreachable!(),
            MidiKey::Note(note) => {
                if down {
                    if note.pitch.is_none() {
                        note.onset = Some(pitch);
                    }
                    note.pitch = Some(pitch);
                } else if note.pitch == Some(pitch) && *count == 0 {
                    note.pitch = self
                        .held
                        .iter()
                        .rposition(|&count| count != 0)
                        .map(|i| i as u8);
                    if note.pitch.is_none() {
                        note.onset = None;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn routes(mode: MidiKeyMode) -> MidiKeys {
        MidiKeys {
            notes: vec![Key::new(
                EffectId {
                    node: NodeId::Master,
                    slot: Some(0),
                },
                None,
                0,
                mode,
            )],
            ..Default::default()
        }
    }

    fn event(frame_offset: u32, kind: MidiEventKind) -> MidiEvent {
        MidiEvent {
            frame_offset,
            track: 0,
            role: 0,
            channel: 0,
            kind,
        }
    }

    fn note(frame_offset: u32, pitch: u8, velocity: u8) -> MidiEvent {
        event(
            frame_offset,
            MidiEventKind::NoteOn {
                note_id: 0,
                pitch,
                velocity: ndms_midi::normalized_velocity(velocity),
            },
        )
    }

    #[test]
    fn key_spans_follow_offsets_octaves_and_release_counts() {
        let mut routes = routes(MidiKeyMode::PitchClasses);
        routes.capture(
            &[Some(vec![
                note(1, 60, 100),
                note(1, 60, 80),
                note(2, 72, 90),
                note(3, 60, 0),
                note(4, 60, 0),
                note(5, 62, 100),
            ])],
            8,
        );
        let mut span = 7;
        assert_eq!(routes.notes[0].span(1, &mut span), MidiKey::PitchClasses(1));
        assert_eq!(span, 4);
        assert_eq!(
            routes.notes[0].values[..8],
            [0, 1, 1, 1, 1, 5, 5, 5].map(MidiKey::PitchClasses)
        );
        routes.capture(&[Some(vec![note(2, 72, 0)])], 4);
        assert_eq!(
            routes.notes[0].values[..4],
            [5, 5, 4, 4].map(MidiKey::PitchClasses)
        );
        routes.reset();
        routes.capture(&[None], 4);
        assert_eq!(
            routes.notes[0].values[..4],
            [0; 4].map(MidiKey::PitchClasses)
        );
    }

    #[test]
    fn note_spans_preserve_octaves_priority_bend_and_retrigger_offsets() {
        // Nota divides the centred wheel by 8191 (MpeInput.cpp:39).
        const BEND: f32 = -4096.0 / 8191.0;
        let mut routes = routes(MidiKeyMode::Note);
        routes.capture(
            &[Some(vec![
                note(1, 72, 100),
                note(2, 60, 80),
                event(3, MidiEventKind::PitchBend { value: 4096 }),
                note(4, 60, 0),
                note(5, 72, 0),
                note(5, 60, 80),
            ])],
            8,
        );
        let key = |pitch, wheel, onset| {
            MidiKey::Note(MidiNoteKey {
                pitch,
                wheel,
                onset,
            })
        };
        assert_eq!(
            routes.notes[0].values[..8],
            [
                key(None, 0.0, None),
                key(Some(72), 0.0, Some(72)),
                key(Some(60), 0.0, None),
                key(Some(60), BEND, None),
                key(Some(72), BEND, None),
                key(Some(60), BEND, Some(60)),
                key(Some(60), BEND, None),
                key(Some(60), BEND, None),
            ]
        );
        let mut span = 5;
        assert_eq!(routes.notes[0].span(2, &mut span), key(Some(60), 0.0, None));
        assert_eq!(span, 1);
        routes.capture(&[None], 3);
        assert_eq!(routes.notes[0].values[..3], [key(Some(60), BEND, None); 3]);
        routes.reset();
        routes.capture(&[None], 3);
        assert_eq!(routes.notes[0].values[..3], [key(None, 0.0, None); 3]);
    }

    #[test]
    fn tuning_key_returns_to_the_most_recent_note_still_held() {
        let mut routes = routes(MidiKeyMode::Tuning);
        routes.capture(
            &[Some(vec![
                note(0, 72, 100),
                note(2, 60, 100),
                note(3, 63, 100),
                note(4, 63, 0),
            ])],
            8,
        );
        let key = &routes.notes[0];
        for (offset, pitch, mask, held, last) in [
            (0, 72, 1, 1, 72),
            (2, 60, 1, 2, 60),
            (3, 63, 9, 3, 63),
            (4, 60, 1, 2, 63),
        ] {
            assert_eq!(
                key.values[offset],
                MidiKey::TuningInput(MidiTuningInput {
                    pitch: Some(pitch),
                    mask,
                    held,
                    velocity: 100,
                    last_pitch: Some(last),
                    last_velocity: 100,
                })
            );
        }
    }

    #[test]
    fn trigger_key_pulses_for_each_note_even_while_it_is_held() {
        let mut routes = routes(MidiKeyMode::Trigger);
        routes.capture(
            &[Some(vec![
                note(1, 60, 100),
                note(2, 60, 100),
                note(5, 60, 100),
                note(6, 60, 0),
            ])],
            8,
        );
        let pulses = routes.notes[0].values[..8]
            .iter()
            .enumerate()
            .filter_map(|(offset, value)| (*value == MidiKey::Trigger(true)).then_some(offset))
            .collect::<Vec<_>>();
        assert_eq!(pulses, [1, 2, 5]);
        let mut span = 7;
        assert_eq!(routes.notes[0].span(1, &mut span), MidiKey::Trigger(true));
        assert_eq!(span, 1);
        routes.capture(&[None], 8);
        assert!(!routes.notes[0].values[..8].contains(&MidiKey::Trigger(true)));
    }
}
