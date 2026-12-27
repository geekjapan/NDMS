// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, BTreeSet};

use eframe::egui::{self, Button, Key, Label, Response, RichText, Stroke, Ui};
use ndms_session::{Command, ProjectSession, Stamp, TrackId};
use serde_json::Value;

use crate::arrangement::add_track::TrackMenu;
use crate::settings::Language;
use crate::song::array;
use crate::theme::{self, AMBER, AMBER_WELL, CONTROL, GREEN, MUTED, PANEL, WARNING, WELL};

use super::{
    MAX_SCENES, StudioInput, StudioLaunch, StudioPlayback, StudioRuntime, index, label,
    project_tracks, scene_count, track_name,
};

use super::authoring::Target;

const EDIT_WIDTH: f32 = 27.0;
const EDIT_GAP: f32 = 4.0;
const SCENE_WIDTH: f32 = 196.0;
const TRACK_WIDTH: f32 = 150.0;
const ROW_HEIGHT: f32 = 34.0;

pub(super) struct SessionGrid {
    scene_count: usize,
    launch_quant: f64,
    record_length: f64,
    follow: bool,
    scenes: BTreeMap<usize, Scene>,
    audio_scenes: BTreeSet<usize>,
    tracks: Vec<TrackColumn>,
    group_members: BTreeMap<TrackId, Vec<usize>>,
}

struct Scene {
    name: String,
    tempo: Option<f64>,
}

struct TrackColumn {
    id: TrackId,
    name: String,
    kind: TrackKind,
    ancestors: Vec<TrackId>,
    armed: bool,
    slots: BTreeMap<usize, ClipSlot>,
    no_stop: BTreeSet<usize>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum TrackKind {
    Audio,
    Midi,
    Return,
    Group,
}

impl TrackKind {
    fn editable(self) -> bool {
        matches!(self, Self::Audio | Self::Midi)
    }

    fn playable(self, runtime: &StudioLaunch) -> bool {
        self == Self::Midi || self == Self::Audio && runtime.audio_slots
    }
}

struct ClipSlot {
    title: String,
    audio: bool,
    held: bool,
}

#[derive(Clone, Copy)]
pub(super) struct HeldSlot {
    stamp: Stamp,
    track: TrackId,
    scene: usize,
    source: PressSource,
}

#[derive(Clone, Copy)]
enum PressSource {
    Pointer,
    Key(Key),
    Tap,
}

impl HeldSlot {
    pub(super) fn ended(self, context: &egui::Context) -> bool {
        context.input(|input| {
            !input.focused
                || match self.source {
                    PressSource::Pointer => !input.pointer.primary_down(),
                    PressSource::Key(key) => !input.key_down(key),
                    PressSource::Tap => true,
                }
        })
    }

    pub(super) fn matches(self, stamp: Stamp) -> bool {
        self.stamp == stamp
    }

    pub(super) fn keep_after_routing(&mut self, stamp: Stamp) {
        if self.stamp.generation == stamp.generation
            && self.stamp.revision.checked_add(1) == Some(stamp.revision)
        {
            self.stamp = stamp;
        }
    }

    pub(super) fn release(self, stamp: Stamp) -> Option<StudioPlayback> {
        self.matches(stamp).then_some(StudioPlayback::ReleaseSlot {
            track: self.track,
            scene: self.scene,
        })
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum LaunchState {
    Ready,
    Queued,
    Active,
}

impl SessionGrid {
    pub(super) fn read(session: &ProjectSession) -> Self {
        let manifest = session.document().manifest();
        let config = &manifest["session"];
        let scene_count = scene_count(session);
        let mut audio_scenes = BTreeSet::new();
        let source = project_tracks(session);
        let tracks: Vec<_> = source
            .iter()
            .enumerate()
            .filter_map(|(track_index, track)| {
                let id = session.track_id(track_index)?;
                let kind = match track["type"].as_i64().unwrap_or(0) {
                    0 => TrackKind::Audio,
                    1 => TrackKind::Midi,
                    3 => TrackKind::Group,
                    _ => TrackKind::Return,
                };
                let source_slots = array(&track["sessionSlots"]);
                if track["type"] == 2 && source_slots.is_empty() {
                    return None;
                }
                let slots = source_slots
                    .iter()
                    .filter(|_| kind != TrackKind::Group)
                    .filter_map(|slot| {
                        let scene = index(&slot["scene"]).unwrap_or(0);
                        if scene >= scene_count {
                            return None;
                        }
                        let audio = !slot["audio"].is_null();
                        if audio {
                            audio_scenes.insert(scene);
                        }
                        let title = label(&slot["name"])
                            .or_else(|| label(&slot["audio"]["name"]))
                            .unwrap_or(if audio { "Audio clip" } else { "MIDI clip" })
                            .to_owned();
                        let held = matches!(slot["launchMode"].as_u64(), Some(1 | 3));
                        Some((scene, ClipSlot { title, audio, held }))
                    })
                    .collect();
                Some(TrackColumn {
                    id,
                    name: track_name(track, track_index),
                    kind,
                    ancestors: ancestors(session, source, track_index),
                    armed: track["armed"] == true,
                    slots,
                    no_stop: array(&track["sessionNoStop"])
                        .iter()
                        .filter_map(index)
                        .collect(),
                })
            })
            .collect();
        let mut group_members = BTreeMap::<_, Vec<_>>::new();
        for (index, track) in tracks.iter().enumerate() {
            if track.kind.editable() {
                for &group in &track.ancestors {
                    group_members.entry(group).or_default().push(index);
                }
            }
        }
        Self {
            scene_count,
            launch_quant: config["launchQuant"].as_f64().unwrap_or(4.0),
            record_length: config["recordLength"].as_f64().unwrap_or(0.0),
            follow: config["follow"].as_bool().unwrap_or(true),
            scenes: array(&config["scenes"])
                .iter()
                .map(|scene| (index(&scene["index"]).unwrap_or(0), scene))
                .map(|(index, scene)| (index, Scene::read(scene, index)))
                .collect(),
            audio_scenes,
            tracks,
            group_members,
        }
    }

    fn members(&self, track: &TrackColumn) -> &[usize] {
        self.group_members.get(&track.id).map_or(&[], Vec::as_slice)
    }

    fn can_play_group(&self, track: &TrackColumn, runtime: &StudioLaunch) -> bool {
        let members = self.members(track);
        let mut playable = false;
        for &index in members {
            let member = &self.tracks[index];
            if member.kind.playable(runtime) {
                playable = true;
            } else if !member.slots.is_empty() {
                return false;
            }
        }
        playable
    }

    pub(super) fn show(
        &self,
        ui: &mut Ui,
        runtime: &StudioRuntime,
        stamp: Stamp,
        held: &mut Option<HeldSlot>,
        edit: &mut Option<Target>,
        track_menu: TrackMenu<'_>,
    ) -> StudioInput {
        let language = track_menu.language;
        let tr = |s: &'static str| language.text(s);
        let mut input = StudioInput::default();
        let launch = runtime.launch.as_ref().ok();
        theme::panel(PANEL, 10, 7).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::strong(tr("Session"), 16.0));
                ui.add_enabled_ui(!runtime.session_recording, |ui| {
                    track_menu.button(ui, None, &mut input.add_track);
                });
                ui.add_space(5.0);
                ui.label(theme::secondary(if self.launch_quant == 0.0 {
                    tr("Launch · immediate").to_owned()
                } else {
                    match language {
                        Language::English => format!("Launch · {} beats", self.launch_quant),
                        Language::Japanese => format!("起動 · {} 拍", self.launch_quant),
                    }
                }));
                ui.label(theme::secondary(if self.follow {
                    tr("Follow on")
                } else {
                    tr("Follow off")
                }));
                ui.add_enabled_ui(!runtime.session_recording, |ui| {
                    egui::ComboBox::from_id_salt("session-take-length")
                        .selected_text(if self.record_length > 0.0 {
                            match language {
                                Language::English => {
                                    format!("Record · {} beats", self.record_length)
                                }
                                Language::Japanese => format!("録音 · {} 拍", self.record_length),
                            }
                        } else {
                            tr("Record · open").into()
                        })
                        .show_ui(ui, |ui| {
                            for beats in [0.0, 1.0, 2.0, 4.0, 8.0, 16.0, 32.0] {
                                let label = if beats == 0.0 {
                                    match language {
                                        Language::English => "Open".into(),
                                        Language::Japanese => "長さ未指定".into(),
                                    }
                                } else {
                                    match language {
                                        Language::English => format!("{beats} beats"),
                                        Language::Japanese => format!("{beats} 拍"),
                                    }
                                };
                                if ui
                                    .selectable_label(beats == self.record_length, label)
                                    .clicked()
                                {
                                    input
                                        .commands
                                        .push(Command::SetSessionRecordLength { beats });
                                }
                            }
                        });
                });
                if let Some(launch) = launch {
                    ui.label(theme::digits(
                        format!("{:.2} beat  ·  {:.1} BPM", launch.beat + 1.0, launch.bpm),
                        12.0,
                    ));
                }
                if ui
                    .add_enabled(
                        launch.is_some(),
                        theme::quiet_button(tr("Return to Arrangement")),
                    )
                    .clicked()
                {
                    input.playback = Some(StudioPlayback::ReturnToArrangement);
                }
                if ui
                    .add_enabled(
                        launch.is_some_and(|runtime| runtime.slots.is_some()),
                        theme::quiet_button(tr("Stop All")),
                    )
                    .on_hover_text(tr("Queue stops for all Session tracks."))
                    .clicked()
                {
                    input.playback = Some(StudioPlayback::StopAll);
                }
                if ui
                    .add_enabled(
                        self.scene_count < MAX_SCENES && !runtime.session_recording,
                        theme::quiet_button(tr("New scene")),
                    )
                    .clicked()
                {
                    input.commands.push(Command::InsertSessionScene {
                        scene: self.scene_count,
                    });
                }
                if ui
                    .add(theme::quiet_button(tr("Session settings…")))
                    .clicked()
                {
                    *edit = Some(Target::Settings);
                }
                if runtime.connectable
                    && ui
                        .add(theme::primary_button(tr("Start playback")))
                        .clicked()
                {
                    input.start_playback = true;
                }
                if runtime.session_recording {
                    if ui
                        .add(theme::primary_button(tr("Stop Session recording")))
                        .clicked()
                    {
                        input.stop_session_recording = true;
                    }
                } else if ui.add(theme::quiet_button(tr("Record Session…"))).clicked() {
                    input.open_session_recording = true;
                }
            });
            if let Err(error) = &runtime.launch {
                ui.label(theme::secondary(language.text(error)).color(WARNING));
            } else if let Some(error) = launch.and_then(|launch| launch.scene_error.as_deref()) {
                ui.label(theme::secondary(error).color(WARNING));
            }
        });

        if self.scene_count == 0 {
            ui.label(theme::secondary(tr("This project has no scenes.")));
            return input;
        }

        let fold_id = ui.make_persistent_id("session-folded-groups");
        let folded = ui
            .data(|data| data.get_temp::<BTreeSet<TrackId>>(fold_id))
            .unwrap_or_default();
        let visible: Vec<_> = self
            .tracks
            .iter()
            .filter(|track| track.ancestors.iter().all(|id| !folded.contains(id)))
            .collect();
        egui::ScrollArea::horizontal()
            .id_salt("session-tracks")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [SCENE_WIDTH, 28.0],
                        Label::new(theme::strong(tr("Scene"), 13.0)),
                    );
                    for &track in &visible {
                        let revision = (track.kind == TrackKind::Group).then_some(stamp.revision);
                        ui.push_id((track.id, revision), |ui| {
                            let group_playable =
                                launch.is_some_and(|runtime| self.can_play_group(track, runtime));
                            show_track(
                                ui,
                                track,
                                launch,
                                group_playable,
                                &mut input,
                                track_menu,
                                (fold_id, &folded),
                            )
                        });
                    }
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt("session-scenes")
                    .auto_shrink([false, false])
                    .show_rows(ui, ROW_HEIGHT, self.scene_count, |ui, rows| {
                        for scene in rows {
                            ui.push_id(scene, |ui| {
                                ui.horizontal(|ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = EDIT_GAP;
                                        self.show_scene(
                                            ui,
                                            scene,
                                            stamp.revision,
                                            launch,
                                            &mut input,
                                        );
                                        if edit_button(ui, format!("Edit scene {}", scene + 1)) {
                                            *edit = Some(Target::Scene(scene));
                                        }
                                    });
                                    for &track in &visible {
                                        ui.push_id(track.id, |ui| {
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x = EDIT_GAP;
                                                if track.kind == TrackKind::Group {
                                                    self.show_group_slot(
                                                        ui, track, scene, launch, &mut input, stamp,
                                                    );
                                                    return;
                                                }
                                                let editable = track.kind.editable();
                                                let width = if editable {
                                                    TRACK_WIDTH - EDIT_WIDTH - EDIT_GAP
                                                } else {
                                                    TRACK_WIDTH
                                                };
                                                let slot = show_slot(
                                                    ui,
                                                    track,
                                                    scene,
                                                    runtime,
                                                    &mut input,
                                                    (stamp, held),
                                                    width,
                                                );
                                                if let Some((drop, _)) =
                                                    crate::midi_drop::take(ui, slot)
                                                {
                                                    input.midi_drop = Some((drop, track.id, scene));
                                                }
                                                if editable
                                                    && edit_button(
                                                        ui,
                                                        format!(
                                                            "Edit slot on {} in scene {}",
                                                            track.name,
                                                            scene + 1
                                                        ),
                                                    )
                                                {
                                                    *edit = Some(Target::Slot {
                                                        track: track.id,
                                                        scene,
                                                    });
                                                }
                                            });
                                        });
                                    }
                                });
                            });
                        }
                    });
            });
        input
    }

    fn show_group_slot(
        &self,
        ui: &mut Ui,
        track: &TrackColumn,
        scene: usize,
        launch: Option<&StudioLaunch>,
        input: &mut StudioInput,
        stamp: Stamp,
    ) {
        let members = self.members(track);
        let live = launch.and_then(|runtime| runtime.slots.as_ref());
        let mut filled = 0;
        let mut queued = false;
        let mut active = false;
        let mut colors = Vec::with_capacity(members.len());
        for &index in members {
            let member = &self.tracks[index];
            let has_clip = member.slots.contains_key(&scene);
            filled += usize::from(has_clip);
            let cell = state(
                scene,
                live.and_then(|slots| slot_at(&slots.pending, member.id)),
                live.and_then(|slots| slot_at(&slots.active, member.id)),
            );
            queued |= cell == LaunchState::Queued;
            active |= cell == LaunchState::Active;
            colors.push(match cell {
                LaunchState::Queued => AMBER,
                LaunchState::Active => GREEN,
                LaunchState::Ready if has_clip => MUTED,
                LaunchState::Ready => theme::LINE,
            });
        }
        let (state, suffix) = if queued {
            (LaunchState::Queued, " · Queued")
        } else if active {
            (LaunchState::Active, " · Active")
        } else {
            (LaunchState::Ready, "")
        };
        let summary = format!("{filled} of {}", members.len());
        let action = if filled == 0 && !queued {
            "Stop"
        } else {
            "Launch"
        };
        let tooltip = format!(
            "{action} {} in scene {} ({summary}{suffix})",
            track.name,
            scene + 1
        );
        let can_play =
            live.is_some() && launch.is_some_and(|runtime| self.can_play_group(track, runtime));
        let response = launch_button(
            ui,
            (stamp.revision, queued),
            TRACK_WIDTH,
            format!("{summary}{suffix}"),
            state,
            can_play || queued,
            &tooltip,
        );
        if !colors.is_empty() {
            let width = (response.rect.width() - 12.0) / colors.len() as f32;
            for (index, color) in colors.into_iter().enumerate() {
                let start = egui::pos2(
                    response.rect.left() + 6.0 + index as f32 * width,
                    response.rect.bottom() - 5.0,
                );
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(start, egui::vec2(width * 0.85, 2.0)),
                    0.0,
                    color,
                );
            }
        }
        let mut cancel = queued && response.clicked() && ui.input(|input| input.modifiers.alt);
        if queued {
            response.context_menu(|ui| {
                if ui.button("Cancel launch").clicked() {
                    cancel = true;
                    ui.close();
                }
            });
        }
        let action = if cancel {
            StudioPlayback::CancelSlot {
                track: track.id,
                scene,
            }
        } else if !queued && response.clicked() {
            if filled == 0 {
                StudioPlayback::StopSlot(track.id)
            } else {
                StudioPlayback::LaunchSlot {
                    track: track.id,
                    scene,
                }
            }
        } else {
            return;
        };
        input.select_track = Some(track.id);
        input.selection = Some(Target::Slot {
            track: track.id,
            scene,
        });
        input.playback = Some(action);
    }

    fn show_scene(
        &self,
        ui: &mut Ui,
        scene: usize,
        revision: u64,
        launch: Option<&StudioLaunch>,
        input: &mut StudioInput,
    ) {
        let detail = self.scenes.get(&scene);
        let title = detail.map_or_else(
            || format!("Scene {}", scene + 1),
            |scene| scene.name.clone(),
        );
        let state = state(
            scene,
            launch.and_then(|runtime| runtime.pending_scene),
            launch.and_then(|runtime| runtime.active_scene),
        );
        let has_unsupported_audio =
            self.audio_scenes.contains(&scene) && launch.is_some_and(|launch| !launch.audio_slots);
        let scene_error = launch.and_then(|launch| launch.scene_error.as_deref());
        let can_launch = launch.is_some() && !has_unsupported_audio && scene_error.is_none();
        let timing = detail
            .and_then(|scene| scene.tempo)
            .map(|tempo| format!(" · {tempo:.1} BPM"))
            .unwrap_or_default();
        let status = match state {
            LaunchState::Queued => launch
                .and_then(queue_time)
                .map_or_else(|| " · Queued".into(), |seconds| format!(" · {seconds:.1}s")),
            LaunchState::Active => " · Active".into(),
            LaunchState::Ready => timing,
        };
        let is_cancel = state == LaunchState::Queued;
        let action = if is_cancel { "Cancel launch" } else { "Launch" };
        let tooltip = if has_unsupported_audio && !is_cancel {
            "The current audio graph cannot launch this scene's audio clips.".to_owned()
        } else if let Some(error) = scene_error.filter(|_| !is_cancel) {
            error.to_owned()
        } else if launch.is_none() {
            "Start playback and wait for the Session audio graph.".to_owned()
        } else {
            format!("{action} {title}")
        };
        if launch_button(
            ui,
            (revision, is_cancel),
            SCENE_WIDTH - EDIT_WIDTH - EDIT_GAP,
            format!("{title}{status}"),
            state,
            can_launch || is_cancel,
            &tooltip,
        )
        .clicked()
        {
            input.selection = Some(Target::Scene(scene));
            input.playback = Some(if is_cancel {
                StudioPlayback::CancelScene(scene)
            } else {
                StudioPlayback::LaunchScene(scene)
            });
        }
    }
}

fn ancestors(session: &ProjectSession, tracks: &[Value], child: usize) -> Vec<TrackId> {
    let mut ancestors = Vec::new();
    let mut parent = index(&tracks[child]["groupId"]);
    while let Some(group) = parent {
        let Some(track) = tracks.get(group).filter(|track| track["type"] == 3) else {
            break;
        };
        let Some(id) = session.track_id(group) else {
            break;
        };
        if group == child || ancestors.contains(&id) {
            break;
        }
        ancestors.push(id);
        parent = index(&track["groupId"]);
    }
    ancestors
}

impl Scene {
    fn read(value: &Value, scene: usize) -> Self {
        Self {
            name: label(&value["name"])
                .map_or_else(|| format!("Scene {}", scene + 1), str::to_owned),
            tempo: value["tempo"].as_f64().filter(|tempo| *tempo > 0.0),
        }
    }
}

fn show_slot(
    ui: &mut Ui,
    track: &TrackColumn,
    scene: usize,
    runtime: &StudioRuntime,
    input: &mut StudioInput,
    (stamp, held): (Stamp, &mut Option<HeldSlot>),
    width: f32,
) -> egui::Rect {
    let launch = runtime.launch.as_ref().ok();
    let another_recording = runtime.session_recording;
    let slot = track.slots.get(&scene);
    if slot.is_none() && track.armed && track.kind.editable() {
        let recording = launch
            .and_then(|launch| launch.recording_slot)
            .filter(|&(target, row, _)| target == track.id && row == scene);
        let (label, button_state) = match recording {
            Some((_, _, true)) => ("Cancel recording · Queued", LaunchState::Queued),
            Some(_) => ("Stop recording", LaunchState::Active),
            None => ("Record slot", LaunchState::Ready),
        };
        let able = launch.is_some_and(|launch| launch.playing && launch.slots.is_some());
        let response = launch_button(
            ui,
            (stamp.revision, recording.is_some()),
            width,
            label.to_owned(),
            button_state,
            recording.is_some() || (able && !another_recording),
            "Record into this armed slot at the Session launch boundary.",
        );
        if response.clicked() {
            input.select_track = Some(track.id);
            input.selection = Some(Target::Slot {
                track: track.id,
                scene,
            });
            if recording.is_some() {
                input.stop_slot_recording = true;
            } else {
                input.record_slot = Some((track.id, scene));
            }
        }
        return response.rect;
    }
    let live = launch
        .filter(|runtime| track.kind.playable(runtime))
        .and_then(|runtime| runtime.slots.as_ref());
    let slot_state = state(
        scene,
        live.and_then(|slots| slot_at(&slots.pending, track.id)),
        live.and_then(|slots| slot_at(&slots.active, track.id)),
    );
    let is_cancel = slot_state == LaunchState::Queued;
    let (title, reason) = match slot {
        Some(slot) => {
            let reason = (slot.audio && launch.is_some_and(|runtime| !runtime.audio_slots))
                .then_some("Audio Session playback is unavailable.");
            (slot.title.as_str(), reason)
        }
        None if !track.no_stop.contains(&scene)
            && (track.kind == TrackKind::Midi
                || track.kind == TrackKind::Audio && live.is_some()) =>
        {
            ("Stop track", None)
        }
        None => {
            return ui
                .add_sized(
                    [width, ROW_HEIGHT],
                    Label::new(theme::secondary("Empty").color(MUTED)),
                )
                .rect;
        }
    };
    let held_mode = slot.is_some_and(|slot| slot.held);
    let tooltip = if is_cancel {
        format!("Cancel {title} on {} in scene {}", track.name, scene + 1)
    } else if held_mode && live.is_some() {
        format!("Hold {title} on {} in scene {}", track.name, scene + 1)
    } else if let Some(reason) = reason {
        reason.to_owned()
    } else if launch.is_none() {
        "Start playback and wait for the Session audio graph.".to_owned()
    } else if live.is_none() {
        "Individual clip launching is unavailable on the current playback graph.".to_owned()
    } else if slot.is_some() {
        format!("Launch {title} on {} in scene {}", track.name, scene + 1)
    } else {
        format!("Queue a stop on {} in scene {}", track.name, scene + 1)
    };
    let suffix = match slot_state {
        LaunchState::Queued => " · Queued",
        LaunchState::Active => " · Active",
        LaunchState::Ready if reason.is_some() => " · Unavailable",
        LaunchState::Ready => "",
    };
    let response = launch_button(
        ui,
        (stamp.revision, is_cancel),
        width,
        format!("{title}{suffix}"),
        slot_state,
        live.is_some() && (reason.is_none() || is_cancel),
        &tooltip,
    );
    if held_mode && live.is_some() && !is_cancel {
        if !is_cancel
            && held.is_none()
            && let Some(source) = press_source(ui, &response)
        {
            *held = Some(HeldSlot {
                stamp,
                track: track.id,
                scene,
                source,
            });
            input.select_track = Some(track.id);
            input.selection = Some(Target::Slot {
                track: track.id,
                scene,
            });
            input.playback = Some(StudioPlayback::LaunchSlot {
                track: track.id,
                scene,
            });
            ui.ctx().request_repaint();
        }
    } else if response.clicked() {
        input.select_track = Some(track.id);
        input.selection = Some(Target::Slot {
            track: track.id,
            scene,
        });
        input.playback = Some(if is_cancel {
            StudioPlayback::CancelSlot {
                track: track.id,
                scene,
            }
        } else {
            StudioPlayback::LaunchSlot {
                track: track.id,
                scene,
            }
        });
    }
    response.rect
}

fn edit_button(ui: &mut Ui, name: String) -> bool {
    let response = ui
        .add_sized([EDIT_WIDTH, ROW_HEIGHT], Button::new("…"))
        .on_hover_text(&name);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), &name)
    });
    response.clicked()
}

fn press_source(ui: &Ui, response: &Response) -> Option<PressSource> {
    let under_pointer = response.contains_pointer();
    let focused = response.has_focus();
    let clicked = response.clicked();
    ui.input(|input| {
        if under_pointer && input.pointer.primary_pressed() {
            Some(PressSource::Pointer)
        } else if focused && input.key_pressed(Key::Enter) {
            Some(PressSource::Key(Key::Enter))
        } else {
            clicked.then_some(PressSource::Tap)
        }
    })
}

fn show_track(
    ui: &mut Ui,
    track: &TrackColumn,
    launch: Option<&StudioLaunch>,
    group_playable: bool,
    input: &mut StudioInput,
    track_menu: TrackMenu<'_>,
    (fold_id, folded): (egui::Id, &BTreeSet<TrackId>),
) {
    let language = track_menu.language;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let mut header_width = TRACK_WIDTH - 49.0;
        if track.kind == TrackKind::Group {
            header_width -= 26.0;
            let folded_group = folded.contains(&track.id);
            let action = if folded_group { "Expand" } else { "Collapse" };
            let label = format!("{action} {}", track.name);
            let response = ui
                .add_sized(
                    [22.0, 28.0],
                    Button::new(if folded_group { "▸" } else { "▾" }),
                )
                .on_hover_text(&label);
            response
                .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
            if response.clicked() {
                ui.data_mut(|data| {
                    let groups = data.get_temp_mut_or_default::<BTreeSet<TrackId>>(fold_id);
                    if !groups.remove(&track.id) {
                        groups.insert(track.id);
                    }
                });
            }
        }
        let header = ui
            .add_sized(
                [header_width, 28.0],
                Button::new(theme::strong(&track.name, 13.0)).truncate(),
            )
            .on_hover_text(format!("Select {}", track.name));
        if header.clicked() {
            input.select_track = Some(track.id);
        }
        header.context_menu(|ui| track_menu.button(ui, Some(track.id), &mut input.add_track));
        let stop = ui
            .add_enabled_ui(
                launch.is_some_and(|runtime| {
                    runtime.slots.is_some() && (group_playable || track.kind.playable(runtime))
                }),
                |ui| ui.add_sized([45.0, 28.0], Button::new(language.text("Stop"))),
            )
            .inner
            .on_hover_text(format!("Queue a stop on {}", track.name));
        stop.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                stop.enabled(),
                match language {
                    Language::English => format!("Stop {}", track.name),
                    Language::Japanese => format!("{} を停止", track.name),
                },
            )
        });
        if stop.clicked() {
            input.playback = Some(StudioPlayback::StopSlot(track.id));
        }
    });
}

fn slot_at(slots: &[(TrackId, usize)], track: TrackId) -> Option<usize> {
    slots
        .iter()
        .find_map(|(id, scene)| (*id == track).then_some(*scene))
}

fn state(scene: usize, pending: Option<usize>, active: Option<usize>) -> LaunchState {
    if pending == Some(scene) {
        LaunchState::Queued
    } else if active == Some(scene) {
        LaunchState::Active
    } else {
        LaunchState::Ready
    }
}

fn queue_time(launch: &StudioLaunch) -> Option<f64> {
    let remaining = launch.pending_scene_frame?.saturating_sub(launch.frame);
    (launch.sample_rate != 0 && launch.playing)
        .then(|| remaining as f64 / f64::from(launch.sample_rate))
}

fn launch_button(
    ui: &mut Ui,
    action_id: (u64, bool),
    width: f32,
    text: String,
    state: LaunchState,
    enabled: bool,
    tooltip: &str,
) -> Response {
    let (fill, stroke) = match state {
        LaunchState::Ready => (CONTROL, theme::LINE),
        LaunchState::Queued => (AMBER_WELL, AMBER),
        LaunchState::Active => (theme::mix(WELL, GREEN, 0.12), GREEN),
    };
    // A delayed click must still target the same project revision and action.
    let response = ui
        .push_id(action_id, |ui| {
            if !enabled {
                ui.disable();
            }
            ui.add_sized(
                [width, ROW_HEIGHT],
                Button::new(RichText::new(text))
                    .truncate()
                    .fill(fill)
                    .stroke(Stroke::new(1.0, stroke)),
            )
        })
        .inner
        .on_hover_text(tooltip)
        .on_disabled_hover_text(tooltip);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, tooltip));
    response
}
