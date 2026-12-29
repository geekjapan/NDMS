// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from NoteOverwrite.cs and PianoRollView.SettlePlacement at Nota ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use std::collections::BTreeMap;

const EPS: f64 = 1e-9;
type Spans = [Vec<(f64, f64)>; 128];

#[derive(Default)]
pub(super) struct Placement {
    expected: Option<Stamp>,
    pending: Option<Pending>,
    pub(super) quantize: Option<(Stamp, ClipId, Vec<Command>)>,
}

struct Pending {
    stamp: Stamp,
    active: ClipId,
    placed: BTreeSet<NoteId>,
    cuts: BTreeMap<NoteId, f64>,
    edits: Vec<Command>,
}

// Each pitch's sorted spans have non-decreasing ends. A placed note always wins,
// including when several members of the same placement overlap each other.
fn fates(
    clip: &Value,
    spans: &Spans,
    placed: &BTreeSet<usize>,
) -> Result<Vec<(usize, f64)>, &'static str> {
    let mut cuts = Vec::new();
    for (i, note) in array(&clip["notes"]).iter().enumerate() {
        if placed.contains(&i) {
            continue;
        }
        let pitch = number(&note["pitch"], 60.).clamp(0., 127.) as usize;
        let pitch_spans = &spans[pitch];
        if pitch_spans.is_empty() {
            continue;
        }
        let (Some(start), Some(length)) = MidiNoteGeometry::start_and_length(note) else {
            return Err("The destination has a note with invalid timing.");
        };
        if length <= 0. || !(start + length).is_finite() {
            return Err("The destination has a note with invalid timing.");
        }
        let index = pitch_spans.partition_point(|&(_, end)| end <= start + EPS);
        if let Some(&(left, _)) = pitch_spans.get(index) {
            if left <= start + EPS {
                cuts.push((i, 0.));
            } else if left < start + length - EPS {
                cuts.push((i, left - start));
            }
        }
    }
    Ok(cuts)
}

fn resolve(
    target: SelectedClip<'_>,
    spans: &Spans,
    placed: &BTreeSet<usize>,
    expand: bool,
) -> Result<Vec<(usize, f64)>, &'static str> {
    let check = |clip: &Value| {
        if placed.is_empty() && !expand {
            let length = midi_loop(clip)
                .map_or_else(|| number(&clip["lengthBeats"], 0.), |region| region.end);
            if spans
                .iter()
                .filter_map(|s| s.last())
                .any(|&(_, end)| end > length + EPS)
            {
                return Err(DUPLICATE_OUTSIDE);
            }
        }
        fates(clip, spans, placed)
    };
    let result = check(target.data)?;
    // Linked clips share note edits by ordinal. Never delete a different peer note.
    if let Some(group) = target.data["clipSourceId"].as_u64().filter(|&id| id != 0) {
        for track in array(&target.session.document().manifest()["tracks"]) {
            for peer in array(&track["midiClips"]) {
                if peer["clipSourceId"].as_u64() == Some(group)
                    && !std::ptr::eq(peer, target.data)
                    && check(peer)? != result
                {
                    return Err(DUPLICATE_OVERLAP);
                }
            }
        }
    }
    Ok(result)
}

fn replacement(
    target: SelectedClip<'_>,
    index: usize,
    length: f64,
) -> Option<ndms_session::SessionNote> {
    let note = &target.data["notes"][index];
    (length > 0.).then(|| ndms_session::SessionNote {
        pitch: number(&note["pitch"], 60.) as u8,
        start: number(&note["start"], 0.),
        length,
        velocity: number(&note["velocity"], 1.),
        articulation: note["articulation"].as_u64().unwrap_or(0) as u32,
    })
}

fn apply_cuts(
    target: SelectedClip<'_>,
    ids: &[NoteId],
    cuts: &[(usize, f64)],
    edits: &mut Vec<Command>,
) {
    if cuts.is_empty() {
        return;
    }
    // Retiming also scales note expression and keeps extension data on linked peers.
    edits.push(Command::TransformMidiNotes {
        clip: target.id,
        changes: cuts
            .iter()
            .map(|&(i, length)| (ids[i], replacement(target, i, length)))
            .collect(),
        additions: Vec::new(),
    });
}

pub(super) fn duplicate(
    target: SelectedClip<'_>,
    ids: &[NoteId],
    spans: &Spans,
    expand: bool,
    edits: &mut Vec<Command>,
) -> Result<Vec<NoteId>, &'static str> {
    if ids.len() != array(&target.data["notes"]).len() {
        return Err(DUPLICATE_STALE);
    }
    let cuts = resolve(target, spans, &BTreeSet::new(), expand)?;
    apply_cuts(target, ids, &cuts, edits);
    let removed: BTreeSet<_> = cuts
        .iter()
        .filter_map(|&(i, l)| (l == 0.).then_some(i))
        .collect();
    Ok(ids
        .iter()
        .enumerate()
        .filter_map(|(i, &id)| (!removed.contains(&i)).then_some(id))
        .collect())
}

impl Editor {
    pub(super) fn prepare_placement(&mut self, clips: &ClipSet<'_>) {
        let stamp = clips.active.target.session.stamp();
        if self
            .placement
            .pending
            .as_ref()
            .is_some_and(|p| p.stamp != stamp)
        {
            self.placement.pending = None;
        }
        if self.placement.expected.take() != Some(stamp) || self.selected_notes.is_empty() {
            return;
        }
        let mut pending = Pending {
            stamp,
            active: clips.active.target.id,
            placed: self.selected_notes.clone(),
            edits: Vec::new(),
            cuts: BTreeMap::new(),
        };
        let mut groups = BTreeMap::new();
        for member in self.selected_roll_notes(clips, None) {
            let clip = clips.source_representative(member.clip);
            groups
                .entry(clip.target.id)
                .or_insert_with(|| (clip, BTreeSet::new()))
                .1
                .insert(member.index);
        }
        for (_, (clip, placed)) in groups {
            if clip.ids.len() != clip.notes.len() || placed.iter().any(|&i| i >= clip.notes.len()) {
                continue;
            }
            let mut spans: Spans = std::array::from_fn(|_| Vec::new());
            for &i in &placed {
                let n = &clip.notes[i];
                spans[n.pitch as usize].push((n.start, n.end));
            }
            for pitch in &mut spans {
                pitch.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
                let mut end = f64::NEG_INFINITY;
                for span in pitch {
                    end = end.max(span.1);
                    span.1 = end;
                }
            }
            let Ok(cuts) = resolve(clip.target, &spans, &placed, false) else {
                self.duplicate_feedback =
                    Some("Cannot resolve overlapping notes. Check linked clip timing.");
                continue;
            };
            apply_cuts(clip.target, clip.ids, &cuts, &mut pending.edits);
            for (index, length) in cuts {
                pending.cuts.insert(clip.ids[index], length);
            }
        }
        self.placement.pending = (!pending.edits.is_empty()).then_some(pending);
    }

    pub(crate) fn settle_note_placement(&mut self, stamp: Stamp) -> Vec<Command> {
        self.placement
            .pending
            .take()
            .filter(|p| p.stamp == stamp)
            .map_or_else(Vec::new, |p| p.edits)
    }

    pub(super) fn finish_placement(
        &mut self,
        stamp: Stamp,
        active: ClipId,
        lost_focus: bool,
        commands: &mut Vec<Command>,
    ) {
        // Quantize settles the previous placement as its own undo step. Moving
        // starts onto the grid must never schedule another same-pitch overwrite.
        if let Some((mut expected, owner, moves)) = self.placement.quantize.take()
            && expected == stamp
            && owner == active
            && self.page == Page::Clip
            && commands.is_empty()
        {
            *commands = self.settle_note_placement(stamp);
            if commands.is_empty() {
                *commands = moves;
            } else if !moves.is_empty() {
                expected.revision = stamp.revision.saturating_add(1);
                self.placement.quantize = Some((expected, owner, moves));
            }
            return;
        }
        let pending = self.placement.pending.as_ref();
        let discard = pending.is_some_and(|p| {
            commands
                .iter()
                .any(|c| matches!(c,Command::DeleteNote{note} if p.placed.contains(note)))
        });
        let move_or_create = commands.iter().any(|c| {
            matches!(
                c,
                Command::CreateNote { .. }
                    | Command::PasteNotes { .. }
                    | Command::AppendMidiNotes { .. }
                    | Command::MoveNote { .. }
                    | Command::MoveNotes { .. }
                    | Command::SetNotePitch { .. }
                    | Command::SetNoteLength { .. }
                    | Command::TransferMidiNote { copy: false, .. }
                    | Command::TransformMidiNotes { .. }
            )
        }) && !commands.iter().any(|c| {
            matches!(
                c,
                Command::DuplicateNote { .. } | Command::TransferMidiNote { copy: true, .. }
            )
        });
        if discard {
            self.placement.pending = None;
        } else if pending.is_some_and(|p| {
            p.active != active
                || p.placed != self.selected_notes
                || lost_focus
                || self.page != Page::Clip
                || commands.iter().any(|c| {
                    matches!(
                        c,
                        Command::CreateNote { .. }
                            | Command::AppendMidiNotes { .. }
                            | Command::PasteNotes { .. }
                    )
                })
        }) {
            // A second paste can settle the preceding one in the same transaction.
            // The old IDs for confirming the new selection must exclude its victims.
            if let Some(previous) = pending.filter(|p| p.stamp == stamp) {
                let removed = previous
                    .cuts
                    .iter()
                    .filter_map(|(&id, &length)| (length == 0.).then_some(id))
                    .collect();
                self.tools.exclude_replaced(&removed);
            }
            commands.extend(self.settle_note_placement(stamp));
        }
        if move_or_create || (self.placement.pending.is_some() && !commands.is_empty()) {
            self.placement.expected = Some(Stamp {
                revision: stamp.revision.saturating_add(1),
                ..stamp
            });
        }
    }
}
impl Placement {
    pub(super) fn paint_overlap(
        &self,
        painter: &egui::Painter,
        grid: RollGeometry<'_>,
        shown: clip_set::VisibleNote<'_>,
    ) {
        let Some(&length) = self
            .pending
            .as_ref()
            .and_then(|p| p.cuts.get(&shown.note.id))
        else {
            return;
        };
        let mut rect = shown.rect;
        rect.min.x = rect
            .min
            .x
            .max(grid.x(shown.offset + shown.note.note.start + length));
        if !rect.is_positive() {
            return;
        }
        painter.rect_filled(rect, 0., role("BgSunken").gamma_multiply(0.65));
        let path = [
            rect.left_top(),
            rect.right_top(),
            rect.right_bottom(),
            rect.left_bottom(),
            rect.left_top(),
        ];
        // PianoRollView.cs:2780,2819
        let edge = if tools::is_muted(shown.note.data()) {
            role("TextMuted")
        } else {
            track_color(shown.note.clip.target.track.color)
        };
        painter.extend(egui::Shape::dashed_line(
            &path,
            Stroke::new(1., edge),
            3.,
            3.,
        ));
    }
}
