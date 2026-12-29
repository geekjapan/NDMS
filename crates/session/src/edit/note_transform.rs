// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::{
    Candidate, authored_note, items, list, object, same_note, set_number, source_id,
    validate_articulation, validate_note_expression_length,
};
use crate::identity::ClipPosition;
use crate::{ClipId, ClipKind, NoteId, SessionError, SessionNote};

pub(super) fn apply(
    candidate: &mut Candidate<'_>,
    clip: ClipId,
    changes: &[(NoteId, Option<SessionNote>)],
    additions: &[(Option<NoteId>, SessionNote)],
) -> Result<(), SessionError> {
    let position = candidate.clip_position(clip)?;
    if position.kind != ClipKind::Midi {
        return Err(SessionError::InvalidEdit("notes require a MIDI clip"));
    }
    let original = candidate.clip(position);
    let notes = items(&original["notes"]);
    let ids = &candidate.ids.clip(position).notes;
    let find = |id| {
        ids.binary_search(&id)
            .map_err(|_| SessionError::UnknownNote(id))
    };
    let mut updates = BTreeMap::new();
    for &(id, value) in changes {
        if updates.insert(find(id)?, value).is_some() {
            return Err(SessionError::InvalidEdit("duplicate note update"));
        }
    }
    let additions = additions
        .iter()
        .map(|&(source, value)| Ok((source.map(find).transpose()?, value)))
        .collect::<Result<Vec<_>, SessionError>>()?;
    let touched: BTreeSet<_> = updates
        .keys()
        .copied()
        .chain(additions.iter().filter_map(|&(index, _)| index))
        .collect();
    let mut peers = vec![position];
    if let Some(group) = source_id(original)?.filter(|_| !position.session) {
        for (track, value) in candidate.tracks().iter().enumerate() {
            for (index, clip) in items(&value["midiClips"]).iter().enumerate() {
                let peer = ClipPosition {
                    track,
                    kind: ClipKind::Midi,
                    index,
                    session: false,
                };
                if peer != position && clip["clipSourceId"].as_u64() == Some(group) {
                    let peer_notes = items(&clip["notes"]);
                    if notes.len() != peer_notes.len()
                        || touched
                            .iter()
                            .any(|&index| !same_note(&notes[index], &peer_notes[index]))
                    {
                        return Err(SessionError::InvalidEdit(
                            "linked MIDI clips have different notes",
                        ));
                    }
                    peers.push(peer);
                }
            }
        }
    }
    let seconds = super::pitch_expression::seconds_per_beat(&candidate.manifest);
    for peer in peers {
        let tracks = candidate.tracks();
        let peer_notes = items(&candidate.clip(peer)["notes"]);
        let appended = additions
            .iter()
            .map(|&(source, authored)| {
                if let Some(index) = source {
                    rewrite(peer_notes[index].clone(), authored, seconds, true)
                } else {
                    let mut note = authored_note(
                        authored.pitch,
                        authored.start,
                        authored.length,
                        authored.velocity,
                    )?;
                    if authored.articulation != 0 {
                        validate_articulation(&tracks[peer.track], authored.articulation)?;
                        note["articulation"] = Value::from(authored.articulation);
                    }
                    Ok(note)
                }
            })
            .collect::<Result<Vec<_>, _>>()?;

        let notes = list(candidate.clip_mut(peer)?, "notes")?;
        let mut kept = Vec::with_capacity(notes.len() + appended.len());
        let mut removed = 0;
        for (index, note) in std::mem::take(notes).into_iter().enumerate() {
            match updates.get(&index) {
                Some(Some(authored)) => kept.push(rewrite(note, *authored, seconds, false)?),
                Some(None) => removed += 1,
                None => kept.push(note),
            }
        }
        let n_appended = appended.len();
        kept.extend(appended);
        *notes = kept;
        if removed != 0 || n_appended != 0 {
            let ids = &mut candidate.ids.clip_mut(peer).notes;
            let mut index = 0;
            ids.retain(|_| {
                let keep = updates.get(&index) != Some(&None);
                index += 1;
                keep
            });
            ids.extend((0..n_appended).map(|_| NoteId::new()));
        }
    }
    Ok(())
}

fn rewrite(
    mut note: Value,
    authored: SessionNote,
    seconds: f64,
    copy: bool,
) -> Result<Value, SessionError> {
    let SessionNote {
        pitch,
        start,
        length,
        velocity,
        ..
    } = authored;
    authored_note(pitch, start, length, velocity)?;
    set_number(&mut note, "start", start, 0.0)?;
    let generated = super::lilt::retime(&mut note, length, seconds, copy)?;
    if let Some(old) = note["length"].as_f64()
        && old > 0.0
        && old != length
    {
        let fields: &[&str] = if generated {
            &["pressure", "slide", "bendRoute"]
        } else {
            &super::NOTE_EXPRESSION_TIME_FIELDS
        };
        if stretch_expression(&mut note, old, length, fields)? {
            object(&mut note, "note")?.remove("ndmsAbiExprId");
        }
        validate_note_expression_length(&note, length)?;
    }
    if note["pitch"].as_f64() != Some(f64::from(pitch)) {
        object(&mut note, "note")?.insert("pitch".into(), Value::from(pitch));
    }
    set_number(&mut note, "length", length, 0.0)?;
    set_number(&mut note, "velocity", velocity, 1.0)?;
    Ok(note)
}

pub(super) fn stretch_expression(
    note: &mut Value,
    old: f64,
    length: f64,
    fields: &[&str],
) -> Result<bool, SessionError> {
    let Some(mpe) = note.get_mut("mpe").and_then(Value::as_object_mut) else {
        return Ok(false);
    };
    let mut changed = false;
    for &field in fields {
        let Some(value) = mpe.get_mut(field).filter(|value| !value.is_null()) else {
            continue;
        };
        let invalid = SessionError::MalformedField("note.mpe curve");
        let points = value
            .as_array_mut()
            .filter(|points| points.len().is_multiple_of(2))
            .ok_or(invalid)?;
        for beat in points.iter_mut().step_by(2) {
            let time = beat
                .as_f64()
                .filter(|time| (0.0..=old).contains(time))
                .ok_or(SessionError::MalformedField("note.mpe curve"))?;
            let scaled = (time / old * length).min(length);
            if scaled != time {
                *beat = Value::from(scaled);
                changed = true;
            }
        }
    }
    Ok(changed)
}

impl crate::ProjectSession {
    pub fn copy_note(&self, id: NoteId) -> Result<crate::NoteSnapshot, SessionError> {
        let ids = &self.current.ids;
        let (pos, index) = ids
            .note_position(id)
            .or_else(|| ids.note_position_in(id, true))
            .ok_or(SessionError::UnknownNote(id))?;
        let tracks = &self.document().manifest()["tracks"];
        let clip = &tracks[pos.track][if pos.session {
            "sessionSlots"
        } else {
            "midiClips"
        }][pos.index];
        let note = &clip["notes"][index];
        let start = note
            .get("start")
            .map_or(Some(0.), Value::as_f64)
            .ok_or(SessionError::MalformedField("note.start"))?;
        let length = super::note_length(note)?;
        let pitch = note["pitch"]
            .as_f64()
            .filter(|p| (0.0..=127.0).contains(p) && p.fract() == 0.)
            .ok_or(SessionError::MalformedField("note.pitch"))? as u8;
        super::validate_span(start, length)?;
        let mut originals = vec![(ids.clip(pos).id, note.clone())];
        if let Some(group) = source_id(clip)?.filter(|_| !pos.session) {
            for (track, value) in items(tracks).iter().enumerate() {
                for (peer_index, peer) in items(&value["midiClips"]).iter().enumerate() {
                    if peer["clipSourceId"].as_u64() == Some(group) && !std::ptr::eq(peer, clip) {
                        let other = &peer["notes"][index];
                        if !same_note(note, other) {
                            return Err(SessionError::InvalidEdit(
                                "linked MIDI clips have different notes",
                            ));
                        }
                        let peer_id = ids
                            .clip(ClipPosition {
                                track,
                                index: peer_index,
                                ..pos
                            })
                            .id;
                        originals.push((peer_id, other.clone()));
                    }
                }
            }
        }
        Ok(crate::NoteSnapshot {
            start,
            length,
            pitch,
            generation: self.stamp().generation,
            originals: originals.into(),
        })
    }
}

pub(super) fn paste(
    candidate: &mut Candidate<'_>,
    clip: ClipId,
    notes: &[crate::NoteSnapshot],
    duplicate: bool,
) -> Result<(), SessionError> {
    let position = candidate.clip_position(clip)?;
    if position.kind != ClipKind::Midi || notes.is_empty() {
        return Err(SessionError::InvalidEdit(
            "paste requires notes and a MIDI clip",
        ));
    }
    let seconds = super::pitch_expression::seconds_per_beat(&candidate.manifest);
    candidate.edit_notes(
        position,
        super::NoteEdit::Paste {
            notes,
            duplicate,
            seconds,
            generation: candidate.generation,
        },
    )
}

pub(super) fn pasted_note(
    clip: ClipId,
    snapshot: &crate::NoteSnapshot,
    duplicate: bool,
    seconds: f64,
    generation: u64,
) -> Result<Value, SessionError> {
    if generation != snapshot.generation {
        return Err(SessionError::InvalidEdit("notes belong to another project"));
    }
    let (_, note) = snapshot
        .originals
        .iter()
        .find(|(id, _)| *id == clip)
        .unwrap_or(&snapshot.originals[0]);
    let velocity = note
        .get("velocity")
        .map_or(Some(1.), Value::as_f64)
        .ok_or(SessionError::MalformedField("note.velocity"))?;
    rewrite(
        note.clone(),
        SessionNote {
            pitch: snapshot.pitch,
            start: snapshot.start,
            length: snapshot.length,
            velocity,
            articulation: 0,
        },
        seconds,
        duplicate,
    )
}
