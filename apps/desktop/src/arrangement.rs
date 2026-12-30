// SPDX-License-Identifier: AGPL-3.0-only
// Consolidation selection and playhead navigation follow Nota ArrangementView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use crate::settings::loc;
use eframe::egui::{
    self, Align2, Button, Color32, Painter, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui,
    WidgetInfo, WidgetType, pos2, vec2,
};
use ndms_session::{
    AudioRegion, AudioSource, ClipId, ClipKind, ClipLoop, Command, DeviceKind,
    PreparedSampleTarget, ProjectSession, SampleInstrumentKind, Stamp, TrackId,
};
use ndms_transport::{MeterMap, TempoMap};

use crate::browser::device_drop;
use crate::browser::{
    ArrangementAudioImports, AudioDrop, ClipSample, ClipSampleDrop, PendingAudioTrack, kit_samples,
    take_arrangement_audio_drop,
};
use crate::clip_transfer::{BlockClip, ClipTransfer, PASTE_MISMATCH};
use crate::devices_editor::factory_kits::KitDrop;
use crate::edit_grid::{EditGrid, GridLines, GridSettings, GridTarget, PhraseBars};
use crate::editor::{adsr_panel, audio_tools, audio_view, warp};
use crate::mixer::{CueOutput, cue_key, group_link::GroupLinks, midi_source_picker};
use crate::record::live_midi::MidiTake;
use crate::settings::{Shortcut, shown_key};
use crate::song::{Assets, Clip, ClipContent, Song, Track};
use crate::theme::menu::Glyph;
use crate::theme::{color as themed, *};
use crate::workspace_ui::dock::TrackHeadersSide;
use serde_json::Value;

pub(crate) mod add_track;
mod audio_take;
mod audio_waveform;
use audio_waveform::AudioWaveform;
mod automation;
pub(crate) use automation::automation_notice;
mod clip_edits;
pub(crate) use clip_edits::ClipEdit;
mod clip_fades;
mod clip_loop;
mod copy_drag;
mod move_drag;
mod resize_drag;
use copy_drag::{ClipPress, PendingCopy, Placement};
mod group_tray;
mod header_mix;
mod labels;
pub(crate) use labels::ClipNames;
mod loop_brace;
mod loop_outline;
mod meter_track;
mod modular;
mod pitch_scale;
pub(crate) use modular::ModularHeaders;
use pitch_scale::PitchScale;
mod overview;
mod sections;
mod selection;
pub(crate) use sections::ArrangementCommand;
mod sizing;
mod takes;
mod tempo_lane;
pub(crate) use tempo_lane::bend;
mod tempo_mapping;
mod track_order;

use sizing::{Columns, Rows, Sizing};
pub(crate) use track_order::Outline;
pub(crate) use track_order::TrackEdit;

use add_track::{AddTrack, TrackMenu};

const HEADER: f32 = 252.0;
const OVERVIEW: f32 = 31.0;
const RULER: f32 = 28.0;
const ROW: f32 = 54.0;
const MIN_ZOOM: f64 = 4.0;
const MAX_ZOOM: f64 = 524_288.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    pub track: TrackId,
    pub clip: Option<usize>,
}

pub(crate) struct ArrangementTransport<'a> {
    pub(crate) beat: f64,
    pub(crate) playing: bool,
    pub(crate) recording: &'a [MidiTake],
    pub(crate) audio_recording: &'a [crate::record::live_audio::AudioTake],
    pub(crate) session_recording: &'a [crate::record::SessionClipPreview],
    pub(crate) pending_audio_track: Option<ArrangementAudioImports<'a>>,
    pub(crate) mixer: crate::mixer::compact::Readout<'a>,
}

impl From<(f64, bool)> for ArrangementTransport<'_> {
    fn from((beat, playing): (f64, bool)) -> Self {
        Self {
            beat,
            playing,
            recording: &[],
            audio_recording: &[],
            session_recording: &[],
            pending_audio_track: None,
            mixer: Default::default(),
        }
    }
}

#[derive(Clone, Copy)]
struct ClipTarget<'a> {
    id: ClipId,
    index: usize,
    track: &'a Track,
    clip: &'a Clip,
    partner: bool,
}

impl ClipTarget<'_> {
    /// Place the clip as one edit. Its index counts the track's MIDI clips first.
    fn placement(&self, start_beat: f64, length_beats: f64) -> Command {
        let is_midi = |clip: &&Clip| matches!(clip.content, ClipContent::Midi(_));
        Command::SetArrangementClipPlacement {
            track: self.track.id,
            index: self.track.clips.iter().filter(is_midi).count() + self.index,
            start_beat,
            length_beats,
        }
    }
}

#[derive(Clone, Copy)]
struct ClipScene<'a> {
    session: &'a ProjectSession,
    song: &'a Song,
    assets: &'a Assets,
    scale: Scale<'a>,
}

struct ClipBody<'a> {
    item: ClipTarget<'a>,
    /// The track whose lane shows the clip. It gives the colour.
    on: &'a Track,
    rect: Rect,
    start_beat: f64,
    selected: bool,
    response: Option<&'a egui::Response>,
    pitches: Option<PitchScale>,
    adsr_edit: Option<(
        audio_view::AdsrInteraction,
        Option<audio_tools::RetainedTime>,
    )>,
    /// The edge that a drag resizes, or would resize from here.
    edge: Option<TrimEdge>,
    reshape: Option<resize_drag::Reshape<'a>>,
}

pub struct Arrangement {
    pub first_beat: f64,
    pub pixels_per_beat: f64,
    pub follow: bool,
    follow_suspended: bool,
    was_playing: bool,
    playhead_scroll: Option<PlayheadScroll>,
    piano_reveal: bool,
    follow_end: f64,
    zoomed: bool,
    pub selection: Option<Selection>,
    pub(crate) followed_arm_selection: Option<TrackId>,
    pub(crate) master_selected: bool,
    pub(crate) automation_mode: bool,
    automation: automation::Visibility,
    lanes: crate::editor::ArrangementLanes,
    removed_track_selection: Option<TrackId>,
    reveal_track: Option<TrackId>,
    revealing_pending_audio: bool,
    initial_view: bool,
    selected_clip: Option<ClipId>,
    clip_press: Option<ClipPress>,
    pending_copy: Option<PendingCopy>,
    pending_split: Option<Stamp>,
    narrowed: Option<selection::Narrowed>,
    clip_focus: Option<egui::Id>,
    reveal_moved_clip: Option<(Stamp, ClipId)>,
    drag: Option<ClipDrag>,
    /// The clips that show with the length a drag gives them.
    reshaped: Vec<ClipId>,
    drag_tip: Option<resize_drag::DragTip>,
    sample_hover: Option<(TrackId, Option<f64>)>,
    adsr_drag: Option<audio_view::AdsrDrag>,
    waveform_details: std::collections::HashMap<(ClipId, bool), (u64, audio_tools::Detail)>,
    drag_edges: Vec<f64>,
    picked_alone: bool,
    additional: Vec<(ClipId, bool)>,
    time_range: Option<TimeRange>,
    pub(crate) bounce_source: Option<crate::freeze::BounceSource>,
    pending_range_copy: Option<TimeRange>,
    range_drag: Option<selection::SelectionDrag>,
    pub(crate) folded_groups: std::collections::HashSet<TrackId>,
    headers: track_order::Headers,
    pub(crate) track_menu_shortcuts: [String; 3],
    sizing: Sizing,
    takes: takes::Lanes,
    brace_drag: Option<loop_brace::BraceDrag>,
    meter_track: meter_track::MeterTrack,
    sections: sections::Lane,
    pub(crate) grid_settings: GridSettings,
    pub(crate) phrase_bars: PhraseBars,
    pub(crate) show_time: bool,
    pub(crate) show_overview: bool,
    pub(crate) clip_names: ClipNames,
    labels: labels::Labels,
    pub(crate) track_headers: TrackHeadersSide,
    pub(crate) freeze_availability: crate::freeze::Availability,
    pub(crate) can_transcribe: bool,
    pub(crate) clipboard: ClipTransfer,
    /// Who plays each track from a phone.
    pub(crate) players: std::collections::BTreeMap<TrackId, Vec<String>>,
    clipboard_error: Option<&'static str>,
    paste_cursor: f64,
    playhead: f64,
    pending_unique: Option<(TrackId, f64, f64, Stamp)>,
    clip_popup: Option<clip_loop::ClipPopup>,
    header_name: Option<header_mix::HeaderName>,
    tempo_lane: tempo_lane::TempoLane,
    tempo_mapping: tempo_mapping::MappingState,
}

impl Default for Arrangement {
    fn default() -> Self {
        Self {
            first_beat: 0.0,
            show_overview: true,
            clip_names: ClipNames::default(),
            labels: labels::Labels::default(),
            pixels_per_beat: 28.0,
            follow: false,
            follow_suspended: false,
            was_playing: false,
            playhead_scroll: None,
            piano_reveal: false,
            follow_end: 0.0,
            zoomed: false,
            selection: None,
            followed_arm_selection: None,
            master_selected: false,
            automation_mode: false,
            automation: automation::Visibility::default(),
            lanes: Default::default(),
            removed_track_selection: None,
            reveal_track: None,
            revealing_pending_audio: false,
            initial_view: true,
            selected_clip: None,
            clip_press: None,
            pending_copy: None,
            pending_split: None,
            narrowed: None,
            clip_focus: None,
            reveal_moved_clip: None,
            drag: None,
            reshaped: Vec::new(),
            drag_tip: None,
            sample_hover: None,
            adsr_drag: None,
            waveform_details: Default::default(),
            drag_edges: Vec::new(),
            picked_alone: false,
            additional: Vec::new(),
            time_range: None,
            bounce_source: None,
            pending_range_copy: None,
            range_drag: None,
            folded_groups: Default::default(),
            headers: track_order::Headers::default(),
            track_menu_shortcuts: Default::default(),
            sizing: Sizing::default(),
            takes: takes::Lanes::default(),
            brace_drag: None,
            meter_track: meter_track::MeterTrack::default(),
            sections: sections::Lane::default(),
            grid_settings: GridSettings::default(),
            phrase_bars: PhraseBars::Off,
            show_time: false,
            track_headers: TrackHeadersSide::default(),
            freeze_availability: Default::default(),
            can_transcribe: false,
            clipboard: ClipTransfer::default(),
            players: std::collections::BTreeMap::new(),
            clipboard_error: None,
            paste_cursor: 0.0,
            playhead: 0.0,
            pending_unique: None,
            clip_popup: None,
            header_name: None,
            tempo_lane: tempo_lane::TempoLane::default(),
            tempo_mapping: tempo_mapping::MappingState::default(),
        }
    }
}

#[derive(Clone, Copy)]
enum PlayheadScroll {
    Reveal,
    Center,
}

#[derive(Clone)]
struct TimeRange {
    rows: Vec<usize>,
    beats: [f64; 2],
    bypass: bool,
    stamp: Stamp,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClipClipboardAction {
    Cut,
    Copy,
    Paste,
    PasteLinked,
}

#[derive(Clone, Copy)]
pub(crate) enum SelectionDetail {
    Follow,
    Open,
    OpenSelectedMidi,
}

impl SelectionDetail {
    fn from_click(response: &egui::Response) -> Self {
        if crate::workspace_ui::pointer_double_click(response) {
            Self::Open
        } else {
            Self::Follow
        }
    }
}

#[derive(Default)]
pub struct ArrangementInput {
    pub(crate) notice: Option<String>,
    pub seek: Option<f64>,
    pub commands: Vec<Command>,
    pub consolidate: bool,
    pub(crate) paste_bounced: Option<(TrackId, f64)>,
    pub(crate) clip_location: Option<crate::file_reveal::ClipLocation>,
    pub(crate) clip_analysis: Option<(TrackId, usize, crate::analysis::ClipAnalysis)>,
    pub(crate) setup_transcription: bool,
    pub(crate) selection_detail: Option<SelectionDetail>,
    pub(crate) track_edit: Option<(TrackEdit, Vec<TrackId>)>,
    pub(crate) track_freeze: Option<(crate::freeze::Edit, Vec<TrackId>)>,
    pub(crate) track_navigation: Option<(TrackId, add_track::TrackNavigation)>,
    pub(crate) add_track: Option<AddTrack>,
    pub(crate) kit_drop: Option<KitDrop>,
    pub midi_drop: Option<(crate::midi_drop::MidiDrop, Option<TrackId>, f64)>,
    pub audio_drop: Option<(AudioDrop, Option<TrackId>, f64)>,
    pub sample_peek: Option<TrackId>,
}

pub(crate) struct ConsolidationSelection {
    pub tracks: Vec<TrackId>,
    pub start: f64,
    pub end: f64,
    pub isolated: bool,
}

impl Arrangement {
    pub(crate) fn cancel_automation_gestures(&mut self) {
        self.lanes.cancel();
    }

    pub(crate) fn clip_sample_devices_track(&self, ctx: &egui::Context) -> Option<TrackId> {
        let source = egui::DragAndDrop::payload::<ClipSample>(ctx)?;
        self.drag
            .filter(|drag| drag.id == source.clip && drag.stamp == source.stamp)?
            .device_track
    }

    pub fn select(&mut self, track: TrackId) {
        self.select_track_or_master(Some(track));
    }

    pub(crate) fn select_master(&mut self) {
        self.select_track_or_master(None);
    }

    fn select_track_or_master(&mut self, track: Option<TrackId>) {
        self.selection = track.map(|track| Selection { track, clip: None });
        self.master_selected = track.is_none();
        self.headers.reset_selection();
        self.removed_track_selection = None;
        self.selected_clip = None;
        self.picked_alone = false;
        self.additional.clear();
        self.time_range = None;
        self.pending_unique = None;
        self.pending_copy = None;
        self.narrowed = None;
    }

    pub(crate) fn select_added_track(&mut self, track: TrackId) {
        self.select(track);
        self.reveal_track(track);
    }

    pub(crate) fn reveal_track(&mut self, track: TrackId) {
        self.reveal_track = Some(track);
    }

    fn selected_scope<'a>(&self, session: &ProjectSession, song: &'a Song) -> Vec<ClipTarget<'a>> {
        let Some((track, index)) = self
            .selection
            .and_then(|s| Some((song.track(s.track)?, s.clip?)))
        else {
            return Vec::new();
        };
        if self.additional.is_empty() {
            return linked_targets(session, song, track, index, self.picked_alone);
        }
        let additional = self.resolve_additional(session, song);
        // Select All already covers every partner. Preserve the pick order and
        // avoid scanning linked lanes again for each of their clips.
        let complete =
            additional.len() + 1 == song.tracks.iter().map(|t| t.clips.len()).sum::<usize>();
        let mut scope = linked_targets(session, song, track, index, self.picked_alone || complete);
        if complete {
            scope.extend(additional.into_iter().map(|(item, _)| item));
            return scope;
        }
        let mut indices: std::collections::HashMap<_, _> =
            scope.iter().enumerate().map(|(i, c)| (c.id, i)).collect();
        for (item, alone) in additional {
            for candidate in linked_targets(session, song, item.track, item.index, alone) {
                if let Some(&index) = indices.get(&candidate.id) {
                    scope[index].partner &= candidate.partner;
                } else {
                    indices.insert(candidate.id, scope.len());
                    scope.push(candidate);
                }
            }
        }
        scope
    }

    fn resolve_additional<'a>(
        &self,
        session: &ProjectSession,
        song: &'a Song,
    ) -> Vec<(ClipTarget<'a>, bool)> {
        if self.additional.is_empty() {
            return Vec::new();
        }
        let mut wanted: std::collections::HashMap<_, _> = self
            .additional
            .iter()
            .enumerate()
            .map(|(i, &(id, alone))| (id, (i, alone)))
            .collect();
        let mut found = vec![None; self.additional.len()];
        'tracks: for track in &song.tracks {
            for (index, clip) in track.clips.iter().enumerate() {
                if let Some(id) = clip_id(session, track, index)
                    && let Some((i, alone)) = wanted.remove(&id)
                {
                    found[i] = Some((
                        ClipTarget {
                            id,
                            index,
                            track,
                            clip,
                            partner: false,
                        },
                        alone,
                    ));
                    if wanted.is_empty() {
                        break 'tracks;
                    }
                }
            }
        }
        found.into_iter().flatten().collect()
    }

    pub(crate) fn selected_audio<'a>(
        &self,
        session: &'a ProjectSession,
        song: &Song,
    ) -> Option<&'a Value> {
        if self.time_range.is_some() || !self.additional.is_empty() {
            return None;
        }
        let selection = self.selection?;
        let track = song.track(selection.track)?;
        let index = selection.clip?;
        if !matches!(track.clips.get(index)?.content, ClipContent::Audio { .. })
            || linked_targets(session, song, track, index, self.picked_alone).len() != 1
        {
            return None;
        }
        Some(clip_document(session, track, index))
    }

    pub(crate) fn listener_selection(&self, session: &ProjectSession, song: &Song) -> Value {
        let tracks: Vec<_> = song
            .tracks
            .iter()
            .filter(|t| {
                self.headers.selected(t.id) || self.selection.is_some_and(|s| s.track == t.id)
            })
            .map(|t| t.id)
            .collect();
        let mut clips: Vec<_> = self
            .selection
            .into_iter()
            .chain(
                self.additional_midi_selections(session, song)
                    .into_iter()
                    .map(|(_, s)| s),
            )
            .filter_map(|s| {
                let track = song.track(s.track)?;
                let index = s.clip?;
                let (ClipKind::Midi, clip) = clip_location(track, index)? else {
                    return None;
                };
                Some((
                    track.clips[index].start,
                    session.track_index(s.track)?,
                    s.track,
                    clip,
                ))
            })
            .collect();
        clips.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let clips: Vec<_> = clips
            .into_iter()
            .map(|(_, _, track, clip)| serde_json::json!({"track":track,"clip":clip}))
            .collect();
        serde_json::json!({"tracks":tracks,"clips":clips})
    }

    pub(crate) fn additional_midi_selections(
        &self,
        session: &ProjectSession,
        song: &Song,
    ) -> Vec<(ClipId, Selection)> {
        self.resolve_additional(session, song)
            .into_iter()
            .filter_map(|(target, _)| {
                matches!(target.clip.content, ClipContent::Midi(_)).then_some((
                    target.id,
                    Selection {
                        track: target.track.id,
                        clip: Some(target.index),
                    },
                ))
            })
            .collect()
    }

    pub(crate) fn consolidation_selection(
        &self,
        session: &ProjectSession,
        song: &Song,
    ) -> Result<ConsolidationSelection, &'static str> {
        if let Some(range) = self.time_range.as_ref() {
            if range.stamp != session.stamp() {
                return Err("The project changed after the range was selected.");
            }
            let tracks = crate::song::array(&session.document().manifest()["tracks"]);
            let [start, end] = range.beats;
            return Ok(ConsolidationSelection {
                tracks: song
                    .tracks
                    .iter()
                    .enumerate()
                    .filter(|(row, track)| {
                        range.covers(tracks, *row) && matches!(track.kind, "Audio" | "MIDI")
                    })
                    .map(|(_, track)| track.id)
                    .collect(),
                start,
                end,
                isolated: range.bypass,
            });
        }

        let selected = self.selected_scope(session, song);
        if selected.is_empty() {
            return Err("Select arrangement clips or a time range to consolidate.");
        }
        let mut tracks = Vec::new();
        let mut start = f64::INFINITY;
        let mut end = f64::NEG_INFINITY;
        for target in selected {
            if !tracks.contains(&target.track.id) {
                tracks.push(target.track.id);
            }
            start = start.min(target.clip.start);
            end = end.max(target.clip.end);
        }
        Ok(ConsolidationSelection {
            tracks,
            start,
            end,
            isolated: self.picked_alone && self.additional.iter().all(|(_, alone)| *alone),
        })
    }

    pub(crate) fn select_consolidated(
        &mut self,
        session: &ProjectSession,
        song: &Song,
        previous: Vec<(TrackId, Option<ClipId>)>,
        isolated: bool,
    ) {
        let placed = previous.into_iter().filter_map(|(track, last)| {
            let (index, id) = last_consolidation_clip(session, song.track(track)?)?;
            (Some(id) != last).then_some((track, index, id))
        });
        self.select_placed(placed, isolated);
    }

    pub(crate) fn select_recorded(
        &mut self,
        session: &ProjectSession,
        song: &Song,
        pass: &ndms_session::RecordedPass,
    ) {
        let mut placed = pass
            .played_clips()
            .filter_map(|(row, kind, index)| {
                let track = session.track_id(row)?;
                let id = session.clip_id(track, kind, index)?;
                let row = song.track(track)?;
                let offset = if kind == ClipKind::Midi {
                    row.clips
                        .partition_point(|clip| matches!(clip.content, ClipContent::Audio { .. }))
                } else {
                    0
                };
                let index = index + offset;
                (clip_id(session, row, index) == Some(id)).then_some((track, index, id))
            })
            .collect::<Vec<_>>();
        if let Some(selection) = self.selection
            && let Some(index) = placed
                .iter()
                .position(|(track, _, _)| *track == selection.track)
        {
            placed.swap(0, index);
        }
        self.select_placed(placed.into_iter(), true);
    }

    pub(crate) fn select_placed(
        &mut self,
        mut placed: impl Iterator<Item = (TrackId, usize, ClipId)>,
        isolated: bool,
    ) {
        if let Some((track, index, id)) = placed.next() {
            self.select(track);
            self.selection = Some(Selection {
                track,
                clip: Some(index),
            });
            self.selected_clip = Some(id);
            self.picked_alone = isolated;
            self.additional
                .extend(placed.map(|(_, _, id)| (id, isolated)));
        }
    }

    fn range_contains(&self, session: &ProjectSession, row: usize, beat: f64) -> bool {
        self.time_range.as_ref().is_some_and(|range| {
            (range.beats[0]..=range.beats[1]).contains(&beat)
                && range.covers(
                    crate::song::array(&session.document().manifest()["tracks"]),
                    row,
                )
        })
    }

    fn range_tracks<'a>(
        &self,
        session: &ProjectSession,
        song: &'a Song,
        range: &TimeRange,
    ) -> Result<Vec<&'a Track>, &'static str> {
        if range.stamp != session.stamp() {
            return Err("The selected range has changed.");
        }
        let tracks = crate::song::array(&session.document().manifest()["tracks"]);
        Ok(song
            .tracks
            .iter()
            .filter(|track| track.kind != "Return" && range.covers(tracks, track.number - 1))
            .collect())
    }

    fn clip_menu_edits(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        song: &Song,
        track: TrackId,
        on_clip: bool,
        commands: &mut Vec<Command>,
    ) {
        let range = self.time_range.clone();
        let whole_clip = on_clip && range.is_none();
        if whole_clip || range.is_some() {
            self.selection_menu(ui, session, song, commands);
        }
        let object = if whole_clip {
            menu::Object::Clip
        } else {
            menu::Object::Selection
        };
        ui.separator();
        let choice = menu::clipboard(
            ui,
            object,
            self.clipboard_enabled(ClipClipboardAction::Copy),
            self.clipboard_enabled(ClipClipboardAction::Paste),
            Some(self.clipboard_enabled(ClipClipboardAction::PasteLinked)),
            (whole_clip || range.is_some()).then_some(true),
        );
        let delete = if whole_clip {
            menu::delete(ui, object, "Delete clip", true)
        } else {
            range.is_some() && menu::delete(ui, object, "Delete selection", true)
        };
        if delete {
            self.apply_clip_edit(session, song, ClipEdit::Delete, commands);
            return;
        }
        let Some(choice) = choice else { return };
        let action = match choice {
            menu::Clipboard::Copy => ClipClipboardAction::Copy,
            menu::Clipboard::Cut => ClipClipboardAction::Cut,
            menu::Clipboard::Paste => ClipClipboardAction::Paste,
            menu::Clipboard::PasteLinked => ClipClipboardAction::PasteLinked,
            menu::Clipboard::Duplicate => {
                self.apply_clip_edit(session, song, ClipEdit::Duplicate, commands);
                return;
            }
        };
        if !whole_clip
            && matches!(
                action,
                ClipClipboardAction::Paste | ClipClipboardAction::PasteLinked
            )
        {
            self.select(track);
        }
        let beat = self.snap_beat(song, self.paste_cursor);
        self.apply_clipboard(session, song, beat, action, commands);
    }

    pub(crate) fn has_clip_or_range_selection(&self) -> bool {
        self.time_range.is_some()
            || self
                .selection
                .is_some_and(|selection| selection.clip.is_some())
    }

    pub(crate) fn clipboard_enabled(&self, action: ClipClipboardAction) -> bool {
        match action {
            ClipClipboardAction::Cut | ClipClipboardAction::Copy => {
                self.has_clip_or_range_selection()
            }
            ClipClipboardAction::Paste => {
                self.clipboard.holds_slot() || self.clipboard.holds_block()
            }
            ClipClipboardAction::PasteLinked => {
                !self.clipboard.range
                    && self.clipboard.holds_block()
                    && self
                        .clipboard
                        .block
                        .iter()
                        .all(|clip| clip.source.is_some() && clip.snapshot.kind() == ClipKind::Midi)
            }
        }
    }

    pub(crate) fn clipboard_commands(
        &mut self,
        session: &ProjectSession,
        song: &Song,
        beat: f64,
        action: ClipClipboardAction,
    ) -> Result<Vec<Command>, &'static str> {
        if action == ClipClipboardAction::Paste && self.clipboard.holds_slot() {
            return self.paste_slot(session, song, beat);
        }
        let outline = Outline::new(session, song);
        if matches!(action, ClipClipboardAction::Cut | ClipClipboardAction::Copy) {
            let selection = self.selection.ok_or("Select a track in the arrangement.")?;
            song.track(selection.track)
                .ok_or("The selected track is no longer available.")?;
            let cut = action == ClipClipboardAction::Cut;
            if let Some(range) = self.time_range.as_ref() {
                let covered = self.range_tracks(session, song, range)?;
                let anchor = covered
                    .iter()
                    .min_by_key(|track| outline.position(track))
                    .ok_or("Select a track in the arrangement.")?;
                let tracks = clip_tracks(&covered);
                let snapshots = session
                    .copy_arrangement_range(&tracks, range.beats)
                    .map_err(
                        |_| "The selected range could not be copied without losing clip data.",
                    )?;
                if snapshots.is_empty() {
                    return Err("Select a clip to copy or cut.");
                }
                let clipboard = snapshots
                    .into_iter()
                    .map(|snapshot| {
                        let track = song
                            .track(snapshot.source_track())
                            .ok_or("A clip in the selected range is no longer available.")?;
                        Ok(BlockClip {
                            source: None,
                            row_offset: outline.position(track) - outline.position(anchor),
                            beat_offset: (snapshot.start_beat() - range.beats[0]).max(0.0),
                            snapshot,
                        })
                    })
                    .collect::<Result<_, &'static str>>()?;
                let commands = if cut {
                    vec![Command::CarveClipRange {
                        tracks,
                        bounds: range.beats,
                        cut: true,
                        manual_tempo: session.manual_tempo_bpm(),
                    }]
                } else {
                    Vec::new()
                };
                if cut {
                    session.preview(session.stamp(), &commands).map_err(
                        |_| "The selected range could not be cut without losing clip data.",
                    )?;
                }
                self.selection = Some(Selection {
                    track: anchor.id,
                    clip: None,
                });
                self.clipboard.take_block(clipboard, true);
                return Ok(commands);
            }
            let targets = self.selected_scope(session, song);
            let first_row = targets
                .iter()
                .map(|target| outline.position(target.track))
                .min()
                .ok_or("Select a clip to copy or cut.")?;
            let first_beat = targets
                .iter()
                .map(|target| target.clip.start)
                .fold(f64::INFINITY, f64::min);
            let mut block = targets
                .iter()
                .map(|target| {
                    let snapshot = session
                        .copy_clip(target.id)
                        .map_err(|_| "The selected clips could not be copied.")?;
                    Ok(BlockClip {
                        source: (!cut).then_some(target.id),
                        snapshot,
                        row_offset: outline.position(target.track) - first_row,
                        beat_offset: target.clip.start - first_beat,
                    })
                })
                .collect::<Result<Vec<_>, &'static str>>()?;
            // The first clip pasted leads the selection, so the next paste starts on its row.
            block.sort_by_key(|clip| clip.row_offset);
            self.clipboard.take_block(block, false);
            return Ok(targets
                .iter()
                .filter(|_| cut)
                .map(|target| Command::DeleteClip { clip: target.id })
                .collect());
        }
        if !self.clipboard.holds_block() {
            return Err("Copy a clip before pasting.");
        }
        let start = beat.max(0.0);
        let selected = self
            .selection
            .and_then(|selection| song.track(selection.track))
            .filter(|track| self.clipboard.range || holds_clips(track));
        let placements: Vec<_> = self
            .clipboard
            .block
            .iter()
            .filter_map(|saved| {
                let track = match selected {
                    Some(top) => {
                        let row = outline.position(top) + saved.row_offset;
                        &song.tracks[*outline.rows.get(row)?]
                    }
                    None => song.track(saved.snapshot.source_track())?,
                };
                matches!(
                    (saved.snapshot.kind(), track.kind),
                    (ClipKind::Audio, "Audio") | (ClipKind::Midi, "MIDI")
                )
                .then_some((track.id, start + saved.beat_offset, saved))
            })
            .collect();
        if placements.is_empty() {
            return Err(PASTE_MISMATCH);
        }
        self.pending_copy = Some(PendingCopy {
            before: session.stamp(),
            destinations: placements
                .iter()
                .map(|&(track, start, _)| (track, start))
                .collect(),
        });
        if action == ClipClipboardAction::PasteLinked {
            if self.clipboard.range {
                return Err("Linked paste requires copied MIDI clips.");
            }
            return placements
                .into_iter()
                .map(|(track, start_beat, saved)| {
                    let clip =
                        saved
                            .source
                            .filter(|&id| {
                                song.tracks.iter().any(|track| {
                                    track.clips.iter().enumerate().any(|(index, _)| {
                                        clip_id(session, track, index) == Some(id)
                                    })
                                })
                            })
                            .ok_or(
                                "An original MIDI clip is no longer available for a linked paste.",
                            )?;
                    if saved.snapshot.kind() != ClipKind::Midi {
                        return Err("Linked paste requires MIDI clips.");
                    }
                    Ok(Command::DuplicateClip {
                        clip,
                        track,
                        start_beat,
                        linked: true,
                    })
                })
                .collect();
        }
        if self.clipboard.range {
            return Ok(vec![Command::PasteClipRange {
                clips: placements
                    .into_iter()
                    .map(|(track, start, saved)| (track, start, saved.snapshot.clone()))
                    .collect(),
                manual_tempo: session.manual_tempo_bpm(),
            }]);
        }
        Ok(vec![Command::PasteClipBlock {
            clips: placements
                .into_iter()
                .map(|(track, start, saved)| (track, start, saved.snapshot.clone()))
                .collect(),
        }])
    }

    /// A copied Session slot onto the selected track, or its own when that holds no clips.
    fn paste_slot(
        &mut self,
        session: &ProjectSession,
        song: &Song,
        beat: f64,
    ) -> Result<Vec<Command>, &'static str> {
        let slot = self
            .clipboard
            .slot(session)
            .ok_or("Copy a clip before pasting.")?;
        let source = song.track(slot.track).ok_or(PASTE_MISMATCH)?;
        let track = self
            .selection
            .and_then(|selection| song.track(selection.track))
            .filter(|track| holds_clips(track))
            .unwrap_or(source);
        if track.kind != source.kind {
            return Err(PASTE_MISMATCH);
        }
        let start_beat = beat.max(0.0);
        self.pending_copy = Some(PendingCopy {
            before: session.stamp(),
            destinations: vec![(track.id, start_beat)],
        });
        Ok(vec![Command::PasteSessionSlots {
            slots: vec![(slot.track, slot.scene, track.id)],
            start_beat,
            move_slots: slot.cut,
        }])
    }

    fn apply_clipboard(
        &mut self,
        session: &ProjectSession,
        song: &Song,
        beat: f64,
        action: ClipClipboardAction,
        commands: &mut Vec<Command>,
    ) {
        match self.clipboard_commands(session, song, beat, action) {
            Ok(command) => {
                self.clipboard_error = None;
                commands.extend(command);
            }
            Err(error) => self.clipboard_error = Some(error),
        }
    }

    pub fn sync_selection(&mut self, session: &ProjectSession, song: &Song) {
        if let Some(mut copied) = self.pending_range_copy.take()
            && copied.stamp.generation == session.stamp().generation
            && copied.stamp.revision + 1 == session.stamp().revision
        {
            copied.stamp = session.stamp();
            self.paste_cursor = copied.beats[1];
            self.time_range = Some(copied);
        }
        if self
            .time_range
            .as_ref()
            .is_some_and(|range| range.stamp != session.stamp())
        {
            self.time_range = None;
        }
        if self
            .range_drag
            .is_some_and(|drag| drag.stamp != session.stamp())
        {
            self.range_drag = None;
        }

        if let Some(previous) = self.pending_split.take()
            && previous.generation == session.stamp().generation
            && previous.revision + 1 == session.stamp().revision
            && let Some(selection) = self.selection
        {
            self.select(selection.track);
        }
        if let Some(previous) = self.sections.pending.take()
            && previous.generation == session.stamp().generation
            && previous.revision + 1 == session.stamp().revision
            && let Some(selection) = self.selection
        {
            self.select(selection.track);
        }
        if let Some((previous, id)) = self.reveal_moved_clip.take()
            && previous.generation == session.stamp().generation
            && previous.revision + 1 == session.stamp().revision
            && let Some((track, _)) = find_clip(session, song, id)
        {
            self.reveal_track(track.id);
        }
        if let Some(copy) = self.pending_copy.take() {
            copy.reselect(self, session, song);
        }
        if let Some((track, beat, length, previous)) = self.pending_unique
            && previous != session.stamp()
        {
            self.pending_unique = None;
            if previous.generation == session.stamp().generation
                && let Some(track) = song.track(track)
                && let Some((index, _)) =
                    track.clips.iter().enumerate().rev().find(|(index, clip)| {
                        clip.start <= beat
                            && beat < clip.end
                            && clip.end - clip.start < length
                            && clip_document(session, track, *index)["clipSourceId"]
                                .as_u64()
                                .unwrap_or(0)
                                == 0
                    })
            {
                self.selected_clip = clip_id(session, track, index);
                self.selection = Some(Selection {
                    track: track.id,
                    clip: Some(index),
                });
            }
        }
        if let Some(id) = self.selected_clip
            && let Some((track, index)) = find_clip(session, song, id)
        {
            self.selection = Some(Selection {
                track: track.id,
                clip: Some(index),
            });
            self.removed_track_selection = None;
            return;
        }
        if let Some(selection) = self.selection {
            self.removed_track_selection = None;
            if song.track(selection.track).is_none() {
                self.select(selection.track);
                self.selection = None;
                self.removed_track_selection = Some(selection.track);
            } else if self.selected_clip.is_some() {
                self.select(selection.track);
            }
        } else if let Some(track) = self.removed_track_selection
            && song.track(track).is_some()
        {
            self.select(track);
        }
    }

    pub(crate) fn follow_suspended(&self) -> bool {
        self.follow && self.follow_suspended
    }

    pub(crate) fn suspend_follow(&mut self) {
        if self.follow && self.was_playing {
            self.follow_suspended = true;
            self.piano_reveal = false;
        }
    }

    pub(crate) fn observe_playback(&mut self, playing: bool) {
        if playing && !self.was_playing {
            self.follow_suspended = false;
        }
        self.was_playing = playing;
    }

    pub(crate) fn toggle_follow(&mut self) {
        self.follow = self.follow_suspended() || !self.follow;
        self.follow_suspended = false;
        self.playhead_scroll = self.follow.then_some(PlayheadScroll::Center);
        self.piano_reveal = self.follow;
    }

    pub(crate) fn show_playhead(&mut self) {
        self.follow_suspended = false;
        self.playhead_scroll = Some(PlayheadScroll::Reveal);
        self.piano_reveal = self.follow;
    }

    pub(crate) fn piano_should_center(&mut self) -> bool {
        self.follow
            && !self.follow_suspended
            && (std::mem::take(&mut self.piano_reveal) || self.was_playing)
    }

    pub(crate) fn follow_timeline_end(&self, song: &Song) -> f64 {
        self.content_end(song).max(self.follow_end)
    }

    fn content_end(&self, song: &Song) -> f64 {
        let bar = song.bars.at_beat(0.0).marker.beats_per_bar().max(1.0);
        ((song.end_beat.max(self.sections.end) / bar).ceil() * bar + 16.0).max(64.0)
    }

    fn scale<'a>(&self, origin: f32, song: &'a Song) -> Scale<'a> {
        Scale::new(origin, self.first_beat, self.pixels_per_beat, &song.tempo)
    }

    fn track_playhead(&mut self, song: &Song, width: f32, position: f64, gesturing: bool) {
        let zoomed = std::mem::take(&mut self.zoomed);
        if width <= 0.0 || !position.is_finite() || gesturing {
            return;
        }
        let scroll = self.playhead_scroll.take().or_else(|| {
            (self.follow && !self.follow_suspended() && self.was_playing && !zoomed)
                .then_some(PlayheadScroll::Center)
        });
        let offset = match scroll {
            Some(PlayheadScroll::Center) => width * 0.5,
            Some(PlayheadScroll::Reveal) => {
                let x = self.scale(0.0, song).x(position);
                if (width * 0.05..=width * 0.95).contains(&x) {
                    return;
                }
                width * 0.25
            }
            None => return,
        };
        let at_playhead = Scale::new(0.0, position, self.pixels_per_beat, &song.tempo);
        let right = at_playhead.beat(width);
        if right > self.content_end(song) {
            let bar = song.bars.at_beat(0.0).marker.beats_per_bar().max(1.0);
            self.follow_end = self.follow_end.max(((right + 16.0) / bar).ceil() * bar);
        }
        self.first_beat = at_playhead.beat(-offset).max(0.0);
    }

    /// Beats to scroll this frame while a clip is held near either side of the timeline
    /// (ArrangementView.LaneControl.cs:651).
    fn drag_scroll(&self, ui: &Ui, timeline: Rect) -> f64 {
        if self.drag.is_none_or(|drag| drag.sample_only) {
            return 0.;
        }
        let pointer = ui.input(|input| {
            input
                .pointer
                .interact_pos()
                .filter(|_| input.pointer.primary_down())
        });
        pointer.map_or(0., |at| sections::edge_scroll(ui, at.x, timeline))
    }

    pub fn zoom_at(&mut self, factor: f64, screen_x: f64) {
        self.zoomed = true;
        self.initial_view = false;
        let beat = self.first_beat + screen_x / self.pixels_per_beat;
        self.pixels_per_beat = (self.pixels_per_beat * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        self.first_beat = (beat - screen_x / self.pixels_per_beat).max(0.0);
    }

    pub fn fit(&mut self, end_beat: f64, width: f32) {
        self.initial_view = false;
        let end = if end_beat > 0.0 {
            (end_beat * 1.08).max(0.125)
        } else {
            32.0
        };
        self.pixels_per_beat =
            (f64::from((width - 32.0).max(32.0)) / end).clamp(MIN_ZOOM, MAX_ZOOM);
        self.first_beat = 0.0;
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "The arrangement renders project, transport and routing state"
    )]
    pub fn show<'a>(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        song: &Song,
        assets: &Assets,
        transport: impl Into<ArrangementTransport<'a>>,
        track_menu: TrackMenu<'_>,
        cue_output: &CueOutput,
    ) -> ArrangementInput {
        let ArrangementTransport {
            beat: position,
            playing,
            recording,
            audio_recording,
            session_recording,
            pending_audio_track,
            mixer,
        } = transport.into();
        let ArrangementAudioImports {
            placeholder,
            queued,
            processing_tracks,
        } = pending_audio_track.unwrap_or_default();
        let links = GroupLinks::read(session);
        let show_cue = cue_output
            .show_track_keys(crate::song::array(&session.document().manifest()["tracks"]));
        let mut result = ArrangementInput::default();
        let mut tempo_mapping = std::mem::take(&mut self.tempo_mapping);
        tempo_mapping.restore_viewport(self, &song.tempo, session.stamp());

        let section_list = session.arrangement_sections().ok();
        self.sections.end = section_list
            .iter()
            .flatten()
            .map(ndms_session::Section::end_beat)
            .fold(0., f64::max);
        self.playhead = position;
        self.observe_playback(playing);
        self.sync_selection(session, song);
        if self.drag.is_some_and(|drag| drag.stamp != session.stamp())
            || self
                .clip_press
                .is_some_and(|press| press.stamp != session.stamp())
            || ui.input(|input| {
                !input.focused
                    || input.events.contains(&egui::Event::WindowFocused(false))
                    || !input.pointer.has_pointer()
                    || input.key_pressed(egui::Key::Escape)
                    || !input.pointer.primary_down()
                        && !input.pointer.button_released(egui::PointerButton::Primary)
            })
        {
            self.drag = None;
            self.clip_press = None;
            if self.range_drag.take().is_some() {
                self.time_range = None;
            }
        }
        let bounds = ui.available_rect_before_wrap();
        let width = bounds.width();
        if self.clip_names == ClipNames::RunStart {
            self.labels.refresh(session.stamp(), song);
        }
        let overview_height = if self.show_overview { OVERVIEW } else { 0.0 };
        let columns = self.columns(bounds);
        let (_, timeline) = columns.split(bounds);
        let origin = timeline.left();
        let timeline_width = self.timeline_width(width);
        if self.initial_view && assets.validation.is_some() {
            self.initial_view = false;
            if song.end_beat > 0.0 && song.end_beat < 2.0 {
                self.fit(1.0_f64.max(song.end_beat), timeline_width);
            }
        }
        if !tempo_mapping.active()
            && self.clip_press.is_none()
            && ui.rect_contains_pointer(bounds)
            && !ui.input(|input| self.sizing.takes_wheel(input))
        {
            let (pointer, scroll, zoom, shifted) = ui.input(|input| {
                (
                    input.pointer.hover_pos(),
                    input.raw_scroll_delta,
                    input.zoom_delta(),
                    input.modifiers.shift,
                )
            });
            if let Some(pointer) = pointer.filter(|point| timeline.x_range().contains(point.x)) {
                let scale = Scale::new(origin, self.first_beat, self.pixels_per_beat, &song.tempo);
                if (zoom - 1.0).abs() > f32::EPSILON {
                    let anchor = scale.beat(pointer.x);
                    self.zoom_at(f64::from(zoom), f64::from(pointer.x - origin));
                    if let Some(axis) = scale.time {
                        let seconds = axis.clock.seconds_at(anchor)
                            - f64::from(pointer.x - origin) / (self.pixels_per_beat * 2.0);
                        self.first_beat = axis.clock.beat_at_seconds(seconds);
                    }
                } else {
                    let over_strip =
                        pointer.y < bounds.top() + overview_height + self.sections.height() + RULER;
                    let distance = if scroll.x.abs() > scroll.y.abs() {
                        scroll.x
                    } else if shifted || over_strip {
                        scroll.y
                    } else {
                        0.0
                    };
                    if distance != 0.0 {
                        self.suspend_follow();
                        self.first_beat = scale.beat(origin - distance);
                        ui.input_mut(|input| input.smooth_scroll_delta = egui::Vec2::ZERO);
                    }
                }
            }
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        let (overview, _) = ui.allocate_exact_size(vec2(width, overview_height), Sense::hover());
        let overview_canvas = columns.split(overview).1.shrink2(vec2(8.0, 5.0));
        if self.show_overview && !tempo_mapping.active() {
            self.navigate_overview(ui, overview_canvas, song, timeline_width);
        }
        let gesturing = tempo_mapping.active()
            || ui.ctx().drag_stopped_id().is_some()
            || ui.input(|input| {
                input.pointer.primary_down()
                    && input
                        .pointer
                        .press_origin()
                        .is_some_and(|point| timeline.contains(point))
            });
        self.track_playhead(song, timeline.width(), position, gesturing);
        let scroll_delta = self.sections.scroll_delta(ui, timeline, session.stamp())
            + self.drag_scroll(ui, timeline);
        if scroll_delta != 0. {
            self.first_beat += scroll_delta;
            self.suspend_follow();
        }
        let content_end = self.content_end(song);
        if self.follow_end <= content_end
            || (!playing
                && position <= content_end
                && self.scale(0.0, song).beat(timeline_width) <= content_end)
        {
            self.follow_end = 0.0;
        }
        let end = content_end.max(self.follow_end);
        let max_start = Scale::new(0.0, end, self.pixels_per_beat, &song.tempo)
            .beat(-timeline_width)
            .max(0.0);
        self.first_beat = self.first_beat.clamp(0.0, max_start);
        let body_height = bounds.height()
            - overview_height
            - self.sections.height()
            - RULER
            - self.meter_track.height();
        let mut outline = Outline::new(session, song);
        outline.apply_folds(song, &self.folded_groups);
        self.takes.sync(session, ui);
        self.sizing.follow(song);
        let open = self.selection.map(|selection| selection.track);
        self.sizing.slim_groups(ui, song, open);
        // The Returns and Master stay below the tracks and scroll together when they do not fit
        // (ArrangementView.cs:479).
        let return_rows = Rows::new(
            &self.sizing,
            &outline.rows[outline.regular_count..],
            song,
            |_| 0.,
        );
        let footer = self.sizing.footer(
            Rect::from_min_max(
                pos2(bounds.left(), bounds.bottom() - body_height),
                bounds.max,
            ),
            return_rows.bottom(),
        );
        let (footer_header, footer_canvas) = columns.split(footer.view);
        self.lanes.begin(session);
        self.apply_touch(session, song);
        self.lanes.set_paste_ruler(ui.id().with("time-ruler"));
        let tempo_response = (self.master_lane_visible(session) && self.tempo_lane.showing_tempo(session)).then(|| {
            let clip = ui.clip_rect();
            ui.set_clip_rect(clip.intersect(footer.view));
            let response = ui.interact(columns.split(footer.master).1, ui.id().with("master-tempo-lane"), Sense::click_and_drag())
                .on_hover_text(loc("Double-click to add or remove a point. Alt-drag to bend a curve. Shift-drag to select. Ctrl-drag a beat or bar to map time. Ctrl+Left/Right maps the boundary at the playhead."));
            response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, loc("Master tempo automation lane")));
            ui.set_clip_rect(clip);
            response
        });
        let initial = Scale::new(origin, self.first_beat, self.pixels_per_beat, &song.tempo);
        tempo_mapping.advance(
            self,
            session,
            song,
            initial,
            tempo_response.as_ref(),
            &mut result.commands,
        );
        let preview = tempo_mapping.scale(initial);
        let right = preview.beat(timeline.right());
        if self.show_overview {
            self.overview(ui, overview, columns, song, right, position);
        }
        if self.sections.height() > 0. {
            let (row, _) = ui.allocate_exact_size(vec2(width, sections::HEIGHT), Sense::hover());
            let (header, lane) = columns.split(row);
            ui.painter().rect_filled(header, 0., themed(PANEL));
            ui.painter().text(
                header.left_center() + vec2(12., 0.),
                Align2::LEFT_CENTER,
                "Sections",
                readable(11.),
                themed(MUTED),
            );
            self.show_sections(
                ui,
                (session, section_list),
                song,
                preview,
                lane,
                &mut result,
            );
        }
        if self.show_overview {
            let header = columns.split(overview).0;
            self.sections.toggle(ui, header, &mut result);
            self.lock_envelopes(ui, header, session, &mut result.commands);
        }
        let (ruler, _) = ui.allocate_exact_size(vec2(width, RULER), Sense::hover());
        let (ruler_header, ruler_canvas) = columns.split(ruler);
        let initial = Scale::new(origin, self.first_beat, self.pixels_per_beat, &song.tempo);
        let scale = tempo_mapping.scale(initial);
        let canonical_scale = scale.with_clock(&song.tempo);

        ui.painter().rect_filled(ruler, 0.0, themed(PANEL));
        let controls = ruler_header.shrink2(vec2(12.0, 0.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(controls), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(controls));
            ui.horizontal_centered(|ui| {
                let headers = ui.add(
                    egui::Label::new(secondary(track_menu.language.text("Tracks")))
                        .sense(Sense::click()),
                );
                self.headers.register_fallback(&headers);
                let scale = self.edit_grid(song).scale();
                self.grid_settings.control(ui, scale, false);
                if let Some(error) = self.clipboard_error {
                    ui.label(
                        egui::RichText::new(track_menu.language.text("Clip edit"))
                            .size(10.0)
                            .color(themed(WARNING)),
                    )
                    .on_hover_text(track_menu.language.text(error));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(digits(song.tracks.len().to_string(), 11.0).color(themed(MUTED)));
                });
            });
        });
        // A boundary drag draws on the tempo axis before the song has a tempo lane.
        let meter = if tempo_mapping.active() {
            &song.meter
        } else {
            song.grid_meter()
        };
        let edit_grid = EditGrid {
            meter,
            ..self.edit_grid(song)
        };
        let grid = Grid(
            edit_grid.lines(
                scale.beat(ruler_canvas.left()).max(0.0),
                scale.beat(ruler_canvas.right()).max(0.0),
                self.phrase_bars,
            ),
            meter,
        );
        if ui.rect_contains_pointer(bounds) && ui.input(|input| input.pointer.any_pressed()) {
            GridTarget::Arrangement.activate(ui.ctx());
        }
        let (loop_region, loop_dragging) =
            self.loop_ruler(ui, ruler_canvas, scale, session, song, &mut result);
        let ruler_painter = ui.painter().with_clip_rect(ruler_canvas);
        if self.show_time {
            let tempo = &song.tempo;
            crate::workspace_ui::time_ruler::paint(
                &ruler_painter,
                ruler_canvas,
                tempo.seconds_at(canonical_scale.beat(ruler_canvas.left())),
                tempo.seconds_at(canonical_scale.beat(ruler_canvas.right())),
                |seconds| canonical_scale.x(tempo.beat_at_seconds(seconds)),
            );
        } else {
            grid.ruler(&ruler_painter, ruler_canvas, scale);
        }
        if loop_dragging {
            loop_region.paint_readout(&ruler_painter, ruler_canvas, scale, &song.bars);
        }
        let playhead_x = canonical_scale.x(position);
        if ruler_canvas.x_range().contains(playhead_x) {
            ruler_painter.add(Shape::convex_polygon(
                vec![
                    pos2(playhead_x - 5.0, ruler.top()),
                    pos2(playhead_x + 5.0, ruler.top()),
                    pos2(playhead_x, ruler.top() + 7.0),
                ],
                themed(AMBER),
                Stroke::NONE,
            ));
            ruler_painter.vline(playhead_x, ruler.y_range(), Stroke::new(1.0, themed(AMBER)));
        } else if ruler_canvas.is_positive() && playhead_x.is_finite() {
            let left = playhead_x < ruler_canvas.left();
            let width = ruler_canvas.width().min(22.0);
            let edge = if left {
                ruler_canvas.left()
            } else {
                ruler_canvas.right()
            };
            let dir = if left { 1.0 } else { -1.0 };
            let rect = Rect::from_two_pos(
                pos2(edge, ruler.top()),
                pos2(edge + dir * width, ruler.bottom()),
            );
            let label = track_menu.language.text("Show playhead");
            let arrow = ui
                .interact(rect, ui.id().with("show-playhead-arrow"), Sense::click())
                .on_hover_text(label)
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            arrow.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
            let visuals = ui.style().interact(&arrow);
            ruler_painter.rect_filled(
                rect,
                0.0,
                if arrow.hovered() || arrow.has_focus() {
                    visuals.weak_bg_fill
                } else {
                    themed(PANEL)
                },
            );
            let tip = edge + dir * width * 0.27;
            let base = edge + dir * width * 0.62;
            let y = ruler.center().y;
            ruler_painter.add(Shape::convex_polygon(
                vec![pos2(tip, y), pos2(base, y - 4.5), pos2(base, y + 4.5)],
                themed(AMBER),
                Stroke::NONE,
            ));
            if arrow.clicked() {
                self.show_playhead();
                ui.ctx().request_repaint();
            }
        }

        if let Some(command) =
            self.meter_track
                .show(ui, session, &song.meter, (scale, columns), &grid, position)
        {
            result.commands.push(command);
        }

        let body = ui.available_rect_before_wrap();
        if !ui.rect_contains_pointer(body)
            && egui::DragAndDrop::has_payload_of_type::<ClipSample>(ui.ctx())
            && let Some(drag) = &mut self.drag
        {
            drag.sample_only = true;
        }
        ui.painter().rect_filled(body, 0.0, role("BgApp")); // ArrangementView.cs:3633
        let (body_header, body_canvas) = columns.split(body);
        let stripes = ui.painter().with_clip_rect(body_canvas).add(Shape::Noop);
        let mut striped = Vec::new();
        grid.lines(
            &ui.painter().with_clip_rect(body_canvas),
            body_canvas,
            scale,
        );
        ui.painter().rect_filled(body_header, 0.0, themed(PANEL));
        let mut landings = Vec::new();
        self.drag_tip = None;
        if self.drag.is_none() {
            self.reshaped.clear();
        }
        let selection = self.selected_scope(session, song);
        let selected_partners: std::collections::HashSet<_> = selection
            .iter()
            .skip(1)
            .map(|candidate| candidate.id)
            .collect();
        let rows = Rows::new(
            &self.sizing,
            &outline.rows[..outline.regular_count],
            song,
            |track| self.takes.height(session, track),
        );
        let device_drop_beat = ui
            .input(|input| input.pointer.interact_pos())
            .map_or(self.first_beat, |point| {
                self.snap_beat(song, scale.beat(timeline.x_range().clamp(point.x)))
            });
        let header_mix =
            header_mix::HeaderMix::read(ui, session, song, position, mixer.tracks, playing);
        let pending_audio_track = placeholder
            .as_ref()
            .filter(|pending| pending.track.is_none());
        let pending_audio_tracks = pending_audio_track
            .into_iter()
            .chain(queued.iter().filter(|pending| pending.track.is_none()));
        let pending_height = pending_audio_tracks.clone().count() as f32 * ROW;
        let reveal_pending = pending_height > 0. && !self.revealing_pending_audio;
        self.revealing_pending_audio = pending_height > 0.;
        let ghost_height = if self.drag.is_some_and(ClipDrag::moving) {
            let sources = selection
                .iter()
                .filter(|target| !target.partner)
                .map(|target| target.track.id)
                .collect::<std::collections::HashSet<_>>();
            ROW * sources.len() as f32
        } else {
            0.
        };
        let mut paint_rows = |ui: &mut Ui,
                              pinned: bool,
                              range: std::ops::Range<usize>,
                              top: f32| {
            let (first, rows, pane) = if pinned {
                (outline.regular_count, &return_rows, footer.view)
            } else {
                (0, &rows, body)
            };
            let mut canvas = body_canvas.intersect(ui.clip_rect());
            canvas.max.y = canvas.bottom().min(if pinned {
                pane.bottom()
            } else {
                footer.view.top()
            });
            let last = top + rows.bottom() + pending_height;
            let over_new_rows = !pinned
                && ui
                    .input(|i| i.pointer.interact_pos())
                    .is_some_and(|p| canvas.contains(p) && p.y >= last);
            self.sizing.scroll_resize(ui, pinned);
            if let Some(track) = self
                .reveal_track
                .and_then(|id| song.track(id))
                .filter(|track| (track.kind == "Return") == pinned)
            {
                self.reveal_track = None;
                let index = outline.position(track) - first;
                let row = Rect::from_min_size(
                    pos2(ui.max_rect().left(), top + rows.top(index)),
                    vec2(1.0, rows.height(index)),
                );
                ui.scroll_to_rect(row, None);
            }
            for index in range.clone() {
                let manifest_row = outline.rows[first + index];
                let track = &song.tracks[manifest_row];
                let (row, _) = ui.allocate_exact_size(
                    vec2(ui.available_width(), rows.height(index)),
                    Sense::hover(),
                );
                let mut clips_row = row;
                clips_row.max.y = row.top() + rows.clip_height(index);
                let (header, lane) = columns.split(clips_row);
                let take_row = Rect::from_min_max(pos2(row.left(), clips_row.bottom()), row.max);
                self.take_lanes(
                    ui,
                    session,
                    song,
                    track,
                    assets,
                    columns,
                    take_row,
                    canonical_scale,
                    &mut result.commands,
                );
                self.track_header(
                    ui,
                    header,
                    track,
                    session,
                    song,
                    &outline,
                    &links,
                    &header_mix,
                    track_menu,
                    show_cue,
                    processing_tracks.contains(&track.id),
                    &mut result,
                );
                if device_drop::timeline_drop(
                    ui,
                    row,
                    session,
                    track.id,
                    0,
                    device_drop_beat,
                    false,
                ) {
                    device_drop::highlight(ui, header, None);
                }
                if track.kind == "MIDI"
                    && let Some(drop) = KitDrop::take(ui, row, session.stamp(), Some(track.id))
                {
                    result.kit_drop = Some(drop);
                }
                let painter = ui.painter().with_clip_rect(lane);
                painter.hline(
                    lane.x_range(),
                    lane.bottom() - 0.5,
                    Stroke::new(1.0, themed(LINE)),
                );
                if index % 2 == 1 {
                    // ArrangementView.LaneControl.cs:1477 fills the row under the grid.
                    striped.push(Shape::rect_filled(
                        lane.shrink2(vec2(0.0, 1.0)).intersect(body_canvas),
                        0.0,
                        role("LaneB"),
                    ));
                }
                let audio_take = audio_recording.iter().find(|take| take.track == track.id);
                // A slim group has no room for an envelope (ArrangementView.LaneControl.cs:76).
                if self.automation.shows(self.automation_mode, Some(track.id))
                    && !self.sizing.slim(track.id)
                {
                    self.show_automation_track(
                        ui,
                        session,
                        track,
                        song,
                        lane,
                        scale,
                        canonical_scale,
                        audio_take,
                        &mut result,
                    );
                    continue;
                }
                let empty = ui.interact(
                    lane,
                    ui.id().with(("lane", track.id)),
                    Sense::click_and_drag(),
                );
                let modifiers = ui.input(|input| input.modifiers);
                if !pinned && empty.drag_started_by(egui::PointerButton::Primary) {
                    self.begin_selection(&empty, session.stamp(), modifiers);
                }
                if let Some(range) = self.time_range.as_ref().filter(|range| {
                    range.covers(
                        crate::song::array(&session.document().manifest()["tracks"]),
                        manifest_row,
                    )
                }) {
                    // RubberBand.cs:17.
                    painter.rect_filled(
                        Rect::from_min_max(
                            pos2(scale.x(range.beats[0]), lane.top()),
                            pos2(scale.x(range.beats[1]), lane.bottom()),
                        ),
                        0.0,
                        role("Marker").gamma_multiply_u8(0x28),
                    );
                }
                empty.widget_info(|| {
                    WidgetInfo::labeled(
                        WidgetType::Button,
                        true,
                        format!("{} arrangement lane", track.title),
                    )
                });
                if empty.clicked() || empty.secondary_clicked() {
                    if let Some(pointer) = empty.interact_pointer_pos() {
                        self.paste_cursor = scale.beat(pointer.x).max(0.0);
                    }
                    let in_range = self.range_contains(session, manifest_row, self.paste_cursor);
                    if !empty.secondary_clicked() || !in_range {
                        self.select(track.id);
                        if empty.clicked() {
                            if !self.was_playing && empty.interact_pointer_pos().is_some() {
                                result.seek = Some(self.snap_beat(song, self.paste_cursor));
                            }
                            result.selection_detail = Some(SelectionDetail::Follow);
                        }
                    }
                }
                self.clip_keys(ui, &empty, session, song, &mut result.commands);
                empty.context_menu(|ui| {
                    self.consolidation_menu(ui, false, &mut result.consolidate);
                    self.bounce_menu(
                        ui,
                        session,
                        track.id,
                        track_menu.language,
                        &mut result.paste_bounced,
                    );
                    self.clip_menu_edits(ui, session, song, track.id, false, &mut result.commands);
                });
                if let Some(pointer) = empty
                    .interact_pointer_pos()
                    .filter(|_| empty.double_clicked())
                    && track.kind == "MIDI"
                {
                    let start = self.snap_beat(song, scale.beat(pointer.x));
                    let meter = song.bars.at_beat(start).marker;
                    result.commands.push(Command::CreateMidiClip {
                        track: track.id,
                        start_beat: start,
                        length_beats: meter.beats_per_bar(),
                    });
                }
                // Files and samples belong on tracks, not on a Return (ArrangementView.cs:1644-1645).
                if !pinned
                    && (track.kind == "Audio"
                        || !egui::DragAndDrop::has_payload_of_type::<kit_samples::Drag>(ui.ctx()))
                    && let Some((drop, pointer)) = take_arrangement_audio_drop(ui, lane, clips_row)
                {
                    result.audio_drop = Some((
                        drop,
                        (track.kind == "Audio").then_some(track.id),
                        self.snap_beat(song, canonical_scale.beat(pointer.x)),
                    ));
                }
                if !pinned && let Some((drop, pointer)) = crate::midi_drop::take(ui, row) {
                    result.midi_drop = Some((
                        drop,
                        Some(track.id),
                        self.snap_beat(song, scale.beat(pointer.x.max(origin))),
                    ));
                }
                let take = recording
                    .iter()
                    .find(|take| take.track == track.id && take.scene.is_none());
                let pitches = PitchScale::of_track(&track.clips, take);
                for (clip_index, clip) in track.clips.iter().enumerate() {
                    self.clip(
                        ui,
                        &painter,
                        lane,
                        if matches!(clip.content, ClipContent::Audio { .. }) {
                            canonical_scale
                        } else {
                            scale
                        },
                        clip_index,
                        track,
                        clip,
                        pitches,
                        song,
                        &outline,
                        rows,
                        assets,
                        session,
                        &mut result,
                        &mut landings,
                        &selected_partners,
                        over_new_rows,
                        track_menu.language,
                    );
                }
                if let Some(take) = take {
                    let left = scale.x(take.start);
                    let rect = clip_rect(
                        left,
                        scale.x(take.end).max(left + 2.0),
                        lane.top(),
                        lane.height(),
                    );
                    let recording = ui
                        .interact(
                            rect.intersect(lane),
                            ui.id().with(("recording-midi", track.id)),
                            Sense::click(),
                        )
                        .on_hover_text(loc("Show recording in piano roll"));
                    recording.widget_info(|| {
                        WidgetInfo::labeled(
                            WidgetType::Button,
                            true,
                            format!("Show {} recording in piano roll", track.title),
                        )
                    });
                    if recording.clicked() {
                        self.select(track.id);
                        result.selection_detail = Some(SelectionDetail::Open);
                    }
                    let color = track_color(track.color);
                    painter.rect_filled(rect, 2.0, color.gamma_multiply(0.24));
                    let area = waveform_rect(rect);
                    if let Some(pitches) = pitches.filter(|_| area.is_positive()) {
                        take.paint_notes(
                            &painter.with_clip_rect(area.intersect(lane)),
                            color,
                            |beat| scale.x(beat),
                            |pitch| pitches.place(area, pitch),
                        );
                    }
                }
                if let Some(take) = audio_take {
                    audio_take::paint(&painter, lane, canonical_scale, &song.tempo, take);
                }
                if let Some(pending) =
                    (placeholder.iter().chain(&queued)).find(|p| p.track == Some(track.id))
                {
                    paint_pending_audio_clip(
                        ui,
                        lane,
                        canonical_scale,
                        &song.tempo,
                        pending,
                        track.color,
                    );
                }
                if let Some(index) = session.track_index(track.id) {
                    let slots = crate::song::array(
                        &session.document().manifest()["tracks"][index]["sessionSlots"],
                    );
                    for clip in session_recording
                        .iter()
                        .filter(|clip| clip.track == track.id)
                    {
                        if let Some(slot) = slots.iter().find(|slot| {
                            slot["scene"].as_u64().unwrap_or_default() == clip.scene as u64
                        }) {
                            paint_session_recording(
                                &painter,
                                lane,
                                scale,
                                track.color,
                                assets,
                                slot,
                                clip.span,
                            );
                        }
                    }
                }
            }
            // Register seams after both adjacent lanes so a press on either side resizes.
            for index in range.start.saturating_sub(1)..range.end {
                let track = &song.tracks[outline.rows[first + index]];
                let y = top + rows.top(index);
                let (header, mut lane) = columns.split(Rect::from_x_y_ranges(
                    ui.max_rect().x_range(),
                    y..=y + rows.clip_height(index),
                ));
                lane.max.y = top + rows.top(index + 1);
                self.row_resize_handles(ui, (header, lane), track, song, &outline, (top, pinned));
            }
            if pinned {
                let master = egui::UiBuilder::new().id(ui.id().with("master-row"));
                ui.scope_builder(master, |ui| {
                    self.show_master_lane(
                        ui,
                        session,
                        song,
                        scale,
                        canonical_scale,
                        footer.master,
                        columns,
                        tempo_response.as_ref(),
                        &tempo_mapping,
                        playing,
                        mixer,
                        track_menu.language,
                        &mut result,
                    );
                    let (header, canvas) = columns.split(footer.master);
                    let visible = footer.master.intersect(footer.view);
                    let target = device_drop::Target::Master;
                    if device_drop::drop_on(ui, visible, session, target, None, None) {
                        device_drop::highlight(ui, header.intersect(visible), None);
                    }
                    self.sizing.master_handles(ui, header, canvas);
                });
                return;
            }
            if let Some(drag) = self.drag.filter(|drag| drag.moving()) {
                self.move_drag(
                    ui,
                    ClipScene {
                        session,
                        song,
                        assets,
                        scale,
                    },
                    move_drag::Lanes {
                        outline: &outline,
                        rows,
                        top,
                        canvas,
                        last,
                    },
                    drag,
                    &mut landings,
                    &mut result.commands,
                );
            }
            for (index, pending) in pending_audio_tracks.clone().enumerate() {
                let top = top + rows.bottom() + index as f32 * ROW;
                let row = Rect::from_x_y_ranges(ui.max_rect().x_range(), top..=top + ROW);
                if reveal_pending && index == 0 {
                    ui.scroll_to_rect(row, None);
                }
                if !ui.is_rect_visible(row) {
                    continue;
                }
                paint_pending_audio_track(
                    ui,
                    row,
                    columns,
                    canonical_scale,
                    &song.tempo,
                    pending,
                    track_menu.language,
                );
            }
        };
        let mut scroll = rows.show(
            egui::ScrollArea::vertical()
                .id_salt("arrangement-tracks")
                .max_height((footer.view.top() - body.top()).max(0.0))
                .auto_shrink([false, false]),
            ui,
            pending_height + ghost_height,
            |ui, range, top| paint_rows(ui, false, range, top),
        );
        let mut pane = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("arrangement-returns")
                .max_rect(footer.view),
        );
        pane.set_clip_rect(ui.clip_rect().intersect(footer.view));
        pane.painter()
            .rect_filled(footer_header, 0.0, themed(PANEL));
        let shown = return_rows.show(
            footer.scroll("arrangement-return-rows"),
            &mut pane,
            footer.master.height(),
            |ui, range, top| paint_rows(ui, true, range, top),
        );
        self.sizing.footer_offset = shown.state.offset.y;
        ui.painter().hline(
            footer.view.x_range(),
            footer.view.top(),
            Stroke::new(1.0, themed(LINE)),
        );
        let sample_target = egui::DragAndDrop::payload::<ClipSample>(ui.ctx())
            .map(|source| source.stamp)
            .or_else(|| egui::DragAndDrop::payload::<kit_samples::Drag>(ui.ctx()).map(|source| source.stamp))
            .filter(|stamp| ui.is_enabled() && *stamp == session.stamp())
            .and_then(|_| {
                let pointer = ui.input(|input| input.pointer.latest_pos())?;
                if !ui.rect_contains_pointer(scroll.inner_rect) {
                    return None;
                }
                let row = rows.index_at(pointer.y - scroll.inner);
                let track = &song.tracks[*outline.rows[..outline.regular_count].get(row)?];
                let target = clip_sample_target(session, track.id);
                if target.is_none()
                    && session.document().manifest()["tracks"][session.track_index(track.id)?]["instrument"]["kind"]
                        != 12
                {
                    return None;
                }
                let top = scroll.inner + rows.top(row);
                let rect = Rect::from_x_y_ranges(
                    scroll.inner_rect.x_range(),
                    top..=top + rows.clip_height(row),
                )
                .intersect(scroll.inner_rect);
                rect.contains(pointer).then_some((rect, track.id, target))
            });
        if let Some((rect, track, target)) = sample_target {
            if target.is_some() {
                ui.painter().rect_stroke(
                    rect,
                    2.,
                    Stroke::new(1.5, themed(AMBER)),
                    StrokeKind::Inside,
                );
            }
            let mut dropped = false;
            if let Some(target) = target {
                if let Some(source) = ClipSample::take(ui, rect) {
                    ClipSampleDrop { source, target }.enqueue(ui.ctx());
                    dropped = true;
                } else if let Some(source) = kit_samples::Drag::take(ui, rect) {
                    kit_samples::Drop { source, target }.enqueue(ui.ctx());
                    dropped = true;
                }
            }
            if dropped {
                result.sample_peek = Some(track);
            } else if ui.input(|input| input.pointer.primary_down()) {
                let now = ui.input(|input| input.time);
                let (hovered, since) = self.sample_hover.get_or_insert((track, Some(now)));
                if *hovered != track {
                    (*hovered, *since) = (track, Some(now));
                }
                if let Some(start) = *since {
                    let remaining = 0.5 - (now - start);
                    if remaining <= 0.0 {
                        result.sample_peek = Some(track);
                        *since = None;
                        if let Some(drag) = &mut self.drag {
                            drag.sample_only = true;
                            drag.device_track = Some(track);
                        }
                    } else {
                        ui.ctx().request_repaint_after_secs(remaining as f32);
                    }
                }
            }
        } else {
            self.sample_hover = None;
        }
        self.finish_header_drag(
            ui,
            song,
            &outline,
            session,
            columns.split(scroll.inner_rect).0,
            ruler.top(),
            scroll.inner,
            &rows,
            &mut result.commands,
        );
        let last_row = scroll.inner + rows.bottom() + pending_height;
        let below_tracks = Rect::from_min_max(
            pos2(
                scroll.inner_rect.left(),
                last_row.max(scroll.inner_rect.top()),
            ),
            scroll.inner_rect.max,
        );
        if below_tracks.is_positive() {
            device_drop::drop_on(
                ui,
                below_tracks,
                session,
                device_drop::Target::NewTrack {
                    beat: device_drop_beat,
                    after: None,
                },
                None,
                None,
            );
            if let Some(drop) = KitDrop::take(ui, below_tracks, session.stamp(), None) {
                result.kit_drop = Some(drop);
            }
            if let Some((drop, pointer)) = crate::midi_drop::take(ui, below_tracks) {
                result.midi_drop = Some((
                    drop,
                    None,
                    self.snap_beat(song, scale.beat(timeline.x_range().clamp(pointer.x))),
                ));
            }
            if let Some((drop, pointer)) =
                take_arrangement_audio_drop(ui, columns.split(below_tracks).1, below_tracks)
            {
                result.audio_drop = Some((
                    drop,
                    None,
                    self.snap_beat(song, canonical_scale.beat(pointer.x)),
                ));
            }
            let empty = ui.interact(
                below_tracks,
                ui.id().with("empty-tracks"),
                Sense::click_and_drag(),
            );
            if empty.drag_started_by(egui::PointerButton::Primary)
                && ui.input(|i| {
                    i.pointer
                        .press_origin()
                        .is_some_and(|p| timeline.x_range().contains(p.x))
                })
            {
                self.begin_selection(&empty, session.stamp(), ui.input(|i| i.modifiers));
            }
            self.clip_keys(ui, &empty, session, song, &mut result.commands);
            empty.context_menu(|ui| track_menu.items(ui, None, &mut result.add_track));
        }
        if ui.input(|input| input.pointer.any_released() || input.key_pressed(egui::Key::Escape)) {
            self.drag = None;
            self.clip_press = None;
            self.adsr_drag = None;
            self.takes.finish_swipe();
        }
        let clip = body_canvas.intersect(scroll.inner_rect);
        let painter = ui.painter().with_clip_rect(clip);
        painter.set(stripes, Shape::Vec(striped));
        loop_region.paint_lanes(&painter, clip, scale);
        self.update_selection(
            ui,
            ClipScene {
                session,
                song,
                assets,
                scale,
            },
            move_drag::Lanes {
                outline: &outline,
                rows: &rows,
                top: scroll.inner,
                canvas: clip,
                last: last_row,
            },
        );
        for landing in landings {
            let scale = match landing.item.clip.content {
                ClipContent::Audio { .. } => canonical_scale,
                ClipContent::Midi(_) => scale,
            };
            let scene = ClipScene {
                session,
                song,
                assets,
                scale,
            };
            self.paint_landing(ui, &painter, landing, scene);
        }
        if clip.x_range().contains(playhead_x) {
            painter.vline(playhead_x, clip.y_range(), Stroke::new(1.0, themed(AMBER)));
        }
        if let Some(tip) = self.drag_tip.take() {
            tip.paint(&painter);
        }
        tempo_mapping.paint(
            ui,
            Rect::from_min_max(ruler_canvas.min, footer_canvas.max),
            initial,
        );
        tempo_mapping.finish_frame();
        self.tempo_mapping = tempo_mapping;
        self.show_clip_popup(ui, session, song, track_menu.language, &mut result.commands);
        self.lanes.end();
        let frame = ui.ctx().cumulative_frame_nr();
        self.waveform_details.retain(|_, (seen, _)| *seen == frame);
        ui.painter().vline(
            columns.seam,
            egui::Rangef::new(overview.top(), body.bottom()),
            Stroke::new(1.0, themed(LINE)),
        );
        ui.painter().hline(
            ruler.x_range(),
            ruler.bottom() - 0.5,
            Stroke::new(1.0, themed(LINE)),
        );
        self.sizing.column_handle(ui, body, columns);
        self.sizing.advance(ui, scroll.inner);
        if ui.rect_contains_pointer(bounds) {
            let header = columns.split(body).0;
            self.wheel_rows(ui, session, song, (&outline, &rows), header, &mut scroll);
        }
        // The desktop dispatches the edit first. A failed batch keeps its error notice.
        let mut scenes = result.commands.iter().filter_map(|edit| match edit {
            Command::ArrangementClipToSession { scene, .. } => Some(*scene + 1),
            _ => None,
        });
        if let Some(first) = scenes.next() {
            result.notice = Some(match 1 + scenes.count() {
                1 => format!("Copied 1 clip to Session scene {first}."),
                count => format!("Copied {count} clips to Session starting at scene {first}."),
            });
        }
        result
    }

    pub(crate) fn can_paste_bounced(&self, session: &ProjectSession, target: TrackId) -> bool {
        self.bounce_source
            .as_ref()
            .is_some_and(|source| source.resolve(session, target).is_ok())
    }

    fn bounce_menu(
        &self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: TrackId,
        language: crate::settings::Language,
        paste: &mut Option<(TrackId, f64)>,
    ) {
        let blocked = self
            .freeze_availability
            .paste_blocked()
            .map(|reason| language.text(reason));
        let label = language.text("Paste bounced audio");
        let key = shown_key(ui.ctx(), Shortcut::PasteBounced);
        if self.can_paste_bounced(session, track)
            && menu::item_unless(ui, Glyph::Paste, label, blocked, &key)
        {
            *paste = Some((track, self.paste_cursor));
        }
    }

    fn consolidation_menu(&self, ui: &mut Ui, looped: bool, consolidate: &mut bool) {
        let label = if self.time_range.is_some() {
            loc("Consolidate selection")
        } else if looped {
            loc("Consolidate loops")
        } else {
            loc("Consolidate clips")
        };
        let able = self.has_clip_or_range_selection();
        let key = shown_key(ui.ctx(), Shortcut::Consolidate);
        if menu::item(ui, Glyph::Consolidate, label, able, &key) {
            *consolidate = true;
        }
    }

    pub(crate) fn edit_grid<'a>(&self, song: &'a Song) -> EditGrid<'a> {
        EditGrid {
            meter: song.grid_meter(),
            settings: self.grid_settings,
            zoom: self.pixels_per_beat,
            bar: song
                .grid_meter()
                .at_beat(self.playhead)
                .marker
                .beats_per_bar(),
        }
    }

    fn snap_beat(&self, song: &Song, beat: f64) -> f64 {
        self.edit_grid(song).snap(beat)
    }

    fn snap_maybe(&self, song: &Song, beat: f64, alt: bool) -> f64 {
        if alt {
            beat.max(0.0)
        } else {
            self.snap_beat(song, beat)
        }
    }

    fn collect_drag_edges(&mut self, session: &ProjectSession, song: &Song) {
        let dragged: std::collections::HashSet<_> = self
            .selected_scope(session, song)
            .into_iter()
            .map(|target| (target.track.id, target.index))
            .collect();
        self.drag_edges.clear();
        for track in &song.tracks {
            for (index, clip) in track.clips.iter().enumerate() {
                if !dragged.contains(&(track.id, index)) {
                    self.drag_edges.extend([clip.start, clip.end]);
                }
            }
        }
        let transport = &session.document().manifest()["transport"];
        if let (Some(start), Some(end)) = (
            transport["loopStart"].as_f64(),
            transport["loopEnd"].as_f64(),
        ) && end > start
        {
            self.drag_edges.extend([start, end]);
        }
        self.drag_edges
            .retain(|beat| beat.is_finite() && *beat >= 0.0);
        self.drag_edges.sort_unstable_by(f64::total_cmp);
    }

    fn snap_drag(&self, song: &Song, beat: f64, alt: bool) -> f64 {
        let beat = beat.max(0.0);
        let snapped = self.snap_maybe(song, beat, alt);
        let threshold = (beat - snapped).abs();
        let next = self.drag_edges.partition_point(|edge| *edge < beat);
        [next.checked_sub(1), Some(next)]
            .into_iter()
            .flatten()
            .filter_map(|index| self.drag_edges.get(index).copied())
            .filter(|edge| {
                let distance = (*edge - beat).abs();
                distance * self.pixels_per_beat <= 8.0 && distance < threshold
            })
            .min_by(|a, b| (*a - beat).abs().total_cmp(&(*b - beat).abs()))
            .unwrap_or(snapped)
    }

    fn overview(
        &self,
        ui: &Ui,
        area: Rect,
        columns: Columns,
        song: &Song,
        right: f64,
        position: f64,
    ) {
        let (gutter, canvas) = columns.split(area);
        ui.painter().rect_filled(area, 0.0, themed(WELL));
        ui.painter().rect_filled(gutter, 0.0, themed(PANEL));
        let rect = canvas.shrink2(vec2(8.0, 5.0));
        if !rect.is_positive() {
            return;
        }
        let length = self.content_end(song).max(self.follow_end).max(right);
        let per_beat = f64::from(rect.width()) / length;
        let x_at = |beat: f64| rect.left() + (beat * per_beat) as f32;
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(rect, 3.0, themed(WELL)); // ArrangementView.Overview.cs:288
        let row_height = rect.height() / song.tracks.len().max(5) as f32;
        for (index, track) in song.tracks.iter().enumerate() {
            let y = rect.top() + index as f32 * row_height;
            for clip in &track.clips {
                let left = x_at(clip.start);
                painter.rect_filled(
                    Rect::from_min_max(
                        pos2(left, y),
                        pos2(x_at(clip.end).max(left + 1.0), y + row_height.max(1.0)),
                    ),
                    0.0,
                    // ArrangementView.Overview.cs:142
                    track_color(track.color).gamma_multiply(if clip.active { 0.6 } else { 0.22 }),
                );
            }
        }
        let view = Rect::from_min_max(
            pos2(x_at(self.first_beat), rect.top()),
            pos2(x_at(right), rect.bottom()),
        );
        // ArrangementView.Overview.cs:129-130
        painter.rect_filled(view, 3.0, role("TextPrimary").gamma_multiply_u8(0x0D));
        painter.rect_stroke(
            view,
            3.0,
            Stroke::new(1.0, themed(MUTED)),
            StrokeKind::Inside,
        );
        painter.vline(
            x_at(position),
            rect.y_range(),
            Stroke::new(1.0, themed(AMBER)),
        );
        ui.painter().text(
            gutter.left_center() + vec2(12.0, 0.0),
            Align2::LEFT_CENTER,
            "Overview",
            readable(11.0),
            themed(MUTED),
        );
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Track header renders with arrangement geometry"
    )]
    fn track_header(
        &mut self,
        ui: &mut Ui,
        rect: Rect,
        track: &Track,
        session: &ProjectSession,
        song: &Song,
        outline: &Outline,
        links: &GroupLinks,
        levels: &header_mix::HeaderMix<'_>,
        track_menu: TrackMenu<'_>,
        show_cue: bool,
        processing_audio: bool,
        result: &mut ArrangementInput,
    ) {
        let processing = track_menu.language.text("Processing…");
        let tray = group_tray::Tray::new(outline, song, track, rect.height());
        let row = rect;
        let rect = tray.content(row);
        let selected = self
            .selection
            .is_some_and(|selection| selection.track == track.id)
            || self.headers.selected(track.id);
        let recordable = matches!(track.kind, "Audio" | "MIDI");
        let group = track.kind == "Group";
        // One line, two, or as many as the row holds (ArrangementView.Sizing.cs:76).
        let compact = rect.height() < 50.0;
        let large = rect.height() >= 100.0;
        let tracks = crate::song::array(&session.document().manifest()["tracks"]);
        let route = &tracks[track.number - 1];
        let show_key = self.automation_mode
            || self.automation.shows(false, Some(track.id))
            || crate::song::array(&route["automation"])
                .iter()
                .any(|lane| !crate::song::array(&lane["points"]).is_empty());
        // Nota heads a group with its fold mark, name and one row of keys: automation, M, S, Cue
        // and Link (ArrangementView.cs:2318-2329). Only the name gives way in a narrow column.
        // They take its key size and spacing too (3258, 2641), which leaves the name more room.
        let (side, gap) = if group { (18.0, 4.0) } else { (22.0, 5.0) };
        let pitch = side + gap;
        let lane_key = if group && show_key { pitch } else { 0.0 };
        let keys = 2 + usize::from(recordable || group) + usize::from(show_cue);
        let controls = header_mix::METER_ROOM + lane_key + pitch * keys as f32;
        // A slim group has no edge to drag, so its whole height is the title.
        let seam = if self.sizing.slim(track.id) {
            0.0
        } else {
            sizing::SEAM
        };
        let content_bottom = rect.bottom() - tray.band().max(seam);
        let target = Rect::from_min_max(
            rect.min,
            pos2((rect.right() - controls).max(rect.left()), rect.bottom()),
        );
        let compact_override = compact
            && session
                .overridden_automation(Some(track.id))
                .next()
                .is_some();
        let live_freeze = session.live_freeze_link(track.id);
        let live_status = live_freeze.map(|link| {
            track_menu
                .language
                .text(match (track.id == link.source, link.editing) {
                    (true, false) => "Source asleep",
                    (true, true) => "Editing source",
                    (false, false) => "Bounce active",
                    (false, true) => "Bounce on hold",
                })
        });
        let frozen = live_freeze.is_none()
            && crate::freeze::Edit::of(route) == Some(crate::freeze::Edit::Unfreeze);
        let response = ui.interact(
            target.intersect(ui.clip_rect()),
            ui.id().with(("track-header", track.id)),
            if track.kind == "Return" {
                Sense::click()
            } else {
                Sense::click_and_drag()
            },
        );
        response.widget_info(|| {
            let mut label = if compact && frozen {
                format!("{} · {}", track.title, track_menu.language.text("Frozen"))
            } else {
                track.title.clone()
            };
            if compact_override {
                label.push_str(" · Automation overridden");
            }
            if processing_audio {
                label.push_str(" · ");
                label.push_str(processing);
            }
            WidgetInfo::selected(WidgetType::SelectableLabel, true, selected, label)
        });
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        let header = response.clone();
        let players = self.players.get(&track.id).map(|names| names.join(", "));
        let description = [
            live_status
                .map(|status| format!("{} · {status}", track_menu.language.text("Live freeze"))),
            players.as_ref().map(|names| {
                track_menu
                    .language
                    .text("Played from a phone by {names}")
                    .replace("{names}", names)
            }),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
        let response = if !description.is_empty() {
            ui.ctx().accesskit_node_builder(response.id, |node| {
                node.set_description(description.as_str());
            });
            response.on_hover_text(description)
        } else if processing_audio {
            response.on_hover_text(processing)
        } else {
            response
        };
        let mut twice = false;
        if response.clicked() {
            response.request_focus();
            self.header_clicked(ui, song, outline, track);
            let detail = SelectionDetail::from_click(&response);
            twice = matches!(detail, SelectionDetail::Open);
            result.selection_detail = Some(detail);
        }
        let menu_targets = response.id.with("track-menu-targets");
        self.headers.register_focus(&response);
        let group_link = group.then(|| route["editLink"] == true);
        let stamp = session.stamp();
        let fill = if selected {
            role("SelHeaderBg") // ArrangementView.cs:2786
        } else if response.hovered() {
            themed(SELECTED)
        } else if frozen || live_freeze.is_some() {
            role("FrozenHeaderBg")
        } else {
            themed(PANEL)
        };
        let painter = ui.painter().with_clip_rect(row);
        tray.paint(&painter, row, fill, track_color(track.color));
        let painter = painter.with_clip_rect(rect);
        if response.has_focus() {
            painter.rect_stroke(
                target.shrink(2.0),
                3.0,
                Stroke::new(1.0, themed(AMBER)),
                StrokeKind::Inside,
            );
        }
        let key = Some(track.id);
        let content_right = rect.right() - header_mix::METER_ROOM;
        // The name's line, then the levels 24 below it, centred until the row is large.
        let upper = if large {
            17.
        } else {
            (rect.height() - 42.) / 2. + 9.
        };
        let title_center = if frozen {
            12.
        } else {
            (content_bottom - rect.top()) / 2.
        };
        if show_key {
            let button = if group {
                let center = if compact { title_center } else { upper };
                Rect::from_min_size(
                    pos2(target.right() + gap, rect.top() + center - side / 2.0),
                    vec2(side, side),
                )
            } else if compact {
                Rect::from_min_size(rect.min + vec2(6., title_center - 10.), vec2(20., 20.))
            } else {
                Rect::from_min_size(rect.min + vec2(7., upper + 13.), vec2(23., 20.))
            };
            self.lane_switch(ui, key, button, session, &track.title);
        }
        let title_y = if !compact {
            upper
        } else if frozen {
            6.
        } else {
            (content_bottom - rect.top()) / 2.
        };
        let short_title =
            processing_audio || compact && (frozen || show_key) || group || target.width() < 66.0;
        let mut fold_response = None;
        if group {
            let area = Rect::from_center_size(
                pos2(rect.left() + 17., rect.top() + title_y),
                vec2(18., 18.),
            );
            let mut button = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(("arrangement-fold", track.id))
                    .max_rect(area)
                    .layout(egui::Layout::centered_and_justified(
                        egui::Direction::LeftToRight,
                    )),
            );
            button.spacing_mut().interact_size.y = area.height();
            let fold = crate::mixer::fold_button_response(
                &mut button,
                track,
                self.folded_groups.contains(&track.id),
                " in Arrangement",
            );
            if fold.clicked() {
                self.toggle_group(track.id);
                ui.ctx().request_repaint();
            }
            fold_response = Some(fold);
        } else if !short_title {
            painter.text(
                rect.left_top() + vec2(12.0, title_y),
                Align2::LEFT_CENTER,
                format!("{:02}", track.number),
                numeric(11.0),
                themed(SUBTLE),
            );
        }
        let menu_response =
            fold_response.map_or_else(|| response.clone(), |fold| response.union(fold));
        if menu_response.secondary_clicked() {
            if !selected
                || self
                    .selection
                    .is_some_and(|selection| selection.clip.is_some())
            {
                self.select(track.id);
            }
            let ids = self.header_selection(song, outline);
            let targets = if ids.contains(&track.id) {
                ids
            } else {
                vec![track.id]
            };
            ui.data_mut(|data| data.insert_temp(menu_targets, targets));
            response.request_focus();
        }
        TrackMenu::context(&menu_response, |ui| {
            let targets = ui.data(|data| data.get_temp::<Vec<TrackId>>(menu_targets));
            let Some(targets) =
                targets.filter(|ids| ids.iter().all(|&id| session.track_index(id).is_some()))
            else {
                ui.close();
                return None;
            };
            let language = track_menu.language;
            let single = targets.len() == 1;
            let regular = track.kind != "Return";
            if single {
                let kind = language.text(if track.kind == "MIDI" {
                    "Instrument"
                } else {
                    track.kind
                });
                let badge = if regular {
                    format!("{kind} · {}", outline.position(track) + 1)
                } else {
                    kind.to_owned()
                };
                menu::header(ui, &track.title, Some(track_color(track.color)), &badge);
            } else {
                let count = language.format("{0} tracks", &[&targets.len().to_string()]);
                menu::header(ui, &count, None, "");
            }
            self.track_color_menu(ui, language, session, &targets, &mut result.commands);
            self.track_height_menu(ui, song, &targets, language);

            if single {
                ui.separator();
                result.track_navigation = track_menu
                    .navigation(ui, &self.track_menu_shortcuts[0])
                    .map(|action| (track.id, action));
                if track.kind == "Audio" {
                    crate::browser::record_input_menu(
                        ui,
                        session,
                        (track.id, track.number - 1),
                        tracks,
                        language,
                        &mut result.commands,
                    );
                }
                if track.kind == "MIDI" {
                    crate::midi_monitor::ports::menu::show(
                        ui,
                        session,
                        track.id,
                        route,
                        &mut result.commands,
                    );
                    midi_source_picker(ui, track, route, session, song, &mut result.commands);
                }
            }
            ui.separator();
            let automation = ui.selectable_label(
                self.automation.shows(self.automation_mode, Some(track.id)),
                language.text("Automation lane"),
            );
            if crate::workspace_ui::project_focus(ui, automation).clicked() {
                self.toggle_automation_lane(Some(track.id), session);
                ui.close();
            }
            crate::freeze::menu(
                ui,
                language,
                self.freeze_availability,
                session,
                &targets,
                &mut result.track_freeze,
            );

            ui.separator();
            track_menu.button(ui, Some(track.id), &mut result.add_track);
            if regular {
                if TrackMenu::command(
                    ui,
                    (menu::Glyph::Folder, None),
                    language.text("Group tracks"),
                    &self.track_menu_shortcuts[1],
                    true,
                )
                .clicked()
                {
                    result
                        .commands
                        .extend(outline.group_tracks(session, song, &targets));
                    ui.close();
                }
                let ungroup = if track.kind == "Group" {
                    Some("Ungroup")
                } else if outline.depth(track) > 0 {
                    Some("Remove from group")
                } else {
                    None
                };
                if single
                    && let Some(label) = ungroup
                    && TrackMenu::command(
                        ui,
                        (menu::Glyph::Ungroup, None),
                        language.text(label),
                        &self.track_menu_shortcuts[2],
                        true,
                    )
                    .clicked()
                {
                    result.commands.extend(outline.ungroup_track(song, track));
                    ui.close();
                }
            }
            if let Some(linked) = group_link {
                let mut on = linked;
                let changed = ui
                    .push_id((stamp.generation, stamp.revision), |ui| {
                        let link = ui.checkbox(&mut on, language.text("Link tracks"));
                        crate::workspace_ui::project_focus(ui, link).changed()
                    })
                    .inner;
                if changed {
                    result.commands.push(Command::SetGroupLink {
                        track: track.id,
                        on,
                    });
                    ui.close();
                }
            }
            ui.separator();
            self.track_edit_menu(ui, language, regular, &targets, result);
            single.then_some(track.id)
        });
        let title_x = if group || compact && show_key {
            29.0
        } else if short_title {
            6.0
        } else {
            38.0
        };
        let mut title_right = target.right();
        // A low Return has its volume on the name's line (ArrangementView.cs:3489).
        let inline = (track.kind == "Return" && compact)
            .then(|| (target.width() - title_x - 56.).clamp(0., 96.))
            .filter(|&width| width >= 28.)
            .map(|width| {
                title_right -= width + 6.;
                Rect::from_center_size(
                    pos2(target.right() - width / 2., rect.top() + title_y),
                    vec2(width, crate::mixer::compact::BAR_HEIGHT),
                )
            });
        if self
            .takes
            .disclosure(ui, session, track, target, rect.top() + title_y)
        {
            title_right -= takes::DISCLOSURE_WIDTH;
        }
        let ice = role("Frozen"); // ArrangementView.cs:2432
        let mut name_x = rect.left() + title_x;
        if let Some(link) = live_freeze.filter(|_| !short_title || title_right - name_x >= 15.0) {
            let source = link.source == track.id;
            let active = source == link.editing;
            let badge_x = if short_title {
                name_x += 16.0;
                name_x - 10.0
            } else {
                name_x - 7.0
            };
            let center = pos2(badge_x, rect.top() + title_y);
            crate::freeze::paint_link_badge(
                &painter.with_clip_rect(target),
                center,
                source,
                if active { ice } else { themed(MUTED) },
            );
        }
        let linked = links.linked(track.id);
        if linked && title_right - name_x > 20. {
            let rect =
                Rect::from_center_size(pos2(name_x + 8., rect.top() + title_y), vec2(16., 18.));
            let mut badge = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(("arrangement-linked", track.id))
                    .max_rect(rect)
                    .layout(egui::Layout::centered_and_justified(
                        egui::Direction::LeftToRight,
                    )),
            );
            crate::mixer::group_link::linked_mark(&mut badge, &track.title);
            name_x += 18.;
        }
        // Nota ArrangementView.cs 2407-2409: who plays the track takes the place of its type, which
        // follows the name here. The name gives way first as in NameTagPanel.
        if let Some(names) = players.as_deref() {
            const NAME: f32 = 14.0;
            let pill = player_pill(
                &painter.with_clip_rect(target),
                Align2::RIGHT_CENTER,
                pos2(title_right - 3.0, rect.top() + title_y),
                title_right - name_x - 3.0 - NAME,
                names,
            );
            title_right -= pill + 3.0;
        }
        let name = Rect::from_x_y_ranges(
            name_x..=(title_right - 5.0).max(name_x),
            rect.top() + title_y - 9.0..=rect.top() + title_y + 9.0,
        );
        let size = if compact { 11.0 } else { 13.0 };
        // One line under the levels says that a track is frozen, where the row has it.
        let status = live_status.or(frozen.then(|| track_menu.language.text("Frozen")));
        let levels_y = rect.top() + title_y + 24.0;
        let mut below = levels_y + 8.0;
        let status_line =
            (status.is_some() && !compact && below + 15.0 <= rect.bottom()).then_some(below + 8.0);
        if self.naming(session, track) {
            let field = name.expand2(vec2(2.0, 0.0)).intersect(target);
            self.show_header_name(ui, field, size, session, track, &mut result.commands);
        } else {
            let shown = if processing_audio {
                processing
            } else {
                &track.title
            };
            let width = |text: &str, font| {
                painter
                    .layout_no_wrap(text.to_owned(), font, Color32::PLACEHOLDER)
                    .size()
                    .x
            };
            // A folded group says how many tracks it hides, and its name gives way to that
            // (ArrangementView.cs:2382). Otherwise the kind follows the name as in NameTagPanel
            // (ArrangementView.cs:2442, 2449, 2513-2517, 3203-3228).
            let hidden = (group && self.folded_groups.contains(&track.id))
                .then(|| format!("· {}", outline.tracks_inside(song, track)));
            let linked_kind;
            let show_kind = recordable && (!compact || row.width() >= 200.0);
            let tag = match status.filter(|_| status_line.is_none() && !(compact && frozen)) {
                _ if hidden.is_some() => hidden.as_deref().unwrap_or_default(),
                Some(status) => status,
                None if players.is_some() || !show_kind => "",
                None if linked => {
                    linked_kind = format!("{} · {}", loc(track.kind), loc("Linked"));
                    &linked_kind
                }
                None => loc(track.kind),
            };
            const NAME: f32 = 14.0;
            let reserve = if hidden.is_some() {
                width(tag, display(10.0)) + 6.0
            } else if !processing_audio && !tag.is_empty() {
                let need = width(tag, display(10.0)) + 6.0;
                if name.width() - need >= NAME {
                    need
                } else {
                    0.0
                }
            } else {
                0.0
            };
            let room = (name.width() - reserve).max(0.0);
            title(
                painter.with_clip_rect(target.shrink2(vec2(3.0, 0.0))),
                name.left_center(),
                shown,
                room,
                size,
                themed(if processing_audio {
                    MUTED
                } else if compact_override {
                    AMBER
                } else {
                    INK
                }),
            );
            let ink = themed(if status_line.is_none() && status.is_some() {
                SOLO
            } else {
                MUTED
            });
            let used = width(shown, display(size)).min(room) + 6.0;
            if hidden.is_some()
                || !processing_audio
                    && !tag.is_empty()
                    && used + width(tag, display(10.0)) <= name.width() + 0.5
            {
                title(
                    painter.with_clip_rect(target),
                    pos2(name.left() + used, name.center().y + 0.5),
                    tag,
                    name.width() - used,
                    10.0,
                    ink,
                );
            }
            if twice
                && !processing_audio
                && ui
                    .input(|input| input.pointer.interact_pos())
                    // The first click opens a slim group, which moves its name down.
                    .is_some_and(|at| name.with_min_y(rect.top()).contains(at))
            {
                self.name_in_header(session, track);
                result.selection_detail = Some(SelectionDetail::Follow);
                ui.ctx().request_repaint();
            }
        }
        let commands = &mut result.commands;
        let mut mix_ui = ui.new_child(
            egui::UiBuilder::new()
                .id_salt(("header-levels", track.id))
                .max_rect(rect),
        );
        mix_ui.set_clip_rect(ui.clip_rect().intersect(rect));
        let mut source = None;
        if let Some(rect) = inline {
            crate::mixer::compact::show(
                &mut mix_ui,
                rect,
                session,
                crate::mixer::compact::Level::Volume(track.id),
                &format!("Arrangement volume {}", track.title),
                levels.values[track.number - 1][0],
                commands,
            );
        } else if !compact {
            let left = if show_key && !group { 34.0 } else { 12.0 };
            let line = Rect::from_min_max(
                pos2(rect.left() + left, levels_y - 8.0),
                pos2(content_right, levels_y + 8.0),
            );
            source = levels.levels(
                &mut mix_ui,
                line,
                session,
                track,
                matches!(track.kind, "MIDI" | "Audio") && !large,
                commands,
            );
        }
        if let Some((status, y)) = status.zip(status_line) {
            let label =
                Rect::from_x_y_ranges(rect.left() + 12.0..=content_right, y - 7.0..=y + 7.0);
            title(
                painter.with_clip_rect(rect),
                label.left_center(),
                status,
                label.width(),
                11.0,
                ice,
            );
            let hint = ui.interact(
                label,
                ui.id().with(("header-status", track.id)),
                Sense::hover(),
            );
            hint.widget_info(|| WidgetInfo::labeled(WidgetType::Label, true, status));
            hint.on_hover_text(status);
            below = y + 7.0;
        } else if frozen && compact {
            let label = Rect::from_min_size(
                rect.left_top() + vec2(title_x, 12.0),
                vec2((target.width() - title_x).max(0.0), 12.0),
            );
            ui.place(
                label,
                egui::Label::new(
                    egui::RichText::new(track_menu.language.text("Frozen"))
                        .size(10.0)
                        .color(ice),
                )
                .truncate()
                .sense(Sense::hover()),
            );
        }
        if large && matches!(track.kind, "MIDI" | "Audio") {
            source = Some(Rect::from_min_size(
                pos2(rect.left() + 12.0, below + 6.0),
                vec2((content_right - rect.left() - 12.0).min(120.0), 20.0),
            ));
            below += 26.0;
        }
        if large {
            levels.sends(
                &mut mix_ui,
                (
                    Rect::from_min_max(
                        pos2(rect.left() + 12.0, below + 6.0),
                        pos2(content_right, content_bottom),
                    ),
                    rect.height(),
                ),
                session,
                track,
                route,
                commands,
            );
        }
        levels.meter(&mut mix_ui, rect, session, track);
        if track.kind != "Return" {
            let title = Rect::from_min_max(
                target.min,
                pos2(target.right(), (target.top() + 32.0).min(content_bottom)),
            );
            self.start_header_drag(&response, ui, title, track.id, stamp);
        }
        let mute = Rect::from_min_size(
            pos2(
                target.right() + gap + lane_key,
                (if group && compact {
                    rect.top() + title_center
                } else if !compact {
                    rect.top() + upper
                } else {
                    (content_bottom + rect.top()) / 2.0
                }) - side / 2.0,
            ),
            vec2(side, side),
        );
        let solo = mute.translate(vec2(pitch, 0.0));
        let cell = radius(RadiusStep::Cell, 4);
        // The theme's control size would stretch the keys over each other and the row's seam.
        let spacing = ui.spacing().clone();
        ui.spacing_mut().interact_size.y = mute.height();
        ui.spacing_mut().button_padding = vec2(2.0, 2.0);
        if ui
            .place(
                mute,
                state_button("M", track.mute, role("Mute")).corner_radius(cell),
            )
            .on_hover_text(loc("Mute"))
            .clicked()
        {
            commands.push(Command::SetMute {
                track: track.id,
                value: !track.mute,
            });
        }
        if ui
            .place(
                solo,
                state_button("S", track.solo, role("Solo")).corner_radius(cell),
            )
            .on_hover_text(loc("Solo"))
            .clicked()
        {
            commands.push(Command::SetSolo {
                track: track.id,
                value: !track.solo,
            });
        }
        let after_solo = solo.translate(vec2(pitch, 0.0));
        if show_cue {
            let mut ui = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(("header-cue", stamp.generation, track.id))
                    .max_rect(after_solo)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            cue_key(
                &mut ui,
                [after_solo.width(), after_solo.height()],
                track.id,
                &track.title,
                route["cue"] == true,
                commands,
            );
        }
        if let Some(picker) = source {
            let mut ui = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(("header-source", stamp.generation, track.id))
                    .max_rect(picker)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            *ui.spacing_mut() = spacing.clone();
            if track.kind == "MIDI" {
                midi_source_picker(&mut ui, track, route, session, song, commands);
            } else {
                crate::browser::record_input_picker(
                    &mut ui,
                    session,
                    (track.id, track.number - 1),
                    crate::song::array(&session.document().manifest()["tracks"]),
                    &format!("Record input for {}", track.title),
                    track_menu.language,
                    commands,
                );
            }
        }
        let last = after_solo.translate(vec2(if show_cue { pitch } else { 0.0 }, 0.0));
        if let Some(linked) = group_link {
            let response = ui
                .push_id(
                    ("group-link", track.id, stamp.generation, stamp.revision),
                    |ui| ui.place(last, accent_key("🔗", linked).corner_radius(cell)),
                )
                .inner
                .on_hover_text(loc(
                    "Edit matching clips together. Hold Alt to pick one clip.",
                ));
            response.widget_info(|| {
                WidgetInfo::selected(
                    WidgetType::Checkbox,
                    response.enabled(),
                    linked,
                    format!("Arrangement link tracks in {}", track.title),
                )
            });
            if response.clicked() {
                commands.push(Command::SetGroupLink {
                    track: track.id,
                    on: !linked,
                });
            }
        }
        if recordable {
            let mut ui = ui.new_child(
                egui::UiBuilder::new()
                    .id_salt(("header-arm", track.id))
                    .max_rect(last)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
            );
            links.arm_button(
                &mut ui,
                stamp,
                track.id,
                &format!("Arrangement arm {}", track.title),
                last.height(),
                commands,
            );
        }
        *ui.spacing_mut() = spacing;
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        crate::midi_monitor::marks::track_row(ui, &header, rect, track.id);
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "The arrangement owns the render geometry and selection"
    )]
    fn clip<'a>(
        &mut self,
        ui: &mut Ui,
        painter: &Painter,
        lane: Rect,
        scale: Scale<'_>,
        index: usize,
        track: &'a Track,
        clip: &'a Clip,
        pitches: Option<PitchScale>,
        song: &'a Song,
        outline: &Outline,
        rows: &Rows,
        assets: &'a Assets,
        session: &ProjectSession,
        input: &mut ArrangementInput,
        landings: &mut Vec<Landing<'a>>,
        selected_partners: &std::collections::HashSet<ClipId>,
        over_new_rows: bool,
        language: crate::settings::Language,
    ) {
        let commands = &mut input.commands;
        let Some(id) = clip_id(session, track, index) else {
            return;
        };
        let left = scale.x(clip.start);
        let right = scale
            .x(clip.end)
            .max(left + if clip.end > clip.start { 6.0 } else { 52.0 });
        let rect = clip_rect(left, right, lane.top(), lane.height());
        let shown = rect.intersect(lane);
        let in_view = shown.is_positive();
        // Scrolling at the edge can carry the held clip out of view, and its drag goes on.
        let shown = if in_view {
            shown
        } else if self.drag.is_some_and(|drag| drag.id == id) {
            Rect::from_min_size(lane.min, egui::Vec2::ZERO)
        } else {
            return;
        };
        let selected = self.selection
            == Some(Selection {
                track: track.id,
                clip: Some(index),
            });
        let response = ui.interact(shown, ui.id().with(("clip", id)), Sense::click_and_drag());
        response.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::SelectableLabel,
                true,
                selected || selected_partners.contains(&id),
                &clip.title,
            )
        });
        let authored = clip_document(session, track, index);
        let retained = audio_tools::RetainedTime::read(authored);
        let shape_length = retained.as_ref().map_or(clip.end - clip.start, |time| {
            time.local(&song.tempo, clip.end)
        });
        let adsr_frame = clip_adsr_frame(rect, shape_length);
        let adsr_edit = matches!(clip.content, ClipContent::Audio { .. }).then(|| {
            audio_view::adsr_interaction(
                &response,
                &mut self.adsr_drag,
                (id, session.stamp()),
                adsr_frame,
                audio_view::read_adsr(authored),
            )
        });
        let shaping = adsr_edit.as_ref().is_some_and(|edit| edit.owns_pointer);
        let partner = selected_partners.contains(&id);
        if !shaping
            && response.is_pointer_button_down_on()
            && let Some(modifiers) = ui.input(|input| {
                input.events.iter().find_map(|event| match event {
                    egui::Event::PointerButton {
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers,
                        ..
                    } if input.focused => Some(*modifiers),
                    _ => None,
                })
            })
        {
            self.clip_press = Some(ClipPress {
                id,
                stamp: session.stamp(),
                modifiers,
            });
        }
        let press = self.clip_press.filter(|p| p.id == id);
        let start_drag = response.drag_started_by(egui::PointerButton::Primary) && press.is_some();
        let modifiers = press
            .map(|p| p.modifiers)
            .unwrap_or_else(|| ui.input(|input| input.modifiers));
        let placement = Placement::from_press(modifiers);
        let copying = start_drag && matches!(placement, Placement::Copy { .. });
        let device_track = self.selection.map(|selection| selection.track);
        let band = modifiers.shift && !modifiers.command && !modifiers.ctrl && !shaping;
        if start_drag && band {
            self.begin_selection(&response, session.stamp(), modifiers);
        }
        let start_drag = start_drag && !band;
        let selecting = response.clicked() || response.secondary_clicked() || start_drag;
        if selecting && let Some(pointer) = response.interact_pointer_pos() {
            self.paste_cursor = scale.beat(pointer.x).max(0.0);
        }
        let range_context = response.secondary_clicked()
            && self.range_contains(session, track.number - 1, self.paste_cursor);
        let detail =
            (response.clicked() && !shaping).then(|| SelectionDetail::from_click(&response));
        if response.clicked() && modifiers.shift && !shaping {
            self.select_to(
                session,
                song,
                outline,
                ClipTarget {
                    id,
                    track,
                    index,
                    clip,
                    partner: false,
                },
            );
        } else if selecting && !range_context {
            self.headers.reset_selection();
            let add = !copying && (modifiers.shift || modifiers.command || modifiers.ctrl);
            let narrow = response.clicked() && !add && !shaping;
            if narrow && !self.was_playing && response.interact_pointer_pos().is_some() {
                input.seek = Some(self.snap_beat(song, self.paste_cursor));
            }
            let additional = self
                .additional
                .iter()
                .position(|(candidate, _)| *candidate == id);
            if selected
                && response.clicked()
                && !modifiers.shift
                && matches!(placement, Placement::Copy { .. })
            {
                if let Some((previous, alone)) = self.additional.pop() {
                    self.selected_clip = Some(previous);
                    self.picked_alone = alone;
                    self.sync_selection(session, song);
                } else {
                    self.select(track.id);
                }
            } else if add && !selected && additional.is_some() && !response.drag_started() {
                self.additional.retain(|(candidate, _)| *candidate != id);
            } else {
                let direct_member = selected || additional.is_some() || copying && partner;
                if !direct_member && !add {
                    self.additional.clear();
                }
                if (add || direct_member)
                    && !selected
                    && let Some(previous) = self.selected_clip
                {
                    self.additional.push((previous, self.picked_alone));
                }
                let alone = additional.map(|position| self.additional[position].1);
                self.additional.retain(|(candidate, _)| *candidate != id);
                if !response.secondary_clicked() || !selected {
                    self.picked_alone = (!copying && modifiers.alt && !shaping)
                        || (selected && self.picked_alone && !narrow)
                        || alone.unwrap_or(false);
                }
                self.selected_clip = Some(id);
                self.master_selected = false;
                self.selection = Some(Selection {
                    track: track.id,
                    clip: Some(index),
                });
                self.time_range = None;
                if narrow {
                    self.narrow_selection(
                        session.stamp(),
                        id,
                        modifiers.alt,
                        matches!(detail, Some(SelectionDetail::Open)),
                    );
                } else {
                    self.narrowed = None;
                }
                input.selection_detail = detail;
            }
        }
        let entry = matches!(clip.content, ClipContent::Audio { .. }).then(|| {
            adsr_panel::handle_entry(
                ui,
                &response,
                (id, session.stamp()),
                adsr_frame,
                audio_view::read_adsr(authored),
                song.tempo.clock_bpm(self.playhead),
            )
        });
        let handle_menu = entry.as_ref().is_some_and(|entry| entry.menu);
        if let Some(adsr) = adsr_edit
            .as_ref()
            .and_then(|edit| edit.commit)
            .or(entry.and_then(|entry| entry.commit))
        {
            commands.extend(
                linked_targets(session, song, track, index, self.picked_alone)
                    .into_iter()
                    .filter(|target| matches!(target.clip.content, ClipContent::Audio { .. }))
                    .map(|target| Command::SetAudioClipAdsr {
                        clip: target.id,
                        adsr,
                    }),
            );
        }
        let audio_trim = matches!(clip.content, ClipContent::Audio { .. })
            && arrangement_trim_supported(authored);
        let midi = matches!(clip.content, ClipContent::Midi(_));
        let edge_at = |point: Pos2| {
            // Keep the existing warp and loop title grip for moves and sampler drops.
            if audio_trim
                && !audio_trim_supported(authored)
                && point.y < (rect.top() + 17.).min(rect.center().y)
            {
                return None;
            }
            if (audio_trim || midi) && point.x <= (rect.left() + 8.0).min(rect.center().x) {
                Some(TrimEdge::Start)
            } else if (audio_trim || midi) && point.x >= (rect.right() - 8.0).max(rect.center().x) {
                Some(TrimEdge::End)
            } else {
                None
            }
        };
        let adsr_cursor = adsr_edit.as_ref().and_then(|edit| edit.cursor());
        let over_edge = response
            .hover_pos()
            .filter(|_| adsr_cursor.is_none())
            .and_then(edge_at);
        let response = if let Some(cursor) = adsr_cursor {
            response.on_hover_cursor(cursor)
        } else if over_edge.is_some() {
            response.on_hover_cursor(egui::CursorIcon::ResizeHorizontal)
        } else if shaping || ui.input(|i| i.pointer.any_down() || i.pointer.any_released()) {
            response
        } else {
            response
                .on_hover_cursor(egui::CursorIcon::Grab)
                .on_hover_text_at_pointer(&clip.title)
        };
        self.clip_keys(ui, &response, session, song, commands);
        // A handle of the envelope has its own menu.
        clip_menu(&response, !handle_menu, |ui| {
            let picked = self.selected_scope(session, song);
            if picked.len() > 1 && picked.iter().any(|target| target.id == id) {
                let count = language.count("{0} clips", "{0} clip", picked.len());
                menu::header(ui, &count, None, "");
            } else {
                let name = if clip.title.is_empty() {
                    language.text("Clip")
                } else {
                    &clip.title
                };
                let kind = if track.kind == "MIDI" {
                    "MIDI clip"
                } else {
                    "Audio clip"
                };
                let chip = track_color(track.color);
                menu::header(ui, name, Some(chip), language.text(kind));
            }
            drop(picked);
            let clicked = ClipTarget {
                id,
                track,
                index,
                clip,
                partner: false,
            };
            self.rename_item(ui, session.stamp(), &clicked, language);
            let at = self.snap_beat(song, self.paste_cursor);
            let split = self.split_linked(session, song, &[clicked], at);
            let key = shown_key(ui.ctx(), Shortcut::EditSplit);
            if menu::item(ui, Glyph::Split, "Split here", !split.is_empty(), &key) {
                commands.extend(split);
            }
            self.loop_items(ui, (session, song), &clicked, language, commands);
            if let ClipContent::Audio { reverse, .. } = clip.content {
                let mut targets = self.selected_scope(session, song);
                if self.time_range.is_some() || !targets.iter().any(|target| target.id == id) {
                    targets = song.track(track.id).map_or_else(Vec::new, |track| {
                        linked_targets(session, song, track, index, self.picked_alone)
                    });
                }
                if self.time_range.is_none() {
                    let fades = clip_fades::commands(session, song, &targets);
                    if menu::item(ui, Glyph::Split, "Fade at splits", !fades.is_empty(), "") {
                        commands.extend(fades);
                    }
                }
                let label = if reverse { "Un-reverse" } else { "Reverse" };
                if menu::item(ui, Glyph::Reverse, label, true, "") {
                    let reversed = targets.iter().any(|target| {
                        matches!(
                            target.clip.content,
                            ClipContent::Audio { reverse: false, .. }
                        )
                    });
                    commands.extend(targets.iter().filter_map(
                        |target| match target.clip.content {
                            ClipContent::Audio { reverse, .. } if reverse != reversed => {
                                Some(Command::SetClipReversed {
                                    clip: target.id,
                                    reversed,
                                })
                            }
                            _ => None,
                        },
                    ));
                }
                if targets.len() == 1 {
                    crate::file_reveal::clip_menu(
                        ui,
                        session.document(),
                        authored,
                        &mut input.clip_location,
                    );
                }
            }
            let looped = authored["loop"].is_object();
            self.consolidation_menu(ui, looped, &mut input.consolidate);
            self.bounce_menu(ui, session, track.id, language, &mut input.paste_bounced);
            if self.time_range.is_none() {
                let label = language.text(if clip.active {
                    "Deactivate"
                } else {
                    "Activate"
                });
                let key = shown_key(ui.ctx(), Shortcut::EditToggleActive);
                if menu::item(ui, Glyph::Bypass, label, true, &key) {
                    self.apply_clip_edit(session, song, ClipEdit::ToggleActive, commands);
                }
            }
            let key = shown_key(ui.ctx(), Shortcut::Loop);
            if menu::item(ui, Glyph::Cycle, "Loop selection", true, &key) {
                commands.push(self.clip_loop(session, song, clip));
            }
            if matches!(clip.content, ClipContent::Audio { .. }) {
                use crate::analysis::{ClipAnalysis, DrumMidiMode, MidiMode};

                if menu::item(ui, Glyph::Stems, "Separate Stems", true, "") {
                    input.clip_analysis = Some((track.id, index, ClipAnalysis::Stems));
                }
                let mut action = |ui: &mut Ui, label: &str, kind| {
                    if ui.button(label).clicked() {
                        input.clip_analysis = Some((track.id, index, kind));
                        ui.close();
                    }
                };
                menu::submenu(ui, Glyph::Arrow, "Convert", |ui| {
                    if self.can_transcribe {
                        ui.strong(loc("Melody and harmony · Basic Pitch"));
                        action(
                            ui,
                            "Melody to new MIDI track",
                            ClipAnalysis::BasicPitch(MidiMode::Melody),
                        );
                        action(
                            ui,
                            "Harmony to new MIDI track",
                            ClipAnalysis::BasicPitch(MidiMode::Harmony),
                        );
                        ui.separator();
                    }
                    action(
                        ui,
                        "Convert Drums",
                        ClipAnalysis::DrumMidi(DrumMidiMode::Drums),
                    );
                    action(
                        ui,
                        "Slice to New MIDI Track",
                        ClipAnalysis::DrumMidi(DrumMidiMode::Slice),
                    );
                    if !self.can_transcribe {
                        ui.separator();
                        ui.label(loc("Melody and harmony require Basic Pitch."));
                        if ui.button(loc("Set up Basic Pitch…")).clicked() {
                            input.setup_transcription = true;
                            ui.close();
                        }
                    }
                });
                menu::submenu(ui, Glyph::Arrow, "Estimate MIDI (local DSP)", |ui| {
                    ui.label(loc("Playback timing · Up to 30 seconds"));
                    ui.label(loc("Lower accuracy · No model required"));
                    action(
                        ui,
                        "Estimate melody (YIN)",
                        ClipAnalysis::LocalMidi(MidiMode::Melody),
                    );
                    action(
                        ui,
                        "Estimate harmony (spectral)",
                        ClipAnalysis::LocalMidi(MidiMode::Harmony),
                    );
                    ui.separator();
                    action(
                        ui,
                        "Drums at playback timing",
                        ClipAnalysis::DrumMidi(DrumMidiMode::PlaybackDrums),
                    );
                    action(
                        ui,
                        "Slice at playback timing",
                        ClipAnalysis::DrumMidi(DrumMidiMode::PlaybackSlice),
                    );
                });
            }
            if self.time_range.is_some() {
                self.clip_menu_edits(ui, session, song, track.id, true, commands);
                return;
            }
            if matches!(clip.content, ClipContent::Midi(_)) {
                let together = "Edit selected clips together";
                if !self.additional_midi_selections(session, song).is_empty()
                    && menu::item(ui, Glyph::Edit, together, true, "")
                {
                    input.selection_detail = Some(SelectionDetail::OpenSelectedMidi);
                }
                if menu::item(ui, Glyph::ChainLink, "Duplicate linked", true, "") {
                    commands.extend(
                        self.selected_scope(session, song)
                            .into_iter()
                            .map(|target| Command::DuplicateClip {
                                clip: target.id,
                                track: target.track.id,
                                start_beat: target.clip.end,
                                linked: true,
                            }),
                    );
                }
            }
            self.clip_menu_edits(ui, session, song, track.id, true, commands);
        });
        if !shaping
            && start_drag
            && let Some(cursor) = ui.input(|input| input.pointer.press_origin())
            && (!copying || edge_at(cursor).is_none())
        {
            self.collect_drag_edges(session, song);
            let stamp = session.stamp();
            let placement = match edge_at(cursor) {
                Some(edge) if modifiers.alt && midi => Placement::Stretch(edge),
                Some(TrimEdge::End) if cursor.y >= rect.bottom() - 8. => Placement::Loop,
                Some(edge) => Placement::Trim(edge),
                None if !copying && modifiers.alt && midi_loop(authored).is_some() => {
                    Placement::Slip
                }
                None => placement,
            };
            self.drag = Some(ClipDrag {
                id,
                stamp,
                placement,
                anchor_beat: scale.beat(cursor.x),
                sample_only: false,
                leaving: false,
                device_track,
            });
            if matches!(placement, Placement::Move)
                && matches!(clip.content, ClipContent::Audio { .. })
            {
                egui::DragAndDrop::set_payload(ui.ctx(), ClipSample { stamp, clip: id });
            }
        }
        if let Some(drag) = self
            .drag
            .filter(|drag| drag.id == id && !matches!(drag.placement, Placement::Move))
            && let Some(pointer) = ui.input(|input| input.pointer.latest_pos())
        {
            let delta = scale.beat(pointer.x) - drag.anchor_beat;
            let original_beat = if drag.placement.edge() == Some(TrimEdge::End) {
                clip.end
            } else {
                clip.start
            };
            let free = ui.input(|input| input.modifiers.alt)
                && !matches!(drag.placement, Placement::Stretch(_));
            let target = self.snap_drag(song, original_beat + delta, free);
            let source_row = outline.position(track);
            let rows_top = lane.top() - rows.top(source_row);
            let target_row = rows.index_at(pointer.y - rows_top);
            let row_offset = target_row as isize - source_row as isize;
            let preview = |row: usize, start: f64, end: f64| {
                let left = scale.x(start);
                let right = scale.x(end).max(left + 1.0);
                clip_rect(left, right, rows_top + rows.top(row), rows.clip_height(row))
            };
            let mut scope = self.selected_scope(session, song);
            if matches!(
                drag.placement,
                Placement::Loop | Placement::Stretch(_) | Placement::Slip
            ) {
                scope.retain(|item| item.id == id);
            }
            let linked = scope.len() > 1;
            let mut edits = Vec::new();
            let mut previews = Vec::new();
            if matches!(drag.placement, Placement::Slip) {
                let shift = self.snap_drag(song, scale.beat(pointer.x), free) - drag.anchor_beat;
                if let Some(command) = resize_drag::slip(id, authored, shift) {
                    if let Command::SetClipLoop {
                        loop_region: Some(region),
                        ..
                    } = &command
                    {
                        let value = resize_drag::decimals(region.offset, 3);
                        self.drag_tip = Some(resize_drag::DragTip {
                            pointer,
                            text: language
                                .text("Offset {value} beats")
                                .replace("{value}", &value),
                        });
                    }
                    previews.push(Landing {
                        rect,
                        item: ClipTarget {
                            id,
                            index,
                            track,
                            clip,
                            partner,
                        },
                        on: track,
                        start_beat: clip.start,
                        opacity: 1.0,
                        selected: true,
                        edge: None,
                        reshape: Some(resize_drag::Reshape::new(
                            clip,
                            authored,
                            drag.placement,
                            [clip.start, clip.end],
                            std::slice::from_ref(&command),
                            None,
                        )),
                    });
                    edits.push(command);
                }
            } else if let Some(edge) = drag.placement.edge() {
                let bar = self.edit_grid(song).bar;
                // A stretch names the clip's start (ArrangementView.LaneControl.cs 1633-1640).
                let named = if matches!(
                    drag.placement,
                    Placement::Trim(TrimEdge::End) | Placement::Loop
                ) {
                    TrimEdge::End
                } else {
                    TrimEdge::Start
                };
                let tip = |[start, end]: [f64; 2]| {
                    let beat = if named == TrimEdge::End { end } else { start };
                    Some(resize_drag::DragTip::beat(pointer, beat, bar))
                };
                self.drag_tip = tip([clip.start, clip.end]);
                for item in &scope {
                    let authored = clip_document(session, item.track, item.index);
                    let member_beat = if edge == TrimEdge::End {
                        item.clip.end
                    } else {
                        item.clip.start
                    };
                    let snapped = self.clamp_edge(
                        song,
                        item.clip,
                        edge,
                        member_beat + target - original_beat,
                        free,
                    );
                    if matches!(item.clip.content, ClipContent::Audio { .. })
                        && !arrangement_trim_supported(authored)
                    {
                        edits.clear();
                        previews.clear();
                        break;
                    }
                    let Some(trim) =
                        resize_drag::resize(*item, authored, drag.placement, snapped, song, assets)
                    else {
                        edits.clear();
                        previews.clear();
                        break;
                    };
                    let span = [trim.start, trim.end];
                    if item.id == id {
                        self.drag_tip = tip(span);
                    }
                    let reshape = resize_drag::Reshape::new(
                        item.clip,
                        authored,
                        drag.placement,
                        span,
                        &trim.commands,
                        trim.audio,
                    );
                    edits.extend(trim.commands);
                    if outline.hidden(item.track) {
                        continue;
                    }
                    let row = outline.position(item.track);
                    previews.push(Landing {
                        rect: preview(row, span[0], span[1]),
                        item: *item,
                        on: item.track,
                        start_beat: span[0],
                        opacity: 1.0,
                        selected: item.id == id || !item.partner,
                        edge: (item.id == id).then_some(edge),
                        reshape: Some(reshape),
                    });
                }
            } else if let Placement::Copy { linked } = drag.placement {
                // The read-out keeps naming the clip that is copied.
                let bar = self.edit_grid(song).bar;
                self.drag_tip = Some(resize_drag::DragTip::beat(pointer, clip.start, bar));
                if lane.x_range().contains(pointer.x)
                    && ui.clip_rect().contains(pointer)
                    && (0.0..rows.bottom()).contains(&(pointer.y - rows_top))
                    && let Some(copies) =
                        copy_drag::targets(song, outline, &scope, target - clip.start, row_offset)
                {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Copy);
                    for (source, item) in scope.iter().zip(&copies) {
                        if let Some(row) = item.row {
                            previews.push(Landing {
                                rect: preview(row, item.start, item.end),
                                item: *source,
                                on: &song.tracks[outline.rows[row]],
                                start_beat: item.start,
                                opacity: 0.5,
                                selected: true,
                                edge: None,
                                reshape: None,
                            });
                        }
                    }
                    if response.drag_stopped_by(egui::PointerButton::Primary) {
                        self.pending_copy = Some(PendingCopy {
                            before: drag.stamp,
                            destinations: copies
                                .iter()
                                .map(|item| (item.track, item.start))
                                .collect(),
                        });
                        edits.push(Command::DuplicateClipBlock {
                            clips: copies
                                .into_iter()
                                .map(|item| (item.id, item.track, item.start))
                                .collect(),
                            linked,
                            manual_tempo: session.manual_tempo_bpm(),
                        });
                    }
                } else {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
                }
            }
            self.reshaped.clear();
            if response.dragged() || !edits.is_empty() {
                let reshaped = previews.iter().filter(|clip| clip.reshape.is_some());
                self.reshaped.extend(reshaped.map(|clip| clip.item.id));
                landings.extend(previews);
            }
            if response.drag_stopped() {
                self.drag = None;
                if linked {
                    self.clipboard_error = (edits.is_empty()
                        && (row_offset != 0 || (target - original_beat).abs() > 1e-9))
                        .then_some("The linked clips cannot all be edited at this position.");
                }
                commands.extend(edits);
            }
        }
        if self.reshaped.contains(&id) || !in_view {
            return;
        }
        let dragged = self.selected_clip == Some(id)
            || self.additional.iter().any(|&(selected, _)| selected == id);
        if self.drag.is_some_and(|drag| {
            // A new track takes only the clips that are selected themselves.
            drag.moving() && (over_new_rows && dragged || drag.leaving && (dragged || partner))
        }) {
            return;
        }
        self.paint_clip(
            ui,
            painter,
            lane,
            ClipScene {
                session,
                song,
                assets,
                scale,
            },
            ClipBody {
                item: ClipTarget {
                    id,
                    index,
                    track,
                    clip,
                    partner,
                },
                on: track,
                rect,
                start_beat: clip.start,
                selected,
                response: Some(&response),
                pitches,
                adsr_edit: adsr_edit.map(|edit| (edit, retained)),
                edge: over_edge,
                reshape: None,
            },
        );
    }

    /// ArrangementView.LaneControl.cs 1600-1613 at ea4778c2.
    fn paint_landing(
        &mut self,
        ui: &Ui,
        painter: &Painter,
        landing: Landing<'_>,
        scene: ClipScene<'_>,
    ) {
        let Landing {
            rect,
            item,
            on,
            start_beat,
            opacity,
            selected,
            edge,
            reshape,
        } = landing;
        let lane = Rect::from_x_y_ranges(painter.clip_rect().x_range(), rect.y_range());
        let mut ghost = painter.clone();
        ghost.multiply_opacity(opacity);
        self.paint_clip(
            ui,
            &ghost,
            lane,
            scene,
            ClipBody {
                item,
                on,
                rect,
                start_beat,
                selected,
                response: None,
                pitches: PitchScale::of_track(on.clips.iter().chain([item.clip]), None),
                adsr_edit: None,
                edge,
                reshape,
            },
        );
    }

    fn waveform_detail(
        &mut self,
        ui: &Ui,
        clip: ClipId,
        preview: bool,
    ) -> &mut audio_tools::Detail {
        let (seen, detail) = self.waveform_details.entry((clip, preview)).or_default();
        *seen = ui.ctx().cumulative_frame_nr();
        detail
    }

    fn paint_clip(
        &mut self,
        ui: &Ui,
        painter: &Painter,
        lane: Rect,
        scene: ClipScene<'_>,
        clip_body: ClipBody<'_>,
    ) {
        let ClipScene {
            session,
            song,
            scale,
            ..
        } = scene;
        let ClipBody {
            item,
            on,
            rect,
            start_beat,
            selected,
            response,
            ..
        } = clip_body;
        let ClipTarget {
            index,
            track,
            clip,
            partner,
            ..
        } = item;
        let reshape = clip_body.reshape.as_ref();
        let length = reshape.map_or(clip.end - clip.start, |reshape| reshape.length);
        let shown = rect.intersect(lane);
        if !shown.is_positive() {
            return;
        }
        let authored = clip_document(session, track, index);
        let canvas = role("BgApp");
        let mut tone = track_color(on.color);
        if !clip.active || on.mute {
            tone = mix(tone, canvas, 0.55);
        }
        let frame = painter.with_clip_rect(shown);
        let solid = solid_clips();
        let outline = if response.is_some_and(egui::Response::has_focus) {
            Some(themed(AMBER))
        } else if selected {
            Some(themed(INK))
        } else if partner {
            Some(themed(SOLO))
        } else {
            (!solid).then(|| tone.gamma_multiply(0.68))
        };
        // ArrangementView.LaneControl.cs 2244-2275 and ArrangementView.cs 3807-3808 at ea4778c2.
        let (body, title_fill, detail) = if solid {
            // ArrangementView.cs:3807-3812, ArrangementView.LaneControl.cs:2263
            let shade = role("ShadeDown");
            let band = if selected {
                role("Accent")
            } else {
                mix(tone, shade, 0.30)
            };
            (tone, band, mix(tone, shade, 0.58))
        } else {
            (
                mix(
                    canvas,
                    tone,
                    if response.is_some_and(egui::Response::hovered) {
                        0.30
                    } else {
                        0.20 // ArrangementView.cs:3799
                    },
                ),
                tone,
                tone,
            )
        };
        let stroke = outline.map_or(Stroke::NONE, |outline| {
            Stroke::new(if selected { 1.5 } else { 1.0 }, outline)
        });
        let loop_region = reshape.map_or_else(|| midi_loop(authored), |reshape| reshape.region);
        let joints = loop_region.and_then(|region| {
            loop_outline::LoopOutline::visible(rect, lane, scale, start_beat, length, region)
        });
        let corner = ui.visuals().widgets.inactive.corner_radius.nw;
        let inner_painter = if let Some(joints) = &joints {
            let seam = outline.map_or(Stroke::new(1.0, detail), |_| stroke);
            joints.paint(&frame, body, stroke, seam);
            joints.inside(&frame)
        } else {
            frame.rect_filled(rect, corner, body);
            frame.rect_stroke(rect, corner, stroke, StrokeKind::Inside);
            frame.clone()
        };
        let label = named(rect) && self.labels.visible(self.clip_names, track, index, authored);
        let title_band = || {
            let (tall, inset, size) = if solid {
                (12.0, 0.0, 9.5)
            } else {
                (15.0, 1.0, 10.0)
            };
            let height = if named(rect) { tall } else { 3.0 };
            let band = Rect::from_min_max(
                rect.min + vec2(inset, inset),
                pos2(rect.right() - inset, rect.top() + height),
            );
            if let Some(joints) = &joints {
                joints.title(&frame, height, title_fill);
            } else {
                let corner = corner.saturating_sub(inset as u8);
                let top = egui::CornerRadius {
                    nw: corner,
                    ne: corner,
                    sw: 0,
                    se: 0,
                };
                frame.rect_filled(band, top, title_fill);
            }
            if label {
                let (painter, y) = if joints.is_some() && !solid {
                    (&inner_painter, rect.top() + 11.)
                } else {
                    (&frame, band.center().y)
                };
                title(
                    painter.clone(),
                    pos2(band.left() + 5.0, y),
                    &clip.title,
                    band.width() - 10.0,
                    size,
                    contrast_ink(title_fill),
                );
            }
        };
        if !solid {
            title_band();
        }
        if let Some(edge) = clip_body.edge {
            let left = match edge {
                TrimEdge::Start => rect.left(),
                TrimEdge::End => rect.right() - 2.5,
            };
            frame.rect_filled(
                Rect::from_x_y_ranges(left..=left + 2.5, rect.y_range()),
                0.0,
                role("MarkerHot"),
            );
        }
        let shape = self.paint_content(ui, &inner_painter, lane, scene, clip_body, detail);
        if solid {
            title_band();
        }
        if let Some((adsr, edit)) = shape {
            adsr.paint(
                &inner_painter,
                &edit,
                response.is_some_and(|clip| selected || clip.hovered()),
                detail,
                song.tempo.clock_bpm(self.playhead),
            );
        }
    }

    /// Draw the notes or the waveform of a clip. An audio clip returns its fades.
    fn paint_content(
        &mut self,
        ui: &Ui,
        painter: &Painter,
        lane: Rect,
        scene: ClipScene<'_>,
        body: ClipBody<'_>,
        detail: Color32,
    ) -> Option<(audio_view::AdsrFrame, audio_view::AdsrInteraction)> {
        let ClipScene {
            session,
            song,
            assets,
            scale,
        } = scene;
        let ClipBody {
            item,
            on: _,
            rect,
            start_beat,
            selected,
            response,
            pitches,
            adsr_edit,
            edge: _,
            mut reshape,
        } = body;
        let ClipTarget {
            id,
            index,
            track,
            clip,
            ..
        } = item;
        let original = clip.end - clip.start;
        let length = reshape.as_ref().map_or(original, |reshape| reshape.length);
        let authored = clip_document(session, track, index);
        let waveform_area = waveform_rect(rect);
        let inner = waveform_area.intersect(lane);
        if !inner.is_positive() {
            return None;
        }
        match &clip.content {
            ClipContent::Midi(notes) => {
                let pitches = pitches?;
                let loop_region = reshape
                    .as_ref()
                    .map_or_else(|| midi_loop(authored), |reshape| reshape.region);
                let place = |beat| reshape.as_ref().map_or(beat, |clip| clip.place(beat));
                for part in occurrences(
                    loop_region,
                    length,
                    scale.beat(inner.left()) - start_beat,
                    scale.beat(inner.right()) - start_beat,
                ) {
                    for note in notes {
                        let start = place(note.start).max(part.begin);
                        let end = place(note.end).min(part.end);
                        if end <= start {
                            continue;
                        }
                        let origin = start_beat + part.offset - part.begin;
                        let left = scale.x(origin + start).max(waveform_area.left());
                        let right = scale.x(origin + end).min(waveform_area.right());
                        if left < right {
                            let (top, height) = pitches.place(waveform_area, note.pitch);
                            let y = top + height / 2.0;
                            painter.line_segment(
                                [pos2(left, y), pos2(right.max(left + 2.0), y)],
                                Stroke::new(height, detail),
                            );
                        }
                    }
                }
                None
            }
            ClipContent::Audio { reference, .. } => {
                let Some(waveform) = assets.waveforms.get(reference) else {
                    if length <= 0. {
                        painter.text(
                            inner.center(),
                            Align2::CENTER_CENTER,
                            "Reading",
                            readable(9.0),
                            themed(MUTED),
                        );
                    }
                    return None;
                };
                let Ok(waveform) = waveform else {
                    painter.text(
                        inner.center(),
                        Align2::CENTER_CENTER,
                        "Missing",
                        readable(9.0),
                        themed(DANGER),
                    );
                    return None;
                };
                if length <= 0. {
                    return None;
                }
                let read = || AudioWaveform::read(item, waveform, authored, start_beat, original);
                let mut audio = match &mut reshape {
                    Some(reshape) => reshape.waveform(read),
                    None => read(),
                };
                let (mut edit, retained) = adsr_edit.unwrap_or_else(|| {
                    (
                        audio_view::AdsrInteraction::idle(audio_view::read_adsr(authored)),
                        audio_tools::RetainedTime::read(authored).filter(|_| reshape.is_none()),
                    )
                });
                let shape_length = retained
                    .as_ref()
                    .map_or(length, |time| time.local(&song.tempo, clip.end));
                if selected
                    && !edit.owns_pointer
                    && let Some(preview) = audio_view::editor_preview(ui.ctx(), id, session.stamp())
                {
                    match preview {
                        audio_view::EditorShape::Adsr(adsr) => edit.preview = adsr,
                        audio_view::EditorShape::Volume(points) => audio.volume = points.to_vec(),
                    }
                }
                audio.adsr = edit.preview;
                audio.paint(
                    &painter.with_clip_rect(inner),
                    waveform_area,
                    detail,
                    scene,
                    self.waveform_detail(ui, id, response.is_none()),
                    retained.as_ref(),
                );
                Some((clip_adsr_frame(rect, shape_length), edit))
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TrimEdge {
    Start,
    End,
}

#[derive(Clone, Copy)]
struct ClipDrag {
    id: ClipId,
    stamp: Stamp,
    placement: Placement,
    anchor_beat: f64,
    sample_only: bool,
    /// The dragged clips show where they will land, so their old places are empty.
    leaving: bool,
    device_track: Option<TrackId>,
}

/// Where an instrument track takes a sample (DeviceInsertService.cs:399-430).
pub(crate) fn clip_sample_target(
    session: &ProjectSession,
    track: TrackId,
) -> Option<PreparedSampleTarget> {
    let row = &session.document().manifest()["tracks"][session.track_index(track)?];
    let node = &row["instrument"];
    if row["type"] != 1 || node["pluginId"].as_str().is_some_and(|id| !id.is_empty()) {
        return None;
    }
    let kind = match node["kind"].as_i64()? {
        1 => SampleInstrumentKind::Sampler,
        10 => SampleInstrumentKind::Grain,
        3 | 4 => {
            return Some(PreparedSampleTarget::RackInsert {
                rack: session.device_id(track, DeviceKind::Instrument, 0)?,
                drum_pad: None,
            });
        }
        _ => return None,
    };
    Some(PreparedSampleTarget::Instrument { track, kind })
}

/// A moved, copied or resized clip, as it will look where it lands
/// (ArrangementView.LaneControl.cs 568 and 1600-1613 at ea4778c2).
struct Landing<'a> {
    rect: Rect,
    item: ClipTarget<'a>,
    on: &'a Track,
    start_beat: f64,
    opacity: f32,
    selected: bool,
    edge: Option<TrimEdge>,
    reshape: Option<resize_drag::Reshape<'a>>,
}

fn holds_clips(track: &Track) -> bool {
    matches!(track.kind, "Audio" | "MIDI")
}

fn clip_tracks(tracks: &[&Track]) -> Vec<TrackId> {
    tracks
        .iter()
        .filter(|track| holds_clips(track))
        .map(|track| track.id)
        .collect()
}

pub(crate) fn clipboard_shortcut(input: &mut egui::InputState) -> Option<ClipClipboardAction> {
    let mut action = None;
    input.events.retain(|event| {
        let next = match event {
            egui::Event::Copy => ClipClipboardAction::Copy,
            egui::Event::Cut => ClipClipboardAction::Cut,
            egui::Event::Paste(_) => ClipClipboardAction::Paste,
            _ => return true,
        };
        action = Some(next);
        false
    });
    action.or_else(|| {
        [
            (egui::Key::X, ClipClipboardAction::Cut),
            (egui::Key::C, ClipClipboardAction::Copy),
            (egui::Key::V, ClipClipboardAction::Paste),
        ]
        .into_iter()
        .find_map(|(key, action)| {
            input
                .consume_key(egui::Modifiers::COMMAND, key)
                .then_some(action)
        })
    })
}

pub(crate) fn delete_pressed(ui: &Ui) -> bool {
    crate::settings::pressed(ui.ctx(), &[Shortcut::EditDelete]).is_some()
}

impl TimeRange {
    fn covers(&self, tracks: &[Value], row: usize) -> bool {
        if self.rows.contains(&row) {
            return true;
        }
        !self.bypass
            && link_root(tracks, row).is_some_and(|root| {
                self.rows
                    .iter()
                    .any(|&source| link_root(tracks, source) == Some(root))
            })
    }
}

pub(crate) fn link_root(tracks: &[Value], index: usize) -> Option<usize> {
    let track = tracks.get(index)?;
    if !matches!(track["type"].as_u64().unwrap_or(0), 0 | 1) {
        return None;
    }
    let mut ancestor = track["groupId"].as_u64();
    let mut root = None;
    for _ in tracks {
        let Some(index) = ancestor.and_then(|value| usize::try_from(value).ok()) else {
            break;
        };
        let Some(group) = tracks
            .get(index)
            .filter(|group| group["type"].as_u64() == Some(3))
        else {
            break;
        };
        if group["editLink"].as_bool() == Some(true) {
            root = Some(index);
        }
        ancestor = group["groupId"].as_u64();
    }
    root
}

fn clip_menu(response: &egui::Response, shown: bool, body: impl FnOnce(&mut Ui)) {
    if shown {
        response.context_menu(body);
    }
}

fn linked_targets<'a>(
    session: &ProjectSession,
    song: &'a Song,
    track: &'a Track,
    index: usize,
    alone: bool,
) -> Vec<ClipTarget<'a>> {
    let Some((clip, id)) = track.clips.get(index).zip(clip_id(session, track, index)) else {
        return Vec::new();
    };
    let mut targets = vec![ClipTarget {
        id,
        index,
        track,
        clip,
        partner: false,
    }];
    let tracks = crate::song::array(&session.document().manifest()["tracks"]);
    if alone {
        return targets;
    }
    if let Some(root) = link_root(tracks, track.number - 1) {
        for peer in song
            .tracks
            .iter()
            .filter(|peer| peer.id != track.id && link_root(tracks, peer.number - 1) == Some(root))
        {
            for (index, candidate) in peer.clips.iter().enumerate() {
                if (candidate.start - clip.start).abs() <= 1.0 / 256.0
                    && (candidate.end - clip.end).abs() <= 1.0 / 256.0
                    && let Some(id) = clip_id(session, peer, index)
                {
                    targets.push(ClipTarget {
                        id,
                        index,
                        track: peer,
                        clip: candidate,
                        partner: true,
                    });
                }
            }
        }
    }
    targets
}

fn overlaps_hidden_clip(outline: &Outline, scope: &[ClipTarget<'_>], delta: f64) -> bool {
    scope.iter().any(|item| {
        outline.hidden(item.track)
            && item.track.clips.iter().enumerate().any(|(index, other)| {
                other.start < item.clip.end + delta - 1e-9
                    && other.end > item.clip.start + delta + 1e-9
                    && !scope
                        .iter()
                        .any(|moving| moving.track.id == item.track.id && moving.index == index)
            })
    })
}

fn move_targets<'a>(
    song: &Song,
    outline: &Outline,
    targets: &[ClipTarget<'a>],
    delta: f64,
    rows: isize,
    session: &ProjectSession,
    mut preview: impl FnMut(ClipTarget<'a>, usize, f64, f64),
) -> Vec<Command> {
    let delta = targets
        .iter()
        .fold(delta, |shift, target| shift.max(-target.clip.start));
    // Only explicitly selected clips change lanes. If one cannot, keep every lane.
    let shift = rows != 0
        && targets.iter().filter(|item| !item.partner).all(|item| {
            !outline.hidden(item.track)
                && outline
                    .position(item.track)
                    .checked_add_signed(rows)
                    .and_then(|row| outline.rows.get(row))
                    .is_some_and(|&index| song.tracks[index].kind == item.track.kind)
        });
    if (!shift && delta.abs() <= 1e-9) || overlaps_hidden_clip(outline, targets, delta) {
        return Vec::new();
    }
    let clips = targets
        .iter()
        .map(|item| {
            let start_beat = (item.clip.start + delta).max(0.0);
            if outline.hidden(item.track) {
                return (item.id, item.track.id, start_beat);
            }
            let row = outline.position(item.track);
            let row = if shift && !item.partner {
                row.saturating_add_signed(rows)
            } else {
                row
            };
            preview(
                *item,
                row,
                start_beat,
                start_beat + (item.clip.end - item.clip.start),
            );
            (item.id, song.tracks[outline.rows[row]].id, start_beat)
        })
        .collect();
    vec![session.arrangement_move(clips)]
}

fn paint_session_recording(
    painter: &egui::Painter,
    lane: Rect,
    scale: Scale<'_>,
    color: usize,
    assets: &Assets,
    slot: &serde_json::Value,
    mut span: ndms_recording::SessionSpan,
) {
    let length = slot["lengthBeats"]
        .as_f64()
        .filter(|v| *v > 0.)
        .unwrap_or(4.);
    let looping = slot["loop"].as_bool().unwrap_or(true);
    if !looping {
        span.end_beat = span.end_beat.min(span.start_beat + length - span.phase);
    }
    let start = span.start_beat.max(scale.beat(lane.left()));
    let end = span.end_beat.min(scale.beat(lane.right()));
    if end <= start {
        return;
    }
    span.phase += start - span.start_beat;
    span.start_beat = start;
    span.end_beat = end;
    let clip = Clip::session_slot(slot);
    let ink = track_color(color);
    let paint_piece = |start, end| {
        let rect = clip_rect(scale.x(start), scale.x(end), lane.top(), lane.height());
        let painter = painter.with_clip_rect(rect.intersect(lane));
        painter.rect_filled(rect, 2.0, mix(role("BgApp"), ink, 0.65));
        painter.text(
            rect.left_top() + vec2(4.0, 2.0),
            Align2::LEFT_TOP,
            &clip.title,
            readable(10.0),
            themed(INK),
        );
        rect
    };
    if let ClipContent::Audio {
        reference, gain, ..
    } = &clip.content
    {
        let Ok(starts) = ndms_recording::repetitions(span, length, looping) else {
            return;
        };
        let wave = assets
            .waveforms
            .get(reference)
            .and_then(|result| result.as_ref().ok());
        let source = wave.and_then(|wave| warp::SlotSource::read(slot, length, wave.frames));
        for at in starts {
            let rect = paint_piece(at.max(start), (at + length).min(end));
            let (Some(wave), Some(source)) = (wave, &source) else {
                continue;
            };
            let area = waveform_rect(rect);
            if !area.is_positive() {
                continue;
            }
            audio_view::waveform(
                &painter.with_clip_rect(lane),
                area,
                wave,
                waveform_style(),
                themed(INK),
                |x| source.at((scale.beat(x) - at) / length),
                |_| *gain as f32 * span.gain,
            );
        }
    } else {
        let rect = paint_piece(start, end);
        let area = waveform_rect(rect);
        if area.is_positive()
            && let Some(pitches) = PitchScale::of_track(std::slice::from_ref(&clip), None)
            && let Ok(midi) = ndms_recording::unroll_midi(slot, span, length, looping)
        {
            let painter = painter.with_clip_rect(area.intersect(lane));
            for note in crate::song::array(&midi["notes"]) {
                let at = start + note["start"].as_f64().unwrap_or_default();
                let length = note["length"].as_f64().unwrap_or_default();
                let pitch = note["pitch"].as_f64().unwrap_or(60.0) as f32;
                let (top, height) = pitches.place(area, pitch);
                let (left, y) = (scale.x(at), top + height / 2.0);
                painter.line_segment(
                    [pos2(left, y), pos2(scale.x(at + length).max(left + 2.0), y)],
                    Stroke::new(height, themed(INK)),
                );
            }
        }
    }
}

// Processing rows follow Nota ArrangementView.Imports.cs at ea4778c2.
fn paint_pending_audio_track(
    ui: &mut Ui,
    row: Rect,
    columns: Columns,
    scale: Scale<'_>,
    clock: &TempoMap,
    pending: &PendingAudioTrack<'_>,
    language: crate::settings::Language,
) {
    let (header, lane) = columns.split(row);
    let painter = ui.painter();
    painter.rect_filled(header, 0.0, themed(LINE).gamma_multiply(0.44));
    painter.hline(
        lane.x_range(),
        lane.bottom() - 0.5,
        Stroke::new(1.0, themed(LINE)),
    );
    ui.scope_builder(
        egui::UiBuilder::new().max_rect(header.shrink2(vec2(12.0, 0.0))),
        |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(header));
            ui.horizontal_centered(|ui| {
                ui.spinner();
                ui.add(egui::Label::new(secondary(language.text("Processing…"))).truncate());
            });
        },
    );
    paint_pending_audio_clip(ui, lane, scale, clock, pending, 0);
}

fn paint_pending_audio_clip(
    ui: &Ui,
    lane: Rect,
    scale: Scale<'_>,
    clock: &TempoMap,
    pending: &PendingAudioTrack<'_>,
    color: usize,
) {
    let preview = &pending.preview;
    let end = preview
        .duration_seconds
        .map_or(pending.beat + 4.0, |seconds| {
            clock.beat_at_seconds(clock.seconds_at(pending.beat) + seconds)
        });
    let clip = clip_rect(
        scale.x(pending.beat),
        scale.x(end),
        lane.top(),
        lane.height(),
    );
    let visible = clip.intersect(lane).intersect(ui.clip_rect());
    if !visible.is_positive() {
        return;
    }
    let painter = ui.painter().with_clip_rect(visible);
    let tone = track_color(color);
    painter.rect_filled(clip, 4.0, tone.gamma_multiply(0.22));
    if let Some(fraction) = preview.fraction {
        let fill = Rect::from_min_max(
            clip.min,
            pos2(egui::lerp(clip.x_range(), fraction), clip.bottom()),
        );
        painter.rect_filled(fill, 4.0, tone.gamma_multiply(0.30));
    }
    let area = waveform_rect(clip);
    if area.is_positive() && !preview.peaks.is_empty() {
        let mut ready = area;
        ready.max.x = egui::lerp(area.x_range(), preview.fraction.unwrap_or(1.0));
        let bucket = |x: f32| f64::from((x - area.left()) / area.width()) * preview.peak_count;
        audio_view::waveform_columns(
            &painter.with_clip_rect(ready),
            area,
            waveform_style(),
            themed(INK),
            |a, b| {
                let first = bucket(a).floor() as usize;
                let last = (bucket(b).ceil() as usize).min(preview.peaks.len());
                let mut levels = [0.0f32; 3];
                for &[lo, hi] in &preview.peaks[first.min(last)..last] {
                    levels[0] = levels[0].min(lo);
                    levels[1] = levels[1].max(hi);
                }
                levels
            },
        );
    }
    if named(clip) {
        painter.text(
            pos2(visible.left() + 6.0, visible.top() + 2.0),
            Align2::LEFT_TOP,
            &pending.name,
            egui::FontId::proportional(11.0),
            themed(MUTED),
        );
    }
}

fn clip_rect(left: f32, right: f32, top: f32, height: f32) -> Rect {
    Rect::from_min_max(pos2(left, top + 2.0), pos2(right, top + height - 2.0))
}

/// ArrangementView.LaneControl.cs 121-129 at ea4778c2. Below 54 px a row lifts the handles
/// a little more, so the middle of a clip's edge stays free to trim.
fn clip_adsr_frame(rect: Rect, length: f64) -> audio_view::AdsrFrame {
    let inset = ((rect.width() - audio_view::AdsrFrame::MIN_WIDTH) / 2.0).clamp(0.0, 6.0);
    let below_title = if named(rect) && !solid_clips() {
        18.5
    } else {
        6.0
    };
    let below_title = (rect.height() / 2.0 - 6.5).clamp(0.0, below_title);
    audio_view::AdsrFrame {
        rect: Rect::from_min_max(
            rect.min + vec2(inset, below_title),
            rect.max - vec2(inset, 3.0),
        ),
        length,
    }
}

/// The notes and the waveform. A Solid clip draws its title over them (StereoWaveforms.cs 134-139).
fn waveform_rect(clip: Rect) -> Rect {
    if solid_clips() {
        return Rect::from_min_max(clip.min + vec2(0.0, 2.0), clip.max);
    }
    let top = if named(clip) { 17.0 } else { 2.0 };
    Rect::from_min_max(clip.min + vec2(1.0, top), clip.max - vec2(1.0, 3.0))
}

/// A clip in a row of up to 34 px keeps a thin band without its name.
fn named(clip: Rect) -> bool {
    clip.height() > 30.0
}

fn clip_location(track: &Track, index: usize) -> Option<(ClipKind, usize)> {
    let first_midi = track
        .clips
        .partition_point(|clip| matches!(clip.content, ClipContent::Audio { .. }));
    match &track.clips.get(index)?.content {
        ClipContent::Audio { .. } => Some((ClipKind::Audio, index)),
        ClipContent::Midi(_) => Some((ClipKind::Midi, index - first_midi)),
    }
}

fn find_clip<'a>(
    session: &ProjectSession,
    song: &'a Song,
    id: ClipId,
) -> Option<(&'a Track, usize)> {
    song.tracks.iter().find_map(|track| {
        let index =
            (0..track.clips.len()).find(|&index| clip_id(session, track, index) == Some(id))?;
        Some((track, index))
    })
}

pub(crate) fn clip_id(session: &ProjectSession, track: &Track, index: usize) -> Option<ClipId> {
    let (kind, ordinal) = clip_location(track, index)?;
    session.clip_id(track.id, kind, ordinal)
}

pub(crate) fn last_consolidation_clip(
    session: &ProjectSession,
    track: &Track,
) -> Option<(usize, ClipId)> {
    let index = track.clips.iter().rposition(|clip| {
        matches!(
            (&clip.content, track.kind),
            (ClipContent::Audio { .. }, "Audio") | (ClipContent::Midi(_), "MIDI")
        )
    })?;
    Some((index, clip_id(session, track, index)?))
}

pub(crate) fn clip_document<'a>(
    session: &'a ProjectSession,
    track: &Track,
    index: usize,
) -> &'a Value {
    let manifest = session.document().manifest();
    clip_location(track, index).map_or(&Value::Null, |(kind, ordinal)| {
        let property = match kind {
            ClipKind::Audio => "audioClips",
            ClipKind::Midi => "midiClips",
        };
        &manifest["tracks"][track.number - 1][property][ordinal]
    })
}

fn arrangement_trim_supported(clip: &Value) -> bool {
    if !clip["loop"].is_null() {
        return midi_loop(clip).is_some_and(|region| region.duration.is_some_and(|d| d > 0.));
    }
    clip["loopTiming"].is_null()
        && (clip["warpSourceWindow"].is_null() || clip["warpEnabled"].as_i64().unwrap_or(0) != 0)
}

/// The clip plays its source at its own speed once, so its edges are source frames.
pub(crate) fn audio_trim_supported(clip: &Value) -> bool {
    ndms_session::audio_warp_editable(clip) && clip["warpEnabled"].as_i64().unwrap_or(0) == 0
}

pub(crate) fn audio_split_supported(clip: &Value) -> bool {
    audio_trim_supported(clip)
        && ["volumeEnvelope", "panEnvelope", "retainedTiming"]
            .iter()
            .all(|field| clip[*field].is_null())
}

struct TrimEdit<'a> {
    start: f64,
    end: f64,
    commands: Vec<Command>,
    audio: Option<AudioWaveform<'a>>,
}

fn trim_clip<'a>(
    item: ClipTarget<'a>,
    target: f64,
    edge: TrimEdge,
    song: &Song,
    assets: &'a Assets,
    authored: &Value,
) -> Option<TrimEdit<'a>> {
    let ClipTarget {
        id, clip, track, ..
    } = item;
    let beat = if edge == TrimEdge::End {
        clip.end
    } else {
        clip.start
    };
    if (target - beat).abs() < 1e-9 {
        return None;
    }
    match &clip.content {
        ClipContent::Midi(_) => {
            if edge == TrimEdge::Start {
                let start = target.min((clip.end - 0.0001).max(0.0));
                return Some(TrimEdit {
                    start,
                    end: clip.end,
                    commands: vec![Command::TrimMidiClipStart {
                        clip: id,
                        start_beat: start,
                    }],
                    audio: None,
                });
            }
            let length_beats = target - clip.start;
            let mut commands = Vec::new();
            if let Some(region) = midi_loop(authored)
                && audio_waveform::clear_loop_after_trim(
                    region,
                    clip.end - clip.start,
                    length_beats,
                )
            {
                commands.push(Command::SetClipLoop {
                    clip: id,
                    loop_region: None,
                });
            }
            commands.push(Command::ResizeMidiClip {
                clip: id,
                length_beats,
            });
            Some(TrimEdit {
                start: clip.start,
                end: target,
                commands,
                audio: None,
            })
        }
        ClipContent::Audio {
            reference, reverse, ..
        } => {
            let wave = assets.waveforms.get(reference)?.as_ref().ok()?;
            let kept = !authored["retainedTiming"].is_null();
            if !audio_trim_supported(authored) {
                let audio =
                    AudioWaveform::read(item, wave, authored, clip.start, clip.end - clip.start);
                return audio.trim_playback(item, edge, target, authored);
            }
            let offset = authored["sourceOffsetFrames"].as_f64().unwrap_or(0.0);
            let available = AudioRegion::frames_after(offset, wave.frames as u64);
            if available < 1.0 {
                return None;
            }
            let frames = authored["lengthFrames"]
                .as_u64()
                .filter(|length| *length > 0)
                .map_or(available, |length| (length as f64).min(available));
            let rate = f64::from(wave.sample_rate)
                * (authored["pitchSemitones"].as_f64().unwrap_or(0.0) / 12.0).exp2();
            let source = AudioSource {
                frames: wave.frames as u64,
                rate,
                reversed: *reverse,
            };
            let current = AudioRegion {
                start_beat: clip.start,
                offset,
                frames,
            };
            let (start, end) = match edge {
                TrimEdge::Start => (target, clip.end),
                TrimEdge::End => (clip.start, target),
            };
            let region = current.resize(&song.tempo, &source, start, end - start);
            let start = region.start_beat;
            let end = region.end_beat(&song.tempo, &source);
            let commands = if kept {
                vec![item.placement(start, end - start)]
            } else {
                let trim = Command::SetAudioClipTrim {
                    clip: id,
                    source_offset_frames: region.offset,
                    length_frames: region.frames as u64,
                };
                let place = Command::MoveClip {
                    clip: id,
                    track: track.id,
                    start_beat: start,
                };
                std::iter::once(trim)
                    .chain((edge == TrimEdge::Start).then_some(place))
                    .collect()
            };
            let mut audio = AudioWaveform::read(item, wave, authored, start, end - start);
            audio.set_linear(region.offset, region.frames, rate);
            Some(TrimEdit {
                start,
                end,
                commands,
                audio: Some(audio),
            })
        }
    }
}

pub(crate) fn midi_loop(value: &Value) -> Option<ndms_session::ClipLoop> {
    let value = &value["loop"];
    let begin = value["begin"].as_f64()?;
    let end = value["end"].as_f64()?;
    (end - begin >= 0.000_001).then_some(ndms_session::ClipLoop {
        begin,
        end,
        offset: value["offset"].as_f64().unwrap_or(0.0),
        duration: value["duration"].as_f64(),
    })
}

pub(crate) struct Occurrence {
    pub(crate) offset: f64,
    pub(crate) begin: f64,
    pub(crate) end: f64,
}

pub(crate) fn occurrences(
    region: Option<ndms_session::ClipLoop>,
    length: f64,
    first: f64,
    last: f64,
) -> impl Iterator<Item = Occurrence> {
    let period = region
        .as_ref()
        .map_or(length, |r| r.end - r.begin)
        .max(0.000_001);
    let phase = region.as_ref().map_or(0.0, |r| r.offset.rem_euclid(period));
    let begin = region.as_ref().map_or(0.0, |r| r.begin);
    let first_end = period - phase;
    let occurrence = if region.is_some() && first >= first_end {
        1 + (((first - first_end) / period).floor() as u64).min(u64::MAX - 1)
    } else {
        0
    };
    (occurrence..).take(256).map_while(move |i| {
        let (offset, source, width) = if i == 0 {
            (0.0, begin + phase, first_end)
        } else {
            ((i - 1) as f64 * period + first_end, begin, period)
        };
        (offset < length && offset <= last).then_some(Occurrence {
            offset,
            begin: source,
            end: source + width.min(length - offset),
        })
    })
}

pub fn title(painter: Painter, position: Pos2, label: &str, width: f32, size: f32, color: Color32) {
    if width < 8.0 {
        return;
    }
    let mut layout = egui::text::LayoutJob::simple_singleline(label.into(), display(size), color);
    layout.wrap.max_width = width;
    layout.wrap.max_rows = 1;
    layout.wrap.break_anywhere = true;
    let galley = painter.layout_job(layout);
    painter.galley(position - vec2(0.0, galley.size().y / 2.0), galley, color);
}

/// Nota ArrangementView.cs 3232-3253 `PlayerTag`: a phone outline and the players' names in a
/// pill. Returns its width, or zero when `room` cannot hold a readable part of a name.
fn player_pill(painter: &Painter, align: Align2, at: Pos2, room: f32, names: &str) -> f32 {
    let ink = role("TextStrong");
    let mut layout = egui::text::LayoutJob::simple_singleline(names.into(), display(10.0), ink);
    layout.wrap.max_width = 70.0_f32.min(room - 22.0);
    layout.wrap.max_rows = 1;
    layout.wrap.break_anywhere = true;
    if layout.wrap.max_width < 14.0 {
        return 0.0;
    }
    let galley = painter.layout_job(layout);
    let pill = align.anchor_size(at, vec2(galley.size().x + 22.0, 16.0));
    painter.rect(
        pill,
        radius(RadiusStep::Group, 5),
        role("TrackOff"),
        Stroke::new(1.0, role("BorderStrong")),
        StrokeKind::Inside,
    );
    let phone = Rect::from_center_size(pos2(pill.left() + 9.0, pill.center().y), vec2(6.0, 9.0));
    painter.rect_stroke(phone, 1.0, Stroke::new(1.0, ink), StrokeKind::Inside);
    let text = pos2(pill.left() + 16.0, pill.center().y - galley.size().y / 2.0);
    painter.galley(text, galley, ink);
    pill.width()
}

pub fn state_button(label: &'static str, active: bool, tone: Color32) -> Button<'static> {
    let ink = if active {
        ink_on(tone)
    } else {
        role("TextSecondary")
    };
    state_key(label, active, tone, ink)
}

/// A key for a setting that is no track state (ArrangementView.Link.cs:173-178).
pub(crate) fn accent_key(label: &'static str, active: bool) -> Button<'static> {
    let ink = role(if active {
        "TextOnAccent"
    } else {
        "TextSecondary"
    });
    state_key(label, active, role("Accent"), ink)
}

/// On, the state colour fills the key (MixerView.cs:1224-1232).
pub(crate) fn state_key(
    label: &'static str,
    active: bool,
    tone: Color32,
    ink: Color32,
) -> Button<'static> {
    let (fill, edge) = if active {
        (tone, tone)
    } else {
        (themed(CONTROL), role("Seam"))
    };
    Button::new(digits(label, 11.0).color(ink))
        .selected(active)
        .fill(fill)
        .stroke(Stroke::new(1.0, edge))
}

#[derive(Clone, Copy)]
pub(crate) struct Scale<'a> {
    left: f32,
    first: f64,
    pixels_per_beat: f64,
    time: Option<TimeAxis<'a>>,
}

#[derive(Clone, Copy)]
struct TimeAxis<'a> {
    clock: &'a TempoMap,
    first_seconds: f64,
    pixels_per_second: f64,
}

impl<'a> Scale<'a> {
    fn new(left: f32, first: f64, pixels_per_beat: f64, clock: &'a TempoMap) -> Self {
        Self {
            left,
            first,
            pixels_per_beat,
            time: clock.has_tempo_lane().then(|| TimeAxis {
                clock,
                first_seconds: clock.seconds_at(first),
                pixels_per_second: pixels_per_beat * 2.0,
            }),
        }
    }

    fn with_clock(self, clock: &'a TempoMap) -> Self {
        Self {
            time: self.time.map(|axis| TimeAxis { clock, ..axis }),
            ..self
        }
    }

    pub(crate) fn x(self, beat: f64) -> f32 {
        let offset = if let Some(axis) = self.time {
            (axis.clock.seconds_at(beat) - axis.first_seconds) * axis.pixels_per_second
        } else {
            (beat - self.first) * self.pixels_per_beat
        };
        self.left + offset.clamp(-1e7, 1e7) as f32
    }

    pub(crate) fn beat(self, x: f32) -> f64 {
        let offset = f64::from(x - self.left);
        if let Some(axis) = self.time {
            axis.clock
                .beat_at_seconds(axis.first_seconds + offset / axis.pixels_per_second)
        } else {
            self.first + offset / self.pixels_per_beat
        }
    }
}

struct Grid<'a>(GridLines, &'a MeterMap);

// ArrangementView.cs:3642-3643
fn phrase_ink() -> Color32 {
    mix(role("GridBar"), role("TextTertiary"), 0.35)
}

impl Grid<'_> {
    /// A step above the bar line (ArrangementView.cs:3642-3643).
    fn phrase_stroke() -> Stroke {
        Stroke::new(1.0, phrase_ink())
    }

    fn ruler(&self, painter: &Painter, rect: Rect, scale: Scale) {
        // ArrangementView.Controls.cs:201-224
        let tick = role("GridBar");
        for beat in &self.0.subdivisions {
            painter.vline(
                scale.x(*beat),
                egui::Rangef::new(rect.bottom() - 5.0, rect.bottom()),
                Stroke::new(1.0, tick),
            );
        }
        for beat in &self.0.phrases {
            painter.vline(scale.x(*beat), rect.y_range(), Self::phrase_stroke());
        }
        let mut last_label = f32::NEG_INFINITY;
        for (bar, beat) in &self.0.bars {
            let x = scale.x(*beat);
            // The phrase line stands for the bar tick (ArrangementView.Controls.cs:201-202).
            if !self.0.phrases.contains(beat) {
                painter.vline(
                    x,
                    egui::Rangef::new(rect.bottom() - 11.0, rect.bottom()),
                    Stroke::new(1.0, tick),
                );
            }
            if x > last_label + 29.0 && x >= rect.left() {
                painter.text(
                    pos2(x + 5.0, rect.center().y - 2.0),
                    Align2::LEFT_CENTER,
                    bar.to_string(),
                    numeric(11.0),
                    role("TextSecondary"),
                );
                last_label = x;
            }
        }
    }

    fn lines(&self, painter: &Painter, rect: Rect, scale: Scale) {
        let grid = themed(GRID);
        let canvas = themed(CANVAS);
        let beat_ink = role_color("GridBeat", mix(canvas, grid, 0.80));
        let subbeat_ink = role_color("GridSubBeat", mix(canvas, grid, 0.55));
        let bar_ink = role_color("GridBar", grid);
        for beat in &self.0.subdivisions {
            let region = self.1.at_beat(*beat);
            // Unmarked bars keep quarter-beat lines even in x/8 (ArrangementView.cs 3859-3877).
            let pulses = if self.1.has_markers() {
                (*beat - region.start_beat) * f64::from(region.marker.denominator) / 4.0
            } else {
                *beat
            };
            let color = if (pulses - pulses.round()).abs() < 1e-6 {
                beat_ink
            } else {
                subbeat_ink
            };
            painter.vline(scale.x(*beat), rect.y_range(), Stroke::new(1.0, color));
        }
        for (_, beat) in &self.0.bars {
            if !self.0.phrases.contains(beat) {
                painter.vline(scale.x(*beat), rect.y_range(), Stroke::new(1.0, bar_ink));
            }
        }
        for beat in &self.0.accents {
            painter.vline(scale.x(*beat), rect.y_range(), Stroke::new(2.0, bar_ink));
        }
        for beat in &self.0.phrases {
            painter.vline(scale.x(*beat), rect.y_range(), Self::phrase_stroke());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_pass_audio_shows_each_partial_loop_with_its_trim_direction_and_gain() {
        let ctx = egui::Context::default();
        crate::theme::apply_appearance(
            &ctx,
            false,
            Appearance {
                waveform_style: WaveformStyle::Solid,
                ..Default::default()
            },
        );
        let mut assets = Assets::empty(false);
        let frames = [
            [[-1., 1.]; 200],
            [[-0.25, 0.25]; 200],
            [[-0.75, 0.75]; 200],
            [[-1., 1.]; 200],
        ]
        .concat();
        let wave = crate::song::Waveform::from_frames(48_000, &frames);
        assets
            .waveforms
            .insert("pulse.wav".into(), Ok(std::sync::Arc::new(wave)));
        let draw = |gain: f64, velocity: f32, reverse: bool, looping: bool, warped: bool| {
            let doc = ndms_project::ProjectDocument::new().with_manifest(serde_json::json!({
                "formatVersion":39,"sceneCount":1,
                "tracks":[{"type":0,"sessionSlots":[{"scene":0,"name":"Signal","lengthBeats":4,"loop":looping,
                    "audio":{"sample":"pulse.wav","sourceOffsetFrames":200,"lengthFrames":400,"gain":gain,"reversed":reverse,
                        "warpEnabled": i32::from(warped),"warpBeats":4,"warpPlayStart":2,"warpPlayEnd":4,
                        "warpMarkers":[{"src":200,"beat":0},{"src":400,"beat":2},{"src":600,"beat":4}]}
                }]}]
            })).unwrap();
            let session = ProjectSession::new(doc);
            let song = Song::read(&session, &assets);
            let previews = [crate::record::SessionClipPreview {
                track: session.track_id(0).unwrap(),
                scene: 0,
                span: ndms_recording::SessionSpan {
                    start_beat: 0.,
                    end_beat: 4.,
                    phase: 2.,
                    gain: velocity,
                },
            }];
            let mut arrangement = Arrangement {
                pixels_per_beat: 80.,
                ..Default::default()
            };
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(940., 360.))),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        arrangement.show(
                            ui,
                            &session,
                            &song,
                            &assets,
                            ArrangementTransport {
                                session_recording: &previews,
                                ..(0., true).into()
                            },
                            add_track::TrackMenu {
                                language: crate::settings::Language::English,
                                recent: &[],
                            },
                            &crate::mixer::CueOutput::Disabled,
                        );
                    });
                },
            );
            output
                .shapes
                .iter()
                .filter_map(|title| {
                    if !matches!(&title.shape, Shape::Text(t) if t.galley.text() == "Signal") {
                        return None;
                    }
                    let area = title.clip_rect;
                    let height = output
                        .shapes
                        .iter()
                        .filter_map(|shape| {
                            let Shape::Mesh(mesh) = &shape.shape else {
                                return None;
                            };
                            if !area.contains_rect(shape.clip_rect)
                                || shape.clip_rect.width() < area.width() * 0.8
                            {
                                return None;
                            }
                            Some(mesh.calc_bounds().height())
                        })
                        .fold(0., f32::max);
                    assert!(height > 1., "Missing waveform in {area:?}");
                    Some(height)
                })
                .collect::<Vec<_>>()
        };
        let forward = draw(1., 1., false, true, false);
        assert_eq!(forward.len(), 2);
        assert_eq!(draw(1., 1., false, true, true), [forward[0], forward[0]]);
        assert!((forward[0] / forward[1] - 3.).abs() < 0.1, "{forward:?}");
        assert_eq!(draw(1., 1., true, true, false), [forward[1], forward[0]]);
        assert_eq!(draw(1., 1., false, false, false), [forward[0]]);
        for heights in [
            draw(0.5, 1., false, true, false),
            draw(1., 0.5, false, true, false),
        ] {
            assert_eq!(heights.len(), 2);
            for (actual, original) in heights.iter().zip(&forward) {
                assert!((actual * 2. - original).abs() < 0.1);
            }
        }
    }

    #[test]
    fn extending_a_reversed_clip_to_song_start_keeps_its_right_edge() {
        let doc = ndms_project::ProjectDocument::new();
        let mut manifest = doc.manifest().clone();
        manifest["tracks"] = serde_json::json!([{"type": 0, "audioClips": [{
            "startBeat": 0.6 / 24_000.0, "sourceOffsetFrames": 800,
            "lengthFrames": 1_000, "reversed": true, "sample": "samples/source.wav"
        }]}]);
        let session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
        let mut assets = Assets::empty(false);
        let audio = ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.0; 2]; 4_000],
        };
        let wave = crate::song::Waveform::from_audio(audio);
        assets
            .waveforms
            .insert("samples/source.wav".into(), Ok(std::sync::Arc::new(wave)));
        let song = Song::read(&session, &assets);
        let track = &song.tracks[0];
        let clip = &track.clips[0];
        let id = clip_id(&session, track, 0).unwrap();
        let trim = trim_clip(
            ClipTarget {
                id,
                index: 0,
                track,
                clip,
                partner: false,
            },
            0.0,
            TrimEdge::Start,
            &song,
            &assets,
            clip_document(&session, track, 0),
        )
        .unwrap();
        // Nota rounds the new length and pins the source at the right edge
        // (ClipArrangementOps.cpp:614-720): 1000.6 frames play as 1001.
        assert!(trim.start.abs() < 1e-9);
        assert!((trim.end - 1_001.0 / 24_000.0).abs() < 1e-9);
        let Command::SetAudioClipTrim {
            clip,
            source_offset_frames,
            length_frames,
        } = trim.commands[0]
        else {
            panic!("{:?}", trim.commands);
        };
        assert_eq!((clip, length_frames), (id, 1_001));
        assert!((source_offset_frames - 799.6).abs() < 1e-6);
    }

    fn linked_fixture() -> (ProjectSession, egui::Context) {
        let doc = ndms_project::ProjectDocument::new();
        let mut manifest = doc.manifest().clone();
        let notes = serde_json::json!([{"pitch":60,"start":0.5,"length":0.5,"velocity":0.8}]);
        manifest["tracks"] = serde_json::json!([
            {"type":1,"midiClips":[
                {"startBeat":0,"lengthBeats":6,"clipSourceId":8,
                 "loop":{"begin":0,"end":2,"offset":0},"notes":notes},
                {"startBeat":8,"lengthBeats":4,"clipSourceId":8,
                 "loop":{"begin":0,"end":2,"offset":0},"notes":notes}
            ]},
            {"type":1,"midiClips":[]}
        ]);
        (
            ProjectSession::new(doc.with_manifest(manifest).unwrap()),
            egui::Context::default(),
        )
    }

    #[test]
    fn copied_clip_pastes_after_source_deletion_at_the_selected_track_and_playhead() {
        let (mut session, ctx) = linked_fixture();
        let assets = Assets::load(session.document(), &ctx);
        let song = Song::read(&session, &assets);
        let from = song.tracks[0].id;
        let to = song.tracks[1].id;
        let mut arrangement = Arrangement {
            selection: Some(Selection {
                track: from,
                clip: Some(0),
            }),
            ..Default::default()
        };
        let cut = arrangement
            .clipboard_commands(&session, &song, 0.0, ClipClipboardAction::Cut)
            .unwrap();
        session.apply(session.stamp(), &cut).unwrap();
        let remaining = Song::read(&session, &assets);
        assert_eq!(remaining.tracks[0].clips.len(), 1);
        arrangement.select(to);
        let paste = arrangement
            .clipboard_commands(&session, &remaining, 4.2, ClipClipboardAction::Paste)
            .unwrap();
        session.apply(session.stamp(), &paste).unwrap();
        let copied = &session.document().manifest()["tracks"][1]["midiClips"][0];
        // The keys paste at the playhead itself (ArrangementView.cs 1477).
        assert_eq!(copied["startBeat"], 4.2);
        assert_eq!(copied["notes"][0]["pitch"], 60);
        assert_eq!(copied["loop"]["end"].as_f64(), Some(2.0));
        assert!(copied["clipSourceId"].is_null());
        session.undo(session.stamp()).unwrap();
        assert!(array_of_clips(&session, 1).is_empty());
    }

    #[test]
    fn selecting_a_repeat_for_individualization_keeps_other_repeats_linked() {
        let (mut session, ctx) = linked_fixture();
        let assets = Assets::load(session.document(), &ctx);
        let song = Song::read(&session, &assets);
        let track = song.tracks[0].id;
        let first = clip_id(&session, &song.tracks[0], 0).unwrap();
        let note = session.note_id(first, 0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::SetNotePitch { note, pitch: 62 }],
            )
            .unwrap();
        assert_eq!(array_of_clips(&session, 0)[1]["notes"][0]["pitch"], 62);
        let mut arrangement = Arrangement {
            selection: Some(Selection {
                track,
                clip: Some(0),
            }),
            selected_clip: Some(first),
            pending_unique: Some((track, 3.0, 6.0, session.stamp())),
            ..Default::default()
        };
        session
            .apply(
                session.stamp(),
                &[Command::MakeMidiLoopOccurrenceUnique {
                    clip: first,
                    at_beat: 3.0,
                }],
            )
            .unwrap();
        arrangement.sync_selection(&session, &Song::read(&session, &assets));
        assert_eq!(
            arrangement.selection,
            Some(Selection {
                track,
                clip: Some(1)
            })
        );
        let independent = session.clip_id(track, ClipKind::Midi, 1).unwrap();
        let note = session.note_id(independent, 0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::SetNotePitch { note, pitch: 65 }],
            )
            .unwrap();
        let clips = array_of_clips(&session, 0);
        assert_eq!(clips[1]["startBeat"], 2.0);
        assert_eq!(clips[1]["notes"][0]["pitch"], 65);
        for index in [0, 2, 3] {
            assert_eq!(clips[index]["notes"][0]["pitch"], 62);
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(array_of_clips(&session, 0)[1]["notes"][0]["pitch"], 62);
    }

    fn array_of_clips(session: &ProjectSession, track: usize) -> &[Value] {
        crate::song::array(&session.document().manifest()["tracks"][track]["midiClips"])
    }

    fn groups_fixture() -> (ProjectSession, egui::Context) {
        let doc = ndms_project::ProjectDocument::new();
        let mut manifest = doc.manifest().clone();
        manifest["tracks"] = serde_json::json!([
            {"type":3, "editLink":true},
            {"type":3, "groupId":0, "editLink":true},
            {"type":1, "groupId":1, "midiClips":[{"startBeat":2,"lengthBeats":2,"notes":[]}]},
            {"type":1, "groupId":0, "midiClips":[{"startBeat":2,"lengthBeats":2,"notes":[]}]},
            {"type":1, "midiClips":[{"startBeat":2,"lengthBeats":2,"notes":[]}]}
        ]);
        (
            ProjectSession::new(doc.with_manifest(manifest).unwrap()),
            egui::Context::default(),
        )
    }

    #[test]
    fn f0383_hidden_linked_lane_keeps_its_clips_and_never_targets_a_group() {
        let (original, ctx) = groups_fixture();
        let mut manifest = original.document().manifest().clone();
        manifest["tracks"][2]["midiClips"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({"startBeat":6,"lengthBeats":2,"name":"Keep","notes":[]}));
        let mut session = ProjectSession::new(original.document().with_manifest(manifest).unwrap());
        let song = Song::read(&session, &Assets::load(session.document(), &ctx));
        let mut outline = Outline::new(&session, &song);
        outline.apply_folds(&song, &[song.tracks[1].id].into());
        let scope = linked_targets(&session, &song, &song.tracks[3], 0, false);
        assert_eq!(scope.len(), 2);
        let before = session.document().manifest().clone();
        assert!(copy_drag::targets(&song, &outline, &scope, 4., 0).is_none());
        assert!(copy_drag::targets(&song, &outline, &scope, 2., 1).is_none());
        assert!(move_targets(&song, &outline, &scope, 4., 0, &session, |_, _, _, _| {}).is_empty());
        let copies = copy_drag::targets(&song, &outline, &scope, 2., 0).unwrap();
        assert_eq!((copies[1].row, copies[1].track), (None, song.tracks[2].id));
        let mut preview = Vec::new();
        let moves = move_targets(&song, &outline, &scope, 2., 0, &session, |_, row, _, _| {
            preview.push(row)
        });
        assert_eq!(preview, [2]);
        session.apply(session.stamp(), &moves).unwrap();
        assert!(array_of_clips(&session, 1).is_empty());
        assert_eq!(array_of_clips(&session, 2).len(), 2);
        assert!(
            array_of_clips(&session, 2)
                .iter()
                .any(|c| c["startBeat"] == 4.)
        );
        assert!(array_of_clips(&session, 2).contains(&before["tracks"][2]["midiClips"][1]));
        assert_eq!(array_of_clips(&session, 3)[0]["startBeat"], 4.);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }

    #[test]
    fn copy_targets_shift_link_partners_as_a_group_and_clamp_the_earliest_start() {
        let (session, ctx) = groups_fixture();
        let assets = Assets::load(session.document(), &ctx);
        let song = Song::read(&session, &assets);
        let outline = Outline::new(&session, &song);
        let scope = linked_targets(&session, &song, &song.tracks[2], 0, false);
        assert!(copy_drag::targets(&song, &outline, &scope, 4., 2).is_none());
        let copies = copy_drag::targets(&song, &outline, &scope, -8., 1).unwrap();
        assert_eq!(
            copies
                .iter()
                .map(|item| (item.row, item.start))
                .collect::<Vec<_>>(),
            [(Some(3), 0.), (Some(4), 0.)]
        );
    }

    #[test]
    fn f0357_link_partners_follow_time_but_keep_their_lanes_unless_selected() {
        let (mut session, ctx) = groups_fixture();
        let assets = Assets::load(session.document(), &ctx);
        let song = Song::read(&session, &assets);
        let outline = Outline::new(&session, &song);
        let mut selection = Arrangement {
            selection: Some(Selection {
                track: song.tracks[2].id,
                clip: Some(0),
            }),
            ..Default::default()
        };
        let scope = selection.selected_scope(&session, &song);
        let before = session.document().manifest().clone();
        let mut preview = Vec::new();
        let moves = move_targets(
            &song,
            &outline,
            &scope,
            1.,
            2,
            &session,
            |_, row, start, end| preview.push((row, start, end)),
        );
        assert_eq!(preview, [(4, 3., 5.), (3, 3., 5.)]);
        session.apply(session.stamp(), &moves).unwrap();
        assert!(array_of_clips(&session, 2).is_empty());
        assert_eq!(array_of_clips(&session, 3)[0]["startBeat"], 3.0);
        assert!(
            array_of_clips(&session, 4)
                .iter()
                .any(|clip| clip["startBeat"] == 3.0)
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);

        selection.additional.push((scope[1].id, false));
        let both = selection.selected_scope(&session, &song);
        // The last explicitly selected clip would land outside the arrangement.
        let moves = move_targets(&song, &outline, &both, 1., 2, &session, |_, _, _, _| {});
        session.apply(session.stamp(), &moves).unwrap();
        for t in [2, 3] {
            assert_eq!(array_of_clips(&session, t)[0]["startBeat"], 3.0);
        }
        assert_eq!(
            array_of_clips(&session, 4),
            before["tracks"][4]["midiClips"].as_array().unwrap()
        );
        session.undo(session.stamp()).unwrap();
        let moves = move_targets(&song, &outline, &both, -4., 1, &session, |_, _, _, _| {});
        session.apply(session.stamp(), &moves).unwrap();
        assert!(array_of_clips(&session, 2).is_empty());
        for t in [3, 4] {
            assert!(
                array_of_clips(&session, t)
                    .iter()
                    .any(|clip| clip["startBeat"] == 0.0)
            );
        }
    }

    #[test]
    fn outer_linked_group_moves_matching_clips_in_one_undo_and_alt_can_bypass() {
        let (mut session, ctx) = groups_fixture();
        let assets = Assets::load(session.document(), &ctx);
        let song = Song::read(&session, &assets);
        let track = &song.tracks[2];
        let scope = linked_targets(&session, &song, track, 0, false);
        assert_eq!(
            scope.iter().map(|item| item.track.id).collect::<Vec<_>>(),
            vec![track.id, song.tracks[3].id]
        );
        assert_eq!(linked_targets(&session, &song, track, 0, true).len(), 1);
        let outline = Outline::new(&session, &song);
        assert!(
            move_targets(&song, &outline, &scope, 0.0, -1, &session, |_, _, _, _| {}).is_empty()
        );
        let before = session.document().manifest().clone();
        let commands = move_targets(&song, &outline, &scope, 3.0, 0, &session, |_, _, _, _| {});
        session.apply(session.stamp(), &commands).unwrap();
        for row in [2, 3] {
            assert_eq!(array_of_clips(&session, row)[0]["startBeat"], 5.0);
        }
        assert_eq!(array_of_clips(&session, 4)[0]["startBeat"], 2);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
    }

    #[test]
    fn linked_paste_is_available_for_clip_copy_and_unavailable_for_whole_range_copy() {
        let (session, ctx) = groups_fixture();
        let assets = Assets::load(session.document(), &ctx);
        let song = Song::read(&session, &assets);
        let track = song.tracks[4].id;
        let mut arrangement = Arrangement {
            selection: Some(Selection {
                track,
                clip: Some(0),
            }),
            ..Default::default()
        };
        arrangement
            .clipboard_commands(&session, &song, 0., ClipClipboardAction::Copy)
            .unwrap();
        assert!(arrangement.clipboard_enabled(ClipClipboardAction::PasteLinked));
        assert!(matches!(
            arrangement
                .clipboard_commands(&session, &song, 8., ClipClipboardAction::PasteLinked)
                .unwrap()
                .as_slice(),
            [Command::DuplicateClip { linked: true, .. }]
        ));

        arrangement.time_range = Some(TimeRange {
            rows: vec![4],
            beats: [2., 4.],
            bypass: false,
            stamp: session.stamp(),
        });
        arrangement
            .clipboard_commands(&session, &song, 0., ClipClipboardAction::Copy)
            .unwrap();
        assert!(!arrangement.clipboard_enabled(ClipClipboardAction::PasteLinked));
        assert!(
            arrangement
                .clipboard_commands(&session, &song, 8., ClipClipboardAction::PasteLinked)
                .is_err()
        );
        assert!(matches!(
            arrangement
                .clipboard_commands(&session, &song, 8., ClipClipboardAction::Paste)
                .unwrap()
                .as_slice(),
            [Command::PasteClipRange { .. }]
        ));
    }

    #[test]
    fn grouped_range_cut_keeps_outside_material_and_pastes_both_slices() {
        let (mut session, ctx) = groups_fixture();
        let assets = Assets::load(session.document(), &ctx);
        let song = Song::read(&session, &assets);
        let track = song.tracks[2].id;
        let mut arrangement = Arrangement {
            selection: Some(Selection { track, clip: None }),
            time_range: Some(TimeRange {
                rows: vec![2],
                beats: [2.25, 4.0],
                bypass: false,
                stamp: session.stamp(),
            }),
            ..Default::default()
        };
        let before = session.document().manifest().clone();
        let commands = arrangement
            .clipboard_commands(&session, &song, 0.0, ClipClipboardAction::Copy)
            .unwrap();
        assert!(commands.is_empty());
        assert_eq!(session.document().manifest(), &before);
        assert!(!arrangement.clipboard_enabled(ClipClipboardAction::PasteLinked));
        let commands = arrangement
            .clipboard_commands(&session, &song, 0.0, ClipClipboardAction::Cut)
            .unwrap();
        session.apply(session.stamp(), &commands).unwrap();
        for row in [2, 3] {
            let [clip] = array_of_clips(&session, row) else {
                panic!("expected one remainder")
            };
            assert_eq!(clip["startBeat"], 2);
            assert_eq!(clip["lengthBeats"], 0.25);
        }
        assert_eq!(
            array_of_clips(&session, 4)[0],
            before["tracks"][4]["midiClips"][0]
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        assert!(!session.can_undo());
        // The last track takes the slice that fits (ClipClipboardOps.cpp 547-585).
        arrangement.select(song.tracks[4].id);
        let commands = arrangement
            .clipboard_commands(&session, &song, 6.0, ClipClipboardAction::Paste)
            .unwrap();
        let [Command::PasteClipRange { clips, .. }] = &commands[..] else {
            panic!("{commands:?}");
        };
        assert_eq!((clips.len(), clips[0].0), (1, song.tracks[4].id));
        arrangement.select(track);
        let commands = arrangement
            .clipboard_commands(&session, &song, 6.0, ClipClipboardAction::Paste)
            .unwrap();
        session.apply(session.stamp(), &commands).unwrap();
        for row in [2, 3] {
            let clip = &array_of_clips(&session, row)[1];
            assert_eq!(clip["startBeat"], 6.0);
            assert_eq!(clip["lengthBeats"], 1.75);
        }
        session.undo(session.stamp()).unwrap();
        assert!(array_of_clips(&session, 2).len() == 1 && array_of_clips(&session, 3).len() == 1);
    }

    #[test]
    fn snaps_to_the_rendered_subdivision_across_a_meter_change() {
        let meter = ndms_transport::MeterMap::new(&[
            ndms_transport::MeterMarker::new(0, 7, 8),
            ndms_transport::MeterMarker::new(1, 3, 4),
        ])
        .unwrap();
        let grid = EditGrid {
            meter: &meter,
            settings: GridSettings::default(),
            zoom: 32.0,
            bar: 3.5,
        };
        assert_eq!(grid.snap(3.46), 3.5);
        assert_eq!(grid.snap(3.55), 3.5);
        assert_eq!(grid.snap(3.99), 4.0);
        assert_eq!(grid.snap(4.01), 4.0);
        assert_eq!(grid.nudge(3.5, -1.0), 3.0);
        assert_eq!(grid.nudge(3.5, 1.0), 4.0);
        let drawn = grid.lines(2.5, 5.5, PhraseBars::Off);
        for beat in [3.46, 3.55, 3.99, 4.01] {
            let actual = grid.snap(beat);
            assert!(
                drawn.bars.iter().any(|&(_, bar)| bar == actual)
                    || drawn.subdivisions.contains(&actual)
            );
        }
    }

    #[test]
    fn f0268_the_arrangement_zooms_out_to_four_pixels_a_beat() {
        let mut arrangement = Arrangement::default();
        arrangement.zoom_at(1e-6, 0.0);
        assert_eq!(arrangement.pixels_per_beat, 4.0);
        arrangement.fit(100_000.0, 800.0);
        assert_eq!(arrangement.pixels_per_beat, 4.0);
    }

    #[test]
    fn f0268_the_meter_at_the_playhead_picks_one_step_for_every_region() {
        use crate::settings::Shortcut;
        use ndms_transport::{MeterMap, MeterMarker};
        let (mut session, ctx) = linked_fixture();
        let assets = Assets::load(session.document(), &ctx);
        let mut song = Song::read(&session, &assets);
        song.meter =
            MeterMap::new(&[MeterMarker::new(0, 4, 4), MeterMarker::new(4, 1, 4)]).unwrap();
        song.bars = song.meter.screen_bars();
        let mut arrangement = Arrangement {
            pixels_per_beat: 8.0,
            ..Arrangement::default()
        };
        // At 8 px per beat Auto picks 1/2 from a 4/4 bar and two bars from a 1/4 bar.
        for (playhead, snapped, bars) in
            [(0.0, 6.0, vec![0.0, 4.0, 8.0]), (16.0, 8.0, vec![0.0, 8.0])]
        {
            arrangement.playhead = playhead;
            assert_eq!(arrangement.snap_beat(&song, 5.2), snapped, "{playhead}");
            let lines = arrangement
                .edit_grid(&song)
                .lines(0.0, 11.0, PhraseBars::Off);
            assert_eq!(
                lines.bars.iter().map(|&(_, beat)| beat).collect::<Vec<_>>(),
                bars,
                "{playhead}"
            );
        }

        // One fixed bar moves a clip by the bar at the playhead, not the bar under the clip.
        for id in [
            Shortcut::GridAdaptive,
            Shortcut::GridWider,
            Shortcut::GridWider,
        ] {
            arrangement.grid_settings.apply(id);
        }
        let before = session.document().manifest().clone();
        for (playhead, start) in [(0.0, 12.0), (16.0, 9.0)] {
            arrangement.playhead = playhead;
            arrangement.selection = Some(Selection {
                track: song.tracks[0].id,
                clip: Some(1),
            });
            let commands = arrangement
                .edit_selection(
                    &session,
                    &song,
                    playhead,
                    ClipEdit::Nudge {
                        right: true,
                        fine: false,
                    },
                )
                .unwrap();
            session.apply(session.stamp(), &commands).unwrap();
            assert_eq!(
                session.document().manifest()["tracks"][0]["midiClips"][1]["startBeat"],
                start
            );
            session.undo(session.stamp()).unwrap();
            assert_eq!(session.document().manifest(), &before);
        }

        // Without markers a 6/8 bar counts six beats, so one fixed bar is six beats too.
        song.meter = MeterMap::from_manifest(&serde_json::json!({
            "transport": {"timeSigNumerator": 6, "timeSigDenominator": 8}
        }))
        .unwrap();
        song.bars = song.meter.screen_bars();
        assert_eq!(arrangement.edit_grid(&song).step(), 6.0);
        assert_eq!(arrangement.snap_beat(&song, 4.0), 6.0);
    }

    #[test]
    fn drag_uses_nearby_clip_edges_when_closer_than_the_grid_but_alt_is_free() {
        let (session, ctx) = linked_fixture();
        let assets = Assets::load(session.document(), &ctx);
        let song = Song::read(&session, &assets);
        let mut arrangement = Arrangement {
            pixels_per_beat: 16.0,
            drag_edges: vec![1.3, 1.45, 8.31],
            ..Arrangement::default()
        };
        assert_eq!(arrangement.snap_drag(&song, 1.36, false), 1.3);
        assert_eq!(arrangement.snap_drag(&song, 1.44, false), 1.45);
        assert_eq!(arrangement.snap_drag(&song, 1.36, true), 1.36);
        assert_eq!(arrangement.snap_drag(&song, 1.85, false), 2.0);
        arrangement.grid_settings.snap = false;
        assert_eq!(arrangement.snap_drag(&song, 1.36, false), 1.36);
    }

    #[test]
    fn phrase_line_paints_the_ruler_and_lane_at_the_same_project_bar() {
        let ctx = egui::Context::default();
        let meter = ndms_transport::MeterMap::new(&[
            ndms_transport::MeterMarker::new(0, 4, 4),
            ndms_transport::MeterMarker::new(2, 7, 8),
        ])
        .unwrap();
        let model = EditGrid {
            meter: &meter,
            settings: GridSettings::default(),
            zoom: 32.0,
            bar: 4.0,
        };
        let scale = Scale {
            left: 30.0,
            first: 12.0,
            pixels_per_beat: 32.0,
            time: None,
        };
        let grid = Grid(model.lines(12.0, 20.0, PhraseBars::Four), &meter);
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            let painter = ctx.layer_painter(egui::LayerId::background());
            grid.ruler(
                &painter,
                Rect::from_min_max(pos2(30.0, 0.0), pos2(286.0, 20.0)),
                scale,
            );
            grid.lines(
                &painter,
                Rect::from_min_max(pos2(30.0, 20.0), pos2(286.0, 100.0)),
                scale,
            );
        });
        // ArrangementView.cs:3642-3643, 3872-3876 and ArrangementView.Controls.cs:201-202: one
        // pixel of the bar colour moved towards the third text colour, in place of the bar line.
        let at_phrase: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::LineSegment { points, stroke } if points[0].x == 126.0 => {
                    Some((points[0].y, points[1].y, stroke.width, stroke.color))
                }
                _ => None,
            })
            .collect();
        let line = phrase_ink();
        assert_eq!(
            at_phrase,
            [(0.0, 20.0, 1.0, line), (20.0, 100.0, 1.0, line)]
        );
    }

    #[test]
    fn loop_preview_respects_source_phase_and_last_partial_repeat() {
        let loop_region = ndms_session::ClipLoop {
            begin: 2.0,
            end: 4.0,
            offset: 0.5,
            duration: None,
        };
        let parts: Vec<_> = occurrences(Some(loop_region), 4.0, 0.0, 4.0)
            .map(|part| (part.offset, part.begin, part.end))
            .collect();
        assert_eq!(parts, [(0.0, 2.5, 4.0), (1.5, 2.0, 4.0), (3.5, 2.0, 2.5)]);
    }

    #[test]
    fn playing_arrangement_zoom_keeps_the_pointer_beat_and_selected_clip() {
        let (session, ctx) = linked_fixture();
        crate::theme::install(&ctx);
        let assets = Assets::load(session.document(), &ctx);
        let song = Song::read(&session, &assets);
        let track = &song.tracks[0];
        let selection = Selection {
            track: track.id,
            clip: Some(0),
        };
        let mut arrangement = Arrangement {
            selection: Some(selection),
            selected_clip: clip_id(&session, track, 0),
            follow: true,
            ..Default::default()
        };
        let pointer = pos2(360.0, 110.0);
        let mut anchor = 0.0;
        let mut frame = |events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(940.0, 360.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let offset =
                            f64::from(pointer.x - ui.available_rect_before_wrap().left() - HEADER);
                        if anchor == 0.0 {
                            anchor = arrangement.first_beat + offset / arrangement.pixels_per_beat;
                        }
                        assert!(
                            arrangement
                                .show(
                                    ui,
                                    &session,
                                    &song,
                                    &assets,
                                    (2.0, true),
                                    crate::arrangement::add_track::TrackMenu {
                                        language: crate::settings::Language::English,
                                        recent: &[],
                                    },
                                    &crate::mixer::CueOutput::Disabled,
                                )
                                .commands
                                .is_empty()
                        );
                        let after = arrangement.first_beat + offset / arrangement.pixels_per_beat;
                        assert!((after - anchor).abs() < 1e-9);
                        assert_eq!(arrangement.selection, Some(selection));
                    });
                },
            );
        };
        frame(Vec::new());
        frame(vec![
            egui::Event::PointerMoved(pointer),
            egui::Event::Zoom(1.6),
        ]);
        assert!(arrangement.pixels_per_beat > Arrangement::default().pixels_per_beat);
    }

    #[test]
    fn zoom_keeps_the_beat_under_the_pointer() {
        let mut arrangement = Arrangement {
            first_beat: 16.0,
            ..Arrangement::default()
        };
        let pixel = 280.0;
        let beat = arrangement.first_beat + pixel / arrangement.pixels_per_beat;
        arrangement.zoom_at(2.0, pixel);
        assert_eq!(
            arrangement.first_beat + pixel / arrangement.pixels_per_beat,
            beat
        );
        arrangement.zoom_at(f64::MAX, pixel);
        assert_eq!(arrangement.pixels_per_beat, MAX_ZOOM);
    }
}

#[cfg(test)]
mod consolidation_tests;
#[cfg(test)]
mod edge_tests;

#[cfg(test)]
mod timeline_input_tests;

#[cfg(test)]
mod automation_jump_tests;

#[cfg(test)]
mod clip_sample_tests;
