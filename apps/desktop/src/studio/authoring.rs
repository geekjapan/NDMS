// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::collections::HashSet;

use eframe::egui::{self, Ui};
use ndms_session::{
    Command, ProjectSession, SessionLandingRule, SessionScenePatch, SessionSlotPatch,
    SessionTakeLength, SessionTimeSignature, Stamp, TrackId,
};
use serde_json::Value;

use crate::settings::Language;
use crate::song::array;
use crate::theme;

use super::launcher::next_take::NextTake;
use super::{MAX_SCENES, index, project_tracks, scene_count, track_name};

const MAX_BEATS: f64 = 100_000_000.;
const LAUNCH_MODES: &[&str] = &["Trigger", "Gate", "Toggle", "Repeat"];
const TAKE_LENGTHS: &[&str] = &["Global", "Open", "Bars and beats"];
const TAKE_LANDINGS: &[&str] = &["Off", "Launch the next scene", "Launch a scene"];
const FOLLOW_ACTIONS: &[&str] = &[
    "None", "Stop", "Again", "Previous", "Next", "First", "Last", "Any", "Other", "Jump",
];

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Target {
    Settings,
    Scene(usize),
    Slot { track: TrackId, scene: usize },
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct SlotAddress {
    pub track: TrackId,
    pub scene: usize,
}

impl SlotAddress {
    fn filled(self, session: &ProjectSession) -> bool {
        session.session_clip_id(self.track, self.scene).is_some()
    }

    pub(super) fn transfer(
        self,
        session: &ProjectSession,
        target: Self,
        move_slot: bool,
    ) -> Vec<Command> {
        if self == target {
            return Vec::new();
        }
        let Self { track, scene } = target;
        let mut commands = Vec::new();
        if target.filled(session) {
            commands.push(Command::ClearSessionSlot { track, scene });
        }
        commands.push(Command::CopySessionSlot {
            source_track: self.track,
            source_scene: self.scene,
            track,
            scene,
            move_slot,
        });
        commands
    }
}

#[derive(Default)]
pub(super) struct Editor {
    draft: Option<Draft>,
}

struct Draft {
    target: Target,
    stamp: Stamp,
    title: String,
    fields: Fields,
    error: Option<String>,
    focus: bool,
}

enum Fields {
    Settings {
        quant: String,
        follow: bool,
    },
    Scene {
        index: usize,
        name: String,
        tempo: String,
        signature: String,
        follow: String,
    },
    Slot {
        track: TrackId,
        scene: usize,
        content: SlotFields,
    },
}

enum SlotFields {
    Empty {
        can_create_midi: bool,
        length: String,
        stop: bool,
        take: TakeFields,
    },
    Clip(Box<ClipFields>),
}

/// How long the next take recorded into an empty slot runs, and what it launches when it lands.
struct TakeFields {
    length: usize,
    bars: String,
    beats: String,
    landing: usize,
    target: String,
    quant: String,
}

struct ClipFields {
    name: String,
    length: String,
    original_length: String,
    mode: usize,
    quant: String,
    legato: bool,
    velocity: String,
    original_velocity: String,
    looping: bool,
    follow_a: usize,
    follow_b: usize,
    chance_a: String,
    chance_b: String,
    follow_after: String,
    jump_scene: String,
    bypass_follow: bool,
    destination_track: TrackId,
    destination_scene: String,
    copy_beat: String,
}

impl Editor {
    pub(crate) fn is_open(&self) -> bool {
        self.draft.is_some()
    }

    pub(super) fn open(&mut self, session: &ProjectSession, target: Target) {
        self.draft = Draft::read(session, target);
    }

    pub(super) fn show(
        &mut self,
        context: &egui::Context,
        session: &ProjectSession,
        recording: bool,
        language: Language,
        output: &mut Vec<Command>,
    ) {
        let Some(draft) = &mut self.draft else { return };
        let tr = |s: &'static str| language.text(s);
        if !egui::Popup::is_any_open(context)
            && context
                .input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.draft = None;
            return;
        }
        let current = draft.stamp == session.stamp();
        let mut open = true;
        let mut cancel = false;
        let mut change = None;
        egui::Window::new(language.text(&draft.title))
            .id(egui::Id::new(("session-edit", draft.stamp.generation)))
            .open(&mut open)
            .default_width(360.)
            .vscroll(true)
            .show(context, |ui| {
                if !current {
                    ui.label(
                        theme::secondary(tr(
                            "The project changed. Close this editor and reopen the current item.",
                        ))
                        .color(theme::role("Warning")),
                    );
                } else if recording {
                    ui.label(
                        theme::secondary(tr("Stop Session recording before editing."))
                            .color(theme::role("Warning")),
                    );
                }
                ui.add_enabled_ui(current && !recording, |ui| {
                    change = draft.fields.show(
                        ui,
                        current && !recording && std::mem::take(&mut draft.focus),
                        session,
                    );
                });
                if let Some(error) = &draft.error {
                    ui.label(theme::secondary(error).color(theme::role("Warning")));
                }
                cancel = ui.button(tr("Close editor")).clicked();
            });
        if let Some(change) = change.filter(|_| !cancel && open && current && !recording) {
            match draft.checked_change(session, change) {
                Ok(commands) => {
                    output.extend(commands);
                    open = false;
                }
                Err(error) => draft.error = Some(error),
            }
        }
        if !open || cancel {
            self.draft = None;
        }
    }

    pub(super) fn keep_draft_after_auto_arm(
        &mut self,
        before: Stamp,
        after: Stamp,
        target: Target,
    ) {
        if let Some(draft) = &mut self.draft
            && draft.stamp == before
            && draft.target == target
        {
            draft.stamp = after;
        }
    }

    pub(super) fn targets(&self, stamp: Stamp, target: Target) -> bool {
        self.draft
            .as_ref()
            .is_some_and(|draft| draft.stamp == stamp && draft.target == target)
    }

    pub(super) fn show_dock(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        target: Option<Target>,
        blocked: bool,
        language: Language,
    ) -> Vec<Command> {
        let Some(target) = target else {
            self.draft = None;
            ui.label(language.text("Select a scene or slot to inspect."));
            return Vec::new();
        };
        if !self.targets(session.stamp(), target) {
            self.open(session, target);
        }
        let Some(draft) = &mut self.draft else {
            return Vec::new();
        };
        let mut commands = Vec::new();
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.strong(&draft.title);
            let change = ui
                .add_enabled_ui(!blocked, |ui| {
                    ui.push_id(
                        (
                            draft.stamp.generation,
                            draft.stamp.revision,
                            match target {
                                Target::Slot { track, scene } => Some((track, scene)),
                                _ => None,
                            },
                        ),
                        |ui| draft.fields.show(ui, false, session),
                    )
                    .inner
                })
                .inner;
            if let Some(change) = change.filter(|_| !blocked) {
                match draft.checked_change(session, change) {
                    Ok(checked) => {
                        commands = checked;
                        draft.error = None;
                    }
                    Err(error) => draft.error = Some(error),
                }
            }
            if let Some(error) = &draft.error {
                ui.label(theme::secondary(error).color(theme::role("Warning")));
            }
        });
        commands
    }

    pub(super) fn discard_on_project_change(&mut self, stamp: Stamp) {
        if self
            .draft
            .as_ref()
            .is_some_and(|draft| draft.stamp.generation != stamp.generation)
        {
            self.draft = None;
        }
    }
}

impl Draft {
    fn checked_change(
        &self,
        session: &ProjectSession,
        change: Result<Vec<Command>, String>,
    ) -> Result<Vec<Command>, String> {
        let commands = change?;
        session
            .preview(self.stamp, &commands)
            .map_err(|error| error.to_string())?;
        Ok(commands)
    }

    fn read(session: &ProjectSession, target: Target) -> Option<Self> {
        let config = &session.document().manifest()["session"];
        let (title, fields) = match target {
            Target::Settings => (
                "Session settings".into(),
                Fields::Settings {
                    quant: number(&config["launchQuant"], 4.),
                    follow: config["follow"].as_bool().unwrap_or(true),
                },
            ),
            Target::Scene(scene) => {
                if scene >= scene_count(session) {
                    return None;
                }
                let value = array(&config["scenes"])
                    .iter()
                    .find(|row| index(&row["index"]).unwrap_or_default() == scene)
                    .unwrap_or(&Value::Null);
                let signature = index(&value["sigNum"])
                    .zip(index(&value["sigDen"]))
                    .filter(|&(a, b)| a > 0 && b > 0)
                    .map_or_else(String::new, |(a, b)| format!("{a}/{b}"));
                (
                    format!("Edit scene {}", scene + 1),
                    Fields::Scene {
                        index: scene,
                        name: text(&value["name"]),
                        tempo: custom_number(&value["tempo"]),
                        signature,
                        follow: if value["follow"].as_bool() == Some(true) {
                            number(&value["followBeats"], 32.)
                        } else {
                            String::new()
                        },
                    },
                )
            }
            Target::Slot { track, scene } => {
                if scene >= scene_count(session) {
                    return None;
                }
                let track_index = session.track_index(track)?;
                let row = &project_tracks(session)[track_index];
                let track_kind = row["type"].as_u64().unwrap_or(0);
                if !matches!(track_kind, 0 | 1) {
                    return None;
                }
                let slots = array(&row["sessionSlots"]);
                let occupied = |slot: &&Value| index(&slot["scene"]).unwrap_or_default() == scene;
                let content = if let Some(slot) = slots.iter().rev().find(occupied) {
                    let occupied = slots
                        .iter()
                        .map(|slot| index(&slot["scene"]).unwrap_or_default())
                        .collect::<HashSet<_>>();
                    let next = (scene + 1..scene_count(session))
                        .chain(0..scene)
                        .find(|candidate| !occupied.contains(candidate));
                    SlotFields::Clip(Box::new(ClipFields::read(slot, track, next)))
                } else {
                    SlotFields::Empty {
                        can_create_midi: track_kind == 1,
                        length: "4".into(),
                        stop: !array(&row["sessionNoStop"])
                            .iter()
                            .any(|value| index(value) == Some(scene)),
                        take: TakeFields::read(row, scene),
                    }
                };
                (
                    format!("{} · Scene {}", track_name(row, track_index), scene + 1),
                    Fields::Slot {
                        track,
                        scene,
                        content,
                    },
                )
            }
        };
        Some(Self {
            target,
            stamp: session.stamp(),
            title,
            fields,
            error: None,
            focus: true,
        })
    }
}

type Changes = Option<Result<Vec<Command>, String>>;

impl Fields {
    fn show(&mut self, ui: &mut Ui, focus: bool, session: &ProjectSession) -> Changes {
        match self {
            Self::Settings { quant, follow } => {
                field(
                    ui,
                    "Launch quantization (beats)",
                    quant,
                    "0 = immediate",
                    focus,
                );
                ui.checkbox(follow, loc("Enable follow actions"));
                ui.button(loc("Save Session settings")).clicked().then(|| {
                    Ok(vec![
                        Command::SetSessionLaunchQuant {
                            beats: beats(quant, "Launch quantization", 0.)?,
                        },
                        Command::SetSessionFollowEnabled { enabled: *follow },
                    ])
                })
            }
            Self::Scene {
                index,
                name,
                tempo,
                signature,
                follow,
            } => {
                let scene = *index;
                field(ui, "Scene name", name, "Automatic", focus);
                field(ui, "Scene tempo (BPM)", tempo, "Blank = inherited", false);
                field(ui, "Time signature", signature, "e.g. 7/8", false);
                field(ui, "Follow next (beats)", follow, "Blank = off", false);

                ui.horizontal_wrapped(|ui| {
                    if ui.button(loc("Save scene")).clicked() {
                        return Some((|| {
                            Ok(vec![Command::SetSessionScene {
                                scene,
                                settings: SessionScenePatch {
                                    name: Some(name.clone()),
                                    tempo: Some(optional_number(
                                        tempo,
                                        "Scene tempo",
                                        20.,
                                        999.,
                                        0.,
                                    )?),
                                    signature: Some(meter(signature)?),
                                    follow_next_after_beats: Some(optional_number(
                                        follow,
                                        "Follow next",
                                        0.,
                                        MAX_BEATS,
                                        0.,
                                    )?),
                                    ..SessionScenePatch::default()
                                },
                            }])
                        })());
                    }
                    ui.add_enabled(
                        scene_count(session) < MAX_SCENES,
                        egui::Button::new(loc("Duplicate scene")),
                    )
                    .on_hover_text(loc("Duplicate the saved scene and its slots."))
                    .clicked()
                    .then(|| Ok(vec![Command::DuplicateSessionScene { scene }]))
                })
                .inner
            }
            Self::Slot {
                track,
                scene,
                content,
            } => match content {
                SlotFields::Empty {
                    can_create_midi,
                    length,
                    stop,
                    take,
                } => {
                    let (track, scene) = (*track, *scene);
                    let stop_action =
                        ui.checkbox(stop, loc("Show stop button"))
                            .changed()
                            .then(|| {
                                Ok(vec![Command::SetSessionSlotStopButton {
                                    track,
                                    scene,
                                    enabled: *stop,
                                }])
                            });
                    if *can_create_midi {
                        field(ui, "New clip length (beats)", length, "4", focus);
                        if ui.button(loc("New MIDI clip")).clicked() {
                            return Some(beats(length, "Clip length", 0.25).map(|length_beats| {
                                vec![Command::CreateSessionMidiClip {
                                    track,
                                    scene,
                                    length_beats,
                                }]
                            }));
                        }
                    } else {
                        ui.label(theme::secondary(loc(
                            "Record Session audio or copy an Arrangement clip here.",
                        )));
                    }
                    let take = take.show(ui, track, scene, scene_count(session));
                    stop_action.or(take)
                }
                SlotFields::Clip(clip) => clip.show(ui, *track, *scene, session, focus),
            },
        }
    }
}

impl TakeFields {
    fn read(track: &Value, scene: usize) -> Self {
        let NextTake { length, landing } = NextTake::read(track, scene);
        let (length, bars, beats) = match length {
            SessionTakeLength::Global => (0, 1, 0),
            SessionTakeLength::Open => (1, 1, 0),
            SessionTakeLength::Fixed { bars, beats } => (2, bars, beats),
        };
        let (landing, target, quant) = match landing {
            SessionLandingRule::Off => (0, 0, -1.),
            SessionLandingRule::NextScene { quant_beats } => (1, 0, quant_beats),
            SessionLandingRule::Scene {
                target,
                quant_beats,
            } => (2, target, quant_beats),
        };
        Self {
            length,
            bars: bars.to_string(),
            beats: beats.to_string(),
            landing,
            target: (target + 1).to_string(),
            quant: if quant < 0. {
                String::new()
            } else {
                quant.to_string()
            },
        }
    }

    fn show(&mut self, ui: &mut Ui, track: TrackId, scene: usize, scenes: usize) -> Changes {
        select(ui, "Take length", &mut self.length, TAKE_LENGTHS);
        if self.length == 2 {
            field(ui, "Take bars", &mut self.bars, "0–64", false);
            field(ui, "Take beats", &mut self.beats, "0", false);
        }
        select(ui, "When the take lands", &mut self.landing, TAKE_LANDINGS);
        if self.landing == 2 {
            field(ui, "Scene to launch", &mut self.target, "1", false);
        }
        if self.landing > 0 {
            let hint = "Blank = use Session";
            let label = "Landing quantization (beats)";
            field(ui, label, &mut self.quant, hint, false);
        }
        ui.button(loc("Save take settings")).clicked().then(|| {
            Ok(vec![
                Command::SetSessionSlotTakeLength {
                    track,
                    scene,
                    length: self.length()?,
                },
                Command::SetSessionSlotLandingRule {
                    track,
                    scene,
                    rule: self.landing(scenes)?,
                },
            ])
        })
    }

    fn length(&self) -> Result<SessionTakeLength, String> {
        let whole = |value: &str, limit| {
            let value = value.trim().parse::<u8>().ok();
            value.filter(|value| *value <= limit)
        };
        Ok(match self.length {
            0 => SessionTakeLength::Global,
            1 => SessionTakeLength::Open,
            _ => whole(&self.bars, 64)
                .zip(whole(&self.beats, 31))
                .filter(|&(bars, beats)| (bars, beats) != (0, 0) && (bars < 64 || beats == 0))
                .map(|(bars, beats)| SessionTakeLength::Fixed { bars, beats })
                .ok_or("Take length must be from 1 beat to 64 bars.")?,
        })
    }

    fn landing(&self, scenes: usize) -> Result<SessionLandingRule, String> {
        let quant_beats = || match self.quant.trim() {
            "" => Ok(-1.),
            quant => beats(quant, "Landing quantization", 0.),
        };
        Ok(match self.landing {
            0 => SessionLandingRule::Off,
            1 => SessionLandingRule::NextScene {
                quant_beats: quant_beats()?,
            },
            _ => SessionLandingRule::Scene {
                target: scene_number(&self.target, scenes)?,
                quant_beats: quant_beats()?,
            },
        })
    }
}

impl ClipFields {
    fn read(value: &Value, track: TrackId, next: Option<usize>) -> Self {
        let length = number(&value["lengthBeats"], 4.);
        let velocity = percent(&value["velocityAmount"]);
        Self {
            legato: value["legato"] == true,
            original_velocity: velocity.clone(),
            velocity,
            original_length: length.clone(),
            length,
            name: text(&value["name"]),
            mode: choice(&value["launchMode"], LAUNCH_MODES),
            quant: value["quant"]
                .as_f64()
                .filter(|v| *v >= 0.)
                .map_or_else(String::new, |v| v.to_string()),
            looping: value["loop"].as_bool().unwrap_or(true),
            follow_a: choice(&value["followA"], FOLLOW_ACTIONS),
            follow_b: choice(&value["followB"], FOLLOW_ACTIONS),
            chance_a: number(&value["chanceA"], 100.),
            chance_b: number(&value["chanceB"], 0.),
            follow_after: custom_number(&value["followBeats"]),
            jump_scene: (index(&value["jumpScene"])
                .unwrap_or_default()
                .saturating_add(1))
            .to_string(),
            bypass_follow: value["followBypass"].as_bool().unwrap_or(false),
            destination_track: track,
            destination_scene: next.map_or_else(String::new, |scene| (scene + 1).to_string()),
            copy_beat: "1".into(),
        }
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        track: TrackId,
        scene: usize,
        session: &ProjectSession,
        focus: bool,
    ) -> Changes {
        let count = scene_count(session);
        field(ui, "Slot name", &mut self.name, "Automatic", focus);
        field(ui, "Clip length (beats)", &mut self.length, "4", false);
        select(ui, "Launch mode", &mut self.mode, LAUNCH_MODES);
        field(
            ui,
            "Launch quantization (beats)",
            &mut self.quant,
            "Blank = use Session",
            false,
        );
        ui.checkbox(&mut self.legato, loc("Legato"));
        field(ui, "Velocity amount", &mut self.velocity, "0–100", false);
        ui.checkbox(&mut self.looping, loc("Loop clip"));
        ui.collapsing(loc("Follow actions"), |ui| {
            select(ui, "Follow A", &mut self.follow_a, FOLLOW_ACTIONS);
            select(ui, "Follow B", &mut self.follow_b, FOLLOW_ACTIONS);
            field(ui, "Chance A", &mut self.chance_a, "0–100", false);
            field(ui, "Chance B", &mut self.chance_b, "0–100", false);
            field(
                ui,
                "Follow after (beats)",
                &mut self.follow_after,
                "Blank = use clip length",
                false,
            );
            if self.follow_a == 9 || self.follow_b == 9 {
                field(ui, "Jump to scene", &mut self.jump_scene, "1", false);
            }
            ui.checkbox(&mut self.bypass_follow, loc("Bypass follow actions"));
        });
        if ui.button(loc("Save slot")).clicked() {
            return Some(self.commands(track, scene, count));
        }
        ui.separator();
        let source = SlotAddress { track, scene };
        self.destination_picker(ui, session, track);
        field(
            ui,
            "Destination scene",
            &mut self.destination_scene,
            "Scene number",
            false,
        );
        let destination = scene_number(&self.destination_scene, count).map(|scene| SlotAddress {
            track: self.destination_track,
            scene,
        });
        let replace = destination
            .as_ref()
            .is_ok_and(|target| *target != source && target.filled(session));
        let action = ui
            .horizontal_wrapped(|ui| {
                let duplicate = if replace {
                    "Duplicate and replace"
                } else {
                    "Duplicate slot"
                };
                let move_label = if replace {
                    "Move and replace"
                } else {
                    "Move slot"
                };
                if ui
                    .button(duplicate)
                    .on_hover_text(loc("Duplicate the saved clip in this slot."))
                    .clicked()
                {
                    Some(false)
                } else if ui
                    .button(move_label)
                    .on_hover_text(loc("Move the saved clip and clear the original slot."))
                    .clicked()
                {
                    Some(true)
                } else {
                    None
                }
            })
            .inner;
        if let Some(move_slot) = action {
            return Some(destination.and_then(|target| {
                if target == source {
                    return Err("Choose a different slot.".into());
                }
                Ok(source.transfer(session, target, move_slot))
            }));
        }
        field(
            ui,
            "Arrangement beat",
            &mut self.copy_beat,
            "Starts at beat 1",
            false,
        );
        ui.button(loc("Copy to Arrangement"))
            .on_hover_text(loc("Copy the saved clip in this slot."))
            .clicked()
            .then(|| {
                let beat = bounded(&self.copy_beat, "Arrangement beat", 1., MAX_BEATS + 1.)?;
                Ok(vec![Command::SessionSlotToArrangement {
                    track,
                    scene,
                    start_beat: beat - 1.,
                }])
            })
    }

    fn destination_picker(&mut self, ui: &mut Ui, session: &ProjectSession, source: TrackId) {
        let tracks = project_tracks(session);
        let Some(index) = session.track_index(self.destination_track) else {
            return;
        };
        let Some(from) = session.track_index(source) else {
            return;
        };
        let kind = |row: &Value| row["type"].as_u64().unwrap_or(0);
        let name = |i: usize| format!("{} · {}", i + 1, track_name(&tracks[i], i));
        ui.horizontal_wrapped(|ui| {
            ui.label(loc("Destination track"));
            let response = egui::ComboBox::from_id_salt("session-destination")
                .selected_text(name(index))
                .truncate()
                .show_ui(ui, |ui| {
                    for (i, row) in tracks.iter().enumerate() {
                        if kind(row) == kind(&tracks[from])
                            && let Some(id) = session.track_id(i)
                        {
                            ui.selectable_value(&mut self.destination_track, id, name(i));
                        }
                    }
                })
                .response;
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::ComboBox,
                    response.enabled(),
                    loc("Destination track"),
                )
            });
        });
    }

    fn commands(&self, track: TrackId, scene: usize, count: usize) -> Result<Vec<Command>, String> {
        let mut commands = vec![Command::SetSessionSlot {
            track,
            scene,
            settings: SessionSlotPatch {
                name: Some(self.name.clone()),
                launch_mode: Some(self.mode as u8),
                quant_beats: Some(optional_number(
                    &self.quant,
                    "Launch quantization",
                    0.,
                    MAX_BEATS,
                    -1.,
                )?),
                legato: Some(self.legato),
                velocity_amount: (self.velocity != self.original_velocity)
                    .then(|| bounded(&self.velocity, "Velocity amount", 0., 100.))
                    .transpose()?
                    .map(|percent| percent / 100.),
                loop_enabled: Some(self.looping),
                follow_a: Some(self.follow_a as u8),
                follow_b: Some(self.follow_b as u8),
                chance_a: Some(chance(&self.chance_a)?),
                chance_b: Some(chance(&self.chance_b)?),
                follow_beats: Some(optional_number(
                    &self.follow_after,
                    "Follow after",
                    0.,
                    MAX_BEATS,
                    0.,
                )?),
                jump_scene: if self.follow_a == 9 || self.follow_b == 9 {
                    Some(scene_number(&self.jump_scene, count)?)
                } else {
                    None
                },
                follow_bypass: Some(self.bypass_follow),
                ..SessionSlotPatch::default()
            },
        }];
        if self.length != self.original_length {
            commands.push(Command::SetSessionSlotLength {
                track,
                scene,
                length_beats: beats(&self.length, "Clip length", 0.25)?,
            });
        }
        Ok(commands)
    }
}

fn field(ui: &mut Ui, name: &'static str, value: &mut String, hint: &str, focus: bool) {
    ui.horizontal_wrapped(|ui| {
        let label = ui.label(loc(name));
        let response = ui
            .add(
                egui::TextEdit::singleline(value)
                    .desired_width(145.)
                    .hint_text(hint),
            )
            .labelled_by(label.id);
        if focus {
            response.request_focus();
        }
    });
}

fn select(ui: &mut Ui, label: &'static str, current: &mut usize, names: &[&str]) {
    ui.horizontal_wrapped(|ui| {
        let label_response = ui.label(label);
        egui::ComboBox::from_id_salt(label)
            .selected_text(names[*current])
            .show_ui(ui, |ui| {
                for (value, name) in names.iter().enumerate() {
                    ui.selectable_value(current, value, *name);
                }
            })
            .response
            .labelled_by(label_response.id);
    });
}

fn choice(value: &Value, names: &[&str]) -> usize {
    index(value)
        .filter(|value| *value < names.len())
        .unwrap_or_default()
}

fn number(value: &Value, fallback: f64) -> String {
    value.as_f64().unwrap_or(fallback).to_string()
}

fn percent(value: &Value) -> String {
    let shown = value.as_f64().unwrap_or(0.) * 100.;
    ((shown * 100.).round() / 100.).to_string()
}

fn custom_number(value: &Value) -> String {
    value
        .as_f64()
        .filter(|v| *v > 0.)
        .map_or_else(String::new, |v| v.to_string())
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

fn bounded(value: &str, label: &str, min: f64, max: f64) -> Result<f64, String> {
    value
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|value| (min..=max).contains(value))
        .ok_or_else(|| format!("{label} must be between {min} and {max}."))
}

fn optional_number(
    value: &str,
    label: &str,
    min: f64,
    max: f64,
    empty: f64,
) -> Result<f64, String> {
    if value.trim().is_empty() {
        Ok(empty)
    } else {
        bounded(value, label, min, max)
    }
}

fn beats(value: &str, label: &str, min: f64) -> Result<f64, String> {
    bounded(value, label, min, MAX_BEATS)
}

fn scene_number(value: &str, count: usize) -> Result<usize, String> {
    value
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|value| (1..=count).contains(value))
        .map(|value| value - 1)
        .ok_or_else(|| format!("Choose a scene from 1 to {count}."))
}

fn chance(value: &str) -> Result<u8, String> {
    value
        .trim()
        .parse::<u8>()
        .ok()
        .filter(|value| *value <= 100)
        .ok_or_else(|| "Follow chance must be a whole number from 0 to 100.".into())
}

fn meter(value: &str) -> Result<SessionTimeSignature, String> {
    if value.trim().is_empty() {
        return Ok(SessionTimeSignature::Inherit);
    }
    let meter_part = |part: &str| {
        part.trim()
            .parse::<u8>()
            .ok()
            .filter(|n| (1..=32).contains(n))
    };
    value
        .split_once('/')
        .and_then(|(a, b)| {
            Some(SessionTimeSignature::Custom {
                numerator: meter_part(a)?,
                denominator: meter_part(b)?,
            })
        })
        .ok_or_else(|| {
            "Use a time signature such as 7/8, with both numbers between 1 and 32.".into()
        })
}
