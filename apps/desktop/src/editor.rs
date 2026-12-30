// SPDX-License-Identifier: AGPL-3.0-only
// Piano-roll selection and follow behavior adapt Nota PianoRollView.cs and PianoRollView.Follow.cs.
// Copyright (c) 2026 Nota DAW Team and contributors.

pub(crate) mod adsr_panel;
pub(crate) mod articulation;
pub(crate) mod audio_tools;
pub(crate) use audio_tools::{EnvelopeCommand, EnvelopeContext, EnvelopeTarget};
pub(crate) mod audio_view;
mod audition;
mod clip_set;
mod expand;
mod field;
mod fold;
mod lanes;
mod note_handles;
mod note_menu;
mod overwrite;
mod pattern;
mod pitch_expression;
mod placing;
mod playhead;
mod scale;
mod side_panel;
mod stretch;
mod tools;
mod velocity;
mod velocity_wheel;
pub(crate) mod warp;

use crate::settings::loc;
use crate::settings::{
    Translation,
    editor_keys::{self, Scope},
};
use std::collections::BTreeSet;

use clip_set::{ClipSet, MultiClip};
use fold::{FoldPads, PitchRows, black_key};
pub(crate) use lanes::controller::Preferences as ControllerLanePreferences;
pub(crate) use lanes::range_move::TempoRange;
pub(crate) use lanes::rows::{ArrangementLanes, LaneKind, LearnTarget};
use side_panel::Section;
pub(crate) use side_panel::{Preferences as ClipPanelPreferences, Side as ClipPanelSide};
pub(crate) use tools::Options as ToolOptions;

use eframe::egui::{
    self, Align2, Context, DragValue, Key, Modifiers, Pos2, Rect, Sense, Stroke, StrokeKind, Ui,
    WidgetInfo, WidgetType, pos2, vec2,
};
use ndms_project::MidiNoteGeometry;
use ndms_session::{ClipAdsr, ClipId, ClipLoop, Command, NoteId, ProjectSession, Stamp, TrackId};
use serde_json::Value;

use crate::arrangement::{
    Arrangement, Selection, audio_split_supported, clip_document, clip_id, midi_loop,
};
use crate::edit_grid::{
    EditGrid, GridScale, GridSettings, GridTarget, PhraseBars, project_bar, project_bars,
};
use crate::song::{Assets, Clip, ClipContent, Note, Song, Track, array};
use crate::theme::{color as themed, *};
use ndms_transport::MeterMap;

const MIN_ZOOM: f64 = 6.0;
const MAX_ZOOM: f64 = 524_288.0;
const PIANO_GUTTER: f32 = 44.0;
const PITCH_ROW: f32 = 13.0;
const MIN_PITCH_ROW: f32 = 6.0;
const MAX_PITCH_ROW: f32 = 36.0;
const MIN_FULL_LABEL_ROW: f32 = 10.0;
const TIME_HEADER: f32 = 18.0;
/// The height of the note rows that the lanes leave free.
const NOTES_ROOM: f32 = 64.0;
/// A waveform starts below its ruler and the strip of its warp markers
/// (AudioClipEditorView.cs:798).
const WAVE_TOP: f32 = TIME_HEADER + 22.0;
const MIN_LENGTH: f64 = 1.0 / 128.0;
const DUPLICATE_OVERLAP: &str = "The duplicate would overlap a note at the same pitch.";
const DUPLICATE_OUTSIDE: &str = "The duplicate would extend past the MIDI clip.";
const DUPLICATE_STALE: &str = "The note selection changed. Select the notes and try again.";
const DUPLICATE_UNCONFIRMED: &str = "The duplicate could not be confirmed. Try again.";

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Clip,
    Pattern,
    Expression,
    Automation,
}

pub(crate) struct EditorTransport<'a> {
    pub(crate) beat: f64,
    pub(crate) arrangement: Option<&'a mut Arrangement>,
    pub(crate) recording: Option<&'a crate::record::live_midi::MidiTake>,
}

impl From<f64> for EditorTransport<'_> {
    fn from(beat: f64) -> Self {
        Self {
            beat,
            arrangement: None,
            recording: None,
        }
    }
}

pub(crate) type SessionSlot<'a> = (TrackId, usize, &'a Clip, &'a Value);

pub(crate) enum DetachedClip<'a> {
    Arrangement(Option<Selection>),
    Session(Option<(SessionSlot<'a>, Option<f64>)>),
}

pub(crate) struct DetachedDevices<'a> {
    pub(crate) shown: &'a mut bool,
    pub(crate) label: &'a str,
    pub(crate) can_toggle: bool,
    /// The height of the chain below the clip.
    pub(crate) height: f32,
}

#[cfg(test)]
impl Editor {
    /// Shows the rows from this key down.
    pub(crate) fn scroll_to_key(&mut self, high: u8) {
        self.high = high;
        self.pitch_fraction = 0.0;
    }

    /// With the lanes folded, for a test that needs their room for its notes.
    fn folded() -> Self {
        let mut editor = Self::default();
        editor.controller_lanes.collapsed = true;
        editor
    }
}

#[derive(Default)]
pub(crate) struct Editor {
    target: Option<ClipId>,
    note: Option<NoteId>,
    selected_notes: BTreeSet<NoteId>,
    placement: overwrite::Placement,
    note_index: usize,
    note_copy: Option<PendingNoteCopy>,
    duplicate_feedback: Option<&'static str>,
    note_press: Option<(Stamp, Modifiers)>,
    held: Option<placing::Held>,
    empty_click: Option<(Stamp, Pos2, f64)>,
    drag: Option<NoteDrag>,
    multi_clip: MultiClip,
    first: f64,
    clip_views: std::collections::BTreeMap<ClipId, RollView>,
    anchor: f64,
    high: u8,
    pitch_fraction: f32,
    pitch_row: Option<f32>,
    key_zoom: Option<KeyZoom>,
    audition: Option<audition::Audition>,
    roll_sound: Option<(usize, u8, f32)>,
    touched: Option<NoteId>,
    draw_defaults: Option<(f64, f64)>,
    just_drawn: Option<NoteId>,
    scrub: Option<(Stamp, playhead::Scrub)>,
    seek: Option<f64>,
    velocity: velocity::Lane,
    velocity_wheel: Option<velocity_wheel::VelocityWheel>,
    velocity_wheel_reversed: bool,
    zoom: f64,
    follow_end: f64,
    follow_origin: Option<f64>,
    pub(crate) grid_settings: GridSettings,
    pub(crate) grid_scale: Option<GridScale>,
    pub(crate) roll_grid_id: Option<egui::Id>,
    scale: scale::Scale,
    note_clipboard: tools::note_actions::Clipboard,
    note_menu: Option<(Stamp, NoteId, f64)>,
    pattern: pattern::Pattern,
    pattern_playing: bool,
    pitch_expression: pitch_expression::Controls,
    floating: bool,
    pub(crate) pressed_pitches: u128,
    pub(crate) language: crate::settings::Language,
    pub(crate) single_click_adds_note: bool,
    pub(crate) label_all_notes: bool,
    pub(crate) show_time: bool,
    /// The transport's beat. A Session slot plays elsewhere, but at the tempo here.
    pub(crate) playhead: f64,
    page: Page,
    pub(crate) dock_tabs: bool,
    lanes: lanes::Lanes,
    pub(crate) controller_lanes: ControllerLanePreferences,
    pub(crate) clip_panel_side: ClipPanelSide,
    pub(crate) clip_panel: ClipPanelPreferences,
    fold_pads: FoldPads,
    warp_drag: Option<warp::MarkerDrag>,
    warp_detector: warp::Detector,
    audio_tools: audio_tools::AudioTools,
    /// The envelopes of a MIDI clip, drawn over its notes.
    roll_envelopes: audio_tools::AudioTools,
    adsr_drag: Option<audio_view::AdsrDrag>,
    adsr_value_preview: Option<(ClipId, Stamp, ClipAdsr)>,
    tools: tools::Tools,
    pub(crate) tool_clips: Vec<(ClipId, Selection)>,
    reference_clips: Vec<(ClipId, Selection)>,
    clip_mode_target: Option<ClipId>,
    generation: Option<u64>,
    palette_transform: Option<(Stamp, ClipId, &'static str)>,
    fit_notes: Option<(Stamp, ClipId)>,
}

struct RollView {
    first: f64,
    zoom: f64,
    high: u8,
    fraction: f32,
    row: Option<f32>,
}

struct KeyZoom {
    press_y: f32,
    pitch_row: f32,
    anchor_row: f32,
    dragging: bool,
}

#[derive(Clone, Copy)]
struct SelectedClip<'a> {
    session_slot: Option<usize>,
    id: ClipId,
    clip: &'a Clip,
    track: &'a Track,
    track_data: &'a Value,
    data: &'a Value,
    song: &'a Song,
    session: &'a ProjectSession,
}

impl<'a> SelectedClip<'a> {
    fn resolve(session: &'a ProjectSession, song: &'a Song, selection: Selection) -> Option<Self> {
        let track = song.track(selection.track)?;
        let index = selection.clip?;
        Some(Self {
            session_slot: None,
            id: clip_id(session, track, index)?,
            clip: track.clips.get(index)?,
            track,
            track_data: &session.document().manifest()["tracks"][track.number - 1],
            data: clip_document(session, track, index),
            song,
            session,
        })
    }

    fn slot(
        session: &'a ProjectSession,
        song: &'a Song,
        (track, scene, clip, row): (TrackId, usize, &'a Clip, &'a Value),
    ) -> Option<Self> {
        let track = song.track(track)?;
        Some(Self {
            session_slot: Some(scene),
            id: session.session_clip_id(track.id, scene)?,
            clip,
            track,
            track_data: &session.document().manifest()["tracks"][track.number - 1],
            data: match clip.content {
                ClipContent::Midi(_) => row,
                ClipContent::Audio { .. } => &row["audio"],
            },
            song,
            session,
        })
    }
}

/// The MIDI clip that a piano roll command changes.
#[derive(Clone, Copy)]
pub(crate) enum RollClip {
    Arrangement(Selection),
    Session(TrackId, usize),
}

impl From<Selection> for RollClip {
    fn from(selection: Selection) -> Self {
        Self::Arrangement(selection)
    }
}

impl RollClip {
    pub(crate) fn id(self, session: &ProjectSession, song: &Song) -> Option<ClipId> {
        match self {
            Self::Arrangement(selection) => Editor::palette_target(session, song, Some(selection)),
            Self::Session(track, scene) => crate::studio::slot_audio(session, track, scene)
                .is_none()
                .then(|| session.session_clip_id(track, scene))?,
        }
    }

    fn open<R>(
        self,
        session: &ProjectSession,
        song: &Song,
        run: impl FnOnce(SelectedClip<'_>) -> R,
    ) -> Option<R> {
        match self {
            Self::Arrangement(selection) => {
                SelectedClip::resolve(session, song, selection).map(run)
            }
            Self::Session(track, scene) => {
                let row = crate::studio::filled_slot(session, track, scene)?;
                let clip = Clip::session_slot(row);
                SelectedClip::slot(session, song, (track, scene, &clip, row)).map(run)
            }
        }
    }

    /// The clip edits of a Session slot go through the slot. The track edits stay as they are.
    pub(crate) fn commands(self, session: &ProjectSession, commands: Vec<Command>) -> Vec<Command> {
        let Self::Session(track, scene) = self else {
            return commands;
        };
        let Some(clip) = session.session_clip_id(track, scene) else {
            return Vec::new();
        };
        let (mut commands, edits): (Vec<_>, Vec<_>) = commands.into_iter().partition(|command| {
            matches!(
                command,
                Command::EditPatternRows { .. }
                    | Command::SetSessionSlotLength { .. }
                    | Command::SetPianoFold { .. }
                    | Command::SetTrackArticulationMap { .. }
                    | Command::SetTrackMidiOffset { .. }
            )
        });
        if !edits.is_empty() {
            commands.push(Command::EditSessionClip {
                track,
                scene,
                clip,
                edits,
            });
        }
        commands
    }
}

enum DetailSelection<'a> {
    Arrangement(Option<Selection>),
    Session(SelectedClip<'a>),
}

struct PendingNoteCopy {
    before: Stamp,
    original_ids: Vec<NoteId>,
    values: Vec<overwrite::Copied>,
    focused: usize,
}

struct NoteDrag {
    stamp: Stamp,
    anchor: Pos2,
    kind: NoteDragKind,
}

enum NoteDragKind {
    Handle(note_handles::Handle),
    Move {
        note: NoteId,
        start: f64,
        length: f64,
        pitch: u8,
    },
    MoveGroup {
        start: f64,
        notes: Vec<(NoteId, usize)>,
    },
    Marquee {
        extend: bool,
    },
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum AutomationChange {
    Range(f64),
    Point { beat: f64, value: f64 },
    Bend(f64),
}

pub(crate) struct AutomationPreview {
    pub(crate) gesture: (egui::Id, u64),
    pub(crate) change: AutomationChange,
    pub(crate) target: ndms_session::AutomationTarget,
    pub(crate) device_lane: Option<(ndms_engine::NodeId, usize)>,
    pub(crate) commands: Vec<Command>,
}

impl Editor {
    pub(crate) fn remote_articulation_selection(
        &self,
        session: &ProjectSession,
        song: &Song,
        selection: Option<Selection>,
    ) -> Option<ndms_remote::ArticulationSelection> {
        if self.page != Page::Clip
            || self.drag.is_some()
            || self.note_press.is_some()
            || self.tools.active()
            || self.tools.generate.active()
            || self.note_copy.is_some()
            || self.multi_clip.shared_axis
            || self.selected_notes.is_empty()
        {
            return None;
        }
        let selection = selection?;
        let track = song.track(selection.track)?;
        let index = selection.clip?;
        if !matches!(track.clips.get(index)?.content, ClipContent::Midi(_)) {
            return None;
        }
        let clip = clip_id(session, track, index)?;
        if self.target != Some(clip) || self.clip_mode_target.is_some_and(|active| active != clip) {
            return None;
        }
        Some(ndms_remote::ArticulationSelection::new(
            session.stamp(),
            track.id,
            clip,
            self.selected_notes.iter().copied().collect(),
        ))
    }

    pub(crate) fn is_floating(&self) -> bool {
        self.floating
    }

    pub(crate) fn piano_preview(&self, stamp: Stamp) -> Option<(u64, &[Command])> {
        if self.page == Page::Pattern {
            return self
                .pattern
                .preview(stamp)
                .map(|(edit, commands)| (edit.wrapping_mul(4).wrapping_add(2), commands));
        }
        if let Some((edit, commands)) = self.pitch_expression.lilt.preview(stamp) {
            return Some((edit.wrapping_mul(4).wrapping_add(3), commands));
        }
        self.multi_clip.preview(stamp).map_or_else(
            || {
                self.tools
                    .generate
                    .audition(stamp)
                    .map(|(edit, commands)| (edit.wrapping_mul(4), commands))
            },
            |(edit, commands)| Some((edit.wrapping_mul(4).wrapping_add(1), commands)),
        )
    }

    pub(crate) fn clip_envelope_preview(&self, stamp: Stamp) -> Option<(ClipId, u64, &Command)> {
        (self.page == Page::Clip)
            .then(|| {
                [&self.audio_tools, &self.roll_envelopes]
                    .into_iter()
                    .find_map(|tools| tools.preview(stamp))
            })
            .flatten()
    }

    pub(crate) fn envelope_context(&self, stamp: Stamp) -> Option<EnvelopeContext> {
        self.audio_tools
            .context
            .or(self.roll_envelopes.context)
            .filter(|context| self.page == Page::Clip && context.target.stamp == stamp)
    }

    /// The MIDI clip on the piano roll's envelope: the active one of several.
    pub(crate) fn roll_clip(&self, selected: ClipId) -> ClipId {
        self.multi_clip.active.unwrap_or(selected)
    }

    pub(crate) fn queue_envelope_command(
        &mut self,
        target: EnvelopeTarget,
        command: EnvelopeCommand,
    ) {
        let tools = if self.roll_envelopes.context.is_some() {
            &mut self.roll_envelopes
        } else {
            &mut self.audio_tools
        };
        tools.queued = Some((target, command));
    }

    pub(crate) fn set_envelope_shortcuts(&mut self, prefs: Option<&crate::settings::Preferences>) {
        let bindings = prefs.map_or_else(Vec::new, crate::settings::Preferences::envelope_bindings);
        self.roll_envelopes.bindings.clone_from(&bindings);
        self.audio_tools.bindings = bindings;
    }

    pub(crate) fn automation_preview(&self, stamp: Stamp) -> Option<&AutomationPreview> {
        self.lanes.automation_preview(stamp)
    }

    pub(crate) fn set_pattern_playing(&mut self, playing: bool) {
        self.pattern_playing = playing;
    }

    pub(crate) fn take_pattern_audition(&mut self) -> Option<(usize, u8)> {
        self.pattern.audition.take()
    }

    pub(crate) fn reject_duplicate(&mut self) {
        if self.note_copy.take().is_some() {
            self.duplicate_feedback = Some(DUPLICATE_UNCONFIRMED);
        }
    }

    pub(crate) fn toggle_floating(&mut self, ctx: &Context) {
        self.floating = !self.floating;
        self.cancel_gestures();
        audio_view::publish_editor_preview(ctx, None);
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    pub(crate) fn set_lilt_models(&mut self, models: Option<crate::analysis::LiltModels>) {
        self.pitch_expression.lilt.set_models(models);
    }

    pub(crate) fn cancel_gestures(&mut self) {
        self.pattern.cancel();
        self.pitch_expression.lilt.cancel();
        self.note_press = None;
        self.empty_click = None;
        self.held = None;
        self.key_zoom = None;
        self.audition = None;
        self.roll_sound = None;
        self.scrub = None;
        self.seek = None;
        self.velocity = Default::default();
        self.velocity_wheel = None;
        self.drag = None;
        self.multi_clip.cancel_drag();
        self.warp_drag = None;
        self.audio_tools.clear_target();
        self.roll_envelopes.clear_target();
        self.adsr_drag = None;
        self.adsr_value_preview = None;
        self.tools.cancel();
        self.tools.generate.close();
        self.lanes.cancel_gestures();
    }

    pub(crate) fn pattern_is_active(&self) -> bool {
        self.page == Page::Pattern
    }

    pub(crate) fn select_detail_tab(&mut self, pattern: bool) {
        let page = if pattern { Page::Pattern } else { Page::Clip };
        self.switch_page(page);
    }

    fn switch_page(&mut self, page: Page) {
        if self.page != page {
            self.page = page;
            self.scrub = None;
            self.velocity_wheel = None;
            self.lanes.cancel_gestures();
            self.audio_tools.cancel();
            self.roll_envelopes.cancel();
            self.adsr_drag = None;
        }
    }

    pub(crate) fn palette_target(
        session: &ProjectSession,
        song: &Song,
        selection: Option<Selection>,
    ) -> Option<ClipId> {
        let selection = selection?;
        let track = song.track(selection.track)?;
        let index = selection.clip?;
        matches!(track.clips.get(index)?.content, ClipContent::Midi(_))
            .then(|| clip_id(session, track, index))?
    }

    pub(crate) fn queue_palette_transform(
        &mut self,
        stamp: Stamp,
        clip: ClipId,
        name: &'static str,
    ) {
        self.palette_transform = Some((stamp, clip, name));
    }

    pub(crate) fn open_arrangement_clips(
        &mut self,
        primary: (ClipId, Selection),
        mut additional: Vec<(ClipId, Selection)>,
    ) {
        if !additional.is_empty() {
            additional.push(primary);
        }
        self.tool_clips = additional;
        self.target = None;
        self.clip_mode_target = None;
        self.multi_clip.track = None;
    }

    pub(crate) fn set_arrangement_references(&mut self, clips: Vec<(ClipId, Selection)>) {
        if clips.is_empty() {
            self.tool_clips.clear();
        }
        self.reference_clips = clips;
    }

    /// Whether this clip is the one on screen.
    pub(crate) fn shows(
        &self,
        session: &ProjectSession,
        song: &Song,
        selection: Option<Selection>,
    ) -> bool {
        self.target.is_some()
            && self.target
                == selection.and_then(|selection| {
                    clip_id(session, song.track(selection.track)?, selection.clip?)
                })
    }

    /// What the docked editor shows for a selection (DetailHost.cs 57-89). A track selected
    /// without a clip keeps the clip that is open on it. In Track mode another track opens its
    /// first MIDI clip.
    pub(crate) fn docked_selection(
        &self,
        session: &ProjectSession,
        song: &Song,
        arrangement: &Arrangement,
        track_mode: bool,
    ) -> Option<Selection> {
        let selection = arrangement.selection;
        if self.floating || arrangement.master_selected {
            return selection;
        }
        let open = |track: &Track| {
            let target = self.target?;
            let clip = (0..track.clips.len())
                .find(|&index| clip_id(session, track, index) == Some(target))?;
            Some(Selection {
                track: track.id,
                clip: Some(clip),
            })
        };
        match selection {
            None => song.tracks.iter().find_map(open),
            Some(Selection { track, clip: None }) => {
                let row = song.track(track)?;
                open(row)
                    .or_else(|| {
                        let midi = |clip: &Clip| matches!(clip.content, ClipContent::Midi(_));
                        let clip = track_mode.then(|| row.clips.iter().position(midi))?;
                        clip.is_some().then_some(Selection { track, clip })
                    })
                    .or(selection)
            }
            Some(_) => selection,
        }
    }

    fn find_midi_clip<'a>(
        session: &'a ProjectSession,
        song: &'a Song,
        track: ndms_session::TrackId,
        preferred: Option<ClipId>,
    ) -> Option<SelectedClip<'a>> {
        let mut clips = song
            .track(track)?
            .clips
            .iter()
            .enumerate()
            .filter_map(|(index, clip)| {
                matches!(clip.content, ClipContent::Midi(_)).then(|| {
                    SelectedClip::resolve(
                        session,
                        song,
                        Selection {
                            track,
                            clip: Some(index),
                        },
                    )
                })?
            });
        let first = clips.next()?;
        if preferred == Some(first.id) {
            return Some(first);
        }
        clips
            .find(|clip| Some(clip.id) == preferred)
            .or(Some(first))
    }

    pub(crate) fn show<'a>(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        song: &Song,
        assets: &Assets,
        selection: Option<Selection>,
        transport: impl Into<EditorTransport<'a>>,
    ) -> Vec<Command> {
        let mut transport = transport.into();
        self.playhead = transport.beat;
        let (commands, _) = self.content(
            ui,
            session,
            song,
            assets,
            DetailSelection::Arrangement(selection),
            &mut transport,
        );
        if self.floating {
            self.cancel_gestures();
            audio_view::publish_editor_preview(ui.ctx(), None);
            return Vec::new();
        }
        self.publish_shape_preview(ui.ctx());
        commands
    }

    pub(crate) fn show_session_slot(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        song: &Song,
        assets: &Assets,
        slot: (ndms_session::TrackId, usize, &Clip, &Value),
        pattern_position: Option<f64>,
    ) -> Vec<Command> {
        self.show_session_slot_with_recording(
            ui,
            session,
            song,
            assets,
            slot,
            (pattern_position, None),
        )
    }

    pub(crate) fn show_session_slot_with_recording(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        song: &Song,
        assets: &Assets,
        (track, scene, clip, row): (ndms_session::TrackId, usize, &Clip, &Value),
        (pattern_position, recording): (Option<f64>, Option<&crate::record::live_midi::MidiTake>),
    ) -> Vec<Command> {
        let Some(target) = SelectedClip::slot(session, song, (track, scene, clip, row)) else {
            return Vec::new();
        };
        let beat = if self.page == Page::Pattern {
            pattern_position.unwrap_or(-1.)
        } else {
            -1.
        };
        let mut transport = EditorTransport {
            beat,
            arrangement: None,
            recording,
        };
        let (commands, _) = self.content(
            ui,
            session,
            song,
            assets,
            DetailSelection::Session(target),
            &mut transport,
        );
        if !ui.is_enabled() {
            self.cancel_gestures();
            self.publish_shape_preview(ui.ctx());
            return Vec::new();
        }
        self.publish_shape_preview(ui.ctx());
        RollClip::Session(track, scene).commands(session, commands)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "The floating viewport receives editor inputs"
    )]
    pub(crate) fn detached<'a>(
        &mut self,
        ctx: &Context,
        class: egui::ViewportClass,
        session: &ProjectSession,
        song: &Song,
        assets: &Assets,
        selection: DetachedClip<'_>,
        transport: impl Into<EditorTransport<'a>>,
        devices: DetachedDevices<'_>,
        mut show_chain: impl FnMut(&mut Ui, Option<TrackId>, &mut Vec<Command>),
    ) -> (Vec<Command>, Option<TrackId>) {
        if !self.floating {
            return (Vec::new(), None);
        }
        let mut transport = transport.into();
        self.playhead = transport.beat;
        let mut open = true;
        let mut dock = false;
        let mut commands = Vec::new();
        let mut displayed_track = None;
        let content = |ui: &mut Ui| {
            ui.horizontal(|ui| {
                dock = ui
                    .button(crate::settings::loc("Dock clip editor"))
                    .clicked();
                let visible = *devices.shown;
                let toggle = ui.add_enabled(
                    devices.can_toggle && !dock,
                    egui::Button::selectable(visible, devices.label),
                );
                toggle.widget_info(|| {
                    WidgetInfo::selected(
                        WidgetType::SelectableLabel,
                        toggle.enabled(),
                        visible,
                        devices.label,
                    )
                });
                if toggle.clicked() {
                    *devices.shown = !visible;
                    self.cancel_gestures();
                }
            });
            if dock {
                return;
            }
            let bounds = ui.available_rect_before_wrap();
            let chain_height = if *devices.shown {
                devices.height.min(bounds.height().max(0.0))
            } else {
                0.0
            };
            let split = bounds.bottom() - chain_height;
            let clip = Rect::from_min_max(bounds.min, pos2(bounds.right(), split));
            let mut clip_ui = ui.new_child(egui::UiBuilder::new().id_salt("clip").max_rect(clip));
            clip_ui.set_clip_rect(clip.intersect(ui.clip_rect()));
            let (edits, track) = match selection {
                DetachedClip::Arrangement(selection) => self.content(
                    &mut clip_ui,
                    session,
                    song,
                    assets,
                    DetailSelection::Arrangement(selection),
                    &mut transport,
                ),
                DetachedClip::Session(Some((slot, pattern_position))) => (
                    self.show_session_slot(
                        &mut clip_ui,
                        session,
                        song,
                        assets,
                        slot,
                        pattern_position,
                    ),
                    Some(slot.0),
                ),
                DetachedClip::Session(None) => {
                    self.cancel_gestures();
                    self.grid_scale = None;
                    self.audio_tools.context = None;
                    self.roll_envelopes.context = None;
                    clip_ui.label(secondary(crate::settings::loc("Select a Session clip.")));
                    (Vec::new(), None)
                }
            };
            displayed_track = track;
            commands.extend(edits);
            if chain_height > 8.0 {
                let chain = Rect::from_min_max(pos2(bounds.left(), split), bounds.max);
                ui.painter()
                    .hline(chain.x_range(), split, Stroke::new(1.0, themed(LINE)));
                let mut chain_ui = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt("devices")
                        .max_rect(chain.shrink(4.0)),
                );
                chain_ui.set_clip_rect(chain.intersect(ui.clip_rect()));
                show_chain(&mut chain_ui, track, &mut commands);
            }
            if track.is_some() {
                for anchor in ["ui:clip-editor", "ui:pattern-editor", "ui:audio-editor"] {
                    crate::connections::assistant_manual::outline_rect(ui, clip, anchor);
                }
            }
            crate::connections::assistant_manual::outline_rect(ui, bounds, "ui:detail");
            ui.advance_cursor_after_rect(bounds);
            self.publish_shape_preview(ui.ctx());
        };
        if class == egui::ViewportClass::Embedded {
            egui::Window::new(crate::settings::loc("Clip editor"))
                .id(egui::Id::new("detached-clip-editor"))
                .open(&mut open)
                .default_size(crate::workspace_ui::DETAIL_WINDOW)
                .min_size(crate::workspace_ui::LEAST_DETAIL_WINDOW)
                .show(ctx, content);
        } else if ctx.input(|input| input.viewport().close_requested()) {
            open = false;
        } else {
            egui::CentralPanel::default().show(ctx, content);
        }
        if !open || dock {
            self.floating = false;
            self.cancel_gestures();
            audio_view::publish_editor_preview(ctx, None);
            ctx.request_repaint_of(egui::ViewportId::ROOT);
            return (Vec::new(), None);
        }
        (commands, displayed_track)
    }

    fn publish_shape_preview(&self, ctx: &Context) {
        let draft = self
            .adsr_drag
            .and_then(audio_view::AdsrDrag::draft)
            .or(self.adsr_value_preview)
            .map(|(id, stamp, adsr)| (id, stamp, audio_view::EditorShape::Adsr(adsr)))
            .or_else(|| self.audio_tools.volume_preview());
        audio_view::publish_editor_preview(ctx, draft);
    }

    fn content(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        song: &Song,
        assets: &Assets,
        selection: DetailSelection<'_>,
        transport: &mut EditorTransport<'_>,
    ) -> (Vec<Command>, Option<TrackId>) {
        let position = transport.beat;
        self.roll_sound = None;
        self.seek = None;
        self.grid_scale = None;
        self.audio_tools.context = None;
        self.roll_envelopes.context = None;
        self.adsr_value_preview = None;
        let bounds = ui.available_rect_before_wrap();
        let generation = session.stamp().generation;
        if self
            .generation
            .replace(generation)
            .is_some_and(|old| old != generation)
        {
            self.touched = None;
            self.draw_defaults = None;
            self.clip_views.clear();
            self.placement = Default::default();
            self.note_clipboard = Default::default();
            self.target = None;
            self.clip_mode_target = None;
            self.multi_clip = MultiClip::default();
            self.pattern = pattern::Pattern::default();
            self.warp_detector = Default::default();
            self.follow_end = 0.0;
            self.follow_origin = None;
        }
        let (selection, mut requested, session_slot) = match selection {
            DetailSelection::Arrangement(selection) => (
                selection,
                selection.and_then(|selection| SelectedClip::resolve(session, song, selection)),
                false,
            ),
            DetailSelection::Session(target) => (None, Some(target), true),
        };
        if !self.multi_clip.shared_axis
            && let Some(id) = self.target
            && self.zoom > 0.
        {
            self.clip_views.insert(
                id,
                RollView {
                    first: self.first,
                    zoom: self.zoom,
                    high: self.high,
                    fraction: self.pitch_fraction,
                    row: self.pitch_row,
                },
            );
        }
        let previous_track_mode = self.clip_panel.track_mode;
        let track_mode = previous_track_mode && !session_slot;
        let prior_track = self.multi_clip.track;
        if !session_slot
            && !track_mode
            && !self.reference_clips.is_empty()
            && let Some(previous) = self.target
            && let Some(&(id, previous_selection)) =
                self.reference_clips.iter().find(|(id, _)| *id == previous)
            && let Some(clip) = SelectedClip::resolve(session, song, previous_selection)
                .filter(|clip| clip.id == id)
        {
            if let (Some(primary), Some(selection)) = (requested, selection)
                && !self.reference_clips.iter().any(|(id, _)| *id == primary.id)
            {
                self.reference_clips.push((primary.id, selection));
            }
            requested = Some(clip);
        }
        let target = requested
            .or_else(|| {
                let track = prior_track.filter(|_| self.floating)?;
                track_mode
                    .then(|| Self::find_midi_clip(session, song, track, self.multi_clip.active))?
            })
            .or_else(|| {
                let take = transport.recording?;
                let clip = take.target_clip?;
                SelectedClip::resolve(
                    session,
                    song,
                    Selection {
                        track: take.track,
                        clip: Some(clip),
                    },
                )
            });
        let Some(mut target) = target else {
            if let Some(take) = transport.recording
                && let Some(track) = song.track(take.track)
            {
                self.cancel_gestures();
                take.piano_roll(ui, track);
                return (Vec::new(), Some(track.id));
            }
            self.target = None;
            self.clip_mode_target = None;
            self.multi_clip = MultiClip::default();
            self.follow_origin = None;
            self.tools.reset_target();
            self.clear_notes();
            self.pattern.cancel();
            self.cancel_gestures();
            self.note_copy = None;
            ui.label(secondary(crate::settings::loc(
                "Select a clip in the arrangement.",
            )));
            return (self.settle_note_placement(session.stamp()), None);
        };
        let midi = matches!(target.clip.content, ClipContent::Midi(_));
        let track_scope = (track_mode && midi).then_some(target.track.id);
        let same_track = track_scope.is_some() && track_scope == prior_track;
        let changed_target = self.target != Some(target.id);
        if changed_target || track_scope != prior_track {
            self.clip_mode_target = None;
            if !changed_target
                && track_scope.is_none()
                && midi
                && let Some(active) = self.multi_clip.active
            {
                self.clip_mode_target = Some(active);
            }
            self.target = Some(target.id);
            self.multi_clip.active = None;
            self.tools.reset_target();
            self.note_copy = None;
            self.cancel_gestures();
            self.pattern.change_clip();
            self.lanes.change_clip();
            if !same_track {
                self.follow_origin = None;
                self.clear_notes();
                self.first = 0.0;
                self.anchor = 0.0;
                self.zoom = 0.0;
                self.pitch_row = None;
                self.pitch_fraction = 0.0;
                self.high = match &target.clip.content {
                    ClipContent::Midi(notes) => notes
                        .first()
                        .map_or(65, |note| (note.pitch as u8).saturating_add(4).min(127)),
                    _ => 65,
                };
            } else {
                self.note = None;
            }
            if track_scope.is_some() {
                self.multi_clip.locked.remove(&target.id);
                self.multi_clip.reveal = Some(target.clip.start);
                self.anchor = target.clip.start;
            }
            if !midi {
                self.multi_clip.locked.clear();
                self.multi_clip.scope.clear();
                if matches!(self.page, Page::Pattern | Page::Expression) {
                    self.page = Page::Clip;
                }
            }
        }
        if !track_mode
            && let Some(active) = self.clip_mode_target
            && let Some(clip) = Self::find_midi_clip(session, song, target.track.id, Some(active))
                .filter(|clip| clip.id == active)
        {
            target = clip;
        }
        let id = target.id;
        let previous_selection_size = self.selected_notes.len();
        let clips = ClipSet::new(target, self);
        self.multi_clip.track = track_scope;
        if let Some(clips) = &clips {
            if let Some(origin) = self.follow_origin.replace(clips.origin)
                && (self.follow_end > 0.0 || (clips.expand && !changed_target))
                && clips.multi() == self.multi_clip.shared_axis
            {
                self.first += origin - clips.origin;
            }
            let restore = !clips.multi() && (changed_target || self.multi_clip.shared_axis);
            self.sync_clip_set(clips);
            if restore && let Some(saved) = self.clip_views.get(&clips.active.target.id) {
                self.zoom = saved.zoom;
                self.first = saved.first;
                self.high = saved.high;
                self.pitch_fraction = saved.fraction;
                self.pitch_row = saved.row;
            }
        }
        let target = clips.as_ref().map_or(target, |clips| clips.active.target);
        let SelectedClip { clip, track, .. } = target;
        self.multi_clip.cancel_stale(session.stamp());
        if self
            .drag
            .as_ref()
            .is_some_and(|drag| drag.stamp != session.stamp())
            || self
                .note_press
                .is_some_and(|(stamp, _)| stamp != session.stamp())
        {
            self.note_press = None;
            self.drag = None;
            self.multi_clip.cancel_drag();
        }
        if let Some((stamp, clip, name)) = self.palette_transform.take()
            && stamp == session.stamp()
            && clip == id
            && midi
        {
            self.open_palette_transform(name);
        }
        self.update_note_index(target);
        let selection_changed = self.selected_notes.len() != previous_selection_size;
        if let Some(copy) = self.note_copy.take() {
            let after = session.stamp();
            let index = copy.original_ids.len();
            let ids = session.note_ids(id).unwrap_or_default();
            if after.generation == copy.before.generation
                && copy.before.revision.checked_add(1) == Some(after.revision)
                && let Some((original, appended)) = ids.split_at_checked(index)
                && original == copy.original_ids
                && appended.len() == copy.values.len()
                && overwrite::Copied::found(&copy.values, array(&target.data["notes"]).get(index..))
            {
                self.selected_notes = appended.iter().copied().collect();
                self.focus_note(target, index + copy.focused);
            } else {
                self.duplicate_feedback = Some(DUPLICATE_UNCONFIRMED);
            }
        }
        if let Some(clips) = &clips
            && let Some(selected) = self.tools.committed_selection(clips)
        {
            self.clear_notes();
            self.just_drawn = if self.single_click_adds_note && selected.len() == 1 {
                selected.first().copied()
            } else {
                None
            };
            self.selected_notes.extend(selected);
            self.update_note_index(target);
        }
        if let Some(clips) = &clips {
            self.prepare_placement(clips);
        }
        let mut commands = Vec::new();
        ui.push_id(id, |ui| {
            let mut page = self.page;
            let compact_header = ui.available_width() < 700.0;
            ui.horizontal_wrapped(|ui| {
                if let Some(clips) = &clips
                    && !session_slot
                {
                    self.clip_picker(ui, clips);
                } else {
                    ui.label(secondary(format!("{} / {}", track.title, clip.title)));
                }
                ui.separator();
                if midi && page == Page::Clip && !session_slot {
                    for (on, text, name) in
                        [(false, "Clip", "Clip mode"), (true, "Track", "Track mode")]
                    {
                        let current = self.clip_panel.track_mode == on;
                        let mode = ui.selectable_label(current, text).on_hover_text(name);
                        mode.widget_info(|| {
                            WidgetInfo::selected(WidgetType::SelectableLabel, true, current, name)
                        });
                        if mode.clicked() {
                            self.clip_panel.track_mode = on;
                        }
                    }
                }
                if self.floating
                    || !self.dock_tabs
                    || matches!(page, Page::Expression | Page::Automation)
                {
                    ui.selectable_value(
                        &mut page,
                        Page::Clip,
                        if midi { "Piano roll" } else { "Audio" },
                    );
                }
                if midi {
                    if self.floating || !self.dock_tabs {
                        ui.selectable_value(
                            &mut page,
                            Page::Pattern,
                            crate::settings::loc("Pattern"),
                        );
                    }
                    ui.selectable_value(
                        &mut page,
                        Page::Expression,
                        crate::settings::loc("MPE & CC"),
                    );
                }
                if !session_slot {
                    ui.selectable_value(
                        &mut page,
                        Page::Automation,
                        crate::settings::loc("Automation"),
                    );
                } else if page == Page::Automation {
                    page = Page::Clip;
                }
                self.switch_page(page);
                let mut lanes_shown = !self.controller_lanes.collapsed;
                if midi
                    && self.page == Page::Clip
                    && ui
                        .toggle_value(&mut lanes_shown, "Lanes")
                        .on_hover_text(crate::settings::loc("Show or hide the controller lanes"))
                        .changed()
                {
                    self.controller_lanes.collapsed = !lanes_shown;
                    self.lanes.cancel_gestures();
                }
                if midi
                    && self.page == Page::Clip
                    && lanes_shown
                    && ui
                        .toggle_value(&mut self.lanes.roll_expression, "MPE")
                        .on_hover_text(crate::settings::loc(
                            "Edit expression for one or more notes below the piano roll",
                        ))
                        .changed()
                {
                    self.lanes.cancel_gestures();
                }
                if self.page == Page::Clip
                    && let ClipContent::Audio { reference, .. } = &clip.content
                    && let Some(Ok(wave)) = assets.waveforms.get(reference)
                    && wave.stereo
                {
                    let split = &mut self.clip_panel.split_channels;
                    let response =
                        ui.toggle_value(split, "L/R")
                            .on_hover_text(crate::settings::loc(
                                "Show the left and right channels separately",
                            ));
                    response.widget_info(|| {
                        WidgetInfo::selected(
                            WidgetType::SelectableLabel,
                            true,
                            *split,
                            "Split channels",
                        )
                    });
                }
                if self.page == Page::Clip {
                    let panel = if midi {
                        &mut self.clip_panel.midi
                    } else {
                        &mut self.clip_panel.audio
                    };
                    let response = ui
                        .toggle_value(
                            &mut panel.shown,
                            if compact_header { "◫" } else { "Side panel" },
                        )
                        .on_hover_text(crate::settings::loc(
                            "Show or hide the clip editor side panel",
                        ));
                    response.widget_info(|| {
                        WidgetInfo::selected(
                            WidgetType::SelectableLabel,
                            true,
                            panel.shown,
                            "Side panel",
                        )
                    });
                }
                if midi && self.page == Page::Clip && !compact_header {
                    let enabled = !self.dragging_notes() && !self.tools.active();
                    let panel = &mut self.clip_panel.midi;
                    let showing = panel.shown && panel.picked == Section::Generate;
                    if ui
                        .add_enabled(
                            enabled,
                            egui::Button::selectable(showing, crate::settings::loc("Generate")),
                        )
                        .clicked()
                    {
                        panel.shown = true;
                        panel.picked = if showing {
                            Section::Notes
                        } else {
                            Section::Generate
                        };
                    }
                }
                if !session_slot
                    && !self.floating
                    && ui
                        .button("Float")
                        .on_hover_text(crate::settings::loc(
                            "Open clip editor in a separate window",
                        ))
                        .clicked()
                {
                    self.floating = true;
                }
            });
            if previous_track_mode != self.clip_panel.track_mode {
                self.tool_clips.clear();
                self.cancel_gestures();
                ui.ctx().request_repaint();
                return;
            }
            if self.page != Page::Clip || !midi {
                self.roll_envelopes.cancel();
                self.tools.cancel();
                self.tools.generate.close();
                self.note_press = None;
                self.drag = None;
                self.multi_clip.cancel_drag();
            }
            if self.page != Page::Pattern {
                self.pattern.cancel();
            }
            if self.page != Page::Automation {
                self.lanes.cancel_range_gesture();
            }
            match self.page {
                Page::Clip if midi => {
                    let clips = clips.as_ref().expect("a MIDI arrangement clip");
                    self.reset_velocity_wheel(ui, session.stamp());
                    let (bounds, preview_started) = self.midi_side_panel(ui, clips, &mut commands);
                    self.piano_roll(
                        &mut side_panel::canvas(ui, bounds),
                        clips,
                        transport,
                        selection_changed,
                        preview_started,
                        &mut commands,
                    );
                    self.grid_scale = Some(self.edit_grid(target).scale());
                }
                Page::Clip => self.audio(ui, target, assets, position, &mut commands),
                Page::Pattern => {
                    let pads = self.fold_pads.names(ui.ctx(), target, false);
                    self.pattern.show(
                        ui,
                        target,
                        self.pattern_playing.then_some(position),
                        self.anchor,
                        pads.as_deref().map(Vec::as_slice),
                        &mut commands,
                    );
                }
                Page::Expression => {
                    let note = self
                        .note
                        .map(|id| (id, &target.data["notes"][self.note_index]));
                    self.lanes.expression(ui, target, note, &mut commands);
                    let controls = lanes::controller::gesture::Controls {
                        grid: self.edit_grid(target),
                        tool: tools::Tool::Select,
                        paint_step: 0.25,
                        line_step: 0.25,
                        shape: Default::default(),
                        single_click_adds_point: true,
                        source_start: 0.0,
                    };
                    let mut lanes = self.controller_lanes.for_expression();
                    self.lanes.controllers(
                        ui,
                        target,
                        &mut lanes,
                        None,
                        controls,
                        position,
                        &mut commands,
                    );
                    self.controller_lanes.keep_expression(lanes);
                }
                Page::Automation => self.lanes.automation(ui, target, &mut commands),
            }
        });
        if ui.rect_contains_pointer(bounds) && ui.input(|input| input.pointer.any_pressed()) {
            GridTarget::Clip.activate(ui.ctx());
        }
        if self.page == Page::Clip && midi && previous_track_mode == self.clip_panel.track_mode {
            let accept = commands.is_empty() && self.drag.is_none() && !self.tools.active();
            if let Some(edits) = self.pitch_expression.lilt.poll(
                ui.ctx(),
                clips.as_ref(),
                target,
                &self.selected_notes,
                accept,
            ) {
                commands.extend(edits);
            }
        } else {
            self.pitch_expression.lilt.cancel();
        }
        if let Some(clips) = &clips
            && self.page == Page::Clip
        {
            self.remember_touch(clips, &commands);
            if let [Command::CreateNote { clip, .. }] = commands.as_slice()
                && let Some(dest) = clips.clips.iter().find(|c| c.target.id == *clip)
            {
                self.tools.select_created(*dest);
            }
            clips.grow_for_notes(&mut commands);
        }
        self.finish_placement(
            session.stamp(),
            target.id,
            ui.input(|i| !i.focused),
            &mut commands,
        );
        (commands, Some(track.id))
    }

    fn clear_notes(&mut self) {
        self.selected_notes.clear();
        self.note = None;
        self.duplicate_feedback = None;
    }

    fn update_note_index(&mut self, target: SelectedClip<'_>) {
        let notes = target.session.note_ids(target.id).unwrap_or_default();
        if self
            .note
            .is_some_and(|id| notes.binary_search(&id).is_err())
        {
            self.note = None;
        }
        self.note = self.note.or_else(|| {
            self.selected_notes
                .iter()
                .copied()
                .find(|id| notes.binary_search(id).is_ok())
        });
        self.selected_notes.extend(self.note);
        if let Some(id) = self.note
            && notes.get(self.note_index) != Some(&id)
            && let Ok(index) = notes.binary_search(&id)
        {
            self.note_index = index;
        }
    }

    fn select_note(&mut self, target: SelectedClip<'_>, index: usize) {
        self.selected_notes.clear();
        self.focus_note(target, index);
    }

    fn focus_note(&mut self, target: SelectedClip<'_>, index: usize) {
        self.note = target.session.note_id(target.id, index);
        self.selected_notes.extend(self.note);
        self.note_index = index;
        self.duplicate_feedback = None;
    }

    fn pick_note(&mut self, target: SelectedClip<'_>, index: usize, toggle: bool) {
        let Some(note) = target.session.note_id(target.id, index) else {
            return;
        };
        if toggle && self.selected_notes.remove(&note) {
            if self.note == Some(note) {
                self.note = None;
                self.duplicate_feedback = None;
            }
            self.update_note_index(target);
        } else if toggle || self.selected_notes.contains(&note) {
            self.focus_note(target, index);
        } else {
            self.select_note(target, index);
        }
    }

    fn selected_note_indices(&self, ids: &[NoteId]) -> Vec<(NoteId, usize)> {
        self.selected_notes
            .iter()
            .filter_map(|&note| ids.binary_search(&note).ok().map(|index| (note, index)))
            .collect()
    }

    fn dragging_notes(&self) -> bool {
        self.drag.is_some() || self.multi_clip.dragging() || self.held.is_some()
    }

    fn set_pitch_scroll(&mut self, grid: RollGeometry<'_>, scroll: f32) {
        self.high = grid.pitches.pitch(scroll.floor() as usize);
        self.pitch_fraction = scroll.fract();
    }

    fn piano_roll(
        &mut self,
        ui: &mut Ui,
        clips: &ClipSet<'_>,
        transport: &mut EditorTransport<'_>,
        selection_changed: bool,
        fresh_preview: bool,
        out: &mut Vec<Command>,
    ) {
        let target = clips.active.target;
        let position = transport.beat;
        let timeline = &mut transport.arrangement;
        let notes = clips.active.notes;
        let ids = clips.active.ids;
        let length = clips.length;
        let envelope = self.roll_envelopes.envelope();
        let mut view = clips.view_bounds();
        if envelope {
            // An envelope runs on through every turn of a loop.
            view.end = view.end.max(target.clip.end - clips.origin);
        }
        let mut manual_scroll = false;
        let mut zoomed = false;
        let folded = target.track_data["pianoFold"].as_bool().unwrap_or(false);
        let roll_bounds = ui.available_rect_before_wrap();
        let pointer_held = ui.input(|input| {
            input.pointer.any_down()
                && input
                    .pointer
                    .press_origin()
                    .is_some_and(|point| roll_bounds.contains(point))
        });
        let row_gesture = self.dragging_notes()
            || self.tools.active()
            || ui.input(|input| input.pointer.primary_down())
                && ui.rect_contains_pointer(roll_bounds);
        let pads = if folded {
            self.fold_pads.names(ui.ctx(), target, row_gesture)
        } else {
            None
        };
        let grid_id = ui.id().with("piano-roll-grid");
        self.roll_grid_id = Some(grid_id);
        let keyboard = ui.memory(|memory| {
            memory.has_focus(grid_id) || self.lanes.cc_focus.is_some_and(|id| memory.has_focus(id))
        }) && ui.input(|input| input.focused)
            && !egui::Popup::is_any_open(ui.ctx());
        let using_secondary = self.tools.using_secondary(ui, keyboard);
        self.roll_envelopes
            .pick_roll_tool(self.tools.current(using_secondary));
        if keyboard && !self.dragging_notes() && self.note_press.is_none() && !self.tools.active() {
            self.tools.shortcuts(ui);
        }
        let mut fit_notes = self.fit_notes.take() == Some((target.session.stamp(), target.id))
            || keyboard
                && ui.memory(|m| m.has_focus(grid_id))
                && shortcut_pressed(ui, Modifiers::SHIFT, Key::F);
        let mut requested_fold = folded;
        let mut add_note = false;
        let mut duplicate = false;
        let show_lanes = !self.controller_lanes.collapsed;
        let show_mpe = show_lanes && self.lanes.roll_expression;
        let show_velocity = show_lanes && !show_mpe && !self.tools.generate.active();
        let short = ui.available_width() < 700.0 && ui.available_height() < 350.0;
        // The velocity lane alone leaves room for the tools.
        let compact_tools = short && show_lanes && (show_mpe || self.controller_lanes.has_lanes());
        let mut toolbar = |ui: &mut Ui, editor: &mut Self, out: &mut Vec<Command>| {
            if ui.button(crate::settings::loc("Octave −")).clicked() {
                editor.high = editor.high.saturating_sub(12);
            }
            if ui.button(loc("Octave +")).clicked() {
                editor.high = editor.high.saturating_add(12).min(127);
            }
            let zoom = if editor.zoom > 0.0 {
                editor.zoom
            } else {
                f64::from(ui.available_width()) / (view.end - view.start)
            };
            editor.grid_settings.control(
                ui,
                GridScale {
                    zoom,
                    bar: clips.bar_beats,
                },
                true,
            );
            ui.add_enabled_ui(!editor.dragging_notes(), |ui| {
                editor.scale.controls(ui);
                ui.toggle_value(&mut requested_fold, crate::settings::loc("Fold"))
                    .on_hover_text(crate::settings::loc(
                        "Show scale pitches or drum pads and keep every pitch used in the clip",
                    ));
            });
            ui.toggle_value(&mut editor.clip_panel.hear, crate::settings::loc("Hear"))
                .on_hover_text(crate::settings::loc("Audition notes while editing"));
            fit_notes |= ui
                .button("Fit")
                .on_hover_text(crate::settings::loc("Fit rows to notes (Shift+F)"))
                .clicked();
            if ui
                .button("−")
                .on_hover_text(crate::settings::loc("Zoom out piano roll"))
                .clicked()
            {
                editor.zoom *= 0.7;
                zoomed = true;
            }
            if ui
                .button("+")
                .on_hover_text(crate::settings::loc("Zoom in piano roll"))
                .clicked()
            {
                editor.zoom *= 1.45;
                zoomed = true;
            }
            add_note = ui
                .add_enabled(
                    !editor.tools.generate.active() && !envelope,
                    egui::Button::new(crate::settings::loc("Add note")),
                )
                .clicked();
            duplicate = ui
                .add_enabled(
                    !editor.selected_notes.is_empty()
                        && !editor.dragging_notes()
                        && !editor.tools.generate.active()
                        && !envelope,
                    egui::Button::new(crate::settings::loc("Duplicate notes")),
                )
                .on_hover_text(crate::settings::loc(
                    "Duplicate selected notes (Ctrl+D or Cmd+D in the piano roll)",
                ))
                .clicked();
            if !editor.clip_panel.midi.shown {
                editor.quantize_menu(ui, clips);
                if !array(&target.track_data["articulationMap"]["articulations"]).is_empty() {
                    ui.menu_button(crate::settings::loc("Display"), |ui| {
                        ui.checkbox(
                            &mut editor.clip_panel.articulation_colours,
                            crate::settings::loc("Colour by articulation"),
                        );
                    });
                }
                ui.menu_button(crate::settings::loc("Clip"), |ui| {
                    editor.midi_properties(ui, target, out, false)
                });
            }
        };
        let palette = |ui: &mut Ui, editor: &mut Self, out: &mut Vec<Command>| {
            ui.add_enabled_ui(!editor.dragging_notes() && !editor.tools.active(), |ui| {
                ui.horizontal_wrapped(|ui| {
                    editor.tools.palette(ui, using_secondary);
                    // Session clips carry no envelopes.
                    if target.session_slot.is_none() {
                        let material = audio_tools::Material::midi(target);
                        editor.roll_envelopes.bar(
                            ui,
                            target,
                            material,
                            &mut editor.clip_panel.midi,
                            out,
                        );
                    }
                });
            });
        };
        if compact_tools {
            ui.horizontal(|ui| {
                ui.menu_button(crate::settings::loc("Piano roll tools"), |ui| {
                    ui.horizontal_wrapped(|ui| toolbar(ui, self, out));
                    palette(ui, self, out);
                });
                if !self.selected_notes.is_empty() {
                    ui.menu_button(crate::settings::loc("Note properties"), |ui| {
                        self.note_properties(ui, clips, out)
                    });
                }
            });
        } else {
            if short && clips.strip_height() > 0.0 {
                egui::ScrollArea::horizontal()
                    .id_salt("roll-toolbar")
                    .show(ui, |ui| ui.horizontal(|ui| toolbar(ui, self, out)));
            } else {
                ui.horizontal_wrapped(|ui| toolbar(ui, self, out));
            }
            palette(ui, self, out);
        }
        let fold_shortcut = !self.dragging_notes()
            && !self.tools.active()
            && ui.memory(|memory| memory.has_focus(ui.id().with("piano-roll-grid")))
            && keyboard
            && shortcut_pressed(ui, Modifiers::ALT | Modifiers::SHIFT, Key::F);
        if fold_shortcut {
            requested_fold = !folded;
        }
        if requested_fold != folded {
            out.push(Command::SetPianoFold {
                track: target.track.id,
                on: requested_fold,
            });
            return;
        }
        let previewing = self.tools.generate.active();
        let preview_rows;
        let row_notes = if folded && (previewing || clips.strip_height() > 0.0) {
            preview_rows = clips
                .pitch_notes()
                .map(|note| Note {
                    pitch: note.pitch,
                    start: note.start,
                    end: note.end,
                })
                .chain(self.tools.generate.preview_notes())
                .collect::<Vec<_>>();
            preview_rows.as_slice()
        } else {
            notes
        };
        let pitches = PitchRows::new(
            folded,
            self.scale,
            row_notes,
            pads.as_deref().map(Vec::as_slice),
        );
        let pad_rows = pads.as_ref().filter(|pads| !pads.is_empty());
        if folded && !pitches.compact {
            ui.label(secondary(crate::settings::loc(
                "Fold is on. All pitch rows are visible.",
            )));
        }
        let insertion = self.note.map_or_else(
            || pitches.pitch(pitches.near(self.high.saturating_sub(4))),
            |_| notes[self.note_index].pitch as u8,
        );
        if add_note {
            if clips.multi() {
                let start = target.clip.start - clips.origin;
                let end = target.clip.end - clips.origin;
                let anchor = if (start..end).contains(&self.anchor) {
                    self.anchor
                } else {
                    start
                };
                out.extend(self.create_multi_note(clips, anchor, insertion));
            } else {
                out.push(self.create_note(target, self.anchor, insertion));
            }
        }
        let show_note_row = !compact_tools && !previewing && !self.clip_panel.midi.shown;
        if show_note_row && !self.selected_notes.is_empty() && !envelope {
            self.note_properties(ui, clips, out);
        } else if show_note_row {
            // Reserve the same row as the note controls so selecting a note does not shift the grid.
            ui.horizontal_wrapped(|ui| {
                ui.label(secondary(if envelope {
                    "Click to add a point. Drag to move it. Drag a line to bend it."
                } else if self.single_click_adds_note {
                    "Click to add a note. Drag either edge to resize."
                } else {
                    "Double-click to add a note. Drag either edge to resize."
                }));
            });
        }
        if let Some(message) = self.duplicate_feedback {
            ui.label(secondary(message));
        }
        let bottom = ui.available_rect_before_wrap().bottom();
        let scroll_height = if ui.available_height() >= if show_lanes { 170.0 } else { 110.0 } {
            10.0
        } else {
            0.0
        };
        let available = ui.available_height() - scroll_height;
        let strip = clips.strip_height();
        let spacing = ui.spacing().item_spacing.y;
        // The notes keep room for some rows (PianoRollView.ControllerLanes.cs:142-157). In a short
        // dock the controller lanes take the place of the velocity lane.
        let room = available - TIME_HEADER - strip - NOTES_ROOM - spacing;
        let show_velocity = show_velocity
            && available - strip
                >= if self.controller_lanes.has_lanes() {
                    240.0
                } else {
                    120.0
                };
        let velocity_height = self.lanes.velocity_height(&self.controller_lanes, room);
        let height = if show_mpe {
            (available * 0.6)
                .clamp(56.0, 520.0)
                .min((available - 65.0).max(44.0))
        } else if show_lanes {
            let velocity = if show_velocity {
                lanes::Lanes::velocity_divider_height(&self.controller_lanes)
                    + velocity_height
                    + 2.0 * spacing
            } else {
                0.0
            };
            let line_shapes = self.tools.current(using_secondary) == tools::Tool::Line;
            // The row that adds a lane always stays in view, with some of the first lane.
            let least = if self.controller_lanes.has_lanes() {
                65.0
            } else {
                ui.spacing().interact_size.y + spacing
            };
            let stack = self
                .controller_lanes
                .stack_height(ui, line_shapes)
                .min((room - velocity).max(least));
            (available - velocity - stack - spacing).clamp(44.0 + strip, 520.0)
        } else {
            // The folded grip stands right under the notes (LaneGrip.cs:21, 50-53).
            ui.spacing_mut().item_spacing.y = 0.0;
            let handle = lanes::Lanes::velocity_divider_height(&self.controller_lanes);
            (available - handle).clamp(82.0, 520.0)
        };
        let (area, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        ui.spacing_mut().item_spacing.y = spacing;
        let response_area = if strip > 0.0 {
            Rect::from_min_max(area.min + vec2(0.0, TIME_HEADER + strip), area.max)
        } else {
            area
        };
        let response = ui.interact(response_area, grid_id, Sense::click_and_drag());
        let controls_available = !egui::Popup::is_any_open(ui.ctx())
            && ui.memory(|memory| memory.is_above_modal_layer(response.layer_id));
        // An envelope takes Escape for its own gesture and selection.
        let escape = controls_available
            && !envelope
            && ui.input(|input| input.focused)
            && (response.has_focus()
                || response.lost_focus() && ui.memory(|memory| memory.focused().is_none()))
            && shortcut_pressed(ui, Modifiers::NONE, Key::Escape);
        if response.has_focus() {
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    grid_id,
                    egui::EventFilter {
                        tab: true,
                        ..Default::default()
                    },
                )
            });
        }
        let stale_tool = self.tools.stale(target.session.stamp());
        let cancelled = stale_tool
            || escape
            || !controls_available
            || !ui.input(|input| input.focused)
            || response.lost_focus()
            || ui.input(|input| {
                !input.pointer.has_pointer()
                    && !input.pointer.button_released(egui::PointerButton::Primary)
            });
        if cancelled {
            let had_scrub = self.scrub.take().is_some();
            let had_bend = self.lanes.cancel_bend();
            let had_key_zoom = self.key_zoom.take().is_some();
            let had_tool = self.tools.cancel();
            let had_multi_drag = self.multi_clip.cancel_drag();
            let drawing = self.held.take().is_some();
            self.empty_click = None;
            let had_gesture = self.drag.take().is_some()
                || drawing
                || self.note_press.is_some()
                || had_tool
                || had_multi_drag
                || had_key_zoom
                || had_bend
                || had_scrub;
            self.note_press = None;
            if escape {
                if !had_gesture {
                    self.clear_notes();
                }
                response.request_focus();
            }
        }
        response.widget_info(|| {
            let label = if clips.multi() {
                format!(
                    "Piano roll, {} clips, {} notes selected",
                    clips.clips.len(),
                    self.selected_notes.len()
                )
            } else if self.selected_notes.len() > 1 {
                format!(
                    "Piano roll, {} notes selected, focused {}",
                    self.selected_notes.len(),
                    note_name(notes[self.note_index].pitch as u8)
                )
            } else {
                self.note.map_or_else(
                    || {
                        if folded {
                            "Piano roll, folded".into()
                        } else {
                            "Piano roll".into()
                        }
                    },
                    |_| {
                        format!(
                            "Piano roll, selected {}",
                            note_name(notes[self.note_index].pitch as u8)
                        )
                    },
                )
            };
            WidgetInfo::labeled(WidgetType::Other, true, label)
        });
        let gutter = if pad_rows.is_some() {
            96.0
        } else {
            PIANO_GUTTER
        };
        let canvas = Rect::from_min_max(area.min + vec2(gutter, TIME_HEADER + strip), area.max);
        let keys = Rect::from_min_max(
            pos2(area.left(), canvas.top()),
            pos2(canvas.left(), canvas.bottom()),
        );
        let visible_width = f64::from(canvas.width());
        let fit = (visible_width / (view.end - view.start)).clamp(MIN_ZOOM, MAX_ZOOM);
        self.zoom = if self.zoom <= 0.0 {
            fit
        } else {
            self.zoom.clamp(MIN_ZOOM, MAX_ZOOM)
        };
        let mut grid = RollGeometry {
            canvas,
            first: self.first,
            zoom: self.zoom,
            pitches: &pitches,
            scroll: pitches.near(self.high) as f32 + self.pitch_fraction,
            row_height: self.pitch_row.unwrap_or(PITCH_ROW),
        };
        grid.scroll = grid.clamp_scroll(grid.scroll);
        if fit_notes && !self.dragging_notes() && !self.tools.active() {
            let rows = clips
                .pitch_notes()
                .map(|note| pitches.near(note.pitch as u8));
            let extremes = rows.fold(None, |range: Option<(usize, usize)>, row| {
                Some(range.map_or((row, row), |(lo, hi)| (lo.min(row), hi.max(row))))
            });
            if let Some((lo, hi)) = extremes {
                let height = if pad_rows.is_some() {
                    PITCH_ROW
                } else {
                    canvas.height() / (hi - lo + 3) as f32
                };
                grid.zoom_rows(height, (lo + hi + 1) as f32 * 0.5, canvas.center().y);
                self.pitch_row = Some(grid.row_height);
                self.set_pitch_scroll(grid, grid.scroll);
            }
        }
        if fresh_preview {
            let note = self.tools.generate.preview_notes().next();
            if let Some(note) = note {
                grid.scroll = grid.reveal_pitch(note.pitch as u8);
                self.set_pitch_scroll(grid, grid.scroll);
            }
        }
        let can_resize = !cancelled
            && !self.dragging_notes()
            && self.note_press.is_none()
            && !self.tools.active();
        if can_resize
            && response.is_pointer_button_down_on()
            && let Some(position) = ui.input(|input| {
                input.events.iter().find_map(|event| match event {
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers,
                    } if keys.contains(*pos)
                        && pos.x < canvas.left()
                        && grid.contains_row(pos.y)
                        && !modifiers.shift
                        && !modifiers.matches_any(Modifiers::COMMAND) =>
                    {
                        Some(*pos)
                    }
                    _ => None,
                })
            })
        {
            self.key_zoom = Some(KeyZoom {
                press_y: position.y,
                pitch_row: grid.row_height,
                anchor_row: grid.row_at(position.y),
                dragging: false,
            });
        }
        if let Some(gesture) = &mut self.key_zoom {
            let (position, down) =
                ui.input(|input| (input.pointer.interact_pos(), input.pointer.primary_down()));
            if let Some(position) = position {
                let dy = position.y - gesture.press_y;
                gesture.dragging |= dy.abs() > 4.0;
                if gesture.dragging {
                    grid.zoom_rows(
                        gesture.pitch_row * (dy * 0.01).exp(),
                        gesture.anchor_row,
                        gesture.press_y,
                    );
                    self.pitch_row = Some(grid.row_height);
                    if down {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
                    }
                }
            }
            let dragged = gesture.dragging;
            if !down {
                self.key_zoom = None;
            }
            if dragged {
                self.set_pitch_scroll(grid, grid.scroll);
            }
        }
        let (line_scroll_speed, scroll_zoom_speed) = ui.ctx().options(|options| {
            let input = &options.input_options;
            (input.line_scroll_speed, input.scroll_zoom_speed)
        });
        let (zoom, row_zoom, horizontal, vertical, pointer) = ui.input(|input| {
            let mut pinch = 1.0;
            let mut row_zoom = 1.0;
            let mut time_wheel = 0.0;
            for event in &input.events {
                match event {
                    egui::Event::MouseWheel {
                        unit,
                        delta,
                        modifiers,
                    } if modifiers.matches_any(Modifiers::COMMAND) => {
                        if modifiers.alt {
                            let notches = match unit {
                                egui::MouseWheelUnit::Line => delta.y,
                                egui::MouseWheelUnit::Point => delta.y / 50.0,
                                egui::MouseWheelUnit::Page => delta.y * canvas.height() / 50.0,
                            };
                            row_zoom *= 1.2_f32.powf(notches.clamp(-1.8, 1.8));
                        } else {
                            let points = match unit {
                                egui::MouseWheelUnit::Line => line_scroll_speed,
                                egui::MouseWheelUnit::Point => 1.0,
                                egui::MouseWheelUnit::Page => input.viewport_rect().height(),
                            };
                            time_wheel += (delta.x + delta.y) * points;
                        }
                    }
                    egui::Event::Zoom(factor) => pinch *= factor,
                    _ => {}
                }
            }
            let pinch = input.multi_touch().map_or(pinch, |touch| touch.zoom_delta);
            // egui combines both wheel chords before smoothing them.
            let mut zoom = (time_wheel * scroll_zoom_speed).exp();
            if input.modifiers.alt {
                row_zoom *= pinch;
            } else {
                zoom *= pinch;
            }
            (
                zoom,
                row_zoom,
                input.raw_scroll_delta.x,
                if input.modifiers.shift {
                    0.0
                } else {
                    input.smooth_scroll_delta.y
                },
                input.pointer.hover_pos(),
            )
        });
        let over_header = controls_available
            && ui.rect_contains_pointer(Rect::from_min_max(
                pos2(canvas.left(), area.top()),
                canvas.right_top(),
            ));
        if (response.hovered() || over_header)
            && self.scrub.is_none()
            && !self.tools.active()
            && !self.multi_clip.dragging()
            && let Some(pointer) =
                pointer.filter(|p| over_header || canvas.contains(*p) || keys.contains(*p))
        {
            let zoom_rows = (row_zoom - 1.0).abs() > f32::EPSILON;
            if zoom_rows
                && can_resize
                && !pointer_held
                && self.key_zoom.is_none()
                && grid.contains_row(pointer.y)
            {
                grid.zoom_rows(
                    grid.row_height * row_zoom,
                    grid.row_at(pointer.y),
                    pointer.y,
                );
                self.pitch_row = Some(grid.row_height);
                self.set_pitch_scroll(grid, grid.scroll);
            }
            if (over_header || canvas.contains(pointer)) && (zoom - 1.0).abs() > f32::EPSILON {
                let x = f64::from(pointer.x - canvas.left());
                let beat = self.first + x / self.zoom;
                self.zoom = (self.zoom * f64::from(zoom)).clamp(MIN_ZOOM, MAX_ZOOM);
                self.first = beat - x / self.zoom;
                zoomed = true;
            } else if !(zoom_rows
                || can_resize
                    && !previewing
                    && !envelope
                    && canvas.contains(pointer)
                    && self.wheel_velocity(ui, clips, Some(grid), out))
            {
                if over_header || canvas.contains(pointer) {
                    manual_scroll |= horizontal != 0.0;
                    self.first -= f64::from(horizontal) / self.zoom;
                }
                if !over_header && vertical != 0.0 && self.key_zoom.is_none() {
                    grid.scroll = grid.clamp_scroll(grid.scroll - vertical / grid.row_height);
                    self.set_pitch_scroll(grid, grid.scroll);
                }
            }
        }
        if let Some(beat) = self.multi_clip.reveal.take()
            && (beat < self.first || beat >= self.first + visible_width / self.zoom)
        {
            self.first = beat;
        }
        let mut follow = false;
        if let Some(arrangement) = timeline.as_deref_mut() {
            follow = arrangement.follow;
            if follow {
                self.follow_end = self
                    .follow_end
                    .max(arrangement.follow_timeline_end(target.song));
                let gesturing = self.dragging_notes()
                    || self.note_press.is_some()
                    || self.tools.active()
                    || pointer_held
                    || response.clicked()
                    || ui.ctx().drag_stopped_id().is_some();
                if visible_width > 0.0
                    && position.is_finite()
                    && !gesturing
                    && !manual_scroll
                    && !zoomed
                    && arrangement.piano_should_center()
                {
                    let span = visible_width / self.zoom;
                    self.follow_end = self.follow_end.max((position + span).ceil());
                    self.first = position - clips.origin - span * 0.5;
                }
            }
        }
        if self.follow_end > 0.0 {
            view.start = view.start.min(-clips.origin);
            view.end = view.end.max(self.follow_end - clips.origin);
        }
        let bar = Rect::from_x_y_ranges(canvas.x_range(), (bottom - scroll_height)..=bottom);
        manual_scroll |= roll_scrollbar(ui, bar, &view, self.zoom, &mut self.first);
        if controls_available && response.dragged_by(egui::PointerButton::Middle) {
            let delta = response.drag_delta();
            self.first = (self.first - f64::from(delta.x) / self.zoom)
                .clamp(view.start.min(-visible_width / self.zoom), view.end);
            grid.scroll = grid.clamp_scroll(grid.scroll - delta.y / grid.row_height);
            self.set_pitch_scroll(grid, grid.scroll);
            manual_scroll = true;
        }
        if manual_scroll && let Some(arrangement) = timeline.as_deref_mut() {
            let was_suspended = arrangement.follow_suspended();
            arrangement.suspend_follow();
            if !was_suspended && arrangement.follow_suspended() {
                ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
            }
        }
        grid.first = self.first;
        grid.zoom = self.zoom;
        let painter = ui.painter().with_clip_rect(area);
        painter.rect_filled(area, 3.0, themed(WELL));
        let body = painter.with_clip_rect(canvas);
        let key_painter = painter.with_clip_rect(keys);
        let key_black = role_color("KeyBlack", themed(WELL));
        let key_white = role_color("KeyWhite", themed(SELECTED));
        let accent = themed(AMBER);
        let pressed_ink = role_color("TextOnAccent", contrast_ink(accent));
        for row in grid.visible_rows() {
            let pitch = pitches.pitch(row);
            let top = grid.y(pitch);
            let black = black_key(pitch);
            let in_scale = self.scale.enabled && self.scale.contains(i32::from(pitch));
            let pad = pad_rows.and_then(|pads| pads.iter().find(|(note, _)| *note == pitch));
            let key = Rect::from_min_size(
                pos2(area.left(), top),
                vec2(gutter - 1.0, grid.row_height - 1.0),
            );
            let held = self.pressed_pitches & (1 << pitch) != 0;
            let key_fill = if held {
                accent
            } else if black {
                key_black
            } else {
                key_white
            };
            key_painter.rect_filled(key, 0.0, key_fill);
            if held
                || pitches.compact
                || pad.is_some()
                || if self.scale.enabled {
                    in_scale && (pitch.is_multiple_of(12) || grid.row_height >= MIN_FULL_LABEL_ROW)
                } else {
                    pitch.is_multiple_of(12)
                        || grid.row_height >= MIN_FULL_LABEL_ROW && self.label_all_notes
                }
            {
                let name = pad
                    .filter(|(_, name)| !name.is_empty())
                    .map_or_else(|| note_name(pitch), |(_, name)| name.clone());
                key_painter.with_clip_rect(key).text(
                    key.left_center() + vec2(6.0, 0.0),
                    Align2::LEFT_CENTER,
                    name,
                    numeric((grid.row_height - 2.0).clamp(6.0, 9.0)),
                    if held { pressed_ink } else { themed(MUTED) },
                );
            }
            let tone = if in_scale && usize::from(pitch) % 12 == self.scale.root {
                mix(themed(PANEL), themed(SELECTED), 0.5)
            } else if in_scale {
                themed(PANEL)
            } else if black {
                key_black
            } else {
                themed(CANVAS)
            };
            body.rect_filled(
                Rect::from_min_size(
                    pos2(canvas.left(), top),
                    vec2(canvas.width(), grid.row_height - 1.0),
                ),
                0.0,
                if held { mix(tone, accent, 0.19) } else { tone },
            );
            if pitch.is_multiple_of(12) {
                body.hline(canvas.x_range(), top, Stroke::new(1.0, themed(SUBTLE)));
            }
        }
        draw_time_grid(
            ui,
            area,
            grid,
            clips,
            view.end,
            self.grid_settings,
            self.show_time,
        );
        clips.paint_gaps(&body, grid, canvas);
        let arrangement_axis = follow || !clips.references.is_empty();
        let cursor = if arrangement_axis || clips.multi() {
            position - clips.origin
        } else {
            source_cursor(target, position)
        };
        let cursor = (position >= 0.0
            && (arrangement_axis
                || clips.multi() && (0.0..=length).contains(&cursor)
                || !clips.multi() && (target.clip.start..=target.clip.end).contains(&position)))
        .then_some(cursor);
        let mut seek_response = response.clone();
        if timeline.is_some() && strip > 0.0 {
            let ruler = Rect::from_min_size(
                pos2(canvas.left(), area.top()),
                vec2(canvas.width(), TIME_HEADER),
            );
            seek_response |= ui.interact(ruler, grid_id.with("ruler"), Sense::CLICK | Sense::DRAG);
        }
        let ruler_enabled = timeline.is_some() || target.session_slot.is_some();
        let scrubbing = ruler_enabled
            && can_resize
            && !previewing
            && response.enabled()
            && self.scrub_playhead(
                &seek_response,
                clips,
                grid,
                // An envelope covers the line in the grid. The ruler still moves it.
                cursor.filter(|_| !envelope),
                self.tools.current(using_secondary),
                out,
            );
        if let Some(beat) = self.seek.map(|beat| beat - clips.origin).or(cursor) {
            let x = grid.x(beat);
            if canvas.x_range().contains(x) {
                body.vline(x, canvas.y_range(), Stroke::new(1.0, themed(AMBER)));
                painter.vline(
                    x,
                    area.top()..=area.top() + TIME_HEADER,
                    Stroke::new(1.0, themed(AMBER)),
                );
            }
        }
        if ruler_enabled && !previewing {
            self.paint_ruler_edges(&painter, clips, grid);
        }
        if strip > 0.0 {
            self.clip_strip(ui, clips, grid);
            clips.paint_references(&body, grid);
        }
        let on_canvas = envelope
            && ui.input(|input| {
                input
                    .pointer
                    .press_origin()
                    .is_some_and(|point| canvas.contains(point))
            });
        if !cancelled && !scrubbing && !previewing && !on_canvas && response.enabled() {
            self.play_roll(
                &response,
                clips,
                grid,
                keys,
                self.tools.current(using_secondary),
            );
        } else {
            self.audition = None;
        }
        if show_velocity || self.controller_lanes.collapsed {
            self.lanes.velocity_divider(
                ui,
                grid_id.with("lane-divider"),
                &mut self.controller_lanes,
                velocity_height,
            );
        }
        if show_velocity {
            self.velocity_lane(
                ui,
                velocity_height,
                clips,
                grid,
                self.tools.current(using_secondary),
                out,
            );
        } else if self.velocity.drag.take().is_some() {
            self.multi_clip
                .set_preview(target.session.stamp(), Vec::new());
        }

        let mut expression_preview = lanes::ExpressionPreviews::new();
        let mut input_taken = scrubbing || envelope;
        if show_mpe {
            let bend = if can_resize && !scrubbing && !previewing && !envelope && response.enabled()
            {
                self.inline_bend(
                    &response,
                    clips,
                    grid,
                    self.tools.current(using_secondary),
                    out,
                )
            } else {
                self.lanes.cancel_bend();
                None
            };
            input_taken |= bend.is_some();
            let controls = self
                .tools
                .lane_controls(self.edit_grid(target), using_secondary);
            expression_preview = self.expression_lane(ui, clips, grid, controls, bend, out);
        } else if show_lanes {
            let controls = self
                .tools
                .lane_controls(self.edit_grid(target), using_secondary);
            self.lanes.controllers(
                ui,
                target,
                &mut self.controller_lanes,
                Some(lanes::controller::TimeView {
                    first: grid.first + clips.origin - target.clip.start
                        + clips.first_source_beat(),
                    zoom: grid.zoom,
                    gutter,
                    scroll_height,
                    source_start: clips.first_source_beat(),
                }),
                controls,
                position,
                out,
            );
        }

        if !input_taken
            && !cancelled
            && !previewing
            && self.tools.current(using_secondary) == tools::Tool::Select
        {
            input_taken = self.shape_drawing(&response, &body, clips, grid, out);
        } else if self.held.take().is_some() {
            self.multi_clip.cancel_drag();
        }
        let handle_hover = response.hover_pos().filter(|p| {
            canvas.contains(*p)
                && !cancelled
                && !previewing
                && !input_taken
                && !pointer_held
                && matches!(
                    self.tools.current(using_secondary),
                    tools::Tool::Select | tools::Tool::Draw
                )
        });
        if response.has_focus()
            && controls_available
            && !escape
            && !input_taken
            && !previewing
            && !self.dragging_notes()
            && self.note_press.is_none()
            && !self.tools.active()
            && out.is_empty()
            && self.note_shortcuts(ui, clips, cursor, out)
        {
            return;
        }
        if !input_taken
            && !previewing
            && !self.tools.active()
            && self.tools.current(using_secondary) == tools::Tool::Select
        {
            self.note_context_menu(&response, clips, grid, cancelled, out);
        }
        let paint_live_take = |painter: &egui::Painter| {
            if let Some(take) = transport.recording
                && take.track == target.track.id
            {
                // Nota ea4778c2 keeps the piano roll editable during a take and draws
                // live/held notes on top (managed/Nota.App/PianoRollView.cs 2816-2830).
                take.paint_on_roll(
                    painter,
                    track_color(target.track.color),
                    |beat| grid.x(beat - clips.origin),
                    |pitch| grid.visible_pitch(pitch).then(|| grid.y(pitch)),
                    (grid.row_height - 2.0).max(2.0),
                );
                let x = grid.x(take.now - clips.origin);
                if canvas.x_range().contains(x) {
                    painter.vline(x, canvas.y_range(), Stroke::new(1.5, themed(AMBER)));
                }
            }
        };
        if clips.multi() {
            let visible = clips.visible(grid);
            self.paint_multi_notes(&body, clips, grid, &visible, &expression_preview);
            paint_live_take(&body);
            if let Some(point) = handle_hover
                && let Some(hit) = ClipSet::hit(&visible, point)
            {
                note_handles::Handle::hover(&response, grid, hit, point);
            }
            if envelope {
                self.roll_envelope(&response, clips, grid, position, out);
            }
            if input_taken {
                return;
            }
            if !previewing
                && (cancelled
                    || !self.note_tools(
                        ui,
                        &response,
                        &body,
                        clips,
                        grid,
                        Some(&visible),
                        using_secondary,
                        out,
                    ))
            {
                self.multi_note_input(
                    ui,
                    &response,
                    &body,
                    clips,
                    grid,
                    &visible,
                    (cancelled, controls_available, escape),
                    duplicate && !selection_changed,
                    out,
                );
            }
            return;
        }

        let button = egui::PointerButton::Primary;
        let clicked = !cancelled && response.clicked_by(button);
        let drag_started = !cancelled && response.drag_started_by(button);
        let drag_stopped = !cancelled && response.drag_stopped_by(button);
        let click_pos = response
            .interact_pointer_pos()
            .filter(|p| canvas.contains(*p));
        let press = ui
            .input(|i| i.pointer.press_origin())
            .filter(|p| canvas.contains(*p));
        let hit_pos = if drag_started {
            press
        } else {
            click_pos.or(handle_hover)
        };
        let marquee = self.drag.as_ref().and_then(|drag| match drag.kind {
            NoteDragKind::Marquee { .. } => response
                .interact_pointer_pos()
                .map(|pointer| Rect::from_two_pos(drag.anchor, pointer).intersect(canvas)),
            _ => None,
        });
        let mut marquee_hits = Vec::new();
        let mut hit = None;
        let color = track_color(target.track.color).gamma_multiply(0.8);
        let (note_mutes, generate) = self.tools.note_render_state(target);
        let map = &target.track_data["articulationMap"];
        let entries: std::collections::BTreeMap<_, _> = array(&map["articulations"])
            .iter()
            .filter_map(|entry| Some((entry["id"].as_u64()?, entry)))
            .filter(|(_, entry)| articulation::enabled(entry))
            .collect();
        for (index, note) in notes.iter().enumerate() {
            let pitch = note.pitch as u8;
            if !grid.visible_pitch(pitch)
                || note.end < self.first
                || note.start > grid.beat(canvas.right())
            {
                continue;
            }
            let rect = grid.note_rect(note.start, note.end, pitch);
            if hit_pos.is_some_and(|p| rect.contains(p)) {
                hit = Some((index, rect));
            }
            let id = ids.get(index);
            if id.is_some_and(|&id| generate.hides(target.id, id)) {
                continue;
            }
            if drag_stopped
                && marquee.is_some_and(|marquee| marquee.intersects(rect))
                && let Some(&id) = id
            {
                marquee_hits.push(id);
            }
            let selected = id.is_some_and(|id| self.selected_notes.contains(id));
            let art_id = target.data["notes"][index]["articulation"]
                .as_u64()
                .unwrap_or(0);
            let display_id = if art_id == 0 {
                map["defaultArticulationId"].as_u64().unwrap_or(0)
            } else {
                art_id
            };
            let articulation = entries.get(&display_id);
            let own = if note_mutes.get(index) == Some(&true) {
                Some(themed(MUTED))
            } else if self.clip_panel.articulation_colours {
                articulation.map(|entry| articulation::swatch(entry))
            } else {
                None
            };
            body.rect_filled(
                rect,
                2.0,
                if selected {
                    themed(AMBER)
                } else {
                    own.unwrap_or(color)
                },
            );
            if let Some(note) = clips.active.note(index) {
                let shown = clip_set::VisibleNote {
                    note,
                    offset: 0.,
                    rect,
                };
                self.scale
                    .hatch(&body, shown.rect, shown.note.note.pitch as i32);
                self.placement.paint_overlap(&body, grid, shown, own);
                shown.paint_expression(&body, grid, selected, expression_preview.get(&note.id));
            }
            if art_id != 0 && articulation.is_none() {
                // PianoRollView.cs:2807
                body.circle_filled(rect.left_center() + vec2(5.0, 0.0), 2.5, role("Warning"));
            }
            if selected && self.selected_notes.len() > 1 && index == self.note_index {
                body.rect_stroke(rect, 2.0, Stroke::new(1.0, themed(INK)), StrokeKind::Inside);
            }
        }
        paint_live_take(&body);
        if let Some(point) = handle_hover
            && let Some((index, rect)) = hit
            && let Some(note) = clips.active.note(index)
        {
            let visible = clip_set::VisibleNote {
                note,
                rect: rect.intersect(canvas),
                offset: 0.,
            };
            note_handles::Handle::hover(&response, grid, visible, point);
        }
        if previewing {
            generate.paint_clip(&body, grid, clips, clips.active);
            return;
        }
        if envelope {
            self.roll_envelope(&response, clips, grid, position, out);
        }
        if input_taken {
            return;
        }
        if !cancelled
            && self.note_tools(
                ui,
                &response,
                &body,
                clips,
                grid,
                None,
                using_secondary,
                out,
            )
        {
            return;
        }
        if !cancelled {
            self.capture_note_press(&response, canvas, target.session.stamp());
        }
        // Copying and growing a clip use the same drag rules on both axes.
        if self.multi_clip.dragging()
            || (drag_started
                && hit.is_some()
                && (clips.expand
                    || self
                        .note_press
                        .is_some_and(|(_, m)| m.command || m.ctrl || m.mac_cmd)))
        {
            self.multi_note_input(
                ui,
                &response,
                &body,
                clips,
                grid,
                &clips.visible(grid),
                (cancelled, controls_available, escape),
                false,
                out,
            );
            return;
        }
        if drag_started
            && let (Some((stamp, modifiers)), Some(anchor)) = (self.note_press.take(), press)
        {
            let shift = modifiers.shift;
            let kind = if let Some((index, rect)) = hit {
                self.pick_note(target, index, shift);
                if shift {
                    None
                } else {
                    self.note.map(|note| {
                        let original = &notes[index];
                        if let Some(member) = clips.active.note(index)
                            && let Some(handle) = note_handles::Handle::hit(
                                grid,
                                member,
                                0.,
                                rect.intersect(canvas),
                                anchor,
                                modifiers,
                            )
                        {
                            NoteDragKind::Handle(handle)
                        } else if self.selected_notes.len() > 1 {
                            NoteDragKind::MoveGroup {
                                start: original.start,
                                notes: self.selected_note_indices(ids),
                            }
                        } else {
                            NoteDragKind::Move {
                                note,
                                start: original.start,
                                length: original.end - original.start,
                                pitch: original.pitch as u8,
                            }
                        }
                    })
                }
            } else {
                Some(NoteDragKind::Marquee { extend: shift })
            };
            self.drag = kind.map(|kind| NoteDrag {
                stamp,
                anchor,
                kind,
            });
            response.request_focus();
        }
        if let Some(drag) = &self.drag
            && let Some(pointer) = response.interact_pointer_pos()
        {
            let pixel = pointer - drag.anchor;
            let delta = f64::from(pixel.x) / grid.zoom;
            let free = ui.input(|input| input.modifiers.alt);
            let snap = |beat| if free { beat } else { self.snap(target, beat) };
            match &drag.kind {
                NoteDragKind::Handle(handle) => {
                    let edits = handle.preview(self, ui, clips, grid, drag.anchor, pointer);
                    if drag_stopped {
                        out.extend(edits);
                    } else {
                        self.multi_clip.set_preview(drag.stamp, edits);
                    }
                }
                NoteDragKind::Move {
                    note,
                    start,
                    length: note_length,
                    pitch,
                } => {
                    let (start, note_length, pitch) = (*start, *note_length, *pitch);
                    let mut next_start = start;
                    if delta.abs() > 1e-9 {
                        next_start += bounded_note_delta(
                            start,
                            start + note_length,
                            length,
                            snap(start + delta) - start,
                        );
                    }
                    let next_pitch =
                        pitches.step(pitch, (pixel.y / grid.row_height).round() as isize);
                    if grid.visible_pitch(next_pitch) {
                        paint_note_preview(
                            &body,
                            grid.note_rect(next_start, next_start + note_length, next_pitch),
                        );
                    }
                    let mut edits = Vec::new();
                    if (next_start - start).abs() > 1e-9 {
                        edits.push(Command::MoveNote {
                            note: *note,
                            start: next_start,
                        });
                    }
                    if next_pitch != pitch {
                        edits.push(Command::SetNotePitch {
                            note: *note,
                            pitch: next_pitch,
                        });
                    }
                    if drag_stopped {
                        out.extend(edits);
                    } else {
                        self.multi_clip.set_preview(drag.stamp, edits);
                    }
                }
                NoteDragKind::MoveGroup {
                    start,
                    notes: members,
                } => {
                    let delta = if delta.abs() > 1e-9 {
                        snap(*start + delta) - *start
                    } else {
                        0.0
                    };
                    let delta = group_note_delta(notes, members, length, delta);
                    let shift = pitch_delta(
                        &pitches,
                        notes,
                        members,
                        (pixel.y / grid.row_height).round() as isize,
                    );
                    let mut edits = Vec::new();
                    if delta.abs() > 1e-9 {
                        edits.push(move_selected_notes(members, notes, delta));
                    }
                    for &(id, index) in members {
                        let note = &notes[index];
                        let pitch = pitches.step(note.pitch as u8, shift);
                        if shift != 0 {
                            edits.push(Command::SetNotePitch { note: id, pitch });
                        }
                        if grid.visible_pitch(pitch) {
                            paint_note_preview(
                                &body,
                                grid.note_rect(note.start + delta, note.end + delta, pitch),
                            );
                        }
                    }
                    if drag_stopped {
                        out.extend(edits);
                    } else {
                        self.multi_clip.set_preview(drag.stamp, edits);
                    }
                }
                NoteDragKind::Marquee { extend } => {
                    paint_marquee(
                        &body,
                        Rect::from_two_pos(drag.anchor, pointer).intersect(canvas),
                    );
                    if drag_stopped {
                        if !extend {
                            self.clear_notes();
                        }
                        self.selected_notes.extend(marquee_hits);
                        self.update_note_index(target);
                    }
                }
            }
        }
        if drag_stopped {
            self.multi_clip.cancel_drag();
            self.drag = None;
        }
        if clicked
            && let Some(pointer) = click_pos
            && let Some((_, modifiers)) = self.note_press.take()
        {
            let shift = modifiers.shift;
            let beat = grid.beat(pointer.x);
            if (0.0..length).contains(&beat) {
                self.anchor = beat;
            }
            if let Some((index, _)) = hit {
                self.pick_note(target, index, shift);
                if let Some(&id) = ids.get(index) {
                    self.delete_double_click(&response, id, shift, out);
                }
            } else if !shift {
                self.clear_notes();
                out.extend(self.select_grid_note(&response, clips, grid, pointer));
            }
            response.request_focus();
            ui.ctx().request_repaint();
        }
        if ui.input(|input| input.pointer.button_released(button)) {
            self.note_press = None;
        }
        let grid_focused = response.has_focus() && controls_available;
        let gesture = self.drag.is_some() || self.note_press.is_some() || drag_stopped;
        duplicate |= self.take_waiting_duplicate(target);
        if grid_focused && !gesture && !escape {
            duplicate |= shortcut_pressed(ui, Modifiers::COMMAND, Key::D);
        }
        if duplicate && controls_available && !escape {
            let feedback = if selection_changed {
                Some(DUPLICATE_STALE)
            } else if gesture || !out.is_empty() {
                Some("Finish the current note edit before duplicating.")
            } else if self.settle_before_duplicate(target, out) {
                None
            } else if clips.expand {
                self.duplicate_roll_notes(clips, out).err()
            } else {
                self.duplicate_notes(target, ids, out).err()
            };
            self.duplicate_feedback = feedback;
            response.request_focus();
            ui.ctx().request_repaint();
            return;
        }
        if grid_focused {
            painter.rect_stroke(
                area,
                3.0,
                Stroke::new(1.0, themed(SUBTLE)),
                StrokeKind::Inside,
            );
            if gesture || escape {
                return;
            }
            if shortcut_pressed(ui, Modifiers::COMMAND, Key::A) {
                self.selected_notes.extend(ids);
                self.update_note_index(target);
            }
            for (key, direction) in [(Key::PageUp, -1), (Key::PageDown, 1)] {
                if consume(ui, key) && !notes.is_empty() {
                    let index = self
                        .note
                        .map_or(0, |_| self.note_index.saturating_add_signed(direction))
                        .min(notes.len() - 1);
                    self.select_note(target, index);
                    let event = &notes[index];
                    let pitch = event.pitch as u8;
                    self.set_pitch_scroll(grid, grid.reveal_pitch(pitch));
                    if event.start < self.first || event.start > grid.beat(canvas.right()) {
                        self.first = event.start.max(0.0);
                    }
                }
            }
            if clips.expand && self.note.is_some() {
                self.multi_keys(ui, clips, grid, out);
                return;
            }
            if let Some(note) = self.note {
                let original = &notes[self.note_index];
                if shortcut_pressed(ui, Modifiers::NONE, Key::Backspace) {
                    out.extend(
                        self.selected_notes
                            .iter()
                            .rev()
                            .map(|&note| Command::DeleteNote { note }),
                    );
                    self.clear_notes();
                    return;
                }
                for (key, direction) in [(Key::ArrowLeft, -1.0), (Key::ArrowRight, 1.0)] {
                    if roll_arrow(ui, Modifiers::SHIFT, key) {
                        let members = self.selected_roll_notes(clips, self.note);
                        self.resize_with_keys(clips, &members, direction, out);
                    } else if roll_arrow(ui, Modifiers::NONE, key) {
                        let start =
                            original.start + direction * self.edit_grid(clips.active.target).step();
                        if self.selected_notes.len() > 1 {
                            let members = self.selected_note_indices(ids);
                            let delta =
                                group_note_delta(notes, &members, length, start - original.start);
                            if delta.abs() > 1e-9 {
                                out.push(move_selected_notes(&members, notes, delta));
                            }
                        } else {
                            let delta = bounded_note_delta(
                                original.start,
                                original.end,
                                length,
                                start - original.start,
                            );
                            if delta.abs() > 1e-9 {
                                out.push(Command::MoveNote {
                                    note,
                                    start: original.start + delta,
                                });
                            }
                        }
                    }
                }
                for (key, down) in [(Key::ArrowDown, 1), (Key::ArrowUp, -1)] {
                    let fine = roll_arrow(ui, Modifiers::ALT | Modifiers::SHIFT, key);
                    if fine || roll_arrow(ui, Modifiers::ALT, key) {
                        let change = -(down as f64) * if fine { 1.0 } else { 10.0 };
                        for (note, index) in self.selected_note_indices(ids) {
                            let before = number(&target.data["notes"][index]["velocity"], 1.0);
                            let velocity = ((before * 127.0).round_ties_even() + change)
                                .clamp(1.0, 127.0)
                                / 127.0;
                            if velocity != before {
                                out.push(Command::SetNoteVelocity { note, velocity });
                            }
                        }
                        continue;
                    }
                    let octave = roll_arrow(ui, Modifiers::SHIFT, key);
                    if !octave && !roll_arrow(ui, Modifiers::NONE, key) {
                        continue;
                    }
                    let chromatic =
                        octave.then(|| PitchRows::new(false, scale::Scale::default(), &[], None));
                    let map = chromatic.as_ref().unwrap_or(&pitches);
                    let members = self.selected_note_indices(ids);
                    let shift =
                        pitch_delta(map, notes, &members, if octave { down * 12 } else { down });
                    if shift == 0 {
                        continue;
                    }
                    let mut edge = if down > 0 { 127 } else { 0 };
                    for (note, index) in members {
                        let pitch = map.step(notes[index].pitch as u8, shift);
                        out.push(Command::SetNotePitch { note, pitch });
                        edge = if down > 0 {
                            edge.min(pitch)
                        } else {
                            edge.max(pitch)
                        };
                    }
                    self.set_pitch_scroll(grid, grid.reveal_pitch(edge));
                }
            } else if consume(ui, Key::Insert) {
                out.push(self.create_note(target, self.anchor, insertion));
            }
        }
    }

    fn duplicate_notes(
        &mut self,
        target: SelectedClip<'_>,
        ids: &[NoteId],
        out: &mut Vec<Command>,
    ) -> Result<(), &'static str> {
        let focus = self.note.ok_or("Select a note to duplicate.")?;
        let notes = array(&target.data["notes"]);
        let members = self.selected_note_indices(ids);
        if members.len() != self.selected_notes.len() || ids.len() != notes.len() {
            return Err(DUPLICATE_STALE);
        }
        if !members.iter().any(|&(id, _)| id == focus) {
            return Err(DUPLICATE_STALE);
        }
        let mut first = f64::INFINITY;
        let mut last = f64::NEG_INFINITY;
        let mut sources = Vec::with_capacity(members.len());
        for (id, index) in members {
            let value = &notes[index];
            let (start, length) = MidiNoteGeometry::start_and_length(value);
            let start = start
                .filter(|start| start.is_finite())
                .ok_or("A selected note has no valid start.")?;
            let length = length
                .filter(|length| *length > 0.0 && (start + *length).is_finite())
                .ok_or("A selected note has no valid length.")?;
            let pitch = value["pitch"]
                .as_f64()
                .filter(|pitch| (0.0..=127.0).contains(pitch))
                .ok_or("A selected note has no valid MIDI pitch.")?
                as usize;
            first = first.min(start);
            last = last.max(start + length);
            sources.push((id, value, start, length, pitch));
        }
        let step = self.edit_grid(target).step();
        let span = if sources.len() == 1 {
            sources[0].3
        } else {
            last - first
        };
        let shift = span.max(step);
        let limit = source_length(target);
        let mut destinations: [Vec<(f64, f64)>; 128] = std::array::from_fn(|_| Vec::new());
        let mut commands = Vec::with_capacity(sources.len());
        let mut values = Vec::with_capacity(sources.len());
        let mut focused = 0;
        for (note, original, start, length, pitch) in sources {
            let next = start + shift;
            let end = next + length;
            if next < 0.0 || next <= start || !end.is_finite() || end <= next {
                return Err(DUPLICATE_OUTSIDE);
            }
            // A copy that starts past the clip's end is dropped. The others stay.
            if next >= limit - 1e-9 {
                continue;
            }
            if note == focus {
                focused = values.len();
            }
            let (command, copy, end) =
                self.copy_note(target, (note, original), (target.id, next, limit))?;
            values.push(copy);
            commands.push(command);
            destinations[pitch].push((next, end));
        }
        if commands.is_empty() {
            return Err(DUPLICATE_OUTSIDE);
        }
        for spans in &mut destinations {
            spans.sort_unstable_by(|left, right| left.0.total_cmp(&right.0));
            let mut previous_end = f64::NEG_INFINITY;
            for (start, end) in spans {
                if previous_end > *start + 1e-9 {
                    return Err(DUPLICATE_OVERLAP);
                }
                previous_end = previous_end.max(*end);
                *end = previous_end;
            }
        }
        let original_ids = overwrite::duplicate(target, ids, &destinations, &mut commands)?;
        self.note_copy = Some(PendingNoteCopy {
            before: target.session.stamp(),
            original_ids,
            values,
            focused,
        });
        out.extend(commands);
        Ok(())
    }

    fn edit_grid<'a>(&self, target: SelectedClip<'a>) -> EditGrid<'a> {
        EditGrid {
            meter: roll_bars(target),
            settings: self.grid_settings,
            zoom: self.zoom.max(MIN_ZOOM),
            bar: f64::from(project_bar(target.session)),
        }
    }

    fn snap(&self, target: SelectedClip<'_>, local: f64) -> f64 {
        if self.grid_settings.snap {
            self.edit_grid(target).snap(target.clip.start + local) - target.clip.start
        } else {
            local
        }
    }

    pub(super) fn delete_double_click(
        &mut self,
        response: &egui::Response,
        hit: NoteId,
        shift: bool,
        out: &mut Vec<Command>,
    ) {
        if self.tools.current(false) == tools::Tool::Select
            && crate::workspace_ui::pointer_double_click(response)
            && !shift
            && self.just_drawn.take() != Some(hit)
        {
            out.push(Command::DeleteNote { note: hit });
            self.selected_notes.remove(&hit);
            if self.note == Some(hit) {
                self.note = None;
            }
        } else {
            self.just_drawn = None;
        }
    }

    fn select_grid_note(
        &mut self,
        response: &egui::Response,
        clips: &ClipSet<'_>,
        grid: RollGeometry<'_>,
        pointer: Pos2,
    ) -> Option<Command> {
        if !response.clicked_by(egui::PointerButton::Primary) || !grid.contains_row(pointer.y) {
            return None;
        }
        let double = crate::workspace_ui::pointer_double_click(response);
        let add = if self.single_click_adds_note {
            !double
        } else {
            double
        };
        if !add {
            if !self.single_click_adds_note {
                self.empty_click = Some((
                    clips.active.target.session.stamp(),
                    pointer,
                    response.ctx.input(|i| i.time),
                ));
            }
            return None;
        }
        self.note_at_grid_position(clips, grid, pointer)
    }

    fn note_at_grid_position(
        &self,
        clips: &ClipSet<'_>,
        grid: RollGeometry<'_>,
        pointer: Pos2,
    ) -> Option<Command> {
        let beat = grid.beat(pointer.x);
        let pitch = grid.pitch(pointer.y);
        if clips.expand || clips.multi() {
            self.create_multi_note(clips, beat, pitch)
        } else {
            let local = clips.local_in_clip(clips.active, beat)?;
            Some(self.create_note(clips.active.target, local, pitch))
        }
    }

    fn create_note(&self, target: SelectedClip<'_>, start: f64, pitch: u8) -> Command {
        let length = self.new_note_length(target, false);
        let end = source_length(target);
        let start = self.snap(target, start).clamp(0.0, end - MIN_LENGTH);
        let velocity = self.draw_defaults.map_or(0.8, |(_, velocity)| velocity);
        Command::CreateNote {
            clip: target.id,
            pitch,
            start,
            length: length.max(MIN_LENGTH).min(end - start),
            velocity,
        }
    }

    fn note_properties(&mut self, ui: &mut Ui, clips: &ClipSet<'_>, out: &mut Vec<Command>) {
        let members = self.selected_roll_notes(clips, self.note);
        let Some(primary) = members.first() else {
            let mut opened_cc = None;
            ui.add_enabled_ui(!self.dragging_notes() && !self.tools.active(), |ui| {
                opened_cc = self
                    .pitch_expression
                    .show(ui, clips, &self.selected_notes, out);
            });
            if let Some(cc) = opened_cc {
                self.lanes.roll_expression = false;
                self.controller_lanes.show_controller(cc);
            }
            return;
        };
        let note = primary.id;
        let target = primary.clip.target;
        let data = primary.data();
        let multi = members.len() > 1;
        ui.push_id(note, |ui| {
            ui.horizontal_wrapped(|ui| {
                if multi {
                    let mut low = 127;
                    let mut high = 0;
                    let mut quiet = 127;
                    let mut loud = 0;
                    for member in &members {
                        let pitch = member.note.pitch as u8;
                        let v =
                            (number(&member.data()["velocity"], 1.) * 127.).round_ties_even() as u8;
                        low = low.min(pitch);
                        high = high.max(pitch);
                        quiet = quiet.min(v);
                        loud = loud.max(v);
                    }
                    ui.label(secondary(format!(
                        "{} notes · Pitch {low}–{high} · Velocity {quiet}–{loud}",
                        members.len()
                    )));
                }
                let pitch = number(&data["pitch"], 60.0);
                if let Some(value) = numeric_edit(ui, "Pitch", pitch, 0.0..=127.0, 1.0) {
                    let pitch = value.round() as u8;
                    out.extend(
                        members
                            .iter()
                            .filter(|n| n.note.pitch as u8 != pitch)
                            .map(|n| Command::SetNotePitch { note: n.id, pitch }),
                    );
                }
                if !multi {
                    let start = number(&data["start"], 0.0);
                    let bounds = primary.clip.source_bounds();
                    let end = bounds.end;
                    let length = number(&data["length"], MIN_LENGTH);
                    if let Some(value) = numeric_edit(
                        ui,
                        "Start",
                        start,
                        bounds.start..=(end - length).max(bounds.start),
                        0.125,
                    ) {
                        out.push(Command::MoveNote { note, start: value });
                    }
                    if let Some(value) = numeric_edit(
                        ui,
                        "Length",
                        length,
                        MIN_LENGTH..=(end - start).max(MIN_LENGTH),
                        0.125,
                    ) {
                        if value < length && data["mpe"].is_object() {
                            out.push(Command::TransformMidiNotes {
                                clip: target.id,
                                changes: vec![(
                                    note,
                                    Some(ndms_session::SessionNote {
                                        pitch: pitch as u8,
                                        start,
                                        length: value,
                                        velocity: number(&data["velocity"], 1.),
                                        articulation: data["articulation"].as_u64().unwrap_or(0)
                                            as u32,
                                    }),
                                )],
                                additions: Vec::new(),
                            });
                        } else {
                            out.push(Command::SetNoteLength {
                                note,
                                length: value,
                            });
                        }
                    }
                }
                let (value, readout) = live_numeric_edit(
                    ui,
                    "Velocity",
                    number(&data["velocity"], 1.0),
                    0.0..=1.0,
                    0.01,
                );
                if readout.hovered() && !readout.has_focus() {
                    self.wheel_velocity(ui, clips, None, out);
                }
                if let Some(value) = value {
                    out.extend(
                        members
                            .iter()
                            .filter(|n| number(&n.data()["velocity"], 1.) != value)
                            .map(|n| Command::SetNoteVelocity {
                                note: n.id,
                                velocity: value,
                            }),
                    );
                }
                let art = data["articulation"].as_u64();
                let map = &target.track_data["articulationMap"];
                if !array(&map["articulations"]).is_empty() || art.is_some_and(|id| id != 0) {
                    let id = art.unwrap_or(0);
                    let label = if id == 0 {
                        "Default"
                    } else {
                        array(&map["articulations"])
                            .iter()
                            .find(|entry| {
                                entry["id"].as_u64() == Some(id) && articulation::enabled(entry)
                            })
                            .and_then(|entry| entry["name"].as_str())
                            .unwrap_or("Missing articulation")
                    };
                    if multi || ui.available_size_before_wrap().x < ui.spacing().combo_width {
                        ui.end_row();
                    }
                    egui::ComboBox::from_id_salt("articulation")
                        .selected_text(label)
                        .show_ui(ui, |ui| self.articulation_choices(ui, clips, target, out));
                }
                if ui.available_size_before_wrap().x < ui.spacing().combo_width {
                    ui.end_row();
                }
                let mut opened_cc = None;
                ui.add_enabled_ui(self.drag.is_none() && !self.tools.active(), |ui| {
                    opened_cc = self
                        .pitch_expression
                        .show(ui, clips, &self.selected_notes, out);
                });
                if let Some(cc) = opened_cc {
                    self.lanes.roll_expression = false;
                    self.controller_lanes.show_controller(cc);
                }
            })
        });
    }

    fn midi_side_panel(
        &mut self,
        ui: &mut Ui,
        clips: &ClipSet<'_>,
        out: &mut Vec<Command>,
    ) -> (Rect, bool) {
        let target = clips.active.target;
        let mut panel = self.clip_panel.midi;
        self.roll_envelopes.begin_roll(ui, clips, &mut panel);
        let show_point_sections = self.roll_envelopes.envelope();
        let mut generate_shown = false;
        let mut preview_started = false;
        let sections = [
            (Section::EnvelopePoints, 7.0),
            (Section::EnvelopeTransform, 8.0),
            (Section::EnvelopeShapes, 7.0),
            (Section::EnvelopeCleanUp, 6.0),
            (
                Section::Clip,
                if midi_loop(target.data).is_some() {
                    15.0
                } else {
                    8.0
                },
            ),
            (Section::Notes, if self.note.is_some() { 7.0 } else { 3.0 }),
            (Section::Scale, 3.0),
            (Section::Display, 5.0),
            (Section::Generate, f32::INFINITY),
        ];
        let bounds = side_panel::show(
            ui,
            self.clip_panel_side,
            &mut panel,
            if show_point_sections {
                &sections
            } else {
                &sections[4..]
            },
            Section::Notes,
            |ui, section, picked| match section {
                Section::EnvelopePoints
                | Section::EnvelopeTransform
                | Section::EnvelopeShapes
                | Section::EnvelopeCleanUp => self.roll_envelopes.panel_section(
                    ui,
                    target,
                    section,
                    audio_tools::Material::midi(target),
                    self.show_time
                        .then(|| target.song.tempo.clock_bpm(self.playhead)),
                    picked,
                ),
                Section::Clip => {
                    self.midi_properties(ui, target, out, true);
                    if ClipSet::can_expand(&clips.clips) {
                        ui.checkbox(&mut self.clip_panel.expand_notes, crate::settings::loc("Auto expand"))
                        .on_hover_text(crate::settings::loc("Grow MIDI clips when notes are drawn, moved, copied or stretched past an edge"));
                    }
                }
                Section::Notes => {
                    self.quantize_menu(ui, clips);
                    if !self.selected_notes.is_empty() {
                        side_panel::more(ui, 6.0, |ui| self.note_properties(ui, clips, out));
                    } else {
                        ui.label(secondary(crate::settings::loc(
                            "Select a note to edit its properties.",
                        )));
                    }
                }
                Section::Scale => {
                    ui.horizontal_wrapped(|ui| self.scale.controls(ui));
                    ui.checkbox(
                        &mut self.tools.options.keep_scale,
                        crate::settings::loc("Keep drawn notes in the scale"),
                    );
                    let remove = || {
                        ClipSet::unique_notes(
                            clips
                                .clips
                                .iter()
                                .filter(|c| !c.locked)
                                .flat_map(|c| (0..c.notes.len()).filter_map(|i| c.note(i))),
                        )
                        .filter(|n| !self.scale.contains(n.note.pitch as i32))
                    };
                    if ui
                        .add_enabled(
                            self.scale.enabled && remove().next().is_some(),
                            egui::Button::new(crate::settings::loc("Remove out of scale")),
                        )
                        .clicked()
                    {
                        out.extend(remove().map(|n| Command::DeleteNote { note: n.id }));
                        self.clear_notes();
                    }
                    let folded = target.track_data["pianoFold"].as_bool().unwrap_or(false);
                    let mut requested = folded;
                    if ui
                        .add_enabled(
                            self.drag.is_none() && !self.tools.active(),
                            egui::Checkbox::new(&mut requested, "Fold"),
                        )
                        .changed()
                    {
                        out.push(Command::SetPianoFold {
                            track: target.track.id,
                            on: requested,
                        });
                    }
                }
                Section::Display => {
                    ui.checkbox(
                        &mut self.label_all_notes,
                        crate::settings::loc("Label all notes"),
                    );
                    let speed = &mut self.clip_panel.wheel_quarters;
                    if ui
                        .add(
                            egui::Slider::new(speed, 0..=8)
                                .text("Shift + wheel")
                                .custom_formatter(|value, _| {
                                    if value == 0. {
                                        "Off".to_owned()
                                    } else {
                                        format!("{}×", value / 4.)
                                    }
                                }),
                        )
                        .on_hover_text(crate::settings::loc("Note velocity steps per wheel notch"))
                        .changed()
                    {
                        self.velocity_wheel = None;
                    }
                    if !array(&target.track_data["articulationMap"]["articulations"]).is_empty() {
                        ui.checkbox(
                            &mut self.clip_panel.articulation_colours,
                            crate::settings::loc("Colour by articulation"),
                        );
                    }
                }
                Section::Generate => {
                    generate_shown = true;
                    self.tools.generate.open();
                    preview_started = self.show_generate(ui, clips, out);
                }
                _ => unreachable!(),
            },
        );
        if !generate_shown {
            self.tools.generate.hide();
        } else if !self.tools.generate.is_open() {
            panel.picked = Section::Notes;
            ui.ctx().request_repaint();
        }
        self.clip_panel.midi = panel;
        (bounds, preview_started)
    }

    /// The active clip's envelope over its notes (ClipEditorView.cs:485, EnvOverlay).
    fn roll_envelope(
        &mut self,
        response: &egui::Response,
        clips: &ClipSet<'_>,
        grid: RollGeometry<'_>,
        playhead: f64,
        out: &mut Vec<Command>,
    ) {
        let target = clips.active.target;
        let canvas = grid.canvas;
        response
            .ctx
            .layer_painter(response.layer_id)
            .with_clip_rect(canvas.intersect(response.interact_rect))
            .rect_filled(canvas, 0.0, themed(WELL).gamma_multiply(0.7));
        let frame = audio_tools::Frame {
            rect: Rect::from_min_max(
                pos2(grid.x(target.clip.start - clips.origin), canvas.top() + 6.0),
                pos2(
                    grid.x(target.clip.end - clips.origin),
                    canvas.bottom() - 6.0,
                ),
            ),
            visible: canvas,
            material: audio_tools::Material::midi(target),
            grid: self.edit_grid(target),
            grid_start: target.clip.start,
            clock: None,
        };
        let shown = self
            .roll_envelopes
            .envelopes(response, target, frame, playhead, out);
        self.roll_envelopes.paint(response, frame, &shown);
    }

    fn midi_properties(
        &self,
        ui: &mut Ui,
        target: SelectedClip<'_>,
        out: &mut Vec<Command>,
        in_panel: bool,
    ) {
        let clip = target.id;
        let length = (target.clip.end - target.clip.start).max(MIN_LENGTH);
        if let Some(scene) = target.session_slot {
            if let Some(length_beats) = field::slot_length(ui, target, length) {
                out.push(Command::SetSessionSlotLength {
                    track: target.track.id,
                    scene,
                    length_beats,
                });
            }
            return;
        }
        if let Some(start) = field::start(ui, target) {
            let place = (clip, target.track.id, start);
            out.push(target.session.arrangement_move(vec![place]));
        }
        if let Some(length_beats) = field::length(ui, target, length) {
            out.push(Command::ResizeMidiClip { clip, length_beats });
        }
        let region = midi_loop(target.data);
        let mut enabled = region.is_some();
        if ui
            .checkbox(&mut enabled, crate::settings::loc("Loop source"))
            .changed()
        {
            let region = enabled.then_some(ClipLoop {
                begin: 0.0,
                end: length,
                offset: 0.0,
                duration: None,
            });
            out.push(Command::SetClipLoop {
                clip,
                loop_region: region,
            });
        }
        let mut details = |ui: &mut Ui| {
            if let Some(mut region) = region {
                if let Some(period) =
                    field::duration(ui, target, "Loop length", region.end - region.begin)
                {
                    out.push(Command::SetClipLoop {
                        clip,
                        loop_region: Some(ClipLoop {
                            end: region.begin + period,
                            ..region
                        }),
                    });
                }
                let begin = numeric_edit(
                    ui,
                    "Loop in",
                    region.begin,
                    0.0..=(region.end - MIN_LENGTH).max(0.0),
                    0.125,
                );
                let end = numeric_edit(
                    ui,
                    "Loop out",
                    region.end,
                    (region.begin + MIN_LENGTH)..=1e6,
                    0.125,
                );
                let offset = numeric_edit(ui, "Loop offset", region.offset, 0.0..=1e6, 0.125);
                if begin.is_some() || end.is_some() || offset.is_some() {
                    region.begin = begin.unwrap_or(region.begin);
                    region.end = end.unwrap_or(region.end);
                    region.offset = offset
                        .unwrap_or(region.offset)
                        .rem_euclid(region.end - region.begin);
                    out.push(Command::SetClipLoop {
                        clip,
                        loop_region: Some(region),
                    });
                }
            }
            if let Some(beat) = numeric_edit(
                ui,
                "Trim start (beat)",
                target.clip.start + 1.0,
                1.0..=(target.clip.end + 1.0 - MIN_LENGTH).max(1.0),
                0.125,
            ) {
                out.push(Command::TrimMidiClipStart {
                    clip,
                    start_beat: beat - 1.0,
                });
            }
            let duplicate = ui.button("Duplicate linked").clicked();
            if duplicate {
                out.push(Command::DuplicateClip {
                    clip,
                    track: target.track.id,
                    start_beat: target.clip.end,
                    linked: true,
                });
            }
            let make_unique = target.data["clipSourceId"].is_number()
                && ui.button(crate::settings::loc("Make unique")).clicked();
            if make_unique {
                out.push(Command::MakeClipUnique { clip });
            }
            if (duplicate || make_unique) && egui::containers::menu::is_in_menu(ui) {
                ui.close();
            }
        };
        if in_panel {
            side_panel::more(ui, if region.is_some() { 11.0 } else { 4.0 }, details);
        } else {
            details(ui);
        }
    }

    fn audio(
        &mut self,
        ui: &mut Ui,
        target: SelectedClip<'_>,
        assets: &Assets,
        position: f64,
        out: &mut Vec<Command>,
    ) {
        let ClipContent::Audio {
            reference,
            gain,
            reverse,
            ..
        } = &target.clip.content
        else {
            return;
        };
        let clip = target.id;
        let wave_result = assets.waveforms.get(reference);
        let wave = wave_result.and_then(|result| result.as_ref().ok());
        let offset = number(&target.data["sourceOffsetFrames"], 0.0);
        let length = wave.map_or(0, |wave| {
            let playback_frames = wave.frames.saturating_sub(offset as usize) as u64;
            target.data["lengthFrames"]
                .as_u64()
                .filter(|length| *length > 0)
                .map_or(playback_frames, |length| length.min(playback_frames))
        });
        let source = wave
            .filter(|_| length > 0)
            .map(|wave| offset..(offset + length as f64).min(wave.frames as f64));
        let warped = target.data["warpEnabled"].as_i64().unwrap_or(0) != 0;
        let mut mapping = source
            .clone()
            .filter(|_| warped)
            .and_then(|source| warp::Timing::read(target, source, true, 0.));
        let tempo = &target.song.tempo;
        let ratio = (number(&target.data["pitchSemitones"], 0.0) / 12.0).exp2();
        let retained = audio_tools::RetainedTime::read(target.data);
        let (clock, anchor) = retained.as_ref().map_or(
            (
                tempo,
                target.clip.start - number(&target.data["loopTiming"]["offset"], 0.),
            ),
            |time| (&time.clock, time.anchor),
        );
        let begin = clock.seconds_at(anchor);
        let source_length = |frames: f64| {
            wave.map_or(0., |wave| {
                clock.beat_at_seconds(begin + frames / (f64::from(wave.sample_rate) * ratio))
                    - anchor
            })
        };
        let material = audio_tools::Material::new(
            target,
            mapping
                .as_ref()
                .map_or_else(|| source_length(length as f64), warp::Timing::length),
            retained.as_ref(),
        );
        self.warp_detector.poll(
            target,
            source.clone(),
            wave.map_or(0, |wave| wave.sample_rate),
            material.length,
            out,
        );
        let split_frame = if self.anchor > 0.0 {
            self.anchor as u64
        } else {
            // The cut plays the whole frames before the playhead, as Nota's split does
            // (ClipHelpers.h:186, 217).
            wave.map_or(0, |wave| {
                let elapsed = tempo.seconds_at(position) - tempo.seconds_at(anchor);
                ndms_session::whole_frames(elapsed * f64::from(wave.sample_rate) * ratio) as u64
            })
        };
        let can_split = target.session_slot.is_none()
            && audio_split_supported(target.data)
            && (1..length).contains(&split_frame);
        let playback = |ui: &mut Ui, out: &mut Vec<Command>| {
            let gain = ui.horizontal(|ui| clip_gain(ui, *gain)).inner;
            out.extend(gain.map(|gain| Command::SetClipGain { clip, gain }));
            ui.horizontal_wrapped(|ui| {
                clip_pitch(ui, clip, number(&target.data["pitchSemitones"], 0.0), out);
                let mut reversed = *reverse;
                if ui
                    .checkbox(&mut reversed, crate::settings::loc("Reverse"))
                    .changed()
                {
                    out.push(Command::SetClipReversed { clip, reversed });
                }
            });
        };
        let mut clip_controls = |ui: &mut Ui, out: &mut Vec<Command>, in_panel| {
            if target.session_slot.is_none() {
                let mut active = target.clip.active;
                if ui
                    .checkbox(&mut active, crate::settings::loc("Active"))
                    .changed()
                {
                    out.push(Command::SetClipActive { clip, active });
                }
                take_control(ui, target, out);
            }
            if let Some(wave) = wave.filter(|_| length > 0 && !warped) {
                let trim = |ui: &mut Ui, out: &mut Vec<Command>| {
                    audio_trim(ui, target, wave, offset, length, out);
                };
                if target.session_slot.is_none()
                    && audio_split_supported(target.data)
                    && ui
                        .add_enabled(can_split, egui::Button::new(crate::settings::loc("Split")))
                        .on_hover_text(crate::settings::loc(
                            "Split at the marked waveform position or playhead",
                        ))
                        .clicked()
                {
                    out.push(Command::SplitAudioClip { clip, split_frame });
                    self.anchor = 0.0;
                }
                if in_panel {
                    side_panel::more(ui, 4.0, |ui| trim(ui, out));
                } else {
                    trim(ui, out);
                }
            }
        };
        let mut panel = self.clip_panel.audio;
        self.audio_tools.begin(ui, target, &mut panel);
        let sample_sections = [
            (Section::Clip, 8.0),
            (Section::Playback, 4.0),
            (Section::Warp, 4.0),
            (Section::Adsr, 9.0),
            (Section::EnvelopePoints, 7.0),
            (Section::EnvelopeTransform, 8.0),
            (Section::EnvelopeShapes, 7.0),
            (Section::EnvelopeCleanUp, 6.0),
        ];
        let show_point_sections = self.audio_tools.envelope();
        let clock_bpm = target.song.tempo.clock_bpm(self.playhead);
        let adsr_length = if retained.is_some() {
            material.shape_length
        } else {
            target.clip.end - target.clip.start
        };
        let mut inline_adsr = false;
        let mut value_preview = None;
        let bounds = if panel.shown {
            side_panel::show(
                ui,
                self.clip_panel_side,
                &mut panel,
                if show_point_sections {
                    &sample_sections
                } else {
                    &sample_sections[..4]
                },
                Section::Clip,
                |ui, section, picked| match section {
                    Section::Clip => clip_controls(ui, out, true),
                    Section::Playback => playback(ui, out),
                    Section::Warp => {
                        if let Some((source, wave)) = source.clone().zip(wave) {
                            mapping = warp::controls(
                                ui,
                                target,
                                wave,
                                source,
                                material.length,
                                (&mut self.warp_detector, self.language),
                                out,
                            );
                        } else {
                            ui.label(secondary(crate::settings::loc(
                                "Source audio required for warp.",
                            )));
                        }
                    }
                    Section::Adsr => {
                        adsr_control(
                            ui,
                            target,
                            (adsr_length, clock_bpm),
                            out,
                            true,
                            &mut value_preview,
                        );
                    }
                    Section::EnvelopePoints
                    | Section::EnvelopeTransform
                    | Section::EnvelopeShapes
                    | Section::EnvelopeCleanUp => {
                        self.audio_tools.panel_section(
                            ui,
                            target,
                            section,
                            material,
                            self.show_time
                                .then(|| target.song.tempo.clock_bpm(self.playhead)),
                            picked,
                        );
                    }
                    _ => unreachable!(),
                },
            )
        } else {
            playback(ui, out);
            clip_controls(ui, out, false);
            inline_adsr = adsr_control(
                ui,
                target,
                (adsr_length, clock_bpm),
                out,
                false,
                &mut value_preview,
            );
            if let Some((source, wave)) = source.zip(wave) {
                mapping = warp::controls(
                    ui,
                    target,
                    wave,
                    source,
                    material.length,
                    (&mut self.warp_detector, self.language),
                    out,
                );
            }
            ui.available_rect_before_wrap()
        };
        self.clip_panel.audio = panel;
        self.adsr_value_preview =
            value_preview.map(|shape| (target.id, target.session.stamp(), shape));
        let ui = &mut side_panel::canvas(ui, bounds);
        ui.horizontal_wrapped(|ui| {
            self.audio_tools
                .bar(ui, target, material, &mut self.clip_panel.audio, out);
        });
        let adsr_handles = self.audio_tools.adsr() || inline_adsr && !self.audio_tools.envelope();
        if !adsr_handles {
            self.adsr_drag = None;
        }
        let Some(wave) = wave else {
            self.audio_tools.cancel();
            if wave_result.is_some() {
                ui.colored_label(
                    themed(DANGER),
                    crate::settings::loc("Source audio is missing or unreadable."),
                );
            } else {
                ui.label(secondary(crate::settings::loc("Reading source audio…")));
            }
            return;
        };
        if length == 0 {
            self.audio_tools.cancel();
            ui.colored_label(
                themed(DANGER),
                crate::settings::loc("No audio frames in the selected source range."),
            );
            return;
        }
        let split = wave.stereo && self.clip_panel.split_channels;
        let envelope = self.audio_tools.envelope();
        if let Some(mapping) = mapping {
            self.grid_scale = warp::waveform(
                ui,
                target,
                wave,
                (mapping, retained.as_ref()),
                (position, &mut self.seek),
                target.song.tempo.clock_bpm(self.playhead),
                &mut self.grid_settings,
                (self.show_time, split),
                &mut self.warp_drag,
                &mut self.audio_tools,
                (&mut self.adsr_drag, adsr_handles, value_preview),
                self.language,
                out,
            );
            return;
        }

        let brackets = !envelope
            && !adsr_handles
            && source_editable(target.data)
            && offset >= 0.0
            && offset + length as f64 <= wave.frames as f64;
        let mut window = audio_tools::Window {
            start: offset,
            end: offset + length as f64,
            total: wave.frames as f64,
            reversed: *reverse,
        };
        let meter = audio_tools::local_meter(target);
        let bar = f64::from(project_bar(target.session));
        let response = self.audio_tools.view.show(
            ui,
            window,
            wave.frames,
            envelope || adsr_handles,
            |ui, pixels| {
                let played_width = pixels * length as f64 / window.total;
                ui.horizontal(|ui| {
                    self.grid_settings.control(
                        ui,
                        GridScale {
                            zoom: played_width / material.length,
                            bar,
                        },
                        true,
                    );
                    if !envelope && !adsr_handles {
                        let tr = Translation::shared(ui.ctx());
                        ui.label(secondary(tr.text("Enable Warp to snap samples.")));
                    }
                });
            },
        );
        let rect = response.rect;
        let axis = self.audio_tools.view.axis(rect, window.total);
        response.widget_info(|| {
            WidgetInfo::labeled(
                WidgetType::Button,
                true,
                if self.audio_tools.envelope() {
                    "Audio clip envelope"
                } else {
                    if target.session_slot.is_some() {
                        "Audio waveform"
                    } else {
                        "Audio waveform split position"
                    }
                },
            )
        });
        let tool = self.audio_tools.tool(ui, &response);
        let trimming = self
            .audio_tools
            .trim(&response, target, &mut window, axis, None, brackets);
        let played = window.end - window.start;
        if trimming
            && audio_view::primary_release(&response).is_some()
            && (window.start != offset || played.round() as u64 != length)
        {
            out.push(Command::SetAudioClipTrim {
                clip,
                source_offset_frames: window.start,
                length_frames: played.round() as u64,
            });
            self.anchor = 0.0;
        }
        let rate = f64::from(wave.sample_rate) * ratio;
        let shown_length = source_length(played);
        let material = audio_tools::Material::new(target, shown_length, retained.as_ref());
        let played_at = |x| axis.at(x) - window.played_start();
        let x_at = |frames| axis.x(frames + window.played_start());
        let local_at = |x| clock.beat_at_seconds(begin + played_at(x) / rate) - anchor;
        let beat_at = |x| material.song_beat(local_at(x));
        let frame = played_frame(rect, [x_at(0.), x_at(played)], material.shape_length);
        let edit = edit_waveform_adsr(
            &response,
            &mut self.adsr_drag,
            target,
            frame,
            (adsr_handles, value_preview),
            out,
        );
        let edit_frame = audio_tools::Frame {
            rect: frame.rect,
            visible: frame.rect,
            grid_start: 0.0,
            material,
            grid: EditGrid {
                meter: &meter,
                settings: self.grid_settings,
                zoom: f64::from(x_at(played) - x_at(0.)) / shown_length,
                bar,
            },
            clock: Some((clock, anchor)),
        };
        self.seek = self.audio_tools.scrub_waveform(
            &response,
            target,
            edit_frame,
            position,
            |pos, alt| trimming || adsr_handles && frame.over_handle(pos, edit.preview, alt),
            |x, _| beat_at(x.clamp(rect.left(), rect.right())),
        );
        let position = self.seek.unwrap_or(position);
        if let Some(pointer) = response.interact_pointer_pos().filter(|_| {
            response.clicked()
                && !trimming
                && !adsr_handles
                && !edit.owns_pointer
                && !envelope
                && !self.audio_tools.scrubbing()
        }) {
            response.request_focus();
            if tool == tools::Tool::Split && pointer.y >= rect.top() + TIME_HEADER {
                audio_tools::split(target, beat_at(pointer.x), out);
            } else if audio_split_supported(target.data) {
                self.anchor = played_at(pointer.x).clamp(0.0, played).round();
            }
        }
        if response.has_focus()
            && !trimming
            && !self.audio_tools.scrubbing()
            && !envelope
            && can_split
            && consume(ui, Key::S)
        {
            out.push(Command::SplitAudioClip { clip, split_frame });
            self.anchor = 0.0;
        }
        let painter = ui.painter().with_clip_rect(rect);
        painter.rect_filled(rect, 4.0, themed(WELL));
        let shown = self
            .audio_tools
            .envelopes(&response, target, edit_frame, position, out);
        let wave_area = wave_area(&painter, rect);
        for (row, _) in audio_view::channel_areas(wave_area, split) {
            let middle = Stroke::new(1.0, role("GridBeat")); // AudioClipEditorView.cs:788
            painter.hline(row.x_range(), row.center().y, middle);
        }
        if envelope {
            self.grid_scale = Some(edit_frame.grid.scale());
            edit_frame.paint_grid(&painter);
        }
        let source_at = |x| window.mirror(axis.at(x));
        let (detail, base) = self
            .audio_tools
            .detail
            .visible(target, wave, &painter, wave_area, source_at);
        audio_view::waveform_with_envelope(
            &painter,
            wave_area,
            detail,
            audio_view::WaveLook {
                style: WaveformStyle::Smooth,
                ink: track_color(target.track.color),
                shaped: edit.preview != ClipAdsr::default() || !shown.volume.is_empty(),
                split,
            },
            |x| source_at(x) - base,
            |x| {
                let beat = local_at(x);
                if !(0. ..=shown_length).contains(&beat) {
                    return *gain as f32;
                }
                *gain as f32
                    * material.gain(edit.preview, beat, adsr_handles)
                    * audio_tools::volume_at(&shown.volume, beat)
            },
        );
        material.paint_adsr(
            &painter,
            frame,
            &edit,
            adsr_handles,
            tempo.clock_bpm(self.playhead),
        );
        paint_audio_ruler(
            &painter,
            rect,
            target.song,
            self.show_time,
            [beat_at(rect.left()), beat_at(rect.right())],
            |beat| x_at((clock.seconds_at(anchor + material.local_beat(beat)) - begin) * rate),
        );
        if brackets {
            window.paint(&painter, wave_area, axis);
        }
        if let Some(local) = material.position(position) {
            painter.vline(
                edit_frame.x(local),
                rect.y_range(),
                Stroke::new(1.0, themed(AMBER)),
            );
        }
        if self.anchor > 0.0 && (1..length).contains(&split_frame) {
            let x = x_at(split_frame as f64);
            painter.vline(x, rect.y_range(), Stroke::new(1.0, themed(AMBER)));
            painter.text(
                pos2(x + 5.0, rect.top() + 3.0),
                Align2::LEFT_TOP,
                format!("{split_frame} fr"),
                numeric(10.0),
                themed(AMBER),
            );
        }
        self.audio_tools.paint(&response, edit_frame, &shown);
        if response.has_focus() {
            painter.rect_stroke(
                rect,
                4.0,
                Stroke::new(1.0, themed(SUBTLE)),
                StrokeKind::Inside,
            );
        }
    }
}

/// The part of an audio view under its marker strip, with the line that ends the strip.
fn wave_area(painter: &egui::Painter, rect: Rect) -> Rect {
    let area = Rect::from_min_max(pos2(rect.left(), rect.top() + WAVE_TOP), rect.max);
    painter.hline(
        area.x_range(),
        area.top() - 0.5,
        Stroke::new(1.0, themed(GRID)),
    );
    area
}

fn paint_audio_ruler(
    painter: &egui::Painter,
    rect: Rect,
    song: &Song,
    show_time: bool,
    [start, end]: [f64; 2],
    x_at_beat: impl Fn(f64) -> f32,
) {
    let ruler = Rect::from_min_size(rect.min, vec2(rect.width(), TIME_HEADER));
    let painter = painter.with_clip_rect(ruler);
    if show_time {
        let tempo = &song.tempo;
        crate::workspace_ui::time_ruler::paint(
            &painter,
            ruler,
            tempo.seconds_at(start),
            tempo.seconds_at(end),
            |seconds| x_at_beat(tempo.beat_at_seconds(seconds)),
        );
        return;
    }
    let bars = &song.bars;
    let beat_width = f64::from(x_at_beat(end) - x_at_beat(start)).abs() / (end - start);
    if !beat_width.is_finite() || beat_width <= 0.0 {
        return;
    }
    let from = bars.bar_at_beat(start);
    let to = bars.bar_at_beat(end);
    let digits = to.saturating_add(1).to_string().len();
    let digit_width = f64::from(digit_width(&painter));
    let bar_beats = bars.at_beat(start).marker.beats_per_bar();
    let (label, tick) = ruler_steps(beat_width, bar_beats, digits, digit_width);
    for bar in from..=to {
        let origin = bars.beat_at_bar(bar);
        let step = match tick {
            RulerStep::Bars(every) if bar % every != 0 => continue,
            RulerStep::Bars(_) => f64::INFINITY,
            RulerStep::Beats(step) => step,
        };
        let length = bars.beat_at_bar(bar.saturating_add(1)) - origin;
        let visible = |beat: f64| (beat - origin).clamp(0.0, length);
        let first = (visible(start) / step).floor() as u64;
        for index in first.. {
            let beat = if index == 0 { 0.0 } else { index as f64 * step };
            if beat > visible(end) || beat >= length - 1e-6 {
                break;
            }
            let x = x_at_beat(origin + beat);
            let labelled = match label {
                RulerStep::Bars(every) => beat == 0.0 && bar % every == 0,
                RulerStep::Beats(step) => (beat / step).fract() == 0.0,
            };
            let top = if labelled {
                ruler.top()
            } else {
                ruler.bottom() - 6.0
            };
            painter.vline(x, top..=ruler.bottom(), Stroke::new(1.0, themed(SUBTLE)));
            if labelled {
                painter.text(
                    pos2(x + 4.0, ruler.top() + 1.0),
                    Align2::LEFT_TOP,
                    ruler_label(bar, beat),
                    numeric(10.0),
                    themed(MUTED),
                );
            }
        }
    }
}

/// The distance between two marks of a ruler.
#[derive(Clone, Copy, Debug, PartialEq)]
enum RulerStep {
    Beats(f64),
    Bars(u32),
}

/// The finest steps with room for a label and for a tick (AudioClipEditorView.cs:2042-2051).
fn ruler_steps(
    beat_width: f64,
    bar_beats: f64,
    digits: usize,
    digit_width: f64,
) -> (RulerStep, RulerStep) {
    let bars = |least: f64| {
        let every = (least / (bar_beats * beat_width)).max(1.0).log2().ceil();
        RulerStep::Bars(1 << every.min(16.0) as u32)
    };
    let room = |characters: usize| (digits + characters) as f64 * digit_width + 16.0;
    // "9.2.3" on a 16th, "9.2" on a beat and "9" on a bar.
    let label = [(0.25, 4), (0.5, 4), (1.0, 2)]
        .into_iter()
        .find(|&(step, characters)| step < bar_beats && step * beat_width >= room(characters))
        .map_or_else(|| bars(room(0)), |(step, _)| RulerStep::Beats(step));
    let finest = match label {
        RulerStep::Beats(step) => step,
        RulerStep::Bars(_) => bar_beats,
    };
    let tick = (-12..2)
        .map(|power| 2_f64.powi(power))
        .find(|&step| step < finest && step * beat_width >= 6.0)
        .map_or_else(
            || match label {
                RulerStep::Bars(_) => bars(6.0),
                beats => beats,
            },
            RulerStep::Beats,
        );
    (label, tick)
}

/// Bar, beat and 16th from 1, without the parts that a downbeat or a beat leaves out
/// (RulerLabels.cs:27).
fn ruler_label(bar: u32, beat: f64) -> String {
    let bar = bar.saturating_add(1);
    let sixteenth = (beat.fract() * 4.0) as u32;
    match (beat as u32, sixteenth) {
        (0, 0) => bar.to_string(),
        (beat, 0) => format!("{bar}.{}", beat + 1),
        (beat, sixteenth) => format!("{bar}.{}.{}", beat + 1, sixteenth + 1),
    }
}

fn digit_width(painter: &egui::Painter) -> f32 {
    painter.fonts_mut(|fonts| fonts.glyph_width(&numeric(10.0), '0'))
}

/// The played part of a wave, from edge to edge and six points inside its height
/// (AudioClipEditorView.cs:960-964).
fn played_frame(wave: Rect, [start, end]: [f32; 2], length: f64) -> audio_view::AdsrFrame {
    audio_view::AdsrFrame {
        rect: Rect::from_min_max(
            pos2(start, wave.top() + WAVE_TOP + 6.0),
            pos2(end, wave.bottom() - 6.0),
        ),
        length,
    }
}

fn edit_waveform_adsr(
    response: &egui::Response,
    drag: &mut Option<audio_view::AdsrDrag>,
    target: SelectedClip<'_>,
    frame: audio_view::AdsrFrame,
    (enabled, value_preview): (bool, Option<ClipAdsr>),
    out: &mut Vec<Command>,
) -> audio_view::AdsrInteraction {
    let authored = audio_view::read_adsr(target.data);
    let mut edit = if enabled {
        audio_view::adsr_interaction(
            response,
            drag,
            (target.id, target.session.stamp()),
            frame,
            authored,
        )
    } else {
        *drag = None;
        audio_view::AdsrInteraction::idle(authored)
    };
    if !edit.owns_pointer
        && let Some(preview) = value_preview
    {
        edit.preview = preview;
    }
    if let Some(adsr) = edit.commit {
        out.push(Command::SetAudioClipAdsr {
            clip: target.id,
            adsr,
        });
    }
    edit
}

fn source_editable(data: &Value) -> bool {
    data["warpEnabled"].as_i64().unwrap_or(0) == 0
        && data["warpSourceWindow"].is_null()
        && ndms_session::ClipWarp::editable(data, 0.)
}

fn audio_trim(
    ui: &mut Ui,
    target: SelectedClip<'_>,
    wave: &crate::song::Waveform,
    offset: f64,
    length: u64,
    out: &mut Vec<Command>,
) {
    if !source_editable(target.data) {
        ui.label(secondary(crate::settings::loc(
            "This clip plays a part of an older warp or loop.",
        )));
    } else {
        ui.horizontal_wrapped(|ui| {
            let frames = wave.frames as f64;
            let new_offset =
                numeric_edit(ui, "Source in", offset, 0.0..=(frames - 1.0).max(0.0), 1.0);
            let new_length = numeric_edit(
                ui,
                "Source frames",
                length as f64,
                1.0..=(frames - offset).floor().max(1.0),
                1.0,
            );
            if new_offset.is_some() || new_length.is_some() {
                let source_offset_frames = new_offset.map_or(offset, f64::round);
                let remaining = (frames - source_offset_frames).floor().max(1.0) as u64;
                out.push(Command::SetAudioClipTrim {
                    clip: target.id,
                    source_offset_frames,
                    length_frames: (new_length.unwrap_or(length as f64).round() as u64)
                        .clamp(1, remaining),
                });
            }
        });
    }
}

fn adsr_control(
    ui: &mut Ui,
    target: SelectedClip<'_>,
    (displayed_length, bpm): (f64, f64),
    out: &mut Vec<Command>,
    in_panel: bool,
    preview: &mut Option<ClipAdsr>,
) -> bool {
    let length = target.data["loop"]["duration"]
        .as_f64()
        .unwrap_or(displayed_length);
    let length = if length.is_finite() && length > 0.0 {
        length
    } else {
        f64::MAX
    };
    let body = |ui: &mut Ui| adsr_panel::show(ui, target, (length, bpm), out, preview);
    if in_panel {
        side_panel::more(ui, 7.0, body);
        true
    } else {
        egui::CollapsingHeader::new(crate::settings::loc("ADSR"))
            .show(ui, body)
            .body_returned
            .is_some()
    }
}

fn take_control(ui: &mut Ui, target: SelectedClip<'_>, out: &mut Vec<Command>) {
    let takes = array(&target.track_data["takes"]);
    let Some(selected) = target.data["takeId"].as_i64() else {
        return;
    };
    let Some(take) = takes
        .iter()
        .find(|take| take["id"].as_i64() == Some(selected))
    else {
        return;
    };
    let group = &take["group"];
    let options: Vec<_> = takes
        .iter()
        .filter(|take| take["group"] == *group)
        .filter_map(|take| {
            let id = i32::try_from(take["id"].as_i64()?).ok()?;
            let number = take["number"].as_i64().unwrap_or(i64::from(id));
            let name = take["name"]
                .as_str()
                .filter(|label| !label.is_empty())
                .map_or_else(
                    || format!("Take {number}"),
                    |name| format!("Take {number} · {name}"),
                );
            Some((id, name))
        })
        .collect();
    let Some(current) = options
        .iter()
        .position(|(id, _)| i64::from(*id) == selected)
    else {
        return;
    };
    let info = || WidgetInfo::labeled(WidgetType::ComboBox, true, &options[current].1);
    let announced = ui.make_persistent_id("audio-take-announced");
    let previous = ui.data_mut(|data| {
        let previous = data.get_temp::<i64>(announced);
        data.insert_temp(announced, selected);
        previous
    });
    if previous.is_some_and(|id| id != selected) {
        ui.ctx().output_mut(|output| {
            output
                .events
                .push(egui::output::OutputEvent::ValueChanged(info()))
        });
    }
    let mut requested = None;
    let chooser = egui::ComboBox::from_id_salt("audio-take")
        .selected_text(&options[current].1)
        .show_ui(ui, |ui| {
            for (index, (_, name)) in options.iter().enumerate() {
                if ui.selectable_label(index == current, name).clicked() {
                    requested = Some(index);
                }
            }
        });
    chooser.response.widget_info(info);
    ui.ctx()
        .accesskit_node_builder(chooser.response.id, |node| {
            node.set_live(egui::accesskit::Live::Polite);
            node.set_has_popup(egui::accesskit::HasPopup::Listbox);
            node.set_expanded(chooser.inner.is_some());
            // Orca 43 discards name changes on non-editable combo boxes.
            #[cfg(target_os = "linux")]
            node.set_role(egui::accesskit::Role::Button);
        });
    if chooser.response.has_focus() {
        let direction = if consume(ui, Key::ArrowUp) {
            -1
        } else if consume(ui, Key::ArrowDown) {
            1
        } else {
            0
        };
        if direction != 0 {
            ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
            requested = Some(
                current
                    .saturating_add_signed(direction)
                    .min(options.len() - 1),
            );
        }
    }
    chooser.response.on_hover_text(crate::settings::loc(
        "Use Up and Down to select a take, or Enter to open the list.",
    ));
    if let Some(index) = requested.filter(|&index| index != current) {
        out.push(Command::SelectAudioTake {
            track: target.track.id,
            take_id: options[index].0,
        });
    }
}

fn source_cursor(target: SelectedClip<'_>, position: f64) -> f64 {
    let local = position - target.clip.start;
    midi_loop(target.data).map_or(local, |region| {
        region.begin + (local + region.offset).rem_euclid(region.end - region.begin)
    })
}

/// The beats that the roll of one clip shows and edits: all of the clip, as PianoRollView does,
/// and the rest of a loop that is longer than its clip.
fn source_length(target: SelectedClip<'_>) -> f64 {
    let length = target.clip.end - target.clip.start;
    midi_loop(target.data)
        .map_or(length, |region| region.end.max(length))
        .max(MIN_LENGTH)
}

#[derive(Clone, Copy)]
struct RollGeometry<'a> {
    canvas: Rect,
    first: f64,
    zoom: f64,
    pitches: &'a PitchRows,
    scroll: f32,
    row_height: f32,
}

impl RollGeometry<'_> {
    fn x(self, beat: f64) -> f32 {
        self.canvas.left() + ((beat - self.first) * self.zoom).clamp(-1e7, 1e7) as f32
    }
    fn beat(self, x: f32) -> f64 {
        self.first + f64::from(x - self.canvas.left()) / self.zoom
    }
    fn row_at(self, y: f32) -> f32 {
        self.scroll + (y - self.canvas.top()) / self.row_height
    }
    fn clamp_scroll(self, scroll: f32) -> f32 {
        let visible_rows = self.canvas.height() / self.row_height;
        scroll.clamp(0.0, (self.pitches.len() as f32 - visible_rows).max(0.0))
    }
    fn reveal_pitch(self, pitch: u8) -> f32 {
        let row = self.pitches.near(pitch) as f32;
        let visible_rows = (self.canvas.height() / self.row_height).max(1.0);
        self.clamp_scroll(self.scroll.min(row).max(row + 1.0 - visible_rows))
    }
    fn zoom_rows(&mut self, height: f32, anchor_row: f32, y: f32) {
        self.row_height = height.clamp(MIN_PITCH_ROW, MAX_PITCH_ROW);
        self.scroll = self.clamp_scroll(anchor_row - (y - self.canvas.top()) / self.row_height);
    }
    fn visible_rows(self) -> std::ops::Range<usize> {
        self.scroll.floor() as usize
            ..(self.row_at(self.canvas.bottom()).ceil() as usize).min(self.pitches.len())
    }
    fn y(self, pitch: u8) -> f32 {
        self.canvas.top() + (self.pitches.near(pitch) as f32 - self.scroll) * self.row_height
    }
    fn rows_bottom(self) -> f32 {
        self.canvas
            .bottom()
            .min(self.canvas.top() + (self.pitches.len() as f32 - self.scroll) * self.row_height)
    }
    fn contains_row(self, y: f32) -> bool {
        y >= self.canvas.top() && y < self.rows_bottom()
    }
    fn pitch(self, y: f32) -> u8 {
        self.pitches.pitch(self.row_at(y) as usize)
    }
    fn visible_pitch(self, pitch: u8) -> bool {
        self.pitches
            .row(pitch)
            .is_some_and(|row| self.visible_rows().contains(&row))
    }
    fn note_rect(self, start: f64, end: f64, pitch: u8) -> Rect {
        let y = self.y(pitch);
        let left = self.x(start);
        Rect::from_min_max(
            pos2(left, y + 1.0),
            pos2(self.x(end).max(left + 3.0), y + self.row_height - 1.0),
        )
    }
}

// Recompute the thumb and the legal viewport on every layout, including dock resizes.
fn roll_scrollbar(
    ui: &mut Ui,
    bar: Rect,
    view: &std::ops::Range<f64>,
    zoom: f64,
    first: &mut f64,
) -> bool {
    let span = f64::from(bar.width().max(0.)) / zoom;
    let min = view.start.min(-span);
    let max = view.end;
    *first = first.clamp(min, max);
    if bar.width() < 32.0 || bar.height() <= 0.0 {
        return false;
    }
    let response = ui.interact(
        bar,
        ui.id().with("roll-time-scroll"),
        Sense::click_and_drag(),
    );
    response.widget_info(|| WidgetInfo::slider(true, *first, "Scroll piano roll"));
    let thumb = (bar.width() * (span / (max - min + span)) as f32).max(16.);
    let scale = f64::from(bar.width() - thumb) / (max - min);
    let start = bar.left() + ((*first - min) * scale) as f32;
    let jump = response.clicked()
        && response
            .interact_pointer_pos()
            .is_some_and(|p| !(start..=start + thumb).contains(&p.x));
    let manual = response.dragged_by(egui::PointerButton::Primary) || jump;
    if manual && let Some(pointer) = response.interact_pointer_pos() {
        if jump {
            *first = min + f64::from(pointer.x - bar.left() - thumb * 0.5) / scale;
        } else {
            *first += f64::from(response.drag_delta().x) / scale;
        }
        *first = first.clamp(min, max);
        ui.ctx().request_repaint();
    }
    let x = bar.left() + ((*first - min) * scale) as f32;
    let painter = ui.painter();
    painter.rect_filled(bar, 2., themed(WELL));
    painter.rect_filled(
        Rect::from_min_size(pos2(x, bar.top() + 1.), vec2(thumb, bar.height() - 2.)),
        3.,
        if response.hovered() || manual {
            themed(MUTED)
        } else {
            themed(SUBTLE)
        },
    );
    manual
}

fn roll_bars(target: SelectedClip<'_>) -> &MeterMap {
    match target.session_slot {
        Some(_) => project_bars(target.session),
        None => &target.song.bars,
    }
}

/// A line on a beat stands out from the finer ones (PianoRollView.cs:427-430 and 2107).
fn step_ink(meter: &ndms_transport::MeterMap, beat: f64) -> egui::Color32 {
    let pulses = if meter.has_markers() {
        let region = meter.at_beat(beat);
        (beat - region.start_beat) * f64::from(region.marker.denominator) / 4.0
    } else {
        beat
    };
    role(if (pulses - pulses.round()).abs() < 1e-6 {
        "GraphBorder"
    } else {
        "GridSubBeat"
    })
}

fn draw_time_grid(
    ui: &Ui,
    area: Rect,
    grid: RollGeometry<'_>,
    clips: &ClipSet<'_>,
    end: f64,
    settings: GridSettings,
    show_time: bool,
) {
    let painter = ui.painter().with_clip_rect(Rect::from_min_max(
        pos2(grid.canvas.left(), area.top()),
        area.max,
    ));
    let target = clips.active.target;
    let origin = clips.origin;
    let meter = roll_bars(target);
    let lines = EditGrid {
        meter,
        settings,
        zoom: grid.zoom,
        bar: clips.bar_beats,
    }
    .lines(
        origin + grid.first,
        origin + end.min(grid.beat(grid.canvas.right())),
        PhraseBars::Off,
    );
    for beat in lines.subdivisions {
        painter.vline(
            grid.x(beat - origin),
            grid.canvas.y_range(),
            Stroke::new(1.0, step_ink(meter, beat)),
        );
    }
    let mut last_label = f32::NEG_INFINITY;
    for (bar, beat) in lines.bars {
        let x = grid.x(beat - origin);
        painter.vline(x, area.y_range(), Stroke::new(1.0, role("BorderStrong"))); // PianoRollView.cs:429
        if !show_time && x >= grid.canvas.left() && x > last_label + 29.0 {
            painter.text(
                pos2(x + 4.0, area.top() + 2.0),
                Align2::LEFT_TOP,
                bar.to_string(),
                numeric(10.0),
                role("TextStrong"), // PianoRollView.cs:401
            );
            last_label = x;
        }
    }
    for beat in lines.accents {
        painter.vline(
            grid.x(beat - origin),
            grid.canvas.y_range(),
            Stroke::new(2.0, role_color("BorderStrong", themed(SUBTLE))),
        );
    }
    if show_time {
        let tempo = &target.song.tempo;
        let ruler = Rect::from_min_max(
            pos2(grid.canvas.left(), area.top()),
            pos2(area.right(), area.top() + TIME_HEADER),
        );
        crate::workspace_ui::time_ruler::paint(
            &painter,
            ruler,
            tempo.seconds_at(origin + grid.first),
            tempo.seconds_at(origin + end.min(grid.beat(grid.canvas.right()))),
            |seconds| grid.x(tempo.beat_at_seconds(seconds) - origin),
        );
    }
    painter.vline(
        grid.x(clips.length),
        area.y_range(),
        Stroke::new(1.0, role("TextStrong")), // PianoRollView.cs:407
    );
}

const NOTES: [&str; 12] = [
    "C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B",
];

pub(crate) fn note_name(pitch: u8) -> String {
    format!(
        "{}{}",
        NOTES[usize::from(pitch % 12)],
        i16::from(pitch / 12) - 1
    )
}

fn consume(ui: &Ui, key: Key) -> bool {
    ui.input_mut(|input| input.consume_key(Modifiers::NONE, key))
}

fn shortcut_pressed(ui: &Ui, pattern: Modifiers, key: Key) -> bool {
    take_key(ui, pattern, key, false)
}

fn roll_arrow(ui: &Ui, modifiers: Modifiers, key: Key) -> bool {
    if !take_key(ui, modifiers, key, true) {
        return false;
    }
    // egui queues directional focus navigation before the grid can consume the key.
    ui.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
    true
}

fn take_key(ui: &Ui, pattern: Modifiers, key: Key, repeats: bool) -> bool {
    take_editor_key(ui.ctx(), Scope::Roll, pattern, key, repeats)
}

fn take_editor_key(
    ctx: &Context,
    scope: Scope,
    pattern: Modifiers,
    key: Key,
    repeats: bool,
) -> bool {
    let bindings = editor_keys::bindings(ctx, scope, pattern, key);
    if matches!(
        key,
        Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight
    ) && ctx.input(|input| input.key_pressed(key))
    {
        ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
    }
    ctx.input_mut(|input| {
        if !editor_keys::accept_input(input) {
            return false;
        }
        let mut found = false;
        for binding in bindings.into_iter().flatten() {
            found |= take_key_input(input, binding.modifiers, binding.logical_key, repeats);
        }
        found
    })
}

fn take_key_input(
    input: &mut egui::InputState,
    pattern: Modifiers,
    key: Key,
    repeats: bool,
) -> bool {
    let mut pressed = false;
    input.events.retain(|event| {
        if let egui::Event::Key {
            key: event_key,
            pressed: true,
            modifiers,
            repeat,
            ..
        } = event
            && *event_key == key
            && modifiers.matches_exact(pattern)
        {
            pressed |= repeats || !repeat;
            return false;
        }
        true
    });
    pressed
}

// PianoRollView.cs:398-399
fn paint_note_preview(painter: &egui::Painter, rect: Rect) {
    painter.rect_filled(rect, 2.0, role("AccentSubtle"));
    painter.rect_stroke(
        rect,
        2.0,
        Stroke::new(1.0, role("AccentBright")),
        StrokeKind::Inside,
    );
}

// PianoRollView.cs:433-434
fn paint_marquee(painter: &egui::Painter, rect: Rect) {
    let ink = role("AccentBright");
    painter.rect_filled(rect, 2.0, ink.gamma_multiply_u8(0x28));
    painter.rect_stroke(
        rect,
        2.0,
        Stroke::new(1.0, ink.gamma_multiply_u8(0xA0)),
        StrokeKind::Inside,
    );
}

fn group_note_delta(
    notes: &[Note],
    members: &[(NoteId, usize)],
    clip_length: f64,
    delta: f64,
) -> f64 {
    let mut earliest = f64::INFINITY;
    let mut latest: f64 = 0.0;
    for &(_, index) in members {
        earliest = earliest.min(notes[index].start);
        latest = latest.max(notes[index].end);
    }
    bounded_note_delta(earliest, latest, clip_length, delta)
}

fn bounded_note_delta(earliest: f64, latest: f64, length: f64, delta: f64) -> f64 {
    // A trim can leave notes crossing either edge. Never reverse or enlarge a gesture.
    let min = -earliest;
    let max = length - latest;
    if min > max {
        return 0.0;
    }
    let bounded = delta.clamp(min, max);
    if (delta.min(0.0)..=delta.max(0.0)).contains(&bounded) {
        bounded
    } else {
        0.0
    }
}

fn pitch_delta(
    pitches: &PitchRows,
    notes: &[Note],
    members: &[(NoteId, usize)],
    down: isize,
) -> isize {
    members.iter().fold(down, |delta, &(_, index)| {
        let row = pitches.near(notes[index].pitch as u8) as isize;
        delta.clamp(-row, pitches.len() as isize - 1 - row)
    })
}

fn move_selected_notes(members: &[(NoteId, usize)], notes: &[Note], delta: f64) -> Command {
    Command::MoveNotes {
        moves: members
            .iter()
            .map(|&(id, index)| (id, notes[index].start + delta))
            .collect(),
    }
}

fn number(value: &Value, default: f64) -> f64 {
    value
        .as_f64()
        .filter(|value| value.is_finite())
        .unwrap_or(default)
}

/// Whole steps around the clip's rounded pitch (AudioClipEditorView.cs:381, 766).
fn clip_pitch(ui: &mut Ui, clip: ClipId, semitones: f64, out: &mut Vec<Command>) {
    let pitch = semitones.round();
    ui.horizontal(|ui| {
        ui.label(secondary("Pitch"));
        for (glyph, name, step) in [("−", "Lower pitch", -1.), ("+", "Raise pitch", 1.)] {
            let next = (pitch + step).clamp(-48., 48.);
            let response = ui
                .add_enabled(next != pitch, egui::Button::new(glyph))
                .on_hover_text(name);
            response.widget_info(|| {
                egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), name)
            });
            if response.clicked() {
                out.push(Command::SetClipPitch {
                    clip,
                    semitones: next,
                });
            }
            if step < 0. {
                let sign = if pitch > 0. { "+" } else { "" };
                ui.label(format!("{sign}{pitch} st").replace('-', "−"));
            }
        }
    });
}

/// A clip's level from silence to twice as loud, read in dB. A double click plays the source
/// as it is (AudioClipEditorView.cs:144, 624).
fn clip_gain(ui: &mut Ui, current: f64) -> Option<f64> {
    const MAX: f64 = 2.0;
    let decibels = |gain: f64| match gain {
        gain if gain <= 0.0011 => "−∞ dB".to_owned(),
        gain => {
            let level = format!("{:+.1} dB", 20.0 * gain.log10());
            match level.as_str() {
                "+0.0 dB" | "-0.0 dB" => "0.0 dB".to_owned(),
                _ => level.replace('-', "−"),
            }
        }
    };
    let id = ui.make_persistent_id("clip-gain");
    let draft: Option<(f64, f64)> = ui.data(|data| data.get_temp(id));
    let start = current.clamp(0.0, MAX);
    let mut value = draft
        .filter(|(authored, _)| *authored == current)
        .map_or(start, |(_, value)| value);
    // A louder clip from another program keeps its reading until this one moves it.
    let shown = |value: f64| if value == start { current } else { value };
    let label = ui.label(secondary(crate::settings::loc("Gain")));
    ui.spacing_mut().slider_width = (ui.available_width() - 64.0).clamp(24.0, 100.0);
    let response = ui
        .add(
            egui::Slider::new(&mut value, 0.0..=MAX)
                .step_by(0.01)
                .show_value(false)
                .update_while_editing(false),
        )
        .labelled_by(label.id)
        .on_hover_text(crate::settings::loc("Double-click for 0 dB"));
    ui.label(decibels(shown(value)));
    if response.dragged() {
        ui.data_mut(|data| data.insert_temp(id, (current, value)));
        return None;
    }
    ui.data_mut(|data| data.remove_temp::<(f64, f64)>(id));
    if response.double_clicked() {
        return (current != 1.0).then_some(1.0);
    }
    let committed = response.drag_stopped() || response.changed();
    (committed && value != start).then_some(value)
}

fn numeric_edit(
    ui: &mut Ui,
    name: &str,
    current: f64,
    range: std::ops::RangeInclusive<f64>,
    speed: f64,
) -> Option<f64> {
    live_numeric_edit(ui, name, current, range, speed).0
}

fn live_numeric_edit(
    ui: &mut Ui,
    name: &str,
    current: f64,
    range: std::ops::RangeInclusive<f64>,
    speed: f64,
) -> (Option<f64>, egui::Response) {
    let draft_id = ui.make_persistent_id(("numeric-edit", name));
    let draft: Option<(f64, f64)> = ui.data(|data| data.get_temp(draft_id));
    let draft = draft.filter(|(authored, _)| *authored == current);
    let mut value = draft.map_or(current, |(_, value)| value);
    let keyboard_commit =
        ui.input(|input| input.key_pressed(Key::Enter) || input.key_pressed(Key::Tab));
    let label = ui.label(secondary(name));
    let response = ui
        .add(
            DragValue::new(&mut value)
                .speed(speed)
                .range(range)
                .clamp_existing_to_range(false)
                .max_decimals(4)
                .update_while_editing(false),
        )
        .labelled_by(label.id)
        .on_hover_text(crate::settings::loc(
            "Drag to adjust, or press Enter to confirm an entered value",
        ));
    if response.dragged() {
        ui.data_mut(|data| data.insert_temp(draft_id, (current, value)));
        return (None, response);
    }
    ui.data_mut(|data| data.remove::<(f64, f64)>(draft_id));
    let committed = response.drag_stopped()
        || response.changed() && (!response.lost_focus() || keyboard_commit);
    (
        (committed && value.is_finite() && value != current).then_some(value),
        response,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Event, PointerButton, RawInput, Shape};
    use ndms_project::ProjectDocument;
    use ndms_session::ClipKind;
    use serde_json::json;

    mod articulation;
    mod key_height;
    mod multiselect;
    mod pattern;
    mod pressed;
    mod side_panel;
    mod tools;

    fn fixture() -> (ProjectSession, Context) {
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = json!([
            {"name":"First", "type":1, "midiClips":[
                {"startBeat":0, "lengthBeats":4, "notes":[{"pitch":60,"start":1,"length":0.5,"velocity":0.8}]}
            ]},
            {"name":"Second", "type":1, "midiClips":[]}
        ]);
        let ctx = Context::default();
        crate::theme::install(&ctx);
        (
            ProjectSession::new(document.with_manifest(manifest).unwrap()),
            ctx,
        )
    }

    #[test]
    fn clip_menu_uses_the_inspectors_one_based_beat_for_left_trim() {
        use egui::accesskit::{Action, ActionData, ActionRequest};
        let (mut session, ctx) = fixture();
        ctx.enable_accesskit();
        let assets = Assets::load(session.document(), &ctx);
        let song = Song::read(&session, &assets);
        let track = &song.tracks[0];
        let id = clip_id(&session, track, 0).unwrap();
        let target = SelectedClip {
            session_slot: None,
            id,
            clip: &track.clips[0],
            song: &song,
            session: &session,
            track,
            track_data: &session.document().manifest()["tracks"][0],
            data: clip_document(&session, track, 0),
        };
        let frame = |events| {
            let mut edits = Vec::new();
            let output = ctx.run(
                RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        Editor::default().midi_properties(ui, target, &mut edits, false);
                    });
                },
            );
            (output.platform_output.accesskit_update.unwrap(), edits)
        };
        let (tree, edits) = frame(vec![]);
        assert!(edits.is_empty());
        let start = tree
            .nodes
            .iter()
            .find(|(_, node)| node.numeric_value() == Some(1.0))
            .expect("first beat on the trim control")
            .0;
        let (_, edits) = frame(vec![Event::AccessKitActionRequest(ActionRequest {
            target: start,
            action: Action::SetValue,
            data: Some(ActionData::NumericValue(1.5)),
        })]);
        assert_eq!(
            edits,
            [Command::TrimMidiClipStart {
                clip: id,
                start_beat: 0.5
            }]
        );
        session.apply(session.stamp(), &edits).unwrap();
        let clip = &session.document().manifest()["tracks"][0]["midiClips"][0];
        assert_eq!(clip["lengthBeats"], 3.5);
        assert_eq!(clip["notes"][0]["start"], 0.5);
    }

    #[test]
    fn numeric_draft_can_be_saved_without_accepting_the_typed_value() {
        let (mut session, ctx) = fixture();
        let track = session.track_id(0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::SetVolume { track, value: 1.25 }],
            )
            .unwrap();
        let mut tick = 0;
        let mut frame = |events| {
            tick += 1;
            let mut result = None;
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(420.0, 180.0))),
                    time: Some(f64::from(tick) / 60.0),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            result = numeric_edit(ui, "Volume", 1.25, 0.0..=1.5, 0.01)
                        });
                    });
                },
            );
            (output, result)
        };
        let (first, _) = frame(Vec::new());
        let pointer = first
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text().starts_with('1') => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("volume control");
        let click = |pressed| Event::PointerButton {
            pos: pointer,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(vec![Event::PointerMoved(pointer), click(true)]);
        frame(vec![click(false)]);
        frame(Vec::new());
        let (_, draft) = frame(vec![Event::Text("0.5".into())]);
        assert_eq!(draft, None);
        let focused = ctx
            .memory(|memory| memory.focused())
            .expect("numeric editor focus");
        ctx.memory_mut(|memory| memory.surrender_focus(focused));
        assert_eq!(frame(Vec::new()).1, None);

        let tmp = tempfile::tempdir().unwrap();
        let reopened =
            ndms_storage::save_as(session.document(), &tmp.path().join("committed.nota")).unwrap();
        assert_eq!(reopened.manifest()["tracks"][0]["volume"], 1.25);

        frame(vec![Event::PointerMoved(pointer), click(true)]);
        frame(vec![click(false)]);
        frame(Vec::new());
        assert_eq!(frame(vec![Event::Text("0.5".into())]).1, None);
        assert_eq!(
            frame(vec![Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }])
            .1,
            Some(0.5)
        );
    }

    /// Folded lanes keep a row of 12 points under the notes (LaneGrip.cs:21).
    pub(super) const EDITOR_SCREEN: egui::Vec2 = vec2(940.0, 372.0);

    #[expect(
        clippy::too_many_arguments,
        reason = "Headless frames use the real editor entry point"
    )]
    fn edit_frame(
        ctx: &Context,
        frame: u32,
        editor: &mut Editor,
        session: &ProjectSession,
        song: &Song,
        assets: &Assets,
        selection: Selection,
        events: Vec<Event>,
    ) -> (egui::FullOutput, Vec<Command>) {
        let mut commands = Vec::new();
        let output = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, EDITOR_SCREEN)),
                time: Some(f64::from(frame) / 60.0),
                events,
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    commands = editor.show(ui, session, song, assets, Some(selection), 0.0);
                });
            },
        );
        (output, commands)
    }

    fn press(key: Key) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }
    }

    fn click(pos: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    #[test]
    fn remote_articulation_selection_follows_the_editable_piano_roll() {
        let (session, ctx) = fixture();
        let assets = Assets::load(session.document(), &ctx);
        let song = Song::read(&session, &assets);
        let track = &song.tracks[0];
        let selection = Selection {
            track: track.id,
            clip: Some(0),
        };
        let mut editor = Editor::folded();
        let capture = |editor: &Editor, selection| {
            editor.remote_articulation_selection(&session, &song, selection)
        };
        let mut frame = 0;
        let mut draw = |editor: &mut Editor, events| {
            frame += 1;
            let (output, commands) = edit_frame(
                &ctx, frame, editor, &session, &song, &assets, selection, events,
            );
            assert!(commands.is_empty());
            output
        };

        assert!(capture(&editor, Some(selection)).is_none());
        let initial = draw(&mut editor, Vec::new());
        let tone = track_color(track.color).gamma_multiply(0.8);
        let note = initial
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Rect(rect) if rect.fill == tone => Some(rect.rect.center()),
                _ => None,
            })
            .expect("visible MIDI note");
        draw(
            &mut editor,
            vec![Event::PointerMoved(note), click(note, true)],
        );
        assert!(capture(&editor, Some(selection)).is_none());
        let selected = draw(&mut editor, vec![click(note, false)]);
        assert!(capture(&editor, Some(selection)).is_some());
        assert!(capture(&editor, None).is_none());

        let pattern = selected
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == "Pattern" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("Pattern tab");
        draw(
            &mut editor,
            vec![Event::PointerMoved(pattern), click(pattern, true)],
        );
        draw(&mut editor, vec![click(pattern, false)]);
        assert!(capture(&editor, Some(selection)).is_none());
    }

    #[test]
    fn duplicate_shortcut_copies_expression_selects_copy_and_undoes_linked_source() {
        let (source, ctx) = fixture();
        let mut manifest = source.document().manifest().clone();
        let original = json!({
            "pitch": 60, "start": 1, "length": 0.5, "velocity": 0.8,
            "mpe": {"bend": [0.0, 0.1, 0.25, -0.2], "pressure": [0.0, 0.8]},
            "articulation": 1
        });
        manifest["tracks"][0]["articulationMap"] =
            json!({"articulations": [{"id": 1, "name": "Staccato"}]});
        let preceding = json!({"pitch": 60, "start": 0.5, "length": 0.5, "velocity": 0.7});
        manifest["tracks"][0]["midiClips"] = json!([
            {"startBeat": 0, "lengthBeats": 2, "clipSourceId": 7, "notes": [original, preceding]},
            {"startBeat": 2, "lengthBeats": 4, "clipSourceId": 7, "notes": [original, preceding]},
            {"startBeat": 6, "lengthBeats": 2, "notes": [original.clone()]}
        ]);
        let mut session = ProjectSession::new(source.document().with_manifest(manifest).unwrap());
        let before = session.document().manifest().clone();
        let assets = Assets::load(session.document(), &ctx);
        let track = session.track_id(0).unwrap();
        let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
        let peer = session.clip_id(track, ClipKind::Midi, 1).unwrap();
        let note = session.note_id(clip, 0).unwrap();
        let mut editor = Editor::folded();
        let mut frame_number = 0;
        let mut frame = |session: &ProjectSession, events| {
            frame_number += 1;
            edit_frame(
                &ctx,
                frame_number,
                &mut editor,
                session,
                &Song::read(session, &assets),
                &assets,
                Selection {
                    track,
                    clip: Some(0),
                },
                events,
            )
        };
        let shortcut = |modifiers| {
            [true, false]
                .into_iter()
                .map(|pressed| Event::Key {
                    key: Key::D,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers,
                })
                .collect()
        };
        let (initial, edits) = frame(&session, shortcut(Modifiers::COMMAND));
        assert!(edits.is_empty());
        let tone = track_color(Song::read(&session, &assets).tracks[0].color).gamma_multiply(0.8);
        let anchor = initial
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Rect(rect) if rect.fill == tone => Some(rect.rect.center()),
                _ => None,
            })
            .expect("visible MIDI note");
        frame(
            &session,
            vec![Event::PointerMoved(anchor), click(anchor, true)],
        );
        frame(&session, vec![click(anchor, false)]);

        for modifiers in [Modifiers::NONE, Modifiers::COMMAND | Modifiers::SHIFT] {
            assert!(frame(&session, shortcut(modifiers)).1.is_empty());
        }
        let assert_feedback = |output: &egui::FullOutput, message: &str| {
            let texts = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Text(text) => Some(text.galley.text()),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert!(texts.contains(&message), "missing {message:?} in {texts:?}");
        };
        frame(&session, vec![press(Key::PageDown)]);
        let (_, replacements) = frame(&session, shortcut(Modifiers::COMMAND));
        session
            .apply_manual(session.stamp(), &replacements)
            .unwrap();
        assert_eq!(session.note_ids(clip).unwrap().len(), 2);
        assert_ne!(session.note_id(clip, 0), Some(note));
        assert_eq!(
            session.document().manifest()["tracks"][0]["midiClips"][0]["notes"][1]["velocity"],
            0.7
        );
        frame(&session, Vec::new());
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        frame(&session, Vec::new());
        frame(
            &session,
            vec![Event::PointerMoved(anchor), click(anchor, true)],
        );
        frame(&session, vec![click(anchor, false)]);
        frame(&session, vec![press(Key::PageUp)]);
        let grid_focus = ctx.memory(|memory| memory.focused()).expect("focused grid");
        ctx.memory_mut(|memory| memory.surrender_focus(grid_focus));
        assert!(frame(&session, shortcut(Modifiers::COMMAND)).1.is_empty());
        ctx.memory_mut(|memory| memory.request_focus(grid_focus));

        let (_, edits) = frame(&session, shortcut(Modifiers::COMMAND | Modifiers::MAC_CMD));
        session.apply_manual(session.stamp(), &edits).unwrap();
        let duplicate = session
            .note_id(clip, 2)
            .expect("focused shortcut duplicated the note");
        let peer_duplicate = session
            .note_id(peer, 2)
            .expect("linked source received the copy");
        assert_ne!(duplicate, note);
        assert_ne!(duplicate, peer_duplicate);
        let mut expected = before.clone();
        let mut copy = original.clone();
        copy["start"] = json!(1.5);
        for index in 0..2 {
            expected["tracks"][0]["midiClips"][index]["notes"] = json!([original, preceding, copy]);
        }
        assert_eq!(session.document().manifest(), &expected);

        assert!(
            frame(&session, shortcut(Modifiers::COMMAND | Modifiers::CTRL))
                .1
                .is_empty()
        );
        assert_feedback(
            &frame(&session, Vec::new()).0,
            "The duplicate would extend past the MIDI clip.",
        );
        assert_eq!(
            frame(&session, vec![press(Key::ArrowUp)]).1,
            vec![Command::SetNotePitch {
                note: duplicate,
                pitch: 61
            }],
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        assert_eq!(session.note_id(clip, 0), Some(note));
        assert!(session.note_id(clip, 2).is_none());
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &expected);
        assert_eq!(session.note_id(clip, 2), Some(duplicate));
    }

    #[test]
    fn fold_toggle_compacts_used_rows_and_keyboard_uses_the_same_pitch_map() {
        let (source, ctx) = fixture();
        let mut manifest = source.document().manifest().clone();
        manifest["tracks"][0]["midiClips"][0]["notes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"pitch":72,"start":2,"length":0.5,"velocity":0.7}));
        let mut session = ProjectSession::new(source.document().with_manifest(manifest).unwrap());
        let assets = Assets::load(session.document(), &ctx);
        let song = Song::read(&session, &assets);
        let track = session.track_id(0).unwrap();
        let selection = Selection {
            track,
            clip: Some(0),
        };
        let mut editor = Editor::default();
        let initial = edit_frame(
            &ctx,
            1,
            &mut editor,
            &session,
            &song,
            &assets,
            selection,
            Vec::new(),
        )
        .0;
        let toggle = initial
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == "Fold" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("Fold switch");
        edit_frame(
            &ctx,
            2,
            &mut editor,
            &session,
            &song,
            &assets,
            selection,
            vec![Event::PointerMoved(toggle), click(toggle, true)],
        );
        let commands = edit_frame(
            &ctx,
            3,
            &mut editor,
            &session,
            &song,
            &assets,
            selection,
            vec![click(toggle, false)],
        )
        .1;
        assert_eq!(commands, vec![Command::SetPianoFold { track, on: true }]);
        session.apply(session.stamp(), &commands).unwrap();
        assert!(!session.can_undo());
        let folder = tempfile::tempdir().unwrap();
        let saved =
            ndms_storage::save_as(session.document(), &folder.path().join("fold.nota")).unwrap();
        assert_eq!(saved.manifest()["tracks"][0]["pianoFold"], true);
        assert!(saved.manifest()["tracks"][1]["pianoFold"].is_null());

        let song = Song::read(&session, &assets);
        let folded = edit_frame(
            &ctx,
            4,
            &mut editor,
            &session,
            &song,
            &assets,
            selection,
            Vec::new(),
        )
        .0;
        let tone = track_color(song.tracks[0].color).gamma_multiply(0.8);
        let visible: Vec<_> = folded
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Rect(rect) if rect.fill == tone => Some(rect.rect.center()),
                _ => None,
            })
            .collect();
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0].y - visible[1].y, PITCH_ROW);
        let anchor = visible[0];
        edit_frame(
            &ctx,
            5,
            &mut editor,
            &session,
            &song,
            &assets,
            selection,
            vec![Event::PointerMoved(anchor), click(anchor, true)],
        );
        edit_frame(
            &ctx,
            6,
            &mut editor,
            &session,
            &song,
            &assets,
            selection,
            vec![click(anchor, false)],
        );
        let changes = edit_frame(
            &ctx,
            7,
            &mut editor,
            &session,
            &song,
            &assets,
            selection,
            vec![press(Key::ArrowUp)],
        )
        .1;
        assert!(matches!(
            changes.as_slice(),
            [Command::SetNotePitch { pitch: 72, .. }]
        ));
        session.apply(session.stamp(), &changes).unwrap();
        session.undo(session.stamp()).unwrap();
        let row = &session.document().manifest()["tracks"][0];
        assert_eq!(row["midiClips"][0]["notes"][0]["pitch"], 60);
        assert_eq!(row["pianoFold"], true);
        assert!(!session.can_undo());
    }

    #[test]
    fn pattern_step_updates_the_same_notes_the_piano_roll_and_renderer_use() {
        let document = ProjectDocument::new();
        let mut manifest = document.manifest().clone();
        manifest["tracks"] = json!([{"type":1,"instrument":{"kind":0},"midiClips":[
            {"startBeat":0,"lengthBeats":4,"notes":[]}
        ]}]);
        let mut session = ProjectSession::new(document.with_manifest(manifest).unwrap());
        let ctx = Context::default();
        crate::theme::install(&ctx);
        let assets = Assets::load(session.document(), &ctx);
        let song = Song::read(&session, &assets);
        let track = song.tracks[0].id;
        let selection = Selection {
            track,
            clip: Some(0),
        };
        let mut editor = Editor {
            page: Page::Pattern,
            ..Editor::folded()
        };
        let first = edit_frame(
            &ctx,
            1,
            &mut editor,
            &session,
            &song,
            &assets,
            selection,
            Vec::new(),
        )
        .0;
        let point = first
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == "01" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .expect("first Pattern step");
        assert!(
            edit_frame(
                &ctx,
                2,
                &mut editor,
                &session,
                &song,
                &assets,
                selection,
                vec![Event::PointerMoved(point), click(point, true)]
            )
            .1
            .is_empty()
        );
        let commands = edit_frame(
            &ctx,
            3,
            &mut editor,
            &session,
            &song,
            &assets,
            selection,
            vec![click(point, false)],
        )
        .1;
        assert!(
            matches!(commands.as_slice(), [Command::CreateNote { pitch: 36, start, length, .. }] if *start == 0.0 && *length == 0.25)
        );
        let render = |session: &ProjectSession| {
            ndms_engine::Renderer::prepare(session.document(), 48_000)
                .unwrap()
                .render(4096, 256)
                .unwrap()
                .frames
        };
        assert!(
            render(&session)
                .iter()
                .flatten()
                .all(|sample| *sample == 0.0)
        );
        session.apply(session.stamp(), &commands).unwrap();
        let updated = Song::read(&session, &assets);
        editor.page = Page::Clip;
        editor.high = 40;
        let visible = edit_frame(
            &ctx,
            4,
            &mut editor,
            &session,
            &updated,
            &assets,
            selection,
            Vec::new(),
        )
        .0;
        let color = track_color(updated.tracks[0].color).gamma_multiply(0.8);
        assert!(
            visible
                .shapes
                .iter()
                .any(|shape| matches!(&shape.shape, Shape::Rect(note) if note.fill == color))
        );
        assert!(
            render(&session)
                .iter()
                .flatten()
                .any(|sample| sample.abs() > 0.001)
        );
        session.undo(session.stamp()).unwrap();
        assert!(
            render(&session)
                .iter()
                .flatten()
                .all(|sample| *sample == 0.0)
        );
    }

    #[test]
    fn expression_and_controller_graphs_share_one_view_and_preserve_other_notes() {
        let (mut session, ctx) = fixture();
        let track = session.track_id(0).unwrap();
        let id = session.clip_id(track, ClipKind::Midi, 0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::CreateNote {
                    clip: id,
                    pitch: 64,
                    start: 2.0,
                    length: 0.5,
                    velocity: 0.7,
                }],
            )
            .unwrap();
        let assets = Assets::load(session.document(), &ctx);
        let song = Song::read(&session, &assets);
        let selection = Selection {
            track,
            clip: Some(0),
        };
        let note = session.note_id(id, 0).unwrap();
        let mut editor = Editor {
            target: Some(id),
            note: Some(note),
            page: Page::Expression,
            ..Editor::default()
        };
        let first = edit_frame(
            &ctx,
            1,
            &mut editor,
            &session,
            &song,
            &assets,
            selection,
            Vec::new(),
        )
        .0;
        let fields = first
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Rect(rect) if rect.fill == themed(WELL) && rect.rect.width() > 800.0 => {
                    Some(rect.rect.center())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(fields.len(), 2, "MPE and CC graphs are both visible");
        let mut edits = Vec::new();
        for (index, point) in fields.into_iter().enumerate() {
            let time = 2 + 2 * index as u32;
            assert!(
                edit_frame(
                    &ctx,
                    time,
                    &mut editor,
                    &session,
                    &song,
                    &assets,
                    selection,
                    vec![Event::PointerMoved(point), click(point, true)]
                )
                .1
                .is_empty()
            );
            edits.extend(
                edit_frame(
                    &ctx,
                    time + 1,
                    &mut editor,
                    &session,
                    &song,
                    &assets,
                    selection,
                    vec![click(point, false)],
                )
                .1,
            );
        }
        assert!(
            matches!(edits.as_slice(), [Command::SetNoteExpression { note: chosen, .. },
            Command::ReplaceClipControllerCurve { clip, controller: 74, .. }] if *chosen == note && *clip == id)
        );
        let unchanged =
            session.document().manifest()["tracks"][0]["midiClips"][0]["notes"][1].clone();
        session.apply(session.stamp(), &edits).unwrap();
        let clip = &session.document().manifest()["tracks"][0]["midiClips"][0];
        assert_eq!(clip["notes"][1], unchanged);
        assert!(clip["notes"][0]["mpe"]["bend"].is_array() && clip["controllers"][0]["ctl"] == 74);
    }

    #[test]
    fn audio_adsr_edits_round_trip_as_the_same_rendered_curves() {
        use egui::accesskit::{Action, ActionData, ActionRequest};
        use ndms_session::SessionError;

        const SAMPLE: &str = "samples/tone.wav";
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("edit.nota");
        std::fs::create_dir_all(bundle.join("samples")).unwrap();
        let input = ndms_media::Audio {
            sample_rate: 48_000,
            frames: vec![[0.5, 0.0]; 48_000],
        };
        input.write_wav(&bundle.join(SAMPLE)).unwrap();
        let source_bytes = std::fs::read(bundle.join(SAMPLE)).unwrap();
        let mut manifest = ProjectDocument::new().manifest().clone();
        manifest["tracks"] = json!([{"type":0,"pan":-1,"audioClips":[
            {"sample":SAMPLE,"startBeat":0,"lengthFrames":48000}
        ]}]);
        std::fs::write(
            bundle.join("project.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();

        let mut session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        let track = session.track_id(0).unwrap();
        let clip = session.clip_id(track, ClipKind::Audio, 0).unwrap();
        let selection = Selection {
            track,
            clip: Some(0),
        };
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install(&ctx);
        let mut assets = Assets::empty(false);
        assets.waveforms.insert(
            SAMPLE.into(),
            Ok(std::sync::Arc::new(crate::song::Waveform::from_audio(
                input,
            ))),
        );
        let mut editor = Editor::default();
        let mut frame = |session: &ProjectSession, events| {
            let song = Song::read(session, &assets);
            let mut edits = Vec::new();
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(760.0, 340.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        edits = editor.show(ui, session, &song, &assets, Some(selection), 0.0);
                    });
                },
            );
            (output.platform_output.accesskit_update.unwrap(), edits)
        };
        let (tree, _) = frame(&session, vec![]);
        let header = tree
            .nodes
            .iter()
            .find(|(_, node)| node.label() == Some("ADSR"))
            .unwrap()
            .0;
        let request = |target, action, data| {
            vec![Event::AccessKitActionRequest(ActionRequest {
                target,
                action,
                data,
            })]
        };
        let (_, edits) = frame(&session, request(header, Action::Click, None));
        assert!(edits.is_empty());

        let render = |document: &ProjectDocument| {
            ndms_engine::Renderer::prepare(document, 48_000)
                .unwrap()
                .render(48_000, 256)
                .unwrap()
                .frames
        };
        for (name, value) in [
            // A bar at 0.5 stands for a quarter of the two beats (ClipAdsrPanel.cs:53-56).
            ("Attack", 0.5),
            ("Decay", 0.5),
            ("Sustain", 0.5),
            ("Release", 0.5),
            ("Attack curve", 0.5),
            ("Decay curve", -0.5),
            ("Release curve", 0.5),
        ] {
            let (tree, _) = frame(&session, vec![]);
            let target = tree
                .nodes
                .iter()
                .find(|(_, node)| {
                    node.label() == Some(name) && node.supports_action(Action::SetValue)
                })
                .unwrap_or_else(|| panic!("missing ADSR control {name}"))
                .0;
            let (_, edits) = frame(
                &session,
                request(
                    target,
                    Action::SetValue,
                    Some(ActionData::NumericValue(value)),
                ),
            );
            assert!(
                matches!(edits.as_slice(), [Command::SetAudioClipAdsr { clip: target, .. }] if *target == clip)
            );
            session.apply(session.stamp(), &edits).unwrap();
        }
        let pcm = render(session.document());
        for (frame, level) in [
            (6_000, 0.4403985),
            (18_000, 0.4701993),
            (30_000, 0.25),
            (42_000, 0.0298007),
        ] {
            assert!(
                (pcm[frame][0] - level).abs() < 1e-5,
                "frame {frame}: {:?}",
                pcm[frame]
            );
        }
        session.undo(session.stamp()).unwrap();
        assert_eq!(render(session.document())[42_000][0], 0.125);
        assert_eq!(render(session.document())[6_000], pcm[6_000]);
        session.redo(session.stamp()).unwrap();
        assert_eq!(render(session.document()), pcm);
        let stale = session.stamp();
        let destination = temp.path().join("saved.nota");
        let saved = ndms_storage::save_as(session.document(), &destination).unwrap();
        session.mark_saved_as(saved).unwrap();
        let reopened = ProjectDocument::open(&destination).unwrap();
        assert_eq!(render(&reopened), pcm);
        assert_eq!(std::fs::read(bundle.join(SAMPLE)).unwrap(), source_bytes);
        let command = Command::SetAudioClipAdsr {
            clip,
            adsr: ClipAdsr::default(),
        };
        assert!(matches!(
            session.apply(
                session.stamp(),
                &[Command::SetAudioClipAdsr {
                    clip,
                    adsr: ClipAdsr {
                        release_curve: f64::NAN,
                        ..ClipAdsr::default()
                    },
                }]
            ),
            Err(SessionError::InvalidEdit(_))
        ));
        session
            .apply(session.stamp(), &[Command::DeleteClip { clip }])
            .unwrap();
        assert!(matches!(
            session.apply(stale, std::slice::from_ref(&command)),
            Err(SessionError::Stale { .. })
        ));
        assert!(
            matches!(session.apply(session.stamp(), &[command]), Err(SessionError::UnknownClip(id)) if id == clip)
        );
    }

    #[test]
    fn split_then_extend_keeps_source_bounds_and_the_join_audible() {
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("edit.nota");
        std::fs::create_dir_all(bundle.join("samples")).unwrap();
        let mut frames = vec![[0.0; 2]; 48_000];
        frames[12_000] = [0.5, 0.0];
        frames[27_500] = [0.25, 0.0];
        ndms_media::Audio {
            sample_rate: 48_000,
            frames,
        }
        .write_wav(&bundle.join("samples/source.wav"))
        .unwrap();
        let mut manifest = ProjectDocument::new().manifest().clone();
        manifest["tracks"] = json!([{"type":0, "pan":-1, "audioClips":[
           {"sample":"samples/source.wav", "startBeat":0, "lengthFrames":24_000, "active":true}
        ]}]);
        std::fs::write(
            bundle.join("project.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        let mut session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        let track = session.track_id(0).unwrap();
        let clip = session.clip_id(track, ClipKind::Audio, 0).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::SplitAudioClip {
                    clip,
                    split_frame: 12_000,
                }],
            )
            .unwrap();
        let right = session.clip_id(track, ClipKind::Audio, 1).unwrap();
        session
            .apply(
                session.stamp(),
                &[Command::SetAudioClipTrim {
                    clip: right,
                    source_offset_frames: 12_000.0,
                    length_frames: 24_000,
                }],
            )
            .unwrap();
        let mut renderer = ndms_engine::Renderer::prepare(session.document(), 48_000).unwrap();
        let rendered = renderer.render(36_000, 256).unwrap();
        assert_eq!(rendered.frames[12_000], [0.5, 0.0]);
        assert_eq!(rendered.frames[27_500], [0.25, 0.0]);
        assert!(
            session
                .apply(
                    session.stamp(),
                    &[Command::SetAudioClipTrim {
                        clip: right,
                        source_offset_frames: 12_000.0,
                        length_frames: 36_001,
                    }]
                )
                .is_err()
        );
        session.undo(session.stamp()).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["audioClips"][1]["lengthFrames"],
            12_000
        );
    }

    #[test]
    fn reversed_audio_split_and_arrangement_extension_preserve_source_and_undo() {
        use egui::accesskit::{Action, ActionData, ActionRequest};
        let temp = tempfile::tempdir().unwrap();
        let bundle = temp.path().join("reverse.nota");
        const SAMPLE: &str = "samples/source.wav";
        std::fs::create_dir_all(bundle.join("samples")).unwrap();
        let mut frames = vec![[0.125, 0.0]; 48_000];
        for (frame, value) in [
            (35_000, 0.5),
            (30_000, 0.75),
            (29_999, 0.25),
            (1_000, 0.625),
        ] {
            frames[frame][0] = value;
        }
        let input = ndms_media::Audio {
            sample_rate: 48_000,
            frames,
        };
        input.write_wav(&bundle.join(SAMPLE)).unwrap();
        let source_bytes = std::fs::read(bundle.join(SAMPLE)).unwrap();
        let mut manifest = ProjectDocument::new().manifest().clone();
        manifest["tracks"] = json!([{"type":0, "pan":-1, "audioClips":[
            {"sample":SAMPLE, "startBeat":1, "sourceOffsetFrames":12_000.5, "lengthFrames":23_999}
        ]}]);
        std::fs::write(
            bundle.join("project.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        let mut session = ProjectSession::new(ProjectDocument::open(&bundle).unwrap());
        let track = session.track_id(0).unwrap();
        let id = session.clip_id(track, ClipKind::Audio, 0).unwrap();
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install(&ctx);
        let mut assets = Assets::empty(false);
        assets.waveforms.insert(
            SAMPLE.to_string(),
            Ok(std::sync::Arc::new(crate::song::Waveform::from_audio(
                input,
            ))),
        );
        let mut editor = Editor::default();
        let mut edit_frame = |session: &ProjectSession, events| {
            let song = Song::read(session, &assets);
            let mut edits = Vec::new();
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(640.0, 250.0))),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        edits = editor.show(
                            ui,
                            session,
                            &song,
                            &assets,
                            Some(Selection {
                                track,
                                clip: Some(0),
                            }),
                            1.25,
                        );
                    });
                },
            );
            (output.platform_output.accesskit_update.unwrap(), edits)
        };
        let activate = |tree: &egui::accesskit::TreeUpdate, label| {
            let target = tree
                .nodes
                .iter()
                .find(|(_, node)| {
                    node.label() == Some(label) && node.supports_action(Action::Click)
                })
                .unwrap_or_else(|| panic!("missing audio control {label}"))
                .0;
            vec![Event::AccessKitActionRequest(ActionRequest {
                target,
                action: Action::Click,
                data: None,
            })]
        };
        let (tree, _) = edit_frame(&session, vec![]);
        let source_frames = tree
            .nodes
            .iter()
            .find(|(_, node)| node.numeric_value() == Some(23_999.0))
            .unwrap()
            .0;
        let (_, trim) = edit_frame(
            &session,
            vec![Event::AccessKitActionRequest(ActionRequest {
                target: source_frames,
                action: Action::SetValue,
                data: Some(ActionData::NumericValue(24_000.0)),
            })],
        );
        assert_eq!(
            trim,
            [Command::SetAudioClipTrim {
                clip: id,
                source_offset_frames: 12_000.5,
                length_frames: 24_000,
            }]
        );
        session.apply(session.stamp(), &trim).unwrap();
        let (tree, _) = edit_frame(&session, vec![]);
        let (tree, edits) = edit_frame(&session, activate(&tree, "Playback"));
        assert!(edits.is_empty());
        let (_, reverse) = edit_frame(&session, activate(&tree, "Reverse"));
        assert_eq!(
            reverse,
            [Command::SetClipReversed {
                clip: id,
                reversed: true
            }]
        );
        session.apply(session.stamp(), &reverse).unwrap();
        let render = |document: &ProjectDocument| {
            ndms_engine::Renderer::prepare(document, 48_000)
                .unwrap()
                .render(61_000, 256)
                .unwrap()
                .frames
        };
        let before_split = render(session.document());
        assert_eq!(before_split[24_999], [0.3125, 0.0]);
        let (tree, _) = edit_frame(&session, vec![]);
        let (tree, edits) = edit_frame(&session, activate(&tree, "Clip"));
        assert!(edits.is_empty());
        let (_, split) = edit_frame(&session, activate(&tree, "Split"));
        assert_eq!(
            split,
            [Command::SplitAudioClip {
                clip: id,
                split_frame: 6_000
            }]
        );
        session.apply(session.stamp(), &split).unwrap();
        let halves = &session.document().manifest()["tracks"][0]["audioClips"];
        assert_eq!(halves[0]["sourceOffsetFrames"], 30_000.5);
        assert_eq!(halves[1]["sourceOffsetFrames"], 12_000.5);
        let after_split = render(session.document());
        assert!(
            after_split == before_split,
            "splitting changed rendered audio"
        );
        assert_eq!(after_split[29_999..30_001], [[0.4375, 0.0], [0.5, 0.0]]);

        let song = Song::read(&session, &assets);
        let ctx = Context::default();
        crate::theme::install(&ctx);
        let mut arrangement = crate::arrangement::Arrangement::default();
        let mut tick = 0;
        let mut arrange_frame = |events| {
            tick += 1;
            let mut edits = Vec::new();
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, EDITOR_SCREEN)),
                    events,
                    time: Some(f64::from(tick) / 60.0),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        edits = arrangement
                            .show(
                                ui,
                                &session,
                                &song,
                                &assets,
                                (0.0, false),
                                crate::arrangement::add_track::TrackMenu {
                                    language: crate::settings::Language::English,
                                    recent: &[],
                                },
                                &crate::mixer::CueOutput::Disabled,
                            )
                            .commands;
                    });
                },
            );
            (output, edits)
        };
        let (first, _) = arrange_frame(vec![]);
        let color = track_color(song.tracks[0].color);
        let clip_rect = first
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Rect(rect) if rect.fill == color && rect.rect.height() > 10.0 => {
                    Some(rect.rect)
                }
                _ => None,
            })
            .max_by(|a, b| a.right().total_cmp(&b.right()))
            .unwrap();
        let edge = pos2(clip_rect.right() - 2.0, clip_rect.center().y);
        let moved = edge + vec2(28.0, 0.0);
        assert!(
            arrange_frame(vec![Event::PointerMoved(edge), click(edge, true)])
                .1
                .is_empty()
        );
        assert!(arrange_frame(vec![Event::PointerMoved(moved)]).1.is_empty());
        let (_, extension) = arrange_frame(vec![click(moved, false)]);
        let right = session.clip_id(track, ClipKind::Audio, 1).unwrap();
        assert_eq!(
            extension,
            [Command::SetAudioClipTrim {
                clip: right,
                source_offset_frames: 0.5,
                length_frames: 30_000,
            }]
        );
        session.apply(session.stamp(), &extension).unwrap();
        let extended = render(session.document());
        assert_eq!(extended[29_999..30_001], after_split[29_999..30_001]);
        assert_eq!(extended[58_999], [0.375, 0.0]);
        assert!((extended[59_928][0] - 0.0625).abs() < 1e-6);
        assert_eq!(extended[60_000], [0.0; 2]);

        let saved = temp.path().join("saved.nota");
        ndms_storage::save_as(session.document(), &saved).unwrap();
        assert!(
            render(&ProjectDocument::open(&saved).unwrap()) == extended,
            "reopening changed the rendered extension"
        );
        assert_eq!(std::fs::read(bundle.join(SAMPLE)).unwrap(), source_bytes);
        session.undo(session.stamp()).unwrap();
        assert!(
            render(session.document()) == after_split,
            "undo did not remove the extension"
        );
        session.undo(session.stamp()).unwrap();
        assert!(
            render(session.document()) == before_split,
            "undo did not restore the unsplit clip"
        );
    }

    #[test]
    fn arrangement_move_retargets_selection_using_clip_identity() {
        let (mut session, ctx) = fixture();
        let assets = Assets::load(session.document(), &ctx);
        let song = Song::read(&session, &assets);
        let from = song.tracks[0].id;
        let to = song.tracks[1].id;
        let clip = session.clip_id(from, ClipKind::Midi, 0).unwrap();
        let mut arrangement = crate::arrangement::Arrangement::default();
        let mut tick = 0;
        let mut frame = |events| {
            tick += 1;
            let mut commands = Vec::new();
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, EDITOR_SCREEN)),
                    time: Some(f64::from(tick) / 60.0),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        commands = arrangement
                            .show(
                                ui,
                                &session,
                                &song,
                                &assets,
                                (0.0, false),
                                crate::arrangement::add_track::TrackMenu {
                                    language: crate::settings::Language::English,
                                    recent: &[],
                                },
                                &crate::mixer::CueOutput::Disabled,
                            )
                            .commands;
                    });
                },
            );
            (output, commands)
        };
        let (first, _) = frame(Vec::new());
        let color = track_color(song.tracks[0].color);
        let bar = first
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Rect(rect) if rect.fill == color && rect.rect.width() > 40.0 => {
                    Some(rect.rect)
                }
                _ => None,
            })
            .expect("arrangement MIDI clip");
        let anchor = bar.center();
        let click = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        assert!(
            frame(vec![Event::PointerMoved(anchor), click(anchor, true)])
                .1
                .is_empty()
        );
        let moved = anchor + vec2(56.0, 72.0);
        assert!(frame(vec![Event::PointerMoved(moved)]).1.is_empty());
        let (_, edits) = frame(vec![click(moved, false)]);
        assert_eq!(
            edits,
            vec![Command::MoveClip {
                clip,
                track: to,
                start_beat: 2.0
            }]
        );
        session.apply(session.stamp(), &edits).unwrap();
        let changed = Song::read(&session, &assets);
        arrangement.sync_selection(&session, &changed);
        assert_eq!(
            arrangement.selection,
            Some(Selection {
                track: to,
                clip: Some(0)
            })
        );
        ctx.set_embed_viewports(true);
        let mut editor = Editor {
            floating: true,
            ..Editor::default()
        };
        for frame_number in 20..22 {
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(940.0, 620.0))),
                    time: Some(f64::from(frame_number) / 60.0),
                    ..Default::default()
                },
                |ctx| {
                    assert!(
                        editor
                            .detached(
                                ctx,
                                egui::ViewportClass::Embedded,
                                &session,
                                &changed,
                                &assets,
                                DetachedClip::Arrangement(arrangement.selection),
                                0.0,
                                DetachedDevices {
                                    shown: &mut false,
                                    label: "Devices",
                                    can_toggle: true,
                                    height: 272.0,
                                },
                                |_, _, _| {}
                            )
                            .0
                            .is_empty()
                    );
                },
            );
            if frame_number == 21 {
                assert!(output.shapes.iter().any(|shape| matches!(&shape.shape,
                    Shape::Text(text) if text.galley.text().contains("Second /"))));
            }
        }
        session.undo(session.stamp()).unwrap();
        arrangement.sync_selection(&session, &Song::read(&session, &assets));
        assert_eq!(
            arrangement.selection,
            Some(Selection {
                track: from,
                clip: Some(0)
            })
        );
    }

    #[test]
    fn detached_piano_roll_follows_clip_and_returns_to_dock() {
        use crate::{Action, Desktop};
        use egui::accesskit::{Action as AccessAction, ActionRequest, NodeId};

        fn control(output: &egui::FullOutput, label: &str) -> Option<NodeId> {
            output
                .platform_output
                .accesskit_update
                .as_ref()
                .unwrap()
                .nodes
                .iter()
                .find_map(|(id, node)| {
                    (node.supports_action(AccessAction::Click)
                        && node.label().or(node.value()).map(str::trim_end) == Some(label))
                    .then_some(*id)
                })
        }

        fn activate(output: &egui::FullOutput, label: &str) -> Event {
            Event::AccessKitActionRequest(ActionRequest {
                target: control(output, label).unwrap_or_else(|| panic!("Missing {label:?}")),
                action: AccessAction::Click,
                data: None,
            })
        }

        fn shows(output: &egui::FullOutput, label: &str, min_x: f32) -> bool {
            output.shapes.iter().any(|shape| {
                matches!(&shape.shape, Shape::Text(text)
                    if text.galley.text() == label && text.pos.x >= min_x)
            })
        }

        let (fixture, ctx) = fixture();
        ctx.set_embed_viewports(true);
        ctx.enable_accesskit();
        let mut app = Desktop::initialize(&ctx, vec![], None, None, Default::default());
        ctx.style_mut(|style| style.animation_time = 0.0);
        app.show_mixer = false;
        app.replace(fixture.document().clone(), &ctx);
        let session = &app.workspace.as_ref().unwrap().session;
        let from = session.track_id(0).unwrap();
        let to = session.track_id(1).unwrap();
        let clip = session.clip_id(from, ClipKind::Midi, 0).unwrap();

        let frame = |app: &mut Desktop, events| {
            let mut actions = Vec::new();
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 850.0))),
                    events,
                    ..Default::default()
                },
                |ctx| app.draw(ctx, &mut actions),
            );
            assert!(
                output
                    .viewport_output
                    .keys()
                    .all(|id| *id == egui::ViewportId::ROOT)
            );
            for action in actions {
                app.dispatch(action, &ctx);
            }
            output
        };

        let output = frame(&mut app, vec![]);
        frame(&mut app, vec![activate(&output, "MIDI clip")]);
        let output = frame(&mut app, vec![]);
        frame(&mut app, vec![activate(&output, "Open clip editor")]);
        let output = frame(&mut app, vec![]);
        assert!(shows(&output, "First / MIDI clip", 0.0));
        frame(&mut app, vec![activate(&output, "Float")]);
        frame(&mut app, vec![]);
        let output = frame(&mut app, vec![]);
        assert!(control(&output, "Close window").is_some());
        assert!(
            control(&output, "Close dock").is_none(),
            "floating editor leaves the dock open in the main window"
        );

        app.dispatch(
            Action::Commands(vec![Command::MoveClip {
                clip,
                track: to,
                start_beat: 2.0,
            }]),
            &ctx,
        );
        let output = frame(&mut app, vec![]);
        assert!(shows(&output, "Second / MIDI clip", 0.0));
        assert!(
            shows(&output, "Second", 1026.0),
            "Inspector tracks the moved clip"
        );
        assert!(
            shows(&output, "3.00", 1026.0),
            "Inspector shows the new start beat"
        );
        app.dispatch(Action::SelectTrack(to), &ctx);
        let output = frame(&mut app, vec![]);
        assert!(shows(&output, "Select a clip in the arrangement.", 0.0));
        assert!(!shows(&output, "Second / MIDI clip", 0.0));
        frame(&mut app, vec![activate(&output, "Dock clip editor")]);
        let output = frame(&mut app, vec![]);
        assert!(control(&output, "Close dock").is_some());
        assert!(control(&output, "Close window").is_none());

        // The panel docks on Devices (MainWindow.DetailWindow.cs 91-103).
        frame(&mut app, vec![activate(&output, "MIDI clip")]);
        let output = frame(&mut app, vec![]);
        frame(&mut app, vec![activate(&output, "Clip")]);
        let output = frame(&mut app, vec![]);
        frame(&mut app, vec![activate(&output, "Float")]);
        frame(&mut app, vec![]);
        let output = frame(&mut app, vec![]);
        let stamp = app.workspace.as_ref().unwrap().session.stamp();
        frame(
            &mut app,
            vec![
                activate(&output, "Add note"),
                activate(&output, "Close window"),
            ],
        );
        let output = frame(&mut app, vec![]);
        frame(&mut app, vec![activate(&output, "Clip")]);
        let output = frame(&mut app, vec![]);
        assert!(shows(&output, "Second / MIDI clip", 0.0));
        assert!(control(&output, "Close dock").is_some());
        assert!(control(&output, "Close window").is_none());
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);

        frame(&mut app, vec![activate(&output, "Float")]);
        frame(&mut app, vec![]);
        let output = frame(&mut app, vec![]);
        app.exit_approved = true;
        let output = frame(&mut app, vec![activate(&output, "Add note")]);
        assert!(control(&output, "Close window").is_none());
        assert!(control(&output, "Close dock").is_none());
        assert_eq!(app.workspace.as_ref().unwrap().session.stamp(), stamp);
    }

    #[test]
    fn note_drag_previews_without_committing_and_releases_one_undo_step() {
        let (mut session, ctx) = fixture();
        let assets = Assets::load(session.document(), &ctx);
        let song = Song::read(&session, &assets);
        let track = song.tracks[0].id;
        let clip = session.clip_id(track, ClipKind::Midi, 0).unwrap();
        let note = session.note_id(clip, 0).unwrap();
        let mut editor = Editor::folded();
        let mut frame_number = 0;
        let mut frame = |events| {
            frame_number += 1;
            let mut commands = Vec::new();
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, EDITOR_SCREEN)),
                    time: Some(f64::from(frame_number) / 60.0),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        commands = editor.show(
                            ui,
                            &session,
                            &song,
                            &assets,
                            Some(Selection {
                                track,
                                clip: Some(0),
                            }),
                            0.0,
                        );
                    });
                },
            );
            (output, commands)
        };
        let (first, _) = frame(Vec::new());
        let tone = track_color(song.tracks[0].color).gamma_multiply(0.8);
        let note_rect = first
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Rect(rect) if rect.fill == tone => Some(rect.rect),
                _ => None,
            })
            .expect("visible MIDI note");
        let anchor = note_rect.center();
        let click = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        assert!(
            frame(vec![Event::PointerMoved(anchor), click(anchor, true)])
                .1
                .is_empty()
        );
        let moved = anchor + vec2(note_rect.width(), -PITCH_ROW);
        let (preview, commands) = frame(vec![Event::PointerMoved(moved)]);
        assert!(commands.is_empty());
        let ghost = |frame: &egui::FullOutput| {
            frame.shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::Rect(rect) if rect.fill == role("AccentSubtle") && rect.rect.contains(moved))
        })
        };
        assert!(ghost(&preview));
        let (cancelled, commands) = frame(vec![press(Key::Escape)]);
        assert!(commands.is_empty());
        assert!(!ghost(&cancelled));
        assert!(cancelled.shapes.iter().any(|shape| {
            matches!(&shape.shape, Shape::Rect(rect) if rect.fill == themed(AMBER) && rect.rect == note_rect)
        }));
        assert!(frame(vec![click(moved, false)]).1.is_empty());
        assert!(!session.can_undo());
        let tmp = tempfile::tempdir().unwrap();
        let saved = tmp.path().join("cancelled.nota");
        ndms_storage::save_as(session.document(), &saved).unwrap();
        assert_eq!(
            ProjectDocument::open(&saved).unwrap().manifest()["tracks"][0]["midiClips"][0]["notes"],
            session.document().manifest()["tracks"][0]["midiClips"][0]["notes"]
        );

        assert!(
            frame(vec![Event::PointerMoved(anchor), click(anchor, true)])
                .1
                .is_empty()
        );
        for step in 1..=100 {
            let point = anchor.lerp(moved, step as f32 / 100.0);
            assert!(frame(vec![Event::PointerMoved(point)]).1.is_empty());
        }
        let (_, edits) = frame(vec![click(moved, false)]);
        assert_eq!(
            edits,
            vec![
                Command::MoveNote { note, start: 1.5 },
                Command::SetNotePitch { note, pitch: 61 }
            ]
        );
        assert_eq!(
            session.document().manifest()["tracks"][0]["midiClips"][0]["notes"][0]["pitch"],
            60
        );
        session.apply(session.stamp(), &edits).unwrap();
        assert_eq!(
            session.document().manifest()["tracks"][0]["midiClips"][0]["notes"][0]["pitch"],
            61
        );
        session.undo(session.stamp()).unwrap();
        assert!(!session.can_undo());
        assert_eq!(
            session.document().manifest()["tracks"][0]["midiClips"][0]["notes"],
            ProjectDocument::open(&saved).unwrap().manifest()["tracks"][0]["midiClips"][0]["notes"]
        );
    }
}

#[cfg(test)]
mod performance {
    use super::*;
    use eframe::egui::{Event, PointerButton, RawInput, Shape};
    use ndms_project::ProjectDocument;
    use serde_json::json;
    use std::time::{Duration, Instant};

    fn percentile_95(samples: &mut [Duration]) -> Duration {
        samples.sort_unstable();
        samples[(samples.len() * 95).div_ceil(100) - 1]
    }

    #[test]
    #[ignore = "headless timing benchmark; run optimized on an idle machine"]
    fn piano_roll_ten_thousand_visible_notes() {
        const NOTES: usize = 10_000;
        const SAMPLES: usize = 40;
        let doc = ProjectDocument::new();
        let mut manifest = doc.manifest().clone();
        let notes: Vec<_> = (0..NOTES).map(|index| {
            json!({"pitch": 60 + index % 12, "start": (index / 12) as f64 * 0.008, "length": 0.004, "velocity": 0.75})
        }).collect();
        manifest["tracks"] = json!([{"type":1,"name":"Benchmark", "midiClips":[
            {"startBeat":0,"lengthBeats":8,"notes":notes}
        ]}]);
        let mut session = ProjectSession::new(doc.with_manifest(manifest).unwrap());
        let ctx = Context::default();
        crate::theme::install(&ctx);
        let assets = Assets::load(session.document(), &ctx);
        let mut song = Song::read(&session, &assets);
        let track = song.tracks[0].id;
        let id = clip_id(&session, &song.tracks[0], 0).unwrap();
        let selection = Some(Selection {
            track,
            clip: Some(0),
        });
        let mut editor = Editor {
            target: Some(id),
            // The fixture spans C4–B4 and needs one row above B4 for the upward drag.
            high: 72,
            ..Editor::default()
        };
        let mut tick = 0;
        let mut frame = |editor: &mut Editor, session: &ProjectSession, song: &Song, events| {
            tick += 1;
            let mut commands = Vec::new();
            let output = ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1180.0, 380.0))),
                    time: Some(f64::from(tick) / 60.0),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        commands = editor.show(ui, session, song, &assets, selection, 0.0);
                    });
                },
            );
            (output, commands)
        };
        let (initial, _) = frame(&mut editor, &session, &song, Vec::new());
        let tone = track_color(song.tracks[0].color).gamma_multiply(0.8);
        let painted: Vec<_> = initial
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Rect(rect) if rect.fill == tone => Some(rect.rect),
                _ => None,
            })
            .collect();
        assert_eq!(painted.len(), NOTES);
        let chosen = painted[NOTES / 2];
        // The outer thirds of a narrow note resize it.
        let anchor = chosen.center();
        let moved = anchor + vec2(36.0, -PITCH_ROW);
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let mut drawing = Vec::with_capacity(SAMPLES);
        let mut committing = Vec::with_capacity(SAMPLES);
        for n in 0..SAMPLES + 5 {
            editor.note = None;
            frame(&mut editor, &session, &song, Vec::new());
            assert!(
                frame(
                    &mut editor,
                    &session,
                    &song,
                    vec![Event::PointerMoved(anchor), button(anchor, true)]
                )
                .1
                .is_empty()
            );
            let begin = Instant::now();
            let (output, edits) = frame(
                &mut editor,
                &session,
                &song,
                vec![Event::PointerMoved(moved)],
            );
            assert!(edits.is_empty());
            let shapes = ctx.tessellate(output.shapes, output.pixels_per_point);
            let draw = begin.elapsed();
            assert!(!shapes.is_empty());
            let begin = Instant::now();
            let (_, edits) = frame(&mut editor, &session, &song, vec![button(moved, false)]);
            assert!(
                edits
                    .iter()
                    .any(|cmd| matches!(cmd, Command::MoveNote { .. }))
            );
            session.apply(session.stamp(), &edits).unwrap();
            let changed = Song::read(&session, &assets);
            assert!(
                matches!(&changed.tracks[0].clips[0].content, ClipContent::Midi(notes) if notes.len() == NOTES)
            );
            let commit = begin.elapsed();
            if n >= 5 {
                drawing.push(draw);
                committing.push(commit);
            }
            session.undo(session.stamp()).unwrap();
            song = Song::read(&session, &assets);
        }
        let draw = percentile_95(&mut drawing);
        let commit = percentile_95(&mut committing);
        eprintln!(
            "notes={NOTES} samples={SAMPLES} draw_p95_ms={:.3} commit_p95_ms={:.3}",
            draw.as_secs_f64() * 1000.0,
            commit.as_secs_f64() * 1000.0
        );
        assert!(
            draw <= Duration::from_millis(50),
            "headless draw p95 {draw:?}"
        );
        assert!(
            commit <= Duration::from_millis(100),
            "headless commit p95 {commit:?}"
        );
    }
}

#[cfg(test)]
mod audio_view_tests;
