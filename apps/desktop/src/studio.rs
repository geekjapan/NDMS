// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui;
use ndms_session::{ClipId, Command, ProjectSession, Stamp, TrackId};
use serde_json::Value;

use crate::arrangement::add_track::{AddTrack, TrackMenu};
use crate::settings::{Language, SessionGridOrientation};
use crate::song::array;
use crate::workspace_ui::dock::TrackHeadersSide;

mod authoring;
mod cell_edit;
mod cv;
pub(crate) use cv::{CvPort, CvPorts};
mod launcher;
pub(crate) use launcher::SessionMix;
mod routing;
pub(crate) use routing::{Activity, RoutingMeters};

const MAX_SCENES: usize = 65_536;

#[derive(Clone, Copy, Default)]
pub(crate) struct SessionLayout<'a> {
    pub(crate) orientation: SessionGridOrientation,
    pub(crate) inspector: bool,
    pub(crate) track_headers: TrackHeadersSide,
    /// The waveforms drawn in the clips.
    pub(crate) assets: Option<&'a crate::song::Assets>,
    /// The levels in the sections below or beside the grid. None leaves them out.
    pub(crate) mix: Option<SessionMix<'a>>,
}

pub(crate) struct ModularCards<'a> {
    pub(crate) headers: Option<crate::arrangement::ModularHeaders<'a>>,
    pub(crate) shortcuts: Option<&'a crate::settings::Preferences>,
    pub(crate) editor: &'a mut crate::devices_editor::DeviceEditor,
    pub(crate) editable: bool,
    pub(crate) activity: Option<Activity<'a>>,
    pub(crate) cv_readback: Option<crate::playback::cv_monitors::CvReadback<'a>>,
}

#[derive(Default)]
pub(crate) struct StudioState {
    grid: Option<(Stamp, launcher::SessionGrid)>,
    session_fold_id: Option<(u64, egui::Id)>,
    routing: routing::RoutingEditor,
    held: Option<launcher::HeldSlot>,
    clipboard: Option<SlotClipboard>,
    authoring: authoring::Editor,
    clip_detail: authoring::Editor,
    detail_preview: Option<ClipDetailPreview>,
    selection: Option<Selection>,
    select_next_scene: bool,
    sections: launcher::Sections,
}

#[derive(Clone, Copy)]
struct SlotClipboard {
    source: authoring::SlotAddress,
    clip: ClipId,
    cut: bool,
}

#[derive(Clone, Copy)]
struct Selection {
    stamp: Stamp,
    target: authoring::Target,
    clip: Option<ClipId>,
}

struct ClipDetailPreview {
    stamp: Stamp,
    track: TrackId,
    scene: usize,
    clip: crate::song::Clip,
}

#[derive(Default)]
pub(crate) struct StudioInput {
    pub(crate) commands: Vec<Command>,
    pub(crate) midi_drop: Option<(crate::midi_drop::MidiDrop, TrackId, usize)>,
    pub(crate) audio_drop: Option<(crate::browser::AudioDrop, TrackId, usize)>,
    pub(crate) select_track: Option<TrackId>,
    pub(crate) select_master: bool,
    pub(crate) add_track: Option<AddTrack>,
    pub(crate) track_navigation: Option<(TrackId, crate::arrangement::add_track::TrackNavigation)>,
    pub(crate) delete_track: Option<TrackId>,
    pub(crate) kit_drop: Option<crate::devices_editor::factory_kits::KitDrop>,
    pub(crate) playback: Option<StudioPlayback>,
    pub(crate) clip_location: Option<crate::file_reveal::ClipLocation>,
    pub(crate) record_slot: Option<(TrackId, usize)>,
    pub(crate) stop_slot_recording: Option<TrackId>,
    pub(crate) open_session_recording: bool,
    pub(crate) stop_session_recording: bool,
    pub(crate) start_playback: bool,
    pub(crate) session_grid: Option<SessionGridOrientation>,
    pub(crate) session_inspector: Option<bool>,
    pub(crate) open_mixer: bool,
    pub(crate) window_actions: Vec<crate::Action>,
    pub(crate) modular_palette: Option<crate::palette::ModularTarget>,
    pub(crate) clip_detail: Option<SessionClipDetail>,
    selection: Option<authoring::Target>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum SessionClipDetail {
    Follow,
    Open,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StudioPlayback {
    LaunchScene(usize),
    LaunchSlot {
        track: TrackId,
        scene: usize,
    },
    LaunchSlotWithVelocity {
        track: TrackId,
        scene: usize,
        velocity: u16,
    },
    ToggleSlot {
        track: TrackId,
        scene: usize,
    },
    ReleaseSlot {
        track: TrackId,
        scene: usize,
    },
    StopSlot(TrackId),
    CancelScene(usize),
    CancelSlot {
        track: TrackId,
        scene: usize,
    },
    StopAll,
    /// Hand one track back to the Arrangement at once, leaving the other clips playing.
    ReturnTrack(TrackId),
    ReturnToArrangement,
}

impl StudioPlayback {
    /// The same action after an edit, unless its scene is gone.
    pub(crate) fn after(mut self, map: &ndms_engine::GraphMap) -> Option<Self> {
        match &mut self {
            Self::LaunchScene(scene)
            | Self::LaunchSlot { scene, .. }
            | Self::LaunchSlotWithVelocity { scene, .. }
            | Self::ToggleSlot { scene, .. }
            | Self::ReleaseSlot { scene, .. }
            | Self::CancelScene(scene)
            | Self::CancelSlot { scene, .. } => *scene = map.scene_after(*scene)?,
            Self::StopSlot(_)
            | Self::StopAll
            | Self::ReturnTrack(_)
            | Self::ReturnToArrangement => {}
        }
        Some(self)
    }
}

pub(crate) struct StudioRuntime {
    pub(crate) launch: Result<StudioLaunch, String>,
    pub(crate) session_recording: bool,
    pub(crate) connectable: bool,
}

impl StudioRuntime {
    /// Launching a clip here opens the audio output first.
    fn opens_output(&self) -> bool {
        self.connectable && self.launch.is_err()
    }
}

#[derive(Default)]
pub(crate) struct StudioLaunch {
    pub(crate) active_scene: Option<usize>,
    pub(crate) pending_scene: Option<usize>,
    pub(crate) pending_scene_frame: Option<u64>,
    pub(crate) scene_error: Option<String>,
    pub(crate) slots: Option<StudioSlots>,
    pub(crate) audio_slots: bool,
    pub(crate) frame: u64,
    pub(crate) sample_rate: f64,
    pub(crate) beat: f64,
    pub(crate) bpm: f64,
    pub(crate) meter_numerator: Option<u8>,
    pub(crate) playing: bool,
    pub(crate) recording_slots: Vec<(TrackId, usize, bool)>,
    pub(crate) recording_midi: Vec<crate::record::live_midi::MidiTake>,
    pub(crate) joinable_tracks: Vec<TrackId>,
}

#[derive(Default)]
pub(crate) struct StudioSlots {
    pub(crate) active: Vec<(TrackId, usize)>,
    pub(crate) pending: Vec<(TrackId, usize)>,
    /// Beats into the clip each track is playing.
    pub(crate) positions: Vec<(TrackId, f64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SessionSelection {
    Scene(usize),
    Slot { track: TrackId, scene: usize },
}

pub(super) fn slot_audio(session: &ProjectSession, track: TrackId, scene: usize) -> Option<&Value> {
    let audio = &filled_slot(session, track, scene)?["audio"];
    audio.is_object().then_some(audio)
}

fn filled_slot(session: &ProjectSession, track: TrackId, scene: usize) -> Option<&Value> {
    let track = session.track_index(track)?;
    let slots = &session.document().manifest()["tracks"][track]["sessionSlots"];
    array(slots)
        .iter()
        .rev()
        .find(|row| index(&row["scene"]).unwrap_or(0) == scene)
}

impl StudioState {
    #[cfg(test)]
    pub(crate) fn select_slot_for_test(&mut self, stamp: Stamp, track: TrackId, scene: usize) {
        self.select_slot(stamp, track, scene);
    }

    pub(crate) fn select_slot(&mut self, stamp: Stamp, track: TrackId, scene: usize) {
        self.selection = Some(Selection {
            stamp,
            target: authoring::Target::Slot { track, scene },
            clip: None,
        });
    }

    pub(crate) fn set_session_selection(
        &mut self,
        session: &ProjectSession,
        selection: SessionSelection,
    ) {
        self.select_target(
            session,
            match selection {
                SessionSelection::Slot { track, scene } => authoring::Target::Slot { track, scene },
                SessionSelection::Scene(scene) => authoring::Target::Scene(scene),
            },
        );
    }

    fn select_target(&mut self, session: &ProjectSession, target: authoring::Target) {
        let clip = match target {
            authoring::Target::Slot { track, scene } => session.session_clip_id(track, scene),
            _ => None,
        };
        self.selection = Some(Selection {
            stamp: session.stamp(),
            target,
            clip,
        });
    }

    pub(crate) fn follow_track(&mut self, track: Option<TrackId>) -> bool {
        if let Some(Selection {
            target: authoring::Target::Slot {
                track: selected, ..
            },
            ..
        }) = self.selection
            && Some(selected) != track
        {
            self.selection = None;
            self.close_clip_detail();
            return true;
        }
        false
    }

    pub(crate) fn keep_selection_after_auto_arm(
        &mut self,
        before: Stamp,
        after: Stamp,
        track: TrackId,
    ) {
        if let Some(selection) = &mut self.selection
            && matches!(selection.target, authoring::Target::Slot { track: selected, .. } if selected == track)
            && selection.stamp == before
            && before.generation == after.generation
            && before.revision.checked_add(1) == Some(after.revision)
        {
            selection.stamp = after;
            self.authoring
                .keep_draft_after_auto_arm(before, after, selection.target);
            self.clip_detail
                .keep_draft_after_auto_arm(before, after, selection.target);
        }
    }

    pub(crate) fn keep_selection_after_slot_landing(
        &mut self,
        before: Stamp,
        session: &ProjectSession,
        landed_track: TrackId,
        landed_scene: usize,
    ) {
        let Some(selection) = self.selection.filter(|selection| selection.stamp == before) else {
            return;
        };
        if let authoring::Target::Slot { track, scene } = selection.target
            && (track == landed_track && scene == landed_scene
                || selection.clip == session.session_clip_id(track, scene))
        {
            self.select_target(session, selection.target);
        }
    }

    pub(crate) fn session_selection(&self, session: &ProjectSession) -> Option<SessionSelection> {
        let selection = self.selection?;
        if selection.stamp != session.stamp() {
            return None;
        }
        match selection.target {
            authoring::Target::Scene(scene) => Some(SessionSelection::Scene(scene)),
            authoring::Target::Slot { track, scene } if session.track_index(track).is_some() => {
                Some(SessionSelection::Slot { track, scene })
            }
            _ => None,
        }
    }

    pub(crate) fn editing_selection(&self) -> bool {
        self.authoring.is_open()
    }

    pub(crate) fn rename_selection(&mut self, session: &ProjectSession) {
        if let Some(selected) = self
            .selection
            .filter(|selection| selection.stamp == session.stamp())
            && !self.editing_selection()
        {
            self.authoring.open(session, selected.target);
        }
    }

    /// Moves on to the row below, so Enter plays the scenes in turn (SessionView.cs:460-465).
    fn scene_launched(&mut self, session: &ProjectSession, scene: usize) {
        if self.select_next_scene {
            let last = scene_count(session).saturating_sub(1);
            self.select_target(session, authoring::Target::Scene((scene + 1).min(last)));
        }
    }

    pub(crate) fn launch_selection(
        &mut self,
        session: &ProjectSession,
        key: egui::Key,
        recording: &crate::record::RecordingState,
    ) -> Option<crate::Action> {
        use crate::Action;
        use crate::record::RecordingAction;
        let action = match self.session_selection(session)? {
            SessionSelection::Scene(scene) => {
                self.scene_launched(session, scene);
                StudioPlayback::LaunchScene(scene)
            }
            SessionSelection::Slot { track, scene } => {
                if recording
                    .slot_indicators()
                    .any(|(id, row, _)| id == track && row == scene)
                {
                    return Some(Action::Recording(RecordingAction::StopSlot(track)));
                }
                if let Some(slot) = filled_slot(session, track, scene) {
                    if matches!(slot["launchMode"].as_u64(), Some(1 | 3)) {
                        if self.held.is_some() {
                            return None;
                        }
                        self.held = Some(launcher::HeldSlot::from_key(
                            session.stamp(),
                            track,
                            scene,
                            key,
                        ));
                    }
                } else {
                    let row = &project_tracks(session)[session.track_index(track)?];
                    if row["armed"] == true && matches!(row["type"].as_u64(), Some(0 | 1)) {
                        return Some(Action::Recording(RecordingAction::RecordSlot {
                            track,
                            scene,
                        }));
                    }
                }
                StudioPlayback::LaunchSlot { track, scene }
            }
        };
        Some(Action::Studio(action))
    }

    pub(crate) fn selected_clip_slot(&self, session: &ProjectSession) -> Option<(TrackId, usize)> {
        let SessionSelection::Slot { track, scene } = self.session_selection(session)? else {
            return None;
        };
        (scene < scene_count(session) && session.session_clip_id(track, scene).is_some())
            .then_some((track, scene))
    }

    pub(crate) fn clip_detail_data<'s>(
        &mut self,
        session: &'s ProjectSession,
        track: TrackId,
        scene: usize,
    ) -> Option<(&crate::song::Clip, &'s Value)> {
        let slot = filled_slot(session, track, scene)?;
        let stamp = session.stamp();
        if self.detail_preview.as_ref().is_none_or(|preview| {
            (preview.stamp, preview.track, preview.scene) != (stamp, track, scene)
        }) {
            self.detail_preview = Some(ClipDetailPreview {
                stamp,
                track,
                scene,
                clip: crate::song::Clip::session_slot(slot),
            });
        }
        Some((&self.detail_preview.as_ref()?.clip, slot))
    }

    pub(crate) fn follow_clip_revision(&mut self, session: &ProjectSession) {
        let Some(selection) = &mut self.selection else {
            return;
        };
        let stamp = session.stamp();
        if selection.stamp.generation != stamp.generation {
            self.selection = None;
            return;
        }
        let authoring::Target::Slot { track, scene } = selection.target else {
            return;
        };
        let clip = session.session_clip_id(track, scene);
        if selection.clip.is_some() && selection.clip == clip {
            selection.stamp = stamp;
        } else if selection.clip.is_none() && selection.stamp == stamp {
            selection.clip = clip;
        } else {
            self.selection = None;
        }
    }

    pub(crate) fn show_clip_detail(
        &mut self,
        ui: &mut egui::Ui,
        session: &ProjectSession,
        blocked: bool,
        language: Language,
    ) -> Vec<Command> {
        let target = self
            .selected_clip_slot(session)
            .map(|(track, scene)| authoring::Target::Slot { track, scene });
        self.clip_detail
            .show_dock(ui, session, target, blocked, language)
    }

    pub(crate) fn close_clip_detail(&mut self) {
        self.clip_detail = authoring::Editor::default();
        self.detail_preview = None;
    }

    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    pub(crate) fn mcp_selection(&self, session: &ProjectSession) -> Value {
        match self.session_selection(session) {
            Some(SessionSelection::Scene(scene)) => {
                serde_json::json!({"kind":"scene","track":null,"scene":scene})
            }
            Some(SessionSelection::Slot { track, scene }) => {
                serde_json::json!({"kind":"slot","track":track,"scene":scene})
            }
            None => serde_json::json!({"kind":"none","track":null,"scene":null}),
        }
    }

    fn refresh_grid(&mut self, session: &ProjectSession) {
        let stamp = session.stamp();
        if self
            .grid
            .as_ref()
            .is_none_or(|(cached, _)| *cached != stamp)
        {
            self.grid = Some((stamp, launcher::SessionGrid::read(session)));
        }
    }

    pub(crate) fn controller_track_order(
        &mut self,
        ctx: &egui::Context,
        session: &ProjectSession,
    ) -> Vec<TrackId> {
        self.refresh_grid(session);
        let folded = self
            .session_fold_id
            .filter(|(generation, _)| *generation == session.stamp().generation)
            .and_then(|(_, id)| ctx.data(|data| data.get_temp(id)))
            .unwrap_or_default();
        let (_, grid) = self.grid.as_ref().expect("grid for the current stamp");
        grid.controller_track_order(&folded)
    }

    #[cfg(test)]
    fn show_session(
        &mut self,
        ui: &mut egui::Ui,
        session: &ProjectSession,
        runtime: &StudioRuntime,
        track_menu: TrackMenu<'_>,
    ) -> StudioInput {
        self.show_session_with_layout(
            ui,
            session,
            runtime,
            track_menu,
            Default::default(),
            &crate::mixer::CueOutput::Disabled,
        )
    }

    pub(crate) fn show_session_with_layout(
        &mut self,
        ui: &mut egui::Ui,
        session: &ProjectSession,
        runtime: &StudioRuntime,
        track_menu: TrackMenu<'_>,
        layout: SessionLayout<'_>,
        cue_output: &crate::mixer::CueOutput,
    ) -> StudioInput {
        let language = track_menu.language;
        let stamp = session.stamp();
        self.refresh_grid(session);
        let (_, grid) = self.grid.as_ref().expect("grid for the current stamp");
        let release = self
            .held
            .filter(|held| held.ended(ui.ctx()) || !held.matches(stamp))
            .and_then(|_| self.held.take())
            .and_then(|held| held.release(stamp));
        self.authoring.discard_on_project_change(stamp);
        let mut edit = None;
        let selected = self
            .selection
            .filter(|selected| selected.stamp == stamp)
            .map(|selected| selected.target);
        let mut input = ui
            .push_id(("session", stamp.generation), |ui| {
                let fold_id = ui.make_persistent_id("session-folded-groups");
                self.session_fold_id = Some((stamp.generation, fold_id));
                grid.show(
                    ui,
                    runtime,
                    (
                        session,
                        &mut self.held,
                        &mut self.clipboard,
                        &mut self.select_next_scene,
                        &mut self.sections,
                    ),
                    &mut edit,
                    track_menu,
                    (
                        layout,
                        selected,
                        cue_output.show_track_keys(project_tracks(session)),
                        fold_id,
                    ),
                )
            })
            .inner;
        if let Some(target) = input
            .selection
            .or(edit)
            .filter(|target| !matches!(target, authoring::Target::Settings))
        {
            self.select_target(session, target);
        }
        if let Some(StudioPlayback::LaunchScene(scene)) = input.playback {
            self.scene_launched(session, scene);
        }
        if let Some(target) = edit {
            self.authoring.open(session, target);
        }
        self.authoring.show(
            ui.ctx(),
            session,
            runtime.session_recording,
            language,
            &mut input.commands,
        );
        if release.is_some() {
            self.held = None;
            if !matches!(
                input.playback,
                Some(StudioPlayback::StopAll | StudioPlayback::ReturnToArrangement)
            ) {
                input.playback = release;
            }
        }
        input
    }

    pub(crate) fn keep_selection_after_edit(
        &mut self,
        previous: Stamp,
        session: &ProjectSession,
        commands: &[Command],
    ) -> Option<TrackId> {
        let current = session.stamp();
        if previous.generation != current.generation
            || previous.revision.checked_add(1) != Some(current.revision)
        {
            return None;
        }
        let target = match commands {
            [Command::CopySessionSlot { track, scene, .. }]
            | [
                Command::ClearSessionSlot { .. },
                Command::CopySessionSlot { track, scene, .. },
            ]
            | [Command::ClearSessionSlot { track, scene }]
            | [Command::SetSessionSlotStopButton { track, scene, .. }]
            | [Command::CreateSessionMidiClip { track, scene, .. }] => {
                if let Some(Command::CopySessionSlot {
                    source_track,
                    source_scene,
                    move_slot: true,
                    ..
                }) = commands.last()
                    && let Some(clipboard) = &mut self.clipboard
                    && (clipboard.source.track, clipboard.source.scene)
                        == (*source_track, *source_scene)
                    && let Some(clip) = session.session_clip_id(*track, *scene)
                {
                    *clipboard = SlotClipboard {
                        source: authoring::SlotAddress {
                            track: *track,
                            scene: *scene,
                        },
                        clip,
                        cut: false,
                    };
                }
                self.select_target(
                    session,
                    authoring::Target::Slot {
                        track: *track,
                        scene: *scene,
                    },
                );
                return Some(*track);
            }
            [Command::MoveSessionScene { to: scene, .. }]
            | [Command::InsertSessionScene { scene }]
            | [
                Command::CaptureSessionScene { at: scene, .. },
                Command::SetSessionScene { .. },
            ]
            | [Command::DeleteSessionScene { scene }] => {
                self.select_target(
                    session,
                    authoring::Target::Scene((*scene).min(scene_count(session).saturating_sub(1))),
                );
                return None;
            }
            [Command::DuplicateSessionScene { scene }] => {
                self.select_target(session, authoring::Target::Scene(scene + 1));
                return None;
            }
            [Command::SessionSlotToArrangement { .. }, ..] => {
                if let Some(selection) = self.selection.filter(|kept| kept.stamp == previous) {
                    self.select_target(session, selection.target);
                }
                return None;
            }
            [Command::EditSessionClip { track, scene, .. }] => authoring::Target::Slot {
                track: *track,
                scene: *scene,
            },
            [Command::SetSessionSlot { track, scene, .. }]
            | [
                Command::SetSessionSlot { track, scene, .. },
                Command::SetSessionSlotLength { .. },
            ] if self.clip_detail.targets(
                previous,
                authoring::Target::Slot {
                    track: *track,
                    scene: *scene,
                },
            ) =>
            {
                authoring::Target::Slot {
                    track: *track,
                    scene: *scene,
                }
            }
            [Command::SetSessionSlotLength { track, scene, .. }] => authoring::Target::Slot {
                track: *track,
                scene: *scene,
            },
            [
                Command::SetSessionSlot {
                    track,
                    scene,
                    settings,
                },
            ] if settings.color.is_some()
                || settings.follow_bypass.is_some()
                || settings.legato.is_some()
                || settings.velocity_amount.is_some() =>
            {
                authoring::Target::Slot {
                    track: *track,
                    scene: *scene,
                }
            }
            [Command::SetSessionScene { scene, settings }] if settings.color.is_some() => {
                authoring::Target::Scene(*scene)
            }
            _ => return None,
        };
        if let Some(selection) = &mut self.selection
            && selection.stamp == previous
            && selection.target == target
        {
            selection.stamp = current;
        }
        None
    }

    pub(crate) fn keep_held_slot_after_routing(&mut self, stamp: Stamp) {
        if let Some(held) = &mut self.held {
            held.keep_after_routing(stamp);
        }
    }

    pub(crate) fn release_hidden_session(
        &mut self,
        session: &ProjectSession,
    ) -> Option<StudioPlayback> {
        self.held.take()?.release(session.stamp())
    }

    pub(crate) fn routing_layout_changed(&self) -> bool {
        self.routing.layout_changed()
    }

    pub(crate) fn load_routing_layout(&mut self, session: &ProjectSession) {
        self.routing.load_layout(session);
    }

    pub(crate) fn save_routing_layout(&mut self, session: &ProjectSession) -> std::io::Result<()> {
        self.routing.save_layout(session)
    }

    pub(crate) fn palette_canvas_position(
        &self,
        ctx: &egui::Context,
        stamp: Stamp,
        track: Option<TrackId>,
    ) -> Option<egui::Pos2> {
        self.routing
            .palette_position(ctx.pointer_hover_pos(), stamp, track)
    }

    pub(crate) fn reveal_palette_modulator(
        &mut self,
        track: TrackId,
        id: i32,
        position: Option<egui::Pos2>,
    ) {
        self.routing.reveal_palette_modulator(track, id, position);
    }

    pub(crate) fn show_track_diagram(&mut self) {
        self.routing.show_track_diagram();
    }

    pub(crate) fn focus_detached_modular(&mut self) {
        self.routing.focus_detached = true;
    }

    /// The Track diagram in the main window has the track headers beside it.
    pub(crate) fn shows_track_headers(&self) -> bool {
        self.routing.shows_track_headers()
    }

    pub(crate) fn show_modular(
        &mut self,
        ui: &mut egui::Ui,
        session: &ProjectSession,
        selected_track: Option<TrackId>,
        cue_output: Option<&str>,
        language: Language,
        cards: ModularCards<'_>,
    ) -> StudioInput {
        let stamp = session.stamp();
        ui.push_id(("modular", stamp.generation), |ui| {
            routing::show(
                &mut self.routing,
                ui,
                session,
                selected_track,
                cue_output,
                language,
                cards,
            )
        })
        .inner
    }
}

pub(crate) fn scene_count(session: &ProjectSession) -> usize {
    index(&session.document().manifest()["sceneCount"])
        .unwrap_or(8)
        .min(MAX_SCENES)
}

fn project_tracks(session: &ProjectSession) -> &[Value] {
    array(&session.document().manifest()["tracks"])
}

fn track_name(track: &Value, index: usize) -> String {
    label(&track["name"]).map_or_else(|| format!("Track {}", index + 1), str::to_owned)
}

fn label(value: &Value) -> Option<&str> {
    value.as_str().filter(|name| !name.trim().is_empty())
}

fn index(value: &Value) -> Option<usize> {
    value.as_u64().and_then(|index| usize::try_from(index).ok())
}

#[cfg(test)]
mod tests;
