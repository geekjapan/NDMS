// SPDX-License-Identifier: AGPL-3.0-only
// Pitch-class holding follows Nota MidiTypes.h and RenderBlockLoop.cpp.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use ndms_midi::{MidiEvent, MidiEventKind};
use ndms_mixer::{EffectId, NodeId};
use ndms_project::ProjectDocument;
use serde_json::Value;

use crate::{MIX_FRAMES, RenderError};

#[derive(Default)]
pub(crate) struct MidiKeys(Vec<Key>);

pub(crate) struct Key {
    target: EffectId,
    pub(crate) child: Option<(usize, usize)>,
    source: usize,
    held: [u16; 128],
    current: u16,
    masks: [u16; MIX_FRAMES],
}

impl MidiKeys {
    pub fn connect(
        &mut self,
        target: EffectId,
        child: Option<(usize, usize)>,
        row: &Value,
        doc: &ProjectDocument,
    ) -> Result<(), RenderError> {
        let (source, part) = if child.is_some() {
            ("source", "part")
        } else {
            ("sidechainSource", "sidechainPart")
        };
        let Some(source) = row[source].as_u64() else {
            return Ok(());
        };
        let source = usize::try_from(source)
            .map_err(|_| RenderError::InvalidSetting("MIDI key source".into()))?;
        if doc.manifest()["tracks"].get(source).is_none()
            || row[part].as_i64().unwrap_or(-1) != -1
            || self.at(target).any(|key| key.child == child)
        {
            return Err(RenderError::InvalidSetting(
                "invalid MIDI key address".into(),
            ));
        }
        self.0.push(Key {
            target,
            child,
            source,
            held: [0; 128],
            current: 0,
            masks: [0; MIX_FRAMES],
        });
        Ok(())
    }

    pub fn sources(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().map(|key| key.source)
    }

    pub fn at(&self, target: EffectId) -> impl Iterator<Item = &Key> {
        self.0.iter().filter(move |key| key.target == target)
    }

    // A MIDI wire has no audio latency and creates no mixer dependency.
    pub fn mixer_document(
        &self,
        doc: &ProjectDocument,
    ) -> Result<Option<ProjectDocument>, RenderError> {
        if self.0.is_empty() {
            return Ok(None);
        }
        let mut manifest = doc.manifest().clone();
        for key in &self.0 {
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

    pub fn reset(&mut self) {
        for key in &mut self.0 {
            key.held.fill(0);
            key.current = 0;
            key.masks.fill(0);
        }
    }

    pub fn capture(&mut self, wires: &[Option<Vec<MidiEvent>>], frames: usize) {
        for key in &mut self.0 {
            let mut cursor = 0;
            for event in wires[key.source].as_deref().unwrap_or_default() {
                let offset = (event.frame_offset as usize).clamp(cursor, frames);
                key.masks[cursor..offset].fill(key.current);
                cursor = offset;
                key.apply(event.kind);
            }
            key.masks[cursor..frames].fill(key.current);
        }
    }
}

impl Key {
    pub fn mask(&self, offset: usize, span: &mut usize) -> u16 {
        let mask = self.masks[offset];
        if let Some(change) = self.masks[offset..offset + *span]
            .iter()
            .position(|v| *v != mask)
        {
            *span = change;
        }
        mask
    }

    fn apply(&mut self, event: MidiEventKind) {
        let (pitch, down) = match event {
            MidiEventKind::AllNotesOff => {
                self.held.fill(0);
                self.current = 0;
                return;
            }
            MidiEventKind::NoteOn {
                pitch, velocity, ..
            } => (usize::from(pitch), velocity != 0),
            MidiEventKind::NoteOff { pitch, .. } => (usize::from(pitch), false),
            _ => return,
        };
        let Some(count) = self.held.get_mut(pitch) else {
            return;
        };
        let class = pitch % 12;
        if down {
            *count = count.saturating_add(1);
            self.current |= 1 << class;
        } else if *count > 0 {
            *count -= 1;
            if self.held[class..]
                .iter()
                .step_by(12)
                .all(|count| *count == 0)
            {
                self.current &= !(1 << class);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_spans_follow_offsets_octaves_and_release_counts() {
        let mut routes = MidiKeys(vec![Key {
            target: EffectId {
                node: NodeId::Master,
                slot: Some(0),
            },
            child: None,
            source: 0,
            held: [0; 128],
            current: 0,
            masks: [0; MIX_FRAMES],
        }]);
        let event = |frame_offset, pitch, velocity| MidiEvent {
            frame_offset,
            track: 0,
            role: 0,
            channel: 0,
            kind: MidiEventKind::NoteOn {
                note_id: 0,
                pitch,
                velocity,
            },
        };
        routes.capture(
            &[Some(vec![
                event(1, 60, 100),
                event(1, 60, 80),
                event(2, 72, 90),
                event(3, 60, 0),
                event(4, 60, 0),
                event(5, 62, 100),
            ])],
            8,
        );
        let mut span = 7;
        assert_eq!(routes.0[0].mask(1, &mut span), 1);
        assert_eq!(span, 4);
        assert_eq!(&routes.0[0].masks[..8], &[0, 1, 1, 1, 1, 5, 5, 5]);
        routes.capture(&[Some(vec![event(2, 72, 0)])], 4);
        assert_eq!(&routes.0[0].masks[..4], &[5, 5, 4, 4]);
        routes.reset();
        routes.capture(&[None], 4);
        assert_eq!(&routes.0[0].masks[..4], &[0; 4]);
    }
}
