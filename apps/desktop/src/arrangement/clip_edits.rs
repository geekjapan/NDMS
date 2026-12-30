// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota ArrangementView, ArrangementView.Link, KeyMoves and EngineSessionScenes at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use std::collections::{BTreeMap, BTreeSet};

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClipEdit {
    SelectAll,
    Delete,
    ToggleActive,
    Duplicate,
    Split,
    DuplicateTime,
    InsertSilence,
    CopyToSession(Option<usize>),
    Nudge { right: bool, fine: bool },
    MoveTrack { down: bool },
}

impl Arrangement {
    pub(crate) fn has_time_selection(&self) -> bool {
        self.time_range.is_some()
    }

    pub(crate) fn edit_selection(
        &mut self,
        session: &ProjectSession,
        song: &Song,
        playhead: f64,
        edit: ClipEdit,
    ) -> Result<Vec<Command>, &'static str> {
        use ClipEdit::*;
        if edit == SelectAll {
            let outline = Outline::new(session, song);
            self.select_intersecting(
                session,
                song,
                &outline.rows,
                [f64::NEG_INFINITY, f64::INFINITY],
                None,
            );
            return Ok(vec![]);
        }
        if let Some(mut range) = self.time_range.clone() {
            let tracks = self.range_tracks(session, song, &range)?;
            let [from, to] = range.beats;
            let length = to - from;
            let commands = match edit {
                Delete => vec![Command::CarveClipRange {
                    tracks: clip_tracks(&tracks),
                    bounds: range.beats,
                    cut: false,
                    manual_tempo: session.manual_tempo_bpm(),
                }],
                Duplicate => session
                    .duplicate_arrangement_range(&clip_tracks(&tracks), range.beats)
                    .map_err(
                        |_| "The selected range could not be duplicated without losing clip data.",
                    )?,
                DuplicateTime | InsertSilence => vec![Command::InsertArrangementTime {
                    at_beat: if edit == DuplicateTime { to } else { from },
                    length_beats: length,
                    duplicate: edit == DuplicateTime,
                }],
                Split => {
                    let mut commands = Vec::new();
                    for track in tracks {
                        for (index, clip) in track.clips.iter().enumerate() {
                            let Some(id) = clip_id(session, track, index) else {
                                continue;
                            };
                            // The left half keeps the ID. Cut the later boundary first.
                            for beat in [to, from] {
                                if let Some(command) = split_at(id, clip, beat) {
                                    commands.push(command);
                                }
                            }
                        }
                    }
                    commands
                }
                _ => return Err("Select arrangement clips first."),
            };
            if commands.is_empty() {
                return Err("No clips to edit in this range.");
            }
            if matches!(edit, Duplicate | DuplicateTime) {
                range.beats = [to, to + length];
            }
            if edit != Delete {
                self.pending_range_copy = Some(range);
            }
            return Ok(commands);
        }
        let scope = self.selected_scope(session, song);
        let Some(first) = scope.first() else {
            return Err("Select arrangement clips first.");
        };
        match edit {
            Delete => Ok(scope
                .into_iter()
                .map(|target| Command::DeleteClip { clip: target.id })
                .collect()),
            ToggleActive => {
                let active = !scope.iter().any(|item| item.clip.active);
                Ok(scope
                    .into_iter()
                    .filter(|item| item.clip.active != active)
                    .map(|item| Command::SetClipActive {
                        clip: item.id,
                        active,
                    })
                    .collect())
            }
            Duplicate => {
                let start = scope
                    .iter()
                    .map(|c| c.clip.start)
                    .fold(f64::INFINITY, f64::min);
                let end = scope.iter().map(|c| c.clip.end).fold(0., f64::max);
                let clips: Vec<_> = scope
                    .iter()
                    .map(|item| (item.id, item.track.id, end + (item.clip.start - start)))
                    .collect();
                self.pending_copy = Some(PendingCopy {
                    before: session.stamp(),
                    destinations: clips
                        .iter()
                        .map(|&(_, track, start)| (track, start))
                        .collect(),
                });
                Ok(vec![Command::DuplicateClipBlock {
                    clips,
                    linked: false,
                    manual_tempo: session.manual_tempo_bpm(),
                }])
            }
            Split => {
                let commands = self.split_linked(session, song, &scope, playhead);
                if commands.is_empty() {
                    return Err("Place the playhead inside a clip to split it.");
                }
                self.pending_split = Some(session.stamp());
                Ok(commands)
            }
            CopyToSession(scene) => copy_to_session(session, scope, scene, playhead),
            Nudge { right, fine } => {
                let step = if fine {
                    1. / 16.
                } else {
                    self.edit_grid(song).step()
                };
                let delta = if right { step } else { -step };
                Ok(move_targets(
                    song,
                    &Outline::new(session, song),
                    &scope,
                    delta,
                    0,
                    session,
                    |_, _, _, _| {},
                ))
            }
            MoveTrack { down } => {
                let outline = Outline::new(session, song);
                let picked: Vec<_> = scope.iter().copied().filter(|c| !c.partner).collect();
                for n in 1..outline.rows.len() as isize {
                    let offset = if down { n } else { -n };
                    let commands = move_targets(
                        song,
                        &outline,
                        &picked,
                        0.,
                        offset,
                        session,
                        |_, _, _, _| {},
                    );
                    if !commands.is_empty() {
                        self.reveal_moved_clip = Some((session.stamp(), first.id));
                        return Ok(commands);
                    }
                }
                Err("No compatible track in that direction.")
            }
            _ => Err("Select a time range first."),
        }
    }

    fn picked_alone(&self, id: ClipId) -> bool {
        if self.selected_clip == Some(id) {
            self.picked_alone
        } else {
            self.additional.contains(&(id, true))
        }
    }

    pub(super) fn split_linked(
        &self,
        session: &ProjectSession,
        song: &Song,
        scope: &[ClipTarget<'_>],
        beat: f64,
    ) -> Vec<Command> {
        let tracks = crate::song::array(&session.document().manifest()["tracks"]);
        let mut commands = Vec::new();
        let mut roots = BTreeSet::new();
        let mut picked = BTreeSet::new();
        for item in scope {
            if let Some(command) = split_at(item.id, item.clip, beat) {
                commands.push(command);
            }
            if !self.picked_alone(item.id)
                && let Some(root) = link_root(tracks, item.track.number - 1)
            {
                roots.insert(root);
                picked.insert(item.track.id);
            }
        }
        // Unlike moves, a split also cuts non-matching clips on other linked tracks.
        for track in &song.tracks {
            if picked.contains(&track.id)
                || !link_root(tracks, track.number - 1).is_some_and(|r| roots.contains(&r))
            {
                continue;
            }
            for (index, clip) in track.clips.iter().enumerate() {
                if let Some(id) = clip_id(session, track, index)
                    && !scope.iter().any(|item| item.id == id)
                    && let Some(command) = split_at(id, clip, beat)
                {
                    commands.push(command);
                }
            }
        }
        commands
    }
}

fn split_at(id: ClipId, clip: &Clip, beat: f64) -> Option<Command> {
    if !(beat > clip.start + 1e-6 && beat < clip.end - 1e-6) {
        return None;
    }
    Some(match clip.content {
        ClipContent::Midi(_) => Command::SplitMidiClipAtBeat { clip: id, beat },
        ClipContent::Audio { .. } => Command::SplitAudioClipAtBeat {
            clip: id,
            beat,
            fade_at_cut: false,
        },
    })
}

fn copy_to_session(
    session: &ProjectSession,
    scope: Vec<ClipTarget<'_>>,
    scene: Option<usize>,
    playhead: f64,
) -> Result<Vec<Command>, &'static str> {
    let bpm = session
        .playing_bpm(playhead)
        .map_err(|_| "The project tempo is invalid.")?;
    let mut columns = BTreeMap::<_, Vec<_>>::new();
    for item in scope {
        columns.entry(item.track.number - 1).or_default().push(item);
    }
    let count = crate::studio::scene_count(session);
    let mut first = scene.unwrap_or(0);
    if first >= count && scene.is_some() {
        return Err("Choose an existing scene.");
    }
    if scene.is_none() {
        // Each occupied slot excludes every starting row whose run would cover it.
        let mut blocked = Vec::new();
        for (&track, items) in &columns {
            let slots = &session.document().manifest()["tracks"][track]["sessionSlots"];
            for slot in crate::song::array(slots) {
                let row = slot["scene"].as_u64().unwrap_or(0) as usize;
                if row < count {
                    blocked.push((row.saturating_sub(items.len() - 1), row));
                }
            }
        }
        blocked.sort_unstable();
        for (from, to) in blocked {
            if from > first {
                break;
            }
            first = first.max(to + 1);
        }
    }
    let end = first + columns.values().map(Vec::len).max().unwrap_or(0);
    if end > 65_536 {
        return Err("The selection exceeds the Session scene limit.");
    }
    let mut commands: Vec<_> = (count..end)
        .map(|scene| Command::InsertSessionScene { scene })
        .collect();
    for items in columns.values_mut() {
        items.sort_by(|a, b| {
            a.clip
                .start
                .total_cmp(&b.clip.start)
                .then(a.index.cmp(&b.index))
        });
        commands.extend(items.iter().enumerate().map(|(offset, item)| {
            Command::ArrangementClipToSession {
                clip: item.id,
                scene: first + offset,
                bpm,
            }
        }));
    }
    Ok(commands)
}

impl Arrangement {
    pub(crate) fn clip_edit_focused(&self, ctx: &egui::Context) -> bool {
        self.clip_focus
            .is_some_and(|id| ctx.memory(|m| m.has_focus(id)))
    }

    pub(super) fn apply_clip_edit(
        &mut self,
        session: &ProjectSession,
        song: &Song,
        edit: ClipEdit,
        commands: &mut Vec<Command>,
    ) {
        match self.edit_selection(session, song, self.playhead, edit) {
            Ok(edits) => {
                commands.extend(edits);
                self.clipboard_error = None;
            }
            Err(error) => self.clipboard_error = Some(error),
        }
    }

    pub(super) fn clip_keys(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        session: &ProjectSession,
        song: &Song,
        commands: &mut Vec<Command>,
    ) {
        if response.clicked() {
            response.request_focus();
        }
        if !response.has_focus() || !response.enabled() || egui::Popup::is_any_open(ui.ctx()) {
            return;
        }
        self.clip_focus = Some(response.id);
        if let Some(edit) = ui.input_mut(clip_shortcut) {
            if matches!(edit, ClipEdit::Nudge { .. } | ClipEdit::MoveTrack { .. }) {
                ui.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
            }
            self.apply_clip_edit(session, song, edit, commands);
        } else if let Some(action) = ui.input_mut(clipboard_shortcut) {
            let track = self.selection.map(|s| s.track);
            self.apply_clipboard(session, song, self.playhead, action, commands);
            if action == ClipClipboardAction::Cut
                && self.clipboard_error.is_none()
                && let Some(track) = track
            {
                ui.memory_mut(|memory| memory.request_focus(ui.id().with(("lane", track))));
            }
        } else if delete_pressed(ui) && self.has_clip_or_range_selection() {
            self.apply_clip_edit(session, song, ClipEdit::Delete, commands);
        }
    }
}

fn clip_shortcut(input: &mut egui::InputState) -> Option<ClipEdit> {
    use egui::{Key, Modifiers};
    let mut result = None;
    input.events.retain(|event| {
        let egui::Event::Key {
            key,
            modifiers,
            pressed: true,
            ..
        } = event
        else {
            return true;
        };
        let edit = if modifiers.matches_exact(Modifiers::COMMAND | Modifiers::SHIFT) {
            match key {
                Key::D => ClipEdit::DuplicateTime,
                Key::I => ClipEdit::InsertSilence,
                Key::C => ClipEdit::CopyToSession(None),
                _ => return true,
            }
        } else if modifiers.matches_exact(Modifiers::COMMAND) {
            match key {
                Key::A => ClipEdit::SelectAll,
                Key::D => ClipEdit::Duplicate,
                Key::E => ClipEdit::Split,
                _ => return true,
            }
        } else if modifiers.matches_exact(Modifiers::NONE)
            || modifiers.matches_exact(Modifiers::ALT)
        {
            match key {
                Key::Num0 if !modifiers.alt => ClipEdit::ToggleActive,
                Key::ArrowLeft | Key::ArrowRight => ClipEdit::Nudge {
                    right: *key == Key::ArrowRight,
                    fine: modifiers.alt,
                },
                Key::ArrowUp | Key::ArrowDown if modifiers.alt => ClipEdit::MoveTrack {
                    down: *key == Key::ArrowDown,
                },
                _ => return true,
            }
        } else {
            return true;
        };
        result = Some(edit);
        false
    });
    result
}

impl Arrangement {
    pub(super) fn selection_menu(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        song: &Song,
        commands: &mut Vec<Command>,
    ) {
        use crate::settings::Shortcut::{EditCopyAcross, EditDuplicateTime, EditInsertSilence};
        let mut requested = None;
        if self.has_time_selection() {
            for (icon, label, key, edit) in [
                (
                    Glyph::Duplicate,
                    "Duplicate time",
                    EditDuplicateTime,
                    ClipEdit::DuplicateTime,
                ),
                (
                    Glyph::Plus,
                    "Insert silence",
                    EditInsertSilence,
                    ClipEdit::InsertSilence,
                ),
            ] {
                if menu::item(ui, icon, label, true, &shown_key(ui.ctx(), key)) {
                    requested = Some(edit);
                }
            }
        } else {
            let key = shown_key(ui.ctx(), EditCopyAcross);
            if menu::item(ui, Glyph::Grid, "Copy to Session", true, &key) {
                requested = Some(ClipEdit::CopyToSession(None));
            }
            let submenu = menu::submenu(ui, Glyph::Grid, "Copy to scene", |ui| {
                let count = crate::studio::scene_count(session);
                let scenes =
                    crate::song::array(&session.document().manifest()["session"]["scenes"]);
                let height = ui.spacing().interact_size.y;
                egui::ScrollArea::vertical().max_height(320.).show_rows(
                    ui,
                    height,
                    count,
                    |ui, range| {
                        for scene in range {
                            let name = scenes
                                .iter()
                                .find(|row| row["index"].as_u64().unwrap_or(0) == scene as u64)
                                .and_then(|row| row["name"].as_str())
                                .filter(|s| !s.is_empty());
                            let label = name.map_or_else(
                                || format!("Scene {}", scene + 1),
                                |s| format!("{} · {s}", scene + 1),
                            );
                            if ui.button(label).clicked() {
                                requested = Some(ClipEdit::CopyToSession(Some(scene)));
                                ui.close();
                            }
                        }
                    },
                );
            });
            submenu.widget_info(|| {
                WidgetInfo::labeled(WidgetType::Button, true, loc("Copy to scene"))
            });
        }
        if let Some(edit) = requested {
            self.apply_clip_edit(session, song, edit, commands);
            ui.close();
        }
    }
}

impl Arrangement {
    pub(crate) fn extend_editor_split(
        &self,
        session: &ProjectSession,
        song: &Song,
        assets: &Assets,
        commands: &mut Vec<Command>,
    ) {
        if self.time_range.is_some() {
            return;
        }
        let (id, at) = match commands.as_slice() {
            [Command::SplitAudioClipAtBeat { clip, beat, .. }] => (*clip, *beat),
            [Command::SplitAudioClip { clip, split_frame }] => {
                let Some((track, index)) = find_clip(session, song, *clip) else {
                    return;
                };
                let source = &track.clips[index];
                let ClipContent::Audio { reference, .. } = &source.content else {
                    return;
                };
                let Some(Ok(wave)) = assets.waveforms.get(reference) else {
                    return;
                };
                let speed = (clip_document(session, track, index)["pitchSemitones"]
                    .as_f64()
                    .unwrap_or(0.)
                    / 12.)
                    .exp2();
                let elapsed = *split_frame as f64 / f64::from(wave.sample_rate) / speed;
                let start = song.tempo.seconds_at(source.start);
                (*clip, song.tempo.beat_at_seconds(start + elapsed))
            }
            _ => return,
        };
        let Some((track, index)) = find_clip(session, song, id) else {
            return;
        };
        let target = ClipTarget {
            id,
            track,
            index,
            clip: &track.clips[index],
            partner: false,
        };
        let linked = self.split_linked(session, song, &[target], at);
        commands.extend(linked.into_iter().filter(
            |command| !matches!(command, Command::SplitAudioClipAtBeat { clip, .. } if *clip == id),
        ));
    }
}
