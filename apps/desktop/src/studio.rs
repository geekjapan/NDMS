// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui;
use ndms_session::{Command, ProjectSession, Stamp, TrackId};
use serde_json::Value;

use crate::song::array;

mod authoring;
mod cv;
mod launcher;
mod routing;

const MAX_SCENES: usize = 65_536;

#[derive(Default)]
pub(crate) struct StudioState {
    grid: Option<(Stamp, launcher::SessionGrid)>,
    held: Option<launcher::HeldSlot>,
    authoring: authoring::Editor,
}

#[derive(Default)]
pub(crate) struct StudioInput {
    pub(crate) commands: Vec<Command>,
    pub(crate) select_track: Option<TrackId>,
    pub(crate) playback: Option<StudioPlayback>,
    pub(crate) record_slot: Option<(TrackId, usize)>,
    pub(crate) stop_slot_recording: bool,
    pub(crate) open_session_recording: bool,
    pub(crate) stop_session_recording: bool,
    pub(crate) start_playback: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum StudioPlayback {
    LaunchScene(usize),
    LaunchSlot { track: TrackId, scene: usize },
    ReleaseSlot { track: TrackId, scene: usize },
    StopSlot(TrackId),
    CancelScene(usize),
    CancelSlot { track: TrackId, scene: usize },
    StopAll,
    ReturnToArrangement,
}

pub(crate) struct StudioRuntime {
    pub(crate) launch: Result<StudioLaunch, String>,
    pub(crate) session_recording: bool,
    pub(crate) connectable: bool,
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
    pub(crate) sample_rate: u32,
    pub(crate) beat: f64,
    pub(crate) bpm: f64,
    pub(crate) playing: bool,
    pub(crate) recording_slot: Option<(TrackId, usize, bool)>,
}

#[derive(Default)]
pub(crate) struct StudioSlots {
    pub(crate) active: Vec<(TrackId, usize)>,
    pub(crate) pending: Vec<(TrackId, usize)>,
}

impl StudioState {
    pub(crate) fn show_session(
        &mut self,
        ui: &mut egui::Ui,
        session: &ProjectSession,
        runtime: &StudioRuntime,
    ) -> StudioInput {
        let stamp = session.stamp();
        if self
            .grid
            .as_ref()
            .is_none_or(|(cached, _)| *cached != stamp)
        {
            self.grid = Some((stamp, launcher::SessionGrid::read(session)));
        }
        let (_, grid) = self.grid.as_ref().expect("grid for the current stamp");
        let release = self
            .held
            .filter(|held| held.ended(ui.ctx()) || !held.matches(stamp))
            .and_then(|_| self.held.take())
            .and_then(|held| held.release(stamp));
        self.authoring.discard_on_project_change(stamp);
        let mut edit = None;
        let mut input = ui
            .push_id(("session", stamp.generation), |ui| {
                grid.show(ui, runtime, stamp, &mut self.held, &mut edit)
            })
            .inner;
        if let Some(target) = edit {
            self.authoring.open(session, target);
        }
        self.authoring.show(
            ui.ctx(),
            session,
            runtime.session_recording,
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

    pub(crate) fn release_hidden_session(
        &mut self,
        session: &ProjectSession,
    ) -> Option<StudioPlayback> {
        self.held.take()?.release(session.stamp())
    }

    pub(crate) fn show_modular(
        &mut self,
        ui: &mut egui::Ui,
        session: &ProjectSession,
        selected_track: Option<TrackId>,
        cue_output: Option<&str>,
    ) -> StudioInput {
        let stamp = session.stamp();
        ui.push_id(("modular", stamp.generation), |ui| {
            routing::show(ui, session, selected_track, cue_output)
        })
        .inner
    }
}

fn scene_count(session: &ProjectSession) -> usize {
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
