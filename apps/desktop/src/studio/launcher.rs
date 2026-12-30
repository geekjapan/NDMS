// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, BTreeSet};

use eframe::egui::{self, Button, Key, Label, Rect, Response, RichText, Stroke, Ui};
use ndms_session::{Command, ProjectSession, SessionScenePatch, SessionSlotPatch, Stamp, TrackId};
use serde_json::Value;

use crate::arrangement::add_track::TrackMenu;
use crate::browser::device_drop;
use crate::mixer::cue_key;
use crate::mixer::group_link::{self, GroupLinks};
use crate::settings::{Language, SessionGridOrientation, Shortcut, Translation, loc, shown_key};
use crate::song::{Assets, array, track_palette_index};
use crate::theme::menu::{self, Glyph};
use crate::theme::{self, MUTED, PANEL};
use crate::workspace_ui::dock::TrackHeadersSide;

use super::{
    MAX_SCENES, SessionClipDetail, SessionLayout, StudioInput, StudioLaunch, StudioPlayback,
    StudioRuntime, index, label, project_tracks, scene_count, track_name,
};

use super::authoring::{SlotAddress, Target};
use preview::Preview;

pub(super) mod next_take;
mod preview;
mod sections;
mod slot_length;

pub(super) use sections::Sections;
pub(crate) use sections::SessionMix;

const SESSION_KEY_FOCUS: &str = "session-key-focus";

impl super::StudioState {
    pub(crate) fn session_keys_available(
        &self,
        ctx: &egui::Context,
        session: &ProjectSession,
    ) -> bool {
        let Some(selected) = self.selection.filter(|s| s.stamp == session.stamp()) else {
            return false;
        };
        // Pointer selection can leave keyboard focus empty. When a widget does
        // own it, never launch a different cell or steal another panel's keys.
        ctx.memory(|m| m.focused()).is_none_or(|id| {
            ctx.data(|data| {
                data.get_temp::<(egui::Id, Stamp, Target)>(egui::Id::new(SESSION_KEY_FOCUS))
            }) == Some((id, selected.stamp, selected.target))
        })
    }
}

const EDIT_WIDTH: f32 = 27.0;
const EDIT_GAP: f32 = 4.0;
const CUE_WIDTH: f32 = 22.0;
const RETURN_WIDTH: f32 = 26.0;
const MONITOR_WIDTH: f32 = 36.0;
const SCENE_WIDTH: f32 = 196.0;
const TRACK_WIDTH: f32 = 150.0;
/// A fixed record length counts four beats to the bar in every meter, like the original.
const RECORD_METER: slot_length::Meter = slot_length::Meter(4);
/// A row keeps this height in every view (SessionView.cs:40).
const CELL_HEIGHT: f32 = 58.0;
/// The scene heads of the turned grid (SessionView.cs:41, SessionView.Axis.cs:58).
const HEAD_HEIGHT: f32 = 44.0;
/// Between two rows, and between the rows and the sections (SessionView.cs:42).
const ROW_GAP: f32 = 3.0;
/// The track headers above the grid.
const HEADER_HEIGHT: f32 = 34.0;

pub(super) struct SessionGrid {
    scene_count: usize,
    meter_numerator: u8,
    launch_quant: f64,
    record_length: f64,
    follow: bool,
    scenes: BTreeMap<usize, Scene>,
    audio_scenes: BTreeSet<usize>,
    tracks: Vec<TrackColumn>,
    group_members: BTreeMap<TrackId, Vec<usize>>,
    group_links: GroupLinks,
    /// The return buses in order, with their names. The original shows four at most.
    returns: Vec<(u8, String)>,
}

struct Scene {
    name: String,
    color: Option<i64>,
    tempo: Option<f64>,
    signature: Option<(usize, usize)>,
}

struct TrackColumn {
    id: TrackId,
    number: usize,
    name: String,
    kind: TrackKind,
    ancestors: Vec<TrackId>,
    armed: bool,
    cued: bool,
    monitor: bool,
    edit_link: bool,
    color: i64,
    effective_color: usize,
    slots: BTreeMap<usize, ClipSlot>,
    no_stop: BTreeSet<usize>,
    /// Empty slots that prepare their next take.
    next_takes: BTreeMap<usize, next_take::NextTake>,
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
    color: Option<i64>,
    audio: bool,
    held: bool,
    length: f64,
    looping: bool,
    legato: bool,
    velocity_amount: f64,
    preview: Preview,
}

impl ClipSlot {
    fn tint(&self, track: &TrackColumn) -> usize {
        self.color
            .map_or(track.effective_color, |color| color as usize)
    }

    /// How much of the clip has played, from 0 to 1, while it is the one playing on its track.
    fn played(&self, launch: Option<&StudioLaunch>, track: TrackId, scene: usize) -> Option<f32> {
        let slots = launch?.slots.as_ref()?;
        if slot_at(&slots.active, track) != Some(scene) {
            return None;
        }
        let &(_, beat) = slots.positions.iter().find(|(id, _)| *id == track)?;
        let played = beat / self.length;
        played
            .is_finite()
            .then(|| if self.looping { played.fract() } else { played } as f32)
    }

    /// The clip's name, length and content, over its body (SessionView.Grid.cs:638-657).
    fn paint(
        &self,
        ui: &Ui,
        bounds: Rect,
        (name, tint): (egui::Color32, egui::Color32),
        (length, played): (String, Option<f32>),
        assets: Option<&Assets>,
        slot: (&ProjectSession, TrackId, usize),
    ) {
        if !ui.is_rect_visible(bounds) {
            return;
        }
        let painter = ui
            .painter()
            .with_clip_rect(bounds.intersect(ui.clip_rect()));
        let row = Rect::from_min_size(
            bounds.min + egui::vec2(7., 4.),
            egui::vec2(bounds.width() - 13., 16.),
        );
        let length = painter.layout_no_wrap(length, theme::numeric(9.), theme::color(MUTED));
        let left = row.right() - length.size().x;
        let mut job = egui::text::LayoutJob::simple_singleline(
            self.title.clone(),
            theme::readable(11.),
            name,
        );
        // A narrow cell keeps the name and drops the length.
        let fits = left - row.left() >= 40.;
        let room = if fits { left - 4. } else { row.right() } - row.left();
        job.wrap = egui::text::TextWrapping::truncate_at_width(room.max(0.));
        let title = painter.layout_job(job);
        painter.galley(
            egui::pos2(row.left(), row.center().y - title.size().y / 2.),
            title,
            name,
        );
        if fits {
            painter.galley(
                egui::pos2(left, row.center().y - length.size().y / 2.),
                length,
                theme::color(MUTED),
            );
        }
        let area = Rect::from_min_max(
            egui::pos2(bounds.left() + 7., bounds.top() + 24.),
            bounds.max - egui::vec2(7., 9.),
        );
        self.preview
            .paint(&painter, area, tint, preview::CELL, assets, || {
                super::filled_slot(slot.0, slot.1, slot.2)
            });
        if let Some(played) = played {
            preview::playhead(&painter, area, preview::CELL, played);
        }
    }

    /// Legato and velocity amount, one edit per click or drag (SessionView.Inspector.cs:255-262).
    fn launch_options(&self, ui: &mut Ui, language: Language) -> Option<SessionSlotPatch> {
        let mut settings = None;
        let name = language.text("Legato");
        let legato = ui.selectable_label(self.legato, name).on_hover_text(
            language.text("Start at the position of the clip that was playing on this track."),
        );
        legato.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::SelectableLabel,
                legato.enabled(),
                self.legato,
                name,
            )
        });
        if legato.clicked() {
            settings = Some(SessionSlotPatch {
                legato: Some(!self.legato),
                ..Default::default()
            });
        }
        let name = language.text("Velocity");
        ui.label(theme::secondary(name));
        let (percent, response) = crate::mixer::number_response(
            ui,
            self.velocity_amount * 100.,
            0.0..=100.0,
            0.5,
            0,
            name,
        );
        response.on_hover_text(
            language.text("How far the launch velocity sets the clip's level, in percent."),
        );
        if let Some(percent) = percent {
            settings = Some(SessionSlotPatch {
                velocity_amount: Some(percent / 100.),
                ..Default::default()
            });
        }
        settings
    }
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
    pub(super) fn from_key(stamp: Stamp, track: TrackId, scene: usize, key: Key) -> Self {
        Self {
            stamp,
            track,
            scene,
            source: PressSource::Key(key),
        }
    }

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

#[derive(Clone, Copy, Eq, PartialEq, Hash)]
enum LaunchState {
    Ready,
    Queued,
    Active,
}

impl LaunchState {
    // SessionView.Grid.cs:619-620
    fn edge(self, ready: egui::Color32) -> egui::Color32 {
        match self {
            Self::Ready => ready,
            Self::Queued => theme::role("Warning"),
            Self::Active => theme::role("Success"),
        }
    }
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
                let slots: BTreeMap<_, _> = source_slots
                    .iter()
                    .filter(|_| kind.editable())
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
                        let length = match slot.get("lengthBeats") {
                            None | Some(Value::Null) => 4.,
                            Some(length) if length.as_f64() == Some(0.) => 4.,
                            Some(length) => length.as_f64().unwrap_or(f64::NAN),
                        };
                        Some((
                            scene,
                            ClipSlot {
                                title,
                                color: slot["color"].as_i64().filter(|&color| color >= 0),
                                audio,
                                held,
                                length,
                                looping: slot["loop"].as_bool().unwrap_or(true),
                                preview: Preview::read(slot, length),
                                legato: slot["legato"] == true,
                                velocity_amount: slot["velocityAmount"].as_f64().unwrap_or(0.),
                            },
                        ))
                    })
                    .collect();
                Some(TrackColumn {
                    id,
                    number: track_index + 1,
                    name: track_name(track, track_index),
                    kind,
                    ancestors: ancestors(session, source, track_index),
                    armed: track["armed"] == true,
                    cued: track["cue"] == true,
                    monitor: track["monitor"] == true,
                    edit_link: track["editLink"] == true,
                    color: track["colorIndex"].as_i64().unwrap_or(-1),
                    effective_color: track_palette_index(source, track_index),
                    next_takes: ["sessionTakeLengths", "sessionLandingRules"]
                        .into_iter()
                        .flat_map(|field| array(&track[field]))
                        .map(|row| index(&row["scene"]).unwrap_or(0))
                        .filter(|scene| *scene < scene_count && !slots.contains_key(scene))
                        .map(|scene| (scene, next_take::NextTake::read(track, scene)))
                        .collect(),
                    slots,
                    no_stop: array(&track["sessionNoStop"])
                        .iter()
                        .filter_map(index)
                        .collect(),
                })
            })
            .collect();
        let mut returns: Vec<_> = source
            .iter()
            .enumerate()
            .filter(|(_, track)| track["type"] == 2)
            .filter_map(|(row, track)| {
                let bus = u8::try_from(index(&track["returnIndex"])?).ok()?;
                (bus < sections::SEND_ROWS).then(|| (bus, track_name(track, row)))
            })
            .collect();
        returns.sort_by_key(|&(bus, _)| bus);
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
            meter_numerator: manifest["transport"]["timeSigNumerator"]
                .as_u64()
                .unwrap_or(4)
                .clamp(1, 32) as u8,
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
            group_links: GroupLinks::read(session),
            returns,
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

    fn slot_meter(&self, launch: Option<&StudioLaunch>) -> slot_length::Meter {
        slot_length::Meter(
            launch
                .and_then(|launch| launch.meter_numerator)
                .unwrap_or(self.meter_numerator),
        )
    }

    fn visible_tracks<'a>(
        &'a self,
        folded: &'a BTreeSet<TrackId>,
    ) -> impl Iterator<Item = &'a TrackColumn> {
        self.tracks
            .iter()
            .filter(|track| track.kind != TrackKind::Return)
            .filter(move |track| track.ancestors.iter().all(|id| !folded.contains(id)))
    }

    pub(super) fn controller_track_order(&self, folded: &BTreeSet<TrackId>) -> Vec<TrackId> {
        if self.scene_count == 0 {
            return Vec::new();
        }
        self.visible_tracks(folded).map(|track| track.id).collect()
    }

    pub(super) fn show(
        &self,
        ui: &mut Ui,
        runtime: &StudioRuntime,
        (session, held, select_next, sections): (
            &ProjectSession,
            &mut Option<HeldSlot>,
            &mut bool,
            &mut Sections,
        ),
        edit: &mut Option<Target>,
        track_menu: TrackMenu<'_>,
        (layout, selected, show_cue, fold_id): (SessionLayout<'_>, Option<Target>, bool, egui::Id),
    ) -> StudioInput {
        let SessionLayout {
            clipboard,
            orientation,
            inspector,
            track_headers,
            assets,
            mix,
        } = layout;
        let stamp = session.stamp();
        let language = track_menu.language;
        let tr = |s: &'static str| language.text(s);
        let shared = &Translation::shared(ui.ctx());
        let mut input = StudioInput::default();
        let launch = runtime.launch.as_ref().ok();
        let meter = self.slot_meter(launch);
        let length_state = ui.make_persistent_id("session-slot-length");
        let mut length_edit = ui.data_mut(|data| {
            data.get_temp_mut_or_default::<Option<slot_length::State>>(length_state)
                .take()
        });
        theme::panel(PANEL, 10, 7).show(ui, |ui| {
            let compact = ui.available_width() < 860.0;
            ui.horizontal_wrapped(|ui| {
                ui.label(theme::strong(tr("Session"), 16.0));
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
                let quant_label = |beats| match beats {
                    0.0 => tr("None").to_owned(),
                    0.25 => "1/16".into(),
                    0.5 => "1/8".into(),
                    1.0 => "1/4".into(),
                    2.0 => "1/2".into(),
                    4.0 => tr("1 Bar").into(),
                    8.0 => tr("2 Bars").into(),
                    16.0 => tr("4 Bars").into(),
                    32.0 => tr("8 Bars").into(),
                    _ => match language {
                        Language::English => format!("{beats} beats"),
                        Language::Japanese => format!("{beats} 拍"),
                    },
                };
                let quantization = tr("Launch quantization");
                if ui.available_size_before_wrap().x < ui.spacing().combo_width {
                    ui.end_row();
                }
                let quant = ui.add_enabled_ui(!runtime.session_recording, |ui| {
                    egui::ComboBox::from_id_salt("session-launch-quantization")
                        .selected_text(format!("Q · {}", quant_label(self.launch_quant)))
                        .show_ui(ui, |ui| {
                            for beats in [0.0, 0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0, 32.0] {
                                if ui
                                    .selectable_label(
                                        beats == self.launch_quant,
                                        quant_label(beats),
                                    )
                                    .clicked()
                                    && beats != self.launch_quant
                                {
                                    input
                                        .commands
                                        .push(Command::SetSessionLaunchQuant { beats });
                                }
                            }
                        })
                        .response
                });
                quant.inner.on_hover_text(quantization);
                let turn = ui
                    .add(theme::quiet_button(tr(orientation.label())))
                    .on_hover_text(tr(orientation.turned().label()));
                if turn.clicked() {
                    input.session_grid = Some(orientation.turned());
                }
                if ui
                    .selectable_label(inspector, tr("Session Inspector"))
                    .clicked()
                {
                    input.session_inspector = Some(!inspector);
                }
                let mut secondary = |ui: &mut Ui| {
                    if mix.is_some() {
                        sections.toggles(ui, language);
                    }
                    ui.add_enabled_ui(!runtime.session_recording, |ui| {
                        if compact {
                            track_menu.items(ui, None, &mut input.add_track);
                        } else {
                            track_menu.button(ui, None, &mut input.add_track);
                        }
                    });
                    ui.add_space(5.0);
                    ui.label(theme::secondary(if self.follow {
                        tr("Follow on")
                    } else {
                        tr("Follow off")
                    }));
                    ui.add_enabled_ui(!runtime.session_recording, |ui| {
                        egui::ComboBox::from_id_salt("session-take-length")
                            .selected_text(if self.record_length > 0.0 {
                                let length = RECORD_METER.label(self.record_length, shared);
                                format!("{} · {length}", tr("Record"))
                            } else {
                                tr("Record · open").into()
                            })
                            .show_ui(ui, |ui| {
                                // Off, then whole bars (SessionView.Toolbar.cs:17, 252-253).
                                for bars in [0., 1., 2., 4., 8.] {
                                    let beats = bars * f64::from(RECORD_METER.0);
                                    let label = if bars == 0. {
                                        tr("Off").to_owned()
                                    } else {
                                        RECORD_METER.label(beats, shared)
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
                        if compact {
                            ui.close();
                        }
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
                        if compact {
                            ui.close();
                        }
                    }
                    if ui
                        .add(theme::quiet_button(tr("Session settings…")))
                        .clicked()
                    {
                        *edit = Some(Target::Settings);
                        if compact {
                            ui.close();
                        }
                    }
                };
                if compact {
                    let menu = ui
                        .menu_button("⋯", secondary)
                        .response
                        .on_hover_text(tr("More Session controls"));
                    menu.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Button,
                            menu.enabled(),
                            tr("More Session controls"),
                        )
                    });
                } else {
                    secondary(ui);
                }
            });
            if inspector {
                let selected_slot = match selected {
                    Some(Target::Slot { track, scene }) => self
                        .tracks
                        .iter()
                        .find(|column| column.id == track && column.kind.editable())
                        .and_then(|column| column.slots.get(&scene)),
                    _ => None,
                };
                ui.separator();
                ui.horizontal_wrapped(|ui| {
                    let title = match selected {
                        Some(Target::Scene(scene)) => self.scenes.get(&scene).map_or_else(
                            || format!("Scene {}", scene + 1),
                            |scene| scene.name.clone(),
                        ),
                        Some(Target::Slot { track, scene }) => self
                            .tracks
                            .iter()
                            .find(|item| item.id == track)
                            .map_or_else(String::new, |track| {
                                format!("{} · {}", track.name, scene + 1)
                            }),
                        _ => tr("Select a scene or slot to inspect.").into(),
                    };
                    ui.add(Label::new(theme::secondary(title)).truncate());
                    if let Some(Target::Slot { track, scene }) = selected
                        && let Some(slot) = selected_slot
                    {
                        let next = ui
                            .horizontal(|ui| {
                                ui.push_id((stamp.revision, track, scene, meter.0), |ui| {
                                    slot_length::show(
                                        ui,
                                        length_state,
                                        length_edit.take(),
                                        (stamp, track, scene, meter),
                                        slot.length,
                                        !runtime.session_recording,
                                        language,
                                    )
                                })
                                .inner
                            })
                            .inner;
                        if let Some(length_beats) = next {
                            input.commands.push(Command::SetSessionSlotLength {
                                track,
                                scene,
                                length_beats,
                            });
                        }
                        ui.push_id((stamp.revision, track, scene, "launch"), |ui| {
                            ui.add_enabled_ui(!runtime.session_recording, |ui| {
                                if let Some(settings) = slot.launch_options(ui, language) {
                                    input.commands.push(Command::SetSessionSlot {
                                        track,
                                        scene,
                                        settings,
                                    });
                                }
                            });
                        });
                    }
                    if ui
                        .add_enabled(
                            selected.is_some_and(|target| match target {
                                Target::Slot { track, .. } => self
                                    .tracks
                                    .iter()
                                    .any(|item| item.id == track && item.kind.editable()),
                                Target::Scene(_) => true,
                                Target::Settings => false,
                            }),
                            theme::quiet_button(tr("Edit selection")),
                        )
                        .clicked()
                    {
                        *edit = selected;
                    }
                });
                if let Some(Target::Slot { track, scene }) = selected
                    && let Some(slot) = selected_slot
                    && let Some(column) = self.tracks.iter().find(|column| column.id == track)
                {
                    self.show_clip_preview(ui, (session, column, scene), slot, launch, assets);
                }
                let pick = |ui: &mut Ui, color| {
                    ui.add_enabled_ui(!runtime.session_recording, |ui| {
                        ui.push_id(stamp.revision, |ui| {
                            theme::track_palette::pick_inherited(ui, language, color)
                        })
                        .inner
                    })
                    .inner
                };
                if matches!(selected, Some(Target::Scene(_))) {
                    ui.checkbox(select_next, tr("Select next scene on launch"));
                }
                match selected {
                    Some(Target::Scene(scene)) => {
                        let current = self.scenes.get(&scene).and_then(|scene| scene.color);
                        if let Some(color) = ui
                            .push_id(("scene-color", scene), |ui| pick(ui, current))
                            .inner
                        {
                            input.commands.push(Command::SetSessionScene {
                                scene,
                                settings: SessionScenePatch {
                                    color: Some(color),
                                    ..Default::default()
                                },
                            });
                        }
                    }
                    Some(Target::Slot { track, scene }) => {
                        if let Some(slot) = selected_slot
                            && let Some(color) = ui
                                .push_id(("slot-color", track, scene), |ui| pick(ui, slot.color))
                                .inner
                        {
                            input.commands.push(Command::SetSessionSlot {
                                track,
                                scene,
                                settings: SessionSlotPatch {
                                    color: Some(color),
                                    ..Default::default()
                                },
                            });
                        }
                    }
                    _ => {}
                }
            }
            if let Err(error) = &runtime.launch {
                ui.label(theme::secondary(language.text(error)).color(theme::role("Warning")));
            } else if let Some(error) = launch.and_then(|launch| launch.scene_error.as_deref()) {
                ui.label(theme::secondary(error).color(theme::role("Warning")));
            }
        });

        if self.scene_count == 0 {
            ui.label(theme::secondary(tr("This project has no scenes.")));
            return input;
        }

        let folded = ui
            .data(|data| data.get_temp::<BTreeSet<TrackId>>(fold_id))
            .unwrap_or_default();
        let mut visible: Vec<_> = self.visible_tracks(&folded).collect();
        let navigation = GridNavigation::begin(ui, stamp, orientation, &visible, self.scene_count);
        visible.extend(
            self.tracks
                .iter()
                .filter(|track| track.kind == TrackKind::Return),
        );
        if let Some(target) = navigation.request {
            input.selection = Some(target);
            if let Target::Slot { track, .. } = target {
                input.select_track = Some(track);
            }
        }
        let selected = input.selection.or(selected);
        let mut controls = GridControls {
            session,
            assets,
            runtime,
            launch,
            stamp,
            held,
            clipboard,
            edit,
            input: &mut input,
            track_menu,
            fold_id,
            folded: &folded,
            selected,
            navigation,
            show_cue,
            row: CELL_HEIGHT,
            mix,
            sections,
        };
        match orientation {
            SessionGridOrientation::Down => self.show_down(ui, &visible, &mut controls),
            SessionGridOrientation::Across => {
                self.show_across(ui, &visible, &mut controls, track_headers);
            }
        }
        input
    }

    fn show_down(&self, ui: &mut Ui, tracks: &[&TrackColumn], controls: &mut GridControls<'_>) {
        let track_width = if tracks.iter().any(|track| track.kind == TrackKind::Group) {
            SCENE_WIDTH
        } else {
            TRACK_WIDTH
        } + controls.cue_room();
        let scroll = egui::ScrollArea::horizontal()
            .id_salt("session-tracks")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let header = ui.horizontal(|ui| {
                    ui.add_sized(
                        [SCENE_WIDTH, 28.0],
                        Label::new(theme::strong(
                            controls.track_menu.language.text("Scene"),
                            13.0,
                        ))
                        .truncate(),
                    );
                    for &track in tracks {
                        lane_cell(ui, [track_width, HEADER_HEIGHT], |ui| {
                            ui.push_id(track.id, |ui| {
                                controls.track_header(self, ui, track, track_width, true);
                            });
                        });
                    }
                    lane_cell(ui, [track_width, HEADER_HEIGHT], |ui| {
                        ui.spacing_mut().item_spacing.x = EDIT_GAP;
                        controls.master_header(ui, track_width - 49. - EDIT_GAP);
                        controls.mixer_button(ui, None);
                    });
                });
                if !controls.routed() && tracks.iter().any(|track| track.kind == TrackKind::Audio) {
                    ui.horizontal(|ui| {
                        lane_cell(ui, [SCENE_WIDTH, HEADER_HEIGHT], |ui| {
                            ui.add(
                                Label::new(theme::secondary(
                                    controls.track_menu.language.text("Input monitoring"),
                                ))
                                .truncate(),
                            );
                        });
                        for &track in tracks {
                            lane_cell(ui, [track_width, HEADER_HEIGHT], |ui| {
                                ui.push_id(("monitor", track.id), |ui| {
                                    controls.monitor_track(ui, track, 28.);
                                });
                            });
                        }
                    });
                }
                ui.separator();
                ui.spacing_mut().item_spacing.y = ROW_GAP;
                // The sections that are on keep their height. The scenes scroll in what is left,
                // down to nothing (SessionView.Axis.cs:99, 111).
                let below = controls.drawn(self, ui);
                let below_height = below.as_ref().map_or(0., |drawn| drawn.height() + ROW_GAP);
                let space = (ui.available_height() - below_height).max(0.);
                egui::ScrollArea::vertical()
                    .max_height(space)
                    .min_scrolled_height(0.)
                    .id_salt("session-scenes")
                    .animated(false)
                    .auto_shrink([false, false])
                    .show_rows(ui, CELL_HEIGHT, self.scene_count, |ui, rows| {
                        if let Some(scene) = controls
                            .navigation
                            .scene()
                            .filter(|scene| !rows.contains(scene))
                        {
                            let rows = scene as f32 - rows.start as f32;
                            scroll_to_row(ui, rows * (CELL_HEIGHT + ROW_GAP), CELL_HEIGHT);
                        }
                        for scene in rows {
                            ui.push_id(scene, |ui| {
                                ui.horizontal(|ui| {
                                    lane_cell(ui, [SCENE_WIDTH, CELL_HEIGHT], |ui| {
                                        controls.scene(self, ui, scene);
                                    });
                                    for &track in tracks {
                                        lane_cell(ui, [track_width, CELL_HEIGHT], |ui| {
                                            ui.push_id(track.id, |ui| {
                                                controls.slot(self, ui, track, scene, track_width);
                                            });
                                        });
                                    }
                                    blank_cell(ui, [track_width, CELL_HEIGHT]);
                                });
                            });
                        }
                    });
                if let Some(drawn) = &below {
                    controls.show_below(self, ui, tracks, track_width, drawn);
                }
                header.response.rect.right()
            });
        let mut blank = scroll.inner_rect;
        blank.min.x = scroll.inner.max(blank.min.x);
        controls.take_kit_drop(ui, blank, None);
        controls.device_drop(
            ui,
            blank,
            device_drop::Target::NewTrack {
                beat: 0.0,
                after: None,
            },
        );
    }

    fn show_across(
        &self,
        ui: &mut Ui,
        tracks: &[&TrackColumn],
        controls: &mut GridControls<'_>,
        side: TrackHeadersSide,
    ) {
        let language = controls.track_menu.language;
        let track_width = (ui.available_width() * 0.26).clamp(74.0, TRACK_WIDTH);
        let monitor_room =
            if !controls.routed() && tracks.iter().any(|track| track.kind == TrackKind::Audio) {
                2.0 * (MONITOR_WIDTH + EDIT_GAP)
            } else {
                0.0
            };
        let end_width = 98.0 + controls.cue_room() + monitor_room;
        // The sections stand beside the lanes at their full width, and the scenes scroll in what is
        // left (SessionView.Axis.cs:100, 110). A lane is as tall as the tallest section.
        let gap = ui.spacing().item_spacing.x;
        let beside = controls.drawn(self, ui);
        let beside_width = beside.as_ref().map_or(0., |drawn| drawn.width() + gap);
        let lane = beside.as_ref().map_or(CELL_HEIGHT, sections::Drawn::lane);
        ui.spacing_mut().item_spacing.y = ROW_GAP;
        let area = egui::ScrollArea::vertical()
            .id_salt("session-lanes")
            .animated(false)
            .auto_shrink([false, false]);
        let scroll = show_lanes(area, ui, lane, tracks.len() + 2, |ui, rows| {
            if let Some(Target::Slot { track, .. }) = controls.navigation.request
                && let Some(row) = tracks
                    .iter()
                    .position(|item| item.id == track)
                    .map(|index| index + 1)
                && !rows.contains(&row)
            {
                let offset = lane_top(row, lane) - lane_top(rows.start, lane);
                scroll_to_row(ui, offset, lane);
            } else if matches!(controls.navigation.request, Some(Target::Scene(_)))
                && rows.start != 0
            {
                scroll_to_row(ui, -lane_top(rows.start, lane), HEAD_HEIGHT);
            }
            let spacing = ui.spacing().item_spacing;
            ui.horizontal_top(|ui| {
                let grid_width = (ui.available_width()
                    - track_width
                    - end_width
                    - beside_width
                    - 2.0 * spacing.x)
                    .max(1.0);
                if side == TrackHeadersSide::Left {
                    self.show_across_headers(
                        ui,
                        tracks,
                        rows.clone(),
                        controls,
                        [track_width, lane],
                    );
                }
                ui.allocate_ui_with_layout(
                    egui::vec2(grid_width, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        egui::ScrollArea::horizontal()
                            .id_salt("session-scene-columns")
                            .animated(false)
                            .max_width(grid_width)
                            .min_scrolled_width(0.0)
                            .auto_shrink([false, true])
                            .show_viewport(ui, |ui, viewport| {
                                let stride = SCENE_WIDTH + spacing.x;
                                let first = (viewport.min.x / stride).floor() as usize;
                                let end = ((viewport.max.x / stride).ceil() as usize + 1)
                                    .min(self.scene_count);
                                let width = stride * self.scene_count as f32 - spacing.x;
                                ui.set_min_width(width);
                                if let Some(scene) = controls
                                    .navigation
                                    .scene()
                                    .filter(|scene| !(first..end).contains(scene))
                                {
                                    let point =
                                        ui.max_rect().min + egui::vec2(scene as f32 * stride, 0.0);
                                    ui.scroll_to_rect(
                                        egui::Rect::from_min_size(
                                            point,
                                            egui::vec2(SCENE_WIDTH, HEAD_HEIGHT),
                                        ),
                                        Some(egui::Align::Center),
                                    );
                                }
                                for row in rows.clone() {
                                    let track =
                                        row.checked_sub(1).and_then(|index| tracks.get(index));
                                    controls.row = row_height(row, lane);
                                    ui.push_id((row == 0, track.map(|track| track.id)), |ui| {
                                        ui.horizontal(|ui| {
                                            if first > 0 {
                                                ui.add_space(first as f32 * stride);
                                            }
                                            for scene in first..end {
                                                ui.push_id(scene, |ui| {
                                                    if let Some(track) = track {
                                                        controls.slot(
                                                            self,
                                                            ui,
                                                            track,
                                                            scene,
                                                            SCENE_WIDTH,
                                                        );
                                                    } else if row == 0 {
                                                        controls.scene(self, ui, scene);
                                                    } else {
                                                        blank_cell(ui, [SCENE_WIDTH, lane]);
                                                    }
                                                });
                                            }
                                        });
                                    });
                                }
                            });
                    },
                );
                if side == TrackHeadersSide::Right {
                    self.show_across_headers(
                        ui,
                        tracks,
                        rows.clone(),
                        controls,
                        [track_width, lane],
                    );
                }
                ui.vertical(|ui| {
                    for row in rows.clone() {
                        lane_cell(ui, [end_width, row_height(row, lane)], |ui| {
                            if row > tracks.len() {
                                ui.add_space(45. + EDIT_GAP + controls.cue_room());
                                controls.mixer_button(ui, None);
                                return;
                            }
                            let Some(track) = row.checked_sub(1).map(|index| tracks[index]) else {
                                if monitor_room > 0.0 {
                                    ui.add(
                                        Label::new(theme::secondary(
                                            language.text("Input monitoring"),
                                        ))
                                        .truncate(),
                                    );
                                }
                                return;
                            };
                            ui.push_id((track.id, controls.stamp.revision), |ui| {
                                ui.spacing_mut().item_spacing.x = EDIT_GAP;
                                if track.kind == TrackKind::Return {
                                    ui.add_space(45. + EDIT_GAP);
                                } else {
                                    controls.stop_track(self, ui, track);
                                }
                                controls.cue_track(ui, track);
                                controls.mixer_button(ui, Some(track));
                                if monitor_room > 0. {
                                    controls.monitor_track(ui, track, 28.);
                                }
                            });
                        });
                    }
                });
                if let Some(drawn) = &beside {
                    // A narrow view cuts the strip at its edge.
                    let width = drawn.width().min(ui.available_width()).max(0.);
                    ui.vertical(|ui| {
                        for row in rows {
                            let place = match row.checked_sub(1) {
                                None => sections::Lane::Heading,
                                Some(index) => {
                                    tracks.get(index).map_or(sections::Lane::Master, |&track| {
                                        sections::Lane::Track(track)
                                    })
                                }
                            };
                            lane_cell(ui, [width, row_height(row, lane)], |ui| {
                                controls.show_beside(self, ui, place, drawn);
                            });
                        }
                    });
                }
            });
        });
        let mut blank = scroll.inner_rect;
        blank.min.y += (scroll.content_size.y - scroll.state.offset.y).max(0.0);
        controls.take_kit_drop(ui, blank, None);
        controls.device_drop(
            ui,
            blank,
            device_drop::Target::NewTrack {
                beat: 0.0,
                after: None,
            },
        );
    }

    fn show_across_headers(
        &self,
        ui: &mut Ui,
        tracks: &[&TrackColumn],
        rows: std::ops::Range<usize>,
        controls: &mut GridControls<'_>,
        [width, lane]: [f32; 2],
    ) {
        ui.vertical(|ui| {
            for row in rows {
                lane_cell(ui, [width, row_height(row, lane)], |ui| {
                    if row > tracks.len() {
                        controls.master_header(ui, width);
                    } else if let Some(track) = row.checked_sub(1).map(|index| tracks[index]) {
                        ui.push_id(track.id, |ui| {
                            controls.track_header(self, ui, track, width, false);
                        });
                    } else {
                        ui.add(
                            Label::new(theme::strong(
                                controls.track_menu.language.text("Scene"),
                                13.0,
                            ))
                            .truncate(),
                        );
                    }
                });
            }
        });
    }

    /// A group's row: only its launch box plays or stops the group, the rest selects the cell
    /// (SessionView.Grid.cs:803-841). Returns the launch box and the body.
    fn show_group_slot(
        &self,
        ui: &mut Ui,
        track: &TrackColumn,
        scene: usize,
        controls: &mut GridControls<'_>,
        width: f32,
    ) -> (Response, Response) {
        let target = Target::Slot {
            track: track.id,
            scene,
        };
        let members = self.members(track);
        let live = controls.launch.and_then(|runtime| runtime.slots.as_ref());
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
            // SessionView.Grid.cs:620, 838
            colors.push(match cell {
                LaunchState::Queued => theme::role("Warning"),
                LaunchState::Active => theme::role("Success"),
                LaunchState::Ready if has_clip => theme::track_color(member.effective_color),
                LaunchState::Ready => theme::role("BorderDefault"),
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
        let stops = filled == 0 && !queued;
        let tooltip = format!(
            "{} {} in scene {} ({summary}{suffix})",
            if stops { "Stop" } else { "Launch" },
            track.name,
            scene + 1
        );
        let can_play = controls.runtime.opens_output() && filled > 0
            || live.is_some()
                && controls
                    .launch
                    .is_some_and(|runtime| self.can_play_group(track, runtime));
        // SessionView.Grid.cs:823, 829
        let fill = if filled == 0 {
            theme::role("Well")
        } else {
            let tint = if active { 0x2E } else { 0x17 };
            theme::track_color(track.effective_color).gamma_multiply_u8(tint)
        };
        let edge = if state == LaunchState::Active {
            theme::role("Success").gamma_multiply_u8(0x80)
        } else {
            state.edge(theme::role("BorderDefault"))
        };
        let (response, learning) = launch_button(
            ui,
            [EDIT_WIDTH, controls.row],
            if stops { "■" } else { "▶" }.into(),
            (state, fill, edge),
            can_play || queued,
            &tooltip,
            (
                controls.stamp,
                ndms_session::LaunchTarget::Slot {
                    track: track.id,
                    scene,
                },
                &track.name,
            ),
        );
        let place = format!("{} · Scene {}", track.name, scene + 1);
        let body = controls.cell_body(
            ui,
            target,
            width - EDIT_WIDTH - EDIT_GAP,
            &format!("{place} · {summary}"),
        );
        if ui.is_rect_visible(body.rect) {
            paint_lines(
                ui,
                body.rect.shrink2(egui::vec2(7., 4.)),
                [(&*summary, theme::readable(10.), theme::color(MUTED), 0.)],
            );
            let mut bar = Rect::from_min_size(
                body.rect.left_bottom() + egui::vec2(7., -10.),
                egui::vec2(body.rect.width() - 14., 3.),
            );
            for color in colors.into_iter().rev() {
                if bar.top() <= body.rect.top() + 24. {
                    break;
                }
                ui.painter().rect_filled(bar, 1., color);
                bar = bar.translate(egui::vec2(0., -6.));
            }
        }
        if learning {
            return (response, body);
        }
        if body.clicked() {
            controls.pick(target);
        }
        let mut cancel = queued && response.clicked() && ui.input(|input| input.modifiers.alt);
        for cell in [&response, &body] {
            cell.context_menu(|ui| {
                menu::dense(ui);
                if queued && menu::item(ui, Glyph::Close, loc("Cancel launch"), true, "") {
                    cancel = true;
                }
                let across = (
                    Glyph::Arrow,
                    "Copy to Arrangement",
                    Shortcut::EditCopyAcross,
                );
                controls.cell_item(ui, target, across);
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
            return (response, body);
        };
        controls.pick(target);
        controls.input.playback = Some(action);
        (response, body)
    }

    /// The selected clip's content above its settings (SessionView.Inspector.cs:651-701).
    fn show_clip_preview(
        &self,
        ui: &mut Ui,
        (session, track, scene): (&ProjectSession, &TrackColumn, usize),
        slot: &ClipSlot,
        launch: Option<&StudioLaunch>,
        assets: Option<&Assets>,
    ) {
        let size = egui::vec2(ui.available_width().min(260.), 68.);
        let (bounds, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        if !ui.is_rect_visible(bounds) {
            return;
        }
        let tint = theme::track_color(slot.tint(track));
        let painter = ui
            .painter()
            .with_clip_rect(bounds.intersect(ui.clip_rect()));
        painter.rect_filled(bounds, 4., tint.gamma_multiply(0.12));
        painter.rect_stroke(
            bounds,
            4.,
            Stroke::new(1., theme::color(theme::LINE)),
            egui::StrokeKind::Inside,
        );
        let area = bounds.shrink(10.);
        slot.preview
            .paint(&painter, area, tint, preview::INSPECTOR, assets, || {
                super::filled_slot(session, track.id, scene)
            });
        if let Some(played) = slot.played(launch, track.id, scene) {
            preview::playhead(&painter, area, preview::INSPECTOR, played);
        }
    }

    fn can_launch_scene(&self, launch: &StudioLaunch, scene: usize) -> bool {
        launch.scene_error.is_none() && (launch.audio_slots || !self.audio_scenes.contains(&scene))
    }

    fn scene_title(&self, scene: usize) -> String {
        self.scenes.get(&scene).map_or_else(
            || format!("Scene {}", scene + 1),
            |scene| scene.name.clone(),
        )
    }

    /// What a scene is doing, then the tempo and time signature it sets.
    fn scene_detail(&self, scene: usize, launch: Option<&StudioLaunch>) -> String {
        let state = match scene_state(scene, launch) {
            LaunchState::Queued => Some(launch.and_then(queue_time).map_or_else(
                || loc("Queued").to_owned(),
                |seconds| format!("{seconds:.1}s"),
            )),
            LaunchState::Active => Some(loc("Active").to_owned()),
            LaunchState::Ready => None,
        };
        let detail = self.scenes.get(&scene);
        let tempo = detail
            .and_then(|scene| scene.tempo)
            .map(|tempo| ((tempo * 100.).round() / 100.).to_string());
        let signature = detail
            .and_then(|scene| scene.signature)
            .map(|(beats, unit)| format!("{beats}/{unit}"));
        let parts: Vec<_> = [state, tempo, signature].into_iter().flatten().collect();
        parts.join(" · ")
    }

    /// The scene's launch box. The rest of its row selects it (SessionView.Grid.cs:941-951).
    fn show_scene(
        &self,
        ui: &mut Ui,
        scene: usize,
        row: f32,
        stamp: Stamp,
        runtime: &StudioRuntime,
        input: &mut StudioInput,
    ) -> Response {
        let launch = runtime.launch.as_ref().ok();
        let title = self.scene_title(scene);
        let state = scene_state(scene, launch);
        let has_unsupported_audio =
            self.audio_scenes.contains(&scene) && launch.is_some_and(|launch| !launch.audio_slots);
        let scene_error = launch.and_then(|launch| launch.scene_error.as_deref());
        let can_launch = runtime.opens_output()
            || launch.is_some_and(|launch| self.can_launch_scene(launch, scene));
        let queued = state == LaunchState::Queued;
        let tooltip = if queued {
            format!("Launch {title}{}", queued_hint())
        } else if has_unsupported_audio {
            "The current audio graph cannot launch this scene's audio clips.".to_owned()
        } else if let Some(error) = scene_error {
            error.to_owned()
        } else if launch.is_none() && !can_launch {
            "Start playback and wait for the Session audio graph.".to_owned()
        } else {
            format!("Launch {title}")
        };
        let (response, learning) = launch_button(
            ui,
            [EDIT_WIDTH, row],
            "▶".into(),
            (
                state,
                theme::role("BgSunken"), // SessionView.Grid.cs:987
                state.edge(theme::role("BorderDefault")),
            ),
            can_launch || queued,
            &tooltip,
            (stamp, ndms_session::LaunchTarget::Scene(scene), &title),
        );
        if !learning && response.clicked() {
            input.selection = Some(Target::Scene(scene));
            input.playback = if !queued {
                Some(StudioPlayback::LaunchScene(scene))
            } else {
                ui.input(|input| input.modifiers.alt)
                    .then_some(StudioPlayback::CancelScene(scene))
            };
        }
        response
    }
}

/// A plain click keeps a queued launch (SessionView.cs:476-477).
fn queued_hint() -> String {
    format!(" ({})", loc("Queued · Alt-click to cancel"))
}

fn scene_state(scene: usize, launch: Option<&StudioLaunch>) -> LaunchState {
    state(
        scene,
        launch.and_then(|runtime| runtime.pending_scene),
        launch.and_then(|runtime| runtime.active_scene),
    )
}

#[derive(Clone, Copy)]
enum GridDrag {
    Slot(SlotAddress, TrackKind),
    Scene(usize),
}

struct GridControls<'a> {
    session: &'a ProjectSession,
    assets: Option<&'a Assets>,
    runtime: &'a StudioRuntime,
    launch: Option<&'a StudioLaunch>,
    stamp: Stamp,
    held: &'a mut Option<HeldSlot>,
    clipboard: Option<&'a crate::clip_transfer::ClipTransfer>,
    edit: &'a mut Option<Target>,
    input: &'a mut StudioInput,
    track_menu: TrackMenu<'a>,
    fold_id: egui::Id,
    folded: &'a BTreeSet<TrackId>,
    selected: Option<Target>,
    navigation: GridNavigation,
    show_cue: bool,
    row: f32,
    mix: Option<SessionMix<'a>>,
    sections: &'a mut Sections,
}

impl GridControls<'_> {
    fn take_kit_drop(&mut self, ui: &Ui, rect: egui::Rect, track: Option<TrackId>) {
        if !self.runtime.session_recording
            && let Some(drop) =
                crate::devices_editor::factory_kits::KitDrop::take(ui, rect, self.stamp, track)
        {
            self.input.kit_drop = Some(drop.on_column());
        }
    }

    fn device_drop(&self, ui: &Ui, rect: egui::Rect, target: device_drop::Target) {
        if !self.runtime.session_recording {
            device_drop::drop_on(ui, rect, self.session, target, None, None);
        }
    }

    fn track_device_drop(&self, ui: &Ui, rect: egui::Rect, track: TrackId, scene: usize) {
        if !self.runtime.session_recording {
            device_drop::timeline_drop(ui, rect, self.session, track, scene, 0.0, true);
        }
    }

    /// Whether the I/O section is on, which has its own monitoring row.
    fn routed(&self) -> bool {
        self.mix.is_some() && self.sections.routing()
    }

    fn scene(&mut self, grid: &SessionGrid, ui: &mut Ui, scene: usize) {
        cell_row(ui, self.row, |ui| {
            ui.spacing_mut().item_spacing.x = EDIT_GAP;
            let target = Target::Scene(scene);
            let launch = grid.show_scene(ui, scene, self.row, self.stamp, self.runtime, self.input);
            let body = self.scene_body(ui, grid, scene);
            let edit = ui
                .push_id((self.stamp.revision, scene), |ui| {
                    edit_button(ui, self.row, format!("Edit scene {}", scene + 1))
                        .interact(egui::Sense::drag())
                })
                .inner;
            self.drag_cell(
                ui,
                GridDrag::Scene(scene),
                Some(if body.drag_started() { &body } else { &edit }),
                launch.rect.union(edit.rect),
            );
            if edit.clicked() {
                *self.edit = Some(target);
            }
            let mut menu = |ui: &mut Ui| self.scene_menu(ui, grid, scene);
            edit.context_menu(&mut menu);
            body.context_menu(&mut menu);
            if launch.enabled() {
                launch.context_menu(menu);
            } else {
                ui.interact(
                    launch.rect,
                    launch.id.with("scene-menu"),
                    egui::Sense::click(),
                )
                .context_menu(menu);
            }
            self.cell_focus(ui, target, &launch, Some(&body), Some(&edit));
        });
    }

    /// The part of a scene's or group's cell that selects it.
    fn cell_body(&mut self, ui: &mut Ui, target: Target, width: f32, label: &str) -> Response {
        let selected = self.selected == Some(target);
        let id = match target {
            Target::Scene(scene) => (None, scene),
            Target::Slot { track, scene } => (Some(track), scene),
            Target::Settings => (None, usize::MAX),
        };
        let response = ui
            .push_id((self.stamp.revision, id, "body"), |ui| {
                ui.add_sized(
                    [width.max(1.), self.row],
                    Button::selectable(selected, "").sense(egui::Sense::click_and_drag()),
                )
            })
            .inner;
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::SelectableLabel,
                response.enabled(),
                selected,
                label,
            )
        });
        response.on_hover_text(label)
    }

    fn scene_body(&mut self, ui: &mut Ui, grid: &SessionGrid, scene: usize) -> Response {
        let target = Target::Scene(scene);
        let title = grid.scene_title(scene);
        let place = format!("Scene {}", scene + 1);
        let label = if title == place {
            place
        } else {
            format!("{title} · {place}")
        };
        let width = SCENE_WIDTH - 2. * (EDIT_WIDTH + EDIT_GAP);
        let body = self.cell_body(ui, target, width, &label);
        let detail = grid.scene_detail(scene, self.launch);
        ui.ctx()
            .accesskit_node_builder(body.id, |node| node.set_description(&*detail));
        let ink = ui
            .style()
            .interact_selectable(&body, self.selected == Some(target))
            .text_color();
        let [inset, below] = if self.row < CELL_HEIGHT {
            [5., 15.]
        } else {
            [9., 18.]
        };
        paint_lines(
            ui,
            body.rect.shrink2(egui::vec2(7., inset)),
            [
                (&*title, theme::readable(11.), ink, 0.),
                (&*detail, theme::numeric(9.), theme::color(MUTED), below),
            ],
        );
        if let Some(color) = grid.scenes.get(&scene).and_then(|scene| scene.color) {
            mark_color(ui, &body, color as usize);
        }
        if body.clicked() {
            self.pick(target);
        }
        if body.double_clicked() && !self.runtime.session_recording {
            self.input
                .window_actions
                .push(crate::Action::SessionEdit(self.stamp, Shortcut::Rename));
        }
        body
    }

    fn slot(
        &mut self,
        grid: &SessionGrid,
        ui: &mut Ui,
        track: &TrackColumn,
        scene: usize,
        width: f32,
    ) {
        if track.kind == TrackKind::Return {
            blank_cell(ui, [width, self.row]);
            return;
        }
        cell_row(ui, self.row, |ui| {
            ui.spacing_mut().item_spacing.x = EDIT_GAP;
            let target = Target::Slot {
                track: track.id,
                scene,
            };
            if track.kind == TrackKind::Group {
                let (launch, body) = grid.show_group_slot(ui, track, scene, self, width);
                self.cell_focus(ui, target, &launch, Some(&body), None);
                return;
            }
            let editable = track.kind.editable();
            let width = if editable {
                width - EDIT_WIDTH - EDIT_GAP
            } else {
                width
            };
            let filled = track.slots.get(&scene).filter(|_| editable);
            let launch_only = filled.is_some();
            let launch = show_slot(
                ui,
                track,
                scene,
                self.runtime,
                self.input,
                (self.stamp, self.held),
                [if launch_only { EDIT_WIDTH } else { width }, self.row],
            );
            next_take::paint(
                ui,
                grid,
                grid.slot_meter(self.launch),
                track,
                scene,
                launch.rect,
                self.track_menu.language,
            );
            let body = filled.map(|slot| {
                let response = ui
                    .push_id((self.stamp.revision, track.id, scene), |ui| {
                        ui.add_sized(
                            [width - EDIT_WIDTH - EDIT_GAP, self.row],
                            Button::selectable(self.selected == Some(target), "")
                                .sense(egui::Sense::click_and_drag()),
                        )
                    })
                    .inner;
                let caption = format!("{} · {} · Scene {}", slot.title, track.name, scene + 1);
                response.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::SelectableLabel,
                        response.enabled(),
                        self.selected == Some(target),
                        &caption,
                    )
                });
                if response.clicked() {
                    self.input.selection = Some(target);
                    self.input.select_track = Some(track.id);
                    self.input.clip_detail = Some(SessionClipDetail::Follow);
                }
                if response.double_clicked()
                    || response.clicked() && !response.clicked_by(egui::PointerButton::Primary)
                {
                    self.input.clip_detail = Some(SessionClipDetail::Open);
                }
                let length = grid
                    .slot_meter(self.launch)
                    .label(slot.length, &Translation::shared(ui.ctx()));
                ui.ctx()
                    .accesskit_node_builder(response.id, |node| node.set_description(&*length));
                let name = ui
                    .style()
                    .interact_selectable(&response, self.selected == Some(target))
                    .text_color();
                slot.paint(
                    ui,
                    response.rect,
                    (name, theme::track_color(slot.tint(track))),
                    (length, slot.played(self.launch, track.id, scene)),
                    self.assets,
                    (self.session, track.id, scene),
                );
                mark_color(ui, &response, slot.tint(track));
                response.on_hover_text(caption)
            });
            let slot_rect = body
                .as_ref()
                .map_or(launch.rect, |body| launch.rect.union(body.rect));
            let edit = editable.then(|| {
                ui.push_id((self.stamp.revision, track.id, scene, "edit"), |ui| {
                    edit_button(
                        ui,
                        self.row,
                        format!("Edit slot on {} in scene {}", track.name, scene + 1),
                    )
                })
                .inner
            });
            if let Some(edit) = &edit {
                let fallback;
                let menu = if launch.enabled() && launch.sense.senses_click() {
                    &launch
                } else {
                    fallback = ui.interact(
                        launch.rect,
                        launch.id.with(("slot-menu", self.stamp.revision)),
                        egui::Sense::click(),
                    );
                    &fallback
                };
                let mut show_menu = |ui: &mut Ui| self.slot_menu(ui, grid, track, scene);
                menu.context_menu(&mut show_menu);
                edit.context_menu(&mut show_menu);
                if let Some(body) = &body {
                    body.context_menu(show_menu);
                }
            }
            let rect = edit
                .as_ref()
                .map_or(slot_rect, |edit| slot_rect.union(edit.rect));
            if track.kind == TrackKind::Audio
                && !self.runtime.session_recording
                && let Some(drop) = crate::browser::take_slot_audio_drop(ui, rect)
            {
                self.input.audio_drop = Some((drop, track.id, scene));
            }
            if let Some((drop, _)) = crate::midi_drop::take(ui, slot_rect) {
                self.input.midi_drop = Some((drop, track.id, scene));
            }
            if edit.as_ref().is_some_and(Response::clicked) {
                self.input.selection = Some(target);
                self.input.select_track = Some(track.id);
                *self.edit = Some(target);
            }
            if editable {
                self.drag_cell(
                    ui,
                    GridDrag::Slot(
                        SlotAddress {
                            track: track.id,
                            scene,
                        },
                        track.kind,
                    ),
                    body.as_ref(),
                    rect,
                );
            }
            if track.kind == TrackKind::Midi {
                self.take_kit_drop(ui, rect, Some(track.id));
            }
            self.track_device_drop(ui, rect, track.id, scene);
            self.cell_focus(ui, target, &launch, body.as_ref(), edit.as_ref());
        });
    }

    /// Leaves `id` to the same path as its key, which acts on the selected cell.
    fn cell_item(
        &mut self,
        ui: &mut Ui,
        target: Target,
        (icon, label, id): (Glyph, &'static str, Shortcut),
    ) {
        let able = id == Shortcut::EditPaste
            && self
                .clipboard
                .is_some_and(|clipboard| clipboard.holds_block())
            || super::cell_edit::commands(self.session, self.clipboard, target, id, 0.).is_ok();
        let label = self.track_menu.language.text(label);
        let clicked = if id == Shortcut::EditDelete {
            menu::delete(ui, menu::Object::Clip, label, able)
        } else {
            menu::item(ui, icon, label, able, &shown_key(ui.ctx(), id))
        };
        if clicked {
            self.pick(target);
            self.input
                .window_actions
                .push(crate::Action::SessionEdit(self.stamp, id));
        }
    }

    fn pick(&mut self, target: Target) {
        self.input.selection = Some(target);
        if let Target::Slot { track, .. } = target {
            self.input.select_track = Some(track);
        }
    }

    fn scene_menu(&mut self, ui: &mut Ui, grid: &SessionGrid, scene: usize) {
        use Shortcut::{
            EditCopyAcross, EditDelete, EditDuplicate, EditPaste, InsertScene, LaunchScene, Rename,
        };
        let target = Target::Scene(scene);
        let language = self.track_menu.language;
        let tr = |label: &'static str| language.text(label);
        let place = format!("{} {}", tr("Scene"), scene + 1);
        let name = grid
            .scenes
            .get(&scene)
            .map_or(place.as_str(), |scene| scene.name.as_str());
        menu::header(ui, name, None, &place);

        let launch = self.launch;
        let slots = launch.and_then(|launch| launch.slots.as_ref());
        let active = slots.map_or(&[][..], |slots| slots.active.as_slice());
        let key = shown_key(ui.ctx(), LaunchScene);
        let can_launch = self.runtime.opens_output()
            || launch.is_some_and(|launch| grid.can_launch_scene(launch, scene));
        if menu::item(ui, Glyph::Play, tr("Launch scene"), can_launch, &key) {
            self.pick(target);
            self.input.playback = Some(StudioPlayback::LaunchScene(scene));
        }
        if launch.is_some_and(|launch| launch.pending_scene == Some(scene))
            && menu::item(ui, Glyph::Close, tr("Cancel launch"), true, "")
        {
            self.input.playback = Some(StudioPlayback::CancelScene(scene));
        }
        let playing: Vec<_> = active
            .iter()
            .filter(|&&(_, row)| row == scene)
            .map(|&(track, _)| track)
            .collect();
        if menu::item(ui, Glyph::Stop, tr("Stop scene"), !playing.is_empty(), "") {
            self.input.window_actions.extend(
                playing
                    .into_iter()
                    .map(|track| crate::Action::Studio(StudioPlayback::StopSlot(track))),
            );
        }

        ui.add_enabled_ui(!self.runtime.session_recording, |ui| {
            self.cell_item(ui, target, (Glyph::Edit, "Rename", Rename));
            ui.separator();
            let room = grid.scene_count < MAX_SCENES;
            let key = shown_key(ui.ctx(), InsertScene);
            if menu::item(ui, Glyph::Plus, tr("Insert scene below"), room, &key) {
                self.input
                    .commands
                    .push(Command::InsertSessionScene { scene: scene + 1 });
            }
            let capture = tr("Capture playing clips below");
            if menu::item(ui, Glyph::Copy, capture, room && !active.is_empty(), "") {
                let name = language.text("Captured");
                self.input.commands.extend([
                    Command::CaptureSessionScene {
                        at: scene + 1,
                        active: active.to_vec(),
                    },
                    Command::SetSessionScene {
                        scene: scene + 1,
                        settings: SessionScenePatch {
                            name: Some(name.into()),
                            ..Default::default()
                        },
                    },
                ]);
            }
            let across = (Glyph::Arrow, "Copy scene to Arrangement", EditCopyAcross);
            self.cell_item(ui, target, across);
            ui.separator();
            self.cell_item(ui, target, (Glyph::Paste, "Paste", EditPaste));
            let duplicate = (Glyph::Duplicate, "Duplicate scene", EditDuplicate);
            self.cell_item(ui, target, duplicate);
            self.cell_item(ui, target, (Glyph::Trash, "Delete scene", EditDelete));
        });
    }

    fn slot_menu(&mut self, ui: &mut Ui, grid: &SessionGrid, column: &TrackColumn, scene: usize) {
        use Shortcut::{EditCopy, EditCopyAcross, EditCut, EditDelete, EditDuplicate, EditPaste};
        let track = column.id;
        let target = Target::Slot { track, scene };
        let language = self.track_menu.language;
        let tr = |label: &'static str| language.text(label);
        let live = self.launch.and_then(|launch| launch.slots.as_ref());
        let Some(slot) = column.slots.get(&scene) else {
            self.empty_slot_menu(ui, grid, column, scene);
            return;
        };
        let place = format!("{} · {} {}", column.name, tr("Scene"), scene + 1);
        let chip = theme::track_color(column.effective_color);
        menu::header(ui, &slot.title, Some(chip), &place);

        let can_launch = self.runtime.opens_output()
            || live.is_some()
                && self
                    .launch
                    .is_some_and(|launch| column.kind.playable(launch));
        if menu::item(ui, Glyph::Play, tr("Launch"), can_launch, "") {
            self.pick(target);
            self.input.playback = Some(StudioPlayback::LaunchSlot { track, scene });
        }
        if live.is_some_and(|slots| slots.pending.contains(&(track, scene)))
            && menu::item(ui, Glyph::Close, tr("Cancel launch"), true, "")
        {
            self.input.playback = Some(StudioPlayback::CancelSlot { track, scene });
        }
        if menu::item(ui, Glyph::Edit, tr("Edit"), true, "") {
            self.pick(target);
            self.input.clip_detail = Some(SessionClipDetail::Open);
        }
        let editable = !self.runtime.session_recording;
        ui.add_enabled_ui(editable, |ui| {
            self.cell_item(ui, target, (Glyph::Edit, "Rename", Shortcut::Rename));
            ui.separator();
            if !slot.audio && column.kind == TrackKind::Midi {
                let meter = grid.slot_meter(self.launch);
                for (icon, name, length_beats) in [
                    (Glyph::Plus, "Double length", slot.length * 2.),
                    (Glyph::Minus, "Halve length", slot.length / 2.),
                ] {
                    let able = meter.valid(slot.length) && meter.valid(length_beats);
                    if menu::item(ui, icon, tr(name), able, "") {
                        self.pick(target);
                        self.input.commands.push(Command::SetSessionSlotLength {
                            track,
                            scene,
                            length_beats,
                        });
                    }
                }
                ui.separator();
            }
            let bypassed = super::filled_slot(self.session, track, scene)
                .is_some_and(|row| row["followBypass"] == true);
            let follow = if bypassed {
                "Restore follow actions"
            } else {
                "Bypass follow actions"
            };
            if menu::item(ui, Glyph::Follow, tr(follow), true, "") {
                self.pick(target);
                self.input.commands.push(Command::SetSessionSlot {
                    track,
                    scene,
                    settings: SessionSlotPatch {
                        follow_bypass: Some(!bypassed),
                        ..Default::default()
                    },
                });
            }
        });
        ui.separator();
        if let Some(audio) = super::slot_audio(self.session, track, scene) {
            crate::file_reveal::clip_menu(
                ui,
                self.session.document(),
                audio,
                &mut self.input.clip_location,
            );
            if self.input.clip_location.is_some() {
                self.pick(target);
            }
            ui.separator();
        }
        ui.add_enabled_ui(editable, |ui| {
            let across = (Glyph::Arrow, "Copy to Arrangement", EditCopyAcross);
            self.cell_item(ui, target, across);
            ui.separator();
            self.add_track_menu(ui, Some(track));
            ui.separator();
            for item in [
                (Glyph::Copy, "Copy", EditCopy),
                (Glyph::Cut, "Cut", EditCut),
                (Glyph::Paste, "Paste and replace", EditPaste),
                (Glyph::Duplicate, "Duplicate below", EditDuplicate),
                (Glyph::Trash, "Delete clip", EditDelete),
            ] {
                self.cell_item(ui, target, item);
            }
        });
    }

    fn empty_slot_menu(
        &mut self,
        ui: &mut Ui,
        grid: &SessionGrid,
        column: &TrackColumn,
        scene: usize,
    ) {
        let track = column.id;
        let target = Target::Slot { track, scene };
        let language = self.track_menu.language;
        let can_record = self.launch.is_some_and(|launch| {
            launch.slots.is_some()
                && (!self.runtime.session_recording || launch.joinable_tracks.contains(&track))
        });
        let editable = !self.runtime.session_recording;
        menu::dense(ui);
        if column.kind == TrackKind::Midi
            && menu::item(
                ui,
                Glyph::Plus,
                language.text("New MIDI clip"),
                editable,
                "",
            )
        {
            self.input.commands.push(Command::CreateSessionMidiClip {
                track,
                scene,
                length_beats: 4.,
            });
        }
        if menu::item(
            ui,
            Glyph::Record,
            language.text("Record here"),
            can_record,
            "",
        ) {
            self.pick(target);
            self.input.record_slot = Some((track, scene));
        }
        let enabled = column.no_stop.contains(&scene);
        let label = if enabled {
            "Add stop button"
        } else {
            "Remove stop button"
        };
        if menu::item(ui, Glyph::Stop, language.text(label), editable, "") {
            self.input.commands.push(Command::SetSessionSlotStopButton {
                track,
                scene,
                enabled,
            });
        }
        ui.add_enabled_ui(editable, |ui| {
            self.next_take_menu(ui, grid, column, scene);
            ui.separator();
            self.cell_item(ui, target, (Glyph::Paste, "Paste", Shortcut::EditPaste));
            ui.separator();
            self.add_track_menu(ui, Some(track));
        });
    }

    fn add_track_menu(&mut self, ui: &mut Ui, after: Option<TrackId>) {
        let track_menu = self.track_menu;
        let label = track_menu.language.text("Add track");
        menu::submenu(ui, Glyph::Plus, label, |ui| {
            track_menu.items(ui, after, &mut self.input.add_track);
        });
    }

    fn drag_cell(&mut self, ui: &Ui, cell: GridDrag, handle: Option<&Response>, rect: Rect) {
        if !ui.is_enabled() || self.runtime.session_recording || learning_launch(ui) {
            return;
        }
        if let Some(handle) = handle
            && handle.drag_started_by(egui::PointerButton::Primary)
        {
            handle.dnd_set_drag_payload((self.stamp, cell));
            self.input.selection = Some(match cell {
                GridDrag::Scene(scene) => Target::Scene(scene),
                GridDrag::Slot(SlotAddress { track, scene }, _) => Target::Slot { track, scene },
            });
        }
        if !ui.rect_contains_pointer(rect) {
            return;
        }
        let Some(drag) = egui::DragAndDrop::payload::<(Stamp, GridDrag)>(ui.ctx()) else {
            return;
        };
        if drag.0 != self.stamp {
            ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
            return;
        }
        let (released, copy) = ui.input(|i| (i.pointer.primary_released(), i.modifiers.alt));
        let (label, cursor) = match (drag.1, cell) {
            (GridDrag::Slot(from, source_kind), GridDrag::Slot(to, kind))
                if from != to && kind == source_kind =>
            {
                if released {
                    self.input.commands = from.transfer(self.session, to, !copy);
                }
                let label = match (copy, handle.is_some()) {
                    (true, true) => "Duplicate and replace",
                    (false, true) => "Move and replace",
                    (true, false) => "Duplicate slot",
                    (false, false) => "Move slot",
                };
                (
                    label,
                    if copy {
                        egui::CursorIcon::Copy
                    } else {
                        egui::CursorIcon::Move
                    },
                )
            }
            (GridDrag::Scene(from), GridDrag::Scene(to)) if from != to => {
                if released {
                    self.input
                        .commands
                        .push(Command::MoveSessionScene { from, to });
                }
                ("Move scene", egui::CursorIcon::Move)
            }
            _ => {
                ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
                return;
            }
        };
        if released {
            egui::DragAndDrop::clear_payload(ui.ctx());
        } else {
            ui.ctx().set_cursor_icon(cursor);
            ui.painter().rect_stroke(
                rect,
                4.,
                Stroke::new(2., theme::role("Accent")),
                egui::StrokeKind::Inside,
            );
            egui::Tooltip::always_open(
                ui.ctx().clone(),
                ui.layer_id(),
                ui.id().with("session-drop"),
                rect,
            )
            .at_pointer()
            .show(|ui| ui.label(label));
        }
    }

    fn cell_focus(
        &mut self,
        ui: &Ui,
        target: Target,
        launch: &Response,
        body: Option<&Response>,
        edit: Option<&Response>,
    ) {
        let rect = [body, edit]
            .into_iter()
            .flatten()
            .fold(launch.rect, |rect, response| rect.union(response.rect));
        if self.selected == Some(target) {
            ui.painter().rect_stroke(
                rect.expand(1.0),
                4.0,
                Stroke::new(1.0, theme::role("TextPrimary")), // SessionView.Grid.cs:168
                egui::StrokeKind::Outside,
            );
        }
        let fallback;
        let primary = if launch.enabled() && launch.sense.is_focusable() {
            launch
        } else if let Some(response) = body.or(edit) {
            response
        } else {
            fallback = ui.interact(
                rect,
                launch.id.with("selection"),
                egui::Sense::focusable_noninteractive(),
            );
            &fallback
        };
        let editor = body.or(edit);
        if self.navigation.request == Some(target) {
            let focus = if self.navigation.editor {
                editor.unwrap_or(primary)
            } else {
                primary
            };
            focus.request_focus();
            focus.scroll_to_me(None);
            self.navigation.request = None;
            ui.data_mut(|data| data.remove::<(Target, bool)>(self.navigation.id.with("pending")));
        }
        if let Some(focus) = [Some(primary), Some(launch), body, edit]
            .into_iter()
            .flatten()
            .find(|response| response.has_focus())
        {
            let editor_focused = body
                .into_iter()
                .chain(edit)
                .any(|button| button.id == focus.id);
            super::cell_edit::note_focus(ui, focus.id);
            ui.data_mut(|data| {
                data.insert_temp(
                    egui::Id::new(SESSION_KEY_FOCUS),
                    (focus.id, self.stamp, target),
                );
                data.insert_temp(self.navigation.id, (focus.id, target, editor_focused))
            });
            ui.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    focus.id,
                    egui::EventFilter {
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        ..Default::default()
                    },
                )
            });
        }
    }

    fn master_header(&mut self, ui: &mut Ui, width: f32) {
        let (header, _) = column_header(
            ui,
            width,
            self.track_menu.language.text("Master"),
            "Out 1/2",
        );
        mark(ui, &header, theme::role("Master")); // SessionView.Grid.cs:251
        if !self.runtime.session_recording
            && crate::devices_editor::TrackDrop::drop_on(
                ui,
                header.rect,
                self.session,
                TrackId::MASTER,
            )
        {
            device_drop::highlight(ui, header.rect, None);
        }
        if header.clicked() {
            self.input.select_master = true;
            self.input.open_devices = crate::workspace_ui::pointer_double_click(&header);
        }
        header.context_menu(|ui| {
            let master = self.track_menu.language.text("Master");
            menu::header(ui, master, None, master);
            self.add_track_menu(ui, None);
        });
    }

    fn mixer_button(&mut self, ui: &mut Ui, track: Option<&TrackColumn>) {
        let language = self.track_menu.language;
        let title = language.text("Mixer");
        let name = track.map_or(language.text("Master"), |track| track.name.as_str());
        let mixer = ui.add_sized([49., 28.], Button::new(title).truncate());
        mixer.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                mixer.enabled(),
                format!("{title} · {name}"),
            )
        });
        if mixer.clicked() {
            self.input.select_track = track.map(|track| track.id);
            self.input.select_master = track.is_none();
            self.input.open_mixer = true;
        }
    }

    fn track_header(
        &mut self,
        grid: &SessionGrid,
        ui: &mut Ui,
        track: &TrackColumn,
        width: f32,
        with_stop: bool,
    ) {
        let revision = (track.kind == TrackKind::Group).then_some(self.stamp.revision);
        let header = ui.push_id(revision, |ui| {
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.x = EDIT_GAP;
                ui.spacing_mut().button_padding.x = 4.0;
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                let width = if with_stop {
                    let action_width = if track.kind == TrackKind::Return {
                        49.
                    } else {
                        45.
                    };
                    width - action_width - EDIT_GAP - self.cue_room()
                } else {
                    width
                };
                let playing = self.playing_scene(track).is_some();
                let width = if playing {
                    width - RETURN_WIDTH - EDIT_GAP
                } else {
                    width
                };
                show_track(
                    ui,
                    track,
                    self.input,
                    self.track_menu,
                    (self.fold_id, self.folded),
                    width,
                    (grid, self.stamp),
                );
                if playing {
                    self.return_track(ui, track);
                }
                if with_stop {
                    self.cue_track(ui, track);
                    if track.kind == TrackKind::Return {
                        self.mixer_button(ui, Some(track));
                    } else {
                        self.stop_track(grid, ui, track);
                    }
                }
            });
        });
        if track.kind == TrackKind::Midi {
            self.take_kit_drop(ui, header.response.rect, Some(track.id));
        }
        self.track_device_drop(ui, header.response.rect, track.id, 0);
    }

    fn playing_scene(&self, track: &TrackColumn) -> Option<usize> {
        let slots = self.launch?.slots.as_ref()?;
        slot_at(&slots.active, track.id)
    }

    /// Shown while the track plays a clip instead of its Arrangement (SessionView.Grid.cs:279-298, 351-353).
    fn return_track(&mut self, ui: &mut Ui, track: &TrackColumn) {
        let name = self
            .track_menu
            .language
            .text("Return this track to the Arrangement");
        let response = ui
            .add_sized(
                [RETURN_WIDTH, 28.0],
                Button::new(
                    theme::secondary(loc("ARR"))
                        .size(9.0)
                        .color(theme::role("Accent")),
                )
                .stroke(Stroke::new(1.0, theme::role("Accent")))
                .truncate(),
            )
            .on_hover_text(name);
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                response.enabled(),
                format!("{name} · {}", track.name),
            )
        });
        if response.clicked() {
            self.input.playback = Some(StudioPlayback::ReturnTrack(track.id));
        }
    }

    fn cue_room(&self) -> f32 {
        if self.show_cue {
            CUE_WIDTH + EDIT_GAP
        } else {
            0.0
        }
    }

    fn cue_track(&mut self, ui: &mut Ui, track: &TrackColumn) {
        if self.show_cue {
            cue_key(
                ui,
                [CUE_WIDTH, 28.0],
                track.id,
                &track.name,
                track.cued,
                &mut self.input.commands,
            );
        }
    }

    fn monitor_track(&mut self, ui: &mut Ui, track: &TrackColumn, height: f32) {
        if track.kind != TrackKind::Audio {
            return;
        }
        let language = self.track_menu.language;
        ui.add_enabled_ui(!self.runtime.session_recording, |ui| {
            ui.spacing_mut().item_spacing.x = EDIT_GAP;
            ui.spacing_mut().button_padding.x = 4.0;
            ui.spacing_mut().interact_size.y = height;
            for (value, mode) in [(true, "In"), (false, "Auto")] {
                let selected = track.monitor == value;
                let response = ui.add_sized(
                    [MONITOR_WIDTH, height],
                    Button::selectable(selected, language.text(mode)).truncate(),
                );
                response.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::SelectableLabel,
                        response.enabled(),
                        selected,
                        format!("{} · {}", language.text(mode), track.name),
                    )
                });
                if crate::workspace_ui::project_focus(ui, response).clicked() && !selected {
                    self.input.commands.push(Command::SetInputMonitor {
                        track: track.id,
                        value,
                    });
                }
            }
        });
    }

    fn stop_track(&mut self, grid: &SessionGrid, ui: &mut Ui, track: &TrackColumn) {
        let enabled = self.launch.is_some_and(|runtime| {
            runtime.slots.is_some()
                && (track.kind.playable(runtime) || grid.can_play_group(track, runtime))
        });
        show_stop(ui, track, self.track_menu.language, enabled, self.input);
    }
}

struct GridNavigation {
    id: egui::Id,
    request: Option<Target>,
    editor: bool,
}

impl GridNavigation {
    fn begin(
        ui: &Ui,
        stamp: Stamp,
        orientation: SessionGridOrientation,
        tracks: &[&TrackColumn],
        scenes: usize,
    ) -> Self {
        let id = ui.make_persistent_id(("session-grid-focus", stamp.revision, orientation.label()));
        let focus = ui.data(|data| data.get_temp::<(egui::Id, Target, bool)>(id));
        let focus = focus.filter(|(widget, _, _)| ui.memory(|memory| memory.has_focus(*widget)));
        let pending = id.with("pending");
        let mut request = ui.data(|data| data.get_temp::<(Target, bool)>(pending));
        if let Some((_, target, editor)) = focus.filter(|_| !egui::Popup::is_any_open(ui.ctx())) {
            let arrow = ui.input_mut(|input| {
                if !input.focused {
                    return None;
                }
                [
                    Key::ArrowUp,
                    Key::ArrowDown,
                    Key::ArrowLeft,
                    Key::ArrowRight,
                ]
                .into_iter()
                .find(|key| input.consume_key(egui::Modifiers::NONE, *key))
            });
            if let Some(arrow) = arrow {
                request = Self::step(target, arrow, orientation, tracks, scenes)
                    .map(|target| (target, editor));
                if let Some(request) = request {
                    ui.data_mut(|data| data.insert_temp(pending, request));
                    ui.ctx().request_repaint();
                }
            }
        }
        Self {
            id,
            request: request.map(|(target, _)| target),
            editor: request.is_some_and(|(_, editor)| editor),
        }
    }

    fn scene(&self) -> Option<usize> {
        match self.request? {
            Target::Scene(scene) | Target::Slot { scene, .. } => Some(scene),
            Target::Settings => None,
        }
    }

    fn step(
        target: Target,
        key: Key,
        orientation: SessionGridOrientation,
        tracks: &[&TrackColumn],
        scenes: usize,
    ) -> Option<Target> {
        let (scene, track) = match target {
            Target::Scene(scene) => (scene, None),
            Target::Slot { track, scene } => (
                scene,
                Some(tracks.iter().position(|item| item.id == track)?),
            ),
            Target::Settings => return None,
        };
        let step = if matches!(key, Key::ArrowUp | Key::ArrowLeft) {
            -1
        } else {
            1
        };
        let horizontal = matches!(key, Key::ArrowLeft | Key::ArrowRight);
        if horizontal == (orientation == SessionGridOrientation::Across) {
            let scene = scene
                .checked_add_signed(step)
                .filter(|&index| index < scenes)?;
            Some(track.map_or(Target::Scene(scene), |index| Target::Slot {
                track: tracks[index].id,
                scene,
            }))
        } else if step < 0 && track == Some(0) {
            Some(Target::Scene(scene))
        } else {
            let index = match track {
                Some(index) => index.checked_add_signed(step)?,
                None if step > 0 => 0,
                None => return None,
            };
            Some(Target::Slot {
                track: tracks.get(index)?.id,
                scene,
            })
        }
    }
}

/// A row of the turned grid: the scene heads, then the lanes (SessionView.Axis.cs:54, 58).
fn row_height(row: usize, lane: f32) -> f32 {
    if row == 0 { HEAD_HEIGHT } else { lane }
}

fn lane_top(row: usize, lane: f32) -> f32 {
    row.checked_sub(1).map_or(0., |above| {
        HEAD_HEIGHT + ROW_GAP + above as f32 * (lane + ROW_GAP)
    })
}

/// `ScrollArea::show_rows` for the turned grid, whose first row has a height of its own.
fn show_lanes(
    area: egui::ScrollArea,
    ui: &mut Ui,
    lane: f32,
    rows: usize,
    contents: impl FnOnce(&mut Ui, std::ops::Range<usize>),
) -> egui::scroll_area::ScrollAreaOutput<()> {
    area.show_viewport(ui, |ui, viewport| {
        ui.set_height(lane_top(rows, lane) - ROW_GAP);
        let row_at = |y: f32| match y - lane_top(1, lane) {
            below if below < 0. => 0,
            below => 1 + (below / (lane + ROW_GAP)) as usize,
        };
        let first = row_at(viewport.min.y).min(rows - 1);
        let end = (row_at(viewport.max.y) + 2).min(rows);
        let top = ui.max_rect().top();
        let place = Rect::from_x_y_ranges(
            ui.max_rect().x_range(),
            top + lane_top(first, lane)..=top + lane_top(end, lane),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(place), |ui| {
            ui.skip_ahead_auto_ids(first);
            contents(ui, first..end);
        });
    })
}

/// Scrolls to the row `offset` below the first one drawn.
fn scroll_to_row(ui: &Ui, offset: f32, height: f32) {
    let point = ui.max_rect().min + egui::vec2(0.0, offset);
    ui.scroll_to_rect(
        egui::Rect::from_min_size(point, egui::vec2(1.0, height)),
        Some(egui::Align::Center),
    );
}

fn blank_cell(ui: &mut Ui, size: [f32; 2]) {
    let (rect, _) = ui.allocate_exact_size(size.into(), egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, 3., theme::role("SurfaceDeep")); // SessionView.Grid.cs:365
}

/// The parts of one cell, over the whole height of its row.
fn cell_row(ui: &mut Ui, height: f32, contents: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), height),
        egui::Layout::left_to_right(egui::Align::Center),
        contents,
    );
}

fn lane_cell(ui: &mut Ui, size: [f32; 2], contents: impl FnOnce(&mut Ui)) {
    let (rect, _) = ui.allocate_exact_size(size.into(), egui::Sense::hover());
    let mut cell = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    cell.set_clip_rect(rect.intersect(ui.clip_rect()));
    contents(&mut cell);
}

pub(super) fn ancestors(session: &ProjectSession, tracks: &[Value], child: usize) -> Vec<TrackId> {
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
            color: value["color"].as_i64().filter(|&color| color >= 0),
            tempo: value["tempo"].as_f64().filter(|tempo| *tempo > 0.0),
            signature: index(&value["sigNum"])
                .zip(index(&value["sigDen"]))
                .filter(|&(beats, unit)| beats > 0 && unit > 0),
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
    size: [f32; 2],
) -> Response {
    let launch = runtime.launch.as_ref().ok();
    let another_recording = runtime.session_recording;
    let slot = track.slots.get(&scene);
    let recording = launch.and_then(|launch| {
        launch
            .recording_slots
            .iter()
            .copied()
            .find(|&(target, row, _)| target == track.id && row == scene)
    });
    if recording.is_some() || slot.is_none() && track.armed && track.kind.editable() {
        let (label, button_state) = match recording {
            Some((_, _, true)) => ("Cancel recording · Queued", LaunchState::Queued),
            Some(_) => ("Stop recording", LaunchState::Active),
            None => ("Record slot", LaunchState::Ready),
        };
        let able = launch.is_some_and(|launch| {
            launch.slots.is_some()
                && (!another_recording || launch.joinable_tracks.contains(&track.id))
        });
        // SessionView.Grid.cs:579, 694
        let (fill, edge) = if recording.is_some() {
            let record = theme::role("Record");
            (record.gamma_multiply_u8(0x33), record)
        } else {
            (theme::role("Well"), theme::role("BorderDefault"))
        };
        let (response, learning) = launch_button(
            ui,
            size,
            label.to_owned(),
            (button_state, fill, edge),
            recording.is_some() || able,
            if track.armed {
                "Record into this armed slot at the Session launch boundary."
            } else {
                "Stop recording into this Session slot."
            },
            (
                stamp,
                ndms_session::LaunchTarget::Slot {
                    track: track.id,
                    scene,
                },
                &track.name,
            ),
        );
        if let Some(take) = launch.and_then(|launch| {
            launch
                .recording_midi
                .iter()
                .find(|take| take.track == track.id && take.scene == Some(scene))
        }) {
            let area = Rect::from_min_max(
                response.rect.left_bottom() + egui::vec2(7.0, -10.0),
                response.rect.right_bottom() - egui::vec2(7.0, 2.0),
            );
            take.paint_miniature(
                ui.painter(),
                area,
                theme::track_color(track.effective_color),
                |beat| area.left() + (beat / take.end) as f32 * area.width(),
            );
        }
        if !learning && response.clicked() {
            input.select_track = Some(track.id);
            input.selection = Some(Target::Slot {
                track: track.id,
                scene,
            });
            if recording.is_some() {
                input.stop_slot_recording = Some(track.id);
            } else {
                input.record_slot = Some((track.id, scene));
            }
        }
        return response;
    }
    let live = launch
        .filter(|runtime| track.kind.playable(runtime))
        .and_then(|runtime| runtime.slots.as_ref());
    let slot_state = state(
        scene,
        live.and_then(|slots| slot_at(&slots.pending, track.id)),
        live.and_then(|slots| slot_at(&slots.active, track.id)),
    );
    let queued = slot_state == LaunchState::Queued;
    let (title, reason) = match slot {
        Some(slot) => {
            let reason = (slot.audio && launch.is_some_and(|runtime| !runtime.audio_slots))
                .then_some("Audio Session playback is unavailable.");
            (slot.title.as_str(), reason)
        }
        None if !track.no_stop.contains(&scene)
            && (track.kind == TrackKind::Midi
                || track.kind == TrackKind::Audio && (live.is_some() || learning_launch(ui))) =>
        {
            ("Stop track", None)
        }
        None => {
            return ui.add_sized(
                size,
                Label::new(theme::secondary(loc("Empty")).color(theme::role("TextMuted"))),
            );
        }
    };
    let can_launch = live.is_some() || slot.is_some() && runtime.opens_output();
    let held_mode = slot.is_some_and(|slot| slot.held);
    let place = format!("{} in scene {}", track.name, scene + 1);
    let mut tooltip = if queued && slot.is_some() {
        format!("Launch {title} on {place}")
    } else if held_mode && can_launch {
        format!("Hold {title} on {place}")
    } else if let Some(reason) = reason {
        reason.to_owned()
    } else if launch.is_none() && !can_launch {
        format!("{title} on {place} · Start playback and wait for the Session audio graph.")
    } else if !can_launch {
        "Individual clip launching is unavailable on the current playback graph.".to_owned()
    } else if slot.is_some() {
        format!("Launch {title} on {place}")
    } else {
        format!("Queue a stop on {place}")
    };
    if queued {
        tooltip.push_str(&queued_hint());
    }
    let suffix = match slot_state {
        LaunchState::Queued => " · Queued",
        LaunchState::Active => " · Active",
        LaunchState::Ready if reason.is_some() => " · Unavailable",
        LaunchState::Ready => "",
    };
    // SessionView.Grid.cs:587, 617-621
    let (fill, ready) = if let Some(slot) = slot {
        let color = slot
            .color
            .map_or(track.effective_color, |color| color as usize);
        let hue = theme::track_color(color);
        let tint = if slot_state == LaunchState::Active {
            0x45
        } else {
            0x33
        };
        (hue.gamma_multiply_u8(tint), hue.gamma_multiply_u8(0x55))
    } else {
        (theme::role("Well"), theme::role("BorderDefault"))
    };
    // The triangle comes back while another clip waits to take over this track.
    let played = slot
        .filter(|_| {
            live.and_then(|slots| slot_at(&slots.pending, track.id))
                .is_none()
        })
        .and_then(|slot| slot.played(launch, track.id, scene));
    let (response, learning) = launch_button(
        ui,
        size,
        if slot.is_some() && track.kind.editable() {
            if played.is_some() { "" } else { "▶" }.into()
        } else {
            format!("{title}{suffix}")
        },
        (slot_state, fill, slot_state.edge(ready)),
        can_launch && (reason.is_none() || queued),
        &tooltip,
        (
            stamp,
            ndms_session::LaunchTarget::Slot {
                track: track.id,
                scene,
            },
            &track.name,
        ),
    );
    if let Some(played) = played {
        preview::pie(ui.painter(), response.rect.center(), played);
    }
    if learning {
        return response;
    }
    if held_mode && can_launch && !queued {
        if held.is_none()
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
        input.playback = if !queued {
            Some(StudioPlayback::LaunchSlot {
                track: track.id,
                scene,
            })
        } else {
            ui.input(|input| input.modifiers.alt)
                .then_some(StudioPlayback::CancelSlot {
                    track: track.id,
                    scene,
                })
        };
    }
    response
}

fn edit_button(ui: &mut Ui, height: f32, name: String) -> Response {
    let response = ui
        .add_sized([EDIT_WIDTH, height], Button::new("…"))
        .on_hover_text(&name);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), &name)
    });
    response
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

/// Lines of text cut to `bounds`, each at its own distance from the top.
fn paint_lines<const N: usize>(
    ui: &Ui,
    bounds: Rect,
    lines: [(&str, egui::FontId, egui::Color32, f32); N],
) {
    let painter = ui
        .painter()
        .with_clip_rect(bounds.intersect(ui.clip_rect()));
    for (text, font, ink, y) in lines {
        let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, ink);
        job.wrap = egui::text::TextWrapping::truncate_at_width(bounds.width().max(0.));
        painter.galley(bounds.min + egui::vec2(0., y), painter.layout_job(job), ink);
    }
}

/// A column heading and the place of its name.
fn column_header(ui: &mut Ui, width: f32, title: &str, detail: &str) -> (Response, Rect) {
    let header = ui
        .add_sized([width.max(1.), 28.], Button::new("").truncate())
        .on_hover_text(format!("{title} · {detail}"));
    header.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, header.enabled(), title)
    });
    ui.ctx()
        .accesskit_node_builder(header.id, |node| node.set_description(detail));
    let bounds = header.rect.shrink2(egui::vec2(4., 1.));
    let mut name = Rect::NOTHING;
    if bounds.is_positive() && ui.is_rect_visible(bounds) {
        let painter = ui
            .painter()
            .with_clip_rect(bounds.intersect(ui.clip_rect()));
        for (text, font, ink, y) in [
            (title, theme::display(11.), theme::color(theme::INK), 0.),
            (detail, theme::readable(9.), theme::color(MUTED), 12.),
        ] {
            let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, ink);
            job.wrap = egui::text::TextWrapping::truncate_at_width(bounds.width().max(0.));
            let galley = painter.layout_job(job);
            let place = bounds.min + egui::vec2(0., y);
            if y == 0. {
                name = Rect::from_min_max(
                    place,
                    egui::pos2(bounds.max.x, place.y + galley.size().y.max(13.)),
                );
            }
            painter.galley(place, galley, ink);
        }
    }
    (header, name)
}

fn show_track(
    ui: &mut Ui,
    track: &TrackColumn,
    input: &mut StudioInput,
    track_menu: TrackMenu<'_>,
    (fold_id, folded): (egui::Id, &BTreeSet<TrackId>),
    mut header_width: f32,
    (grid, stamp): (&SessionGrid, Stamp),
) {
    let links = &grid.group_links;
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
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &label));
        if response.clicked() {
            ui.data_mut(|data| {
                let groups = data.get_temp_mut_or_default::<BTreeSet<TrackId>>(fold_id);
                if !groups.remove(&track.id) {
                    groups.insert(track.id);
                }
            });
        }
    }
    if track.kind == TrackKind::Group {
        header_width -= 26.0;
        input.commands.extend(group_link::link_button(
            ui,
            stamp,
            track.id,
            &track.name,
            track.edit_link,
            28.0,
        ));
    }
    if track.kind.editable() {
        header_width -= 26.0;
    }
    let linked = links.linked(track.id);
    if linked {
        header_width -= 18.0;
    }
    let language = track_menu.language;
    let mut detail = match track.kind {
        TrackKind::Audio => language.text("Audio").to_owned(),
        TrackKind::Midi => "MIDI".to_owned(),
        TrackKind::Return => language.text("Return").to_owned(),
        TrackKind::Group => format!("{} · {}", language.text("Group"), grid.members(track).len()),
    };
    if track.kind != TrackKind::Return
        && let Some(parent) = track.ancestors.first()
        && let Some(parent) = grid.tracks.iter().find(|column| column.id == *parent)
    {
        detail.push_str(" · ");
        detail.push_str(&parent.name);
    }
    let (header, name) = column_header(ui, header_width, &track.name, &detail);
    mark_color(ui, &header, track.effective_color);
    let on_name = track.kind != TrackKind::Return
        && header
            .interact_pointer_pos()
            .is_some_and(|pointer| name.contains(pointer));
    let double = crate::workspace_ui::pointer_double_click(&header);
    if header.clicked() {
        input.select_track = Some(track.id);
        // The name of a track or group is left to its own double-click
        // (SessionView.Grid.cs 328-342).
        input.open_devices = double && !on_name;
    }
    if double && on_name {
        input.track_navigation = Some((
            track.id,
            crate::arrangement::add_track::TrackNavigation::Rename,
        ));
    }
    TrackMenu::context(&header, |ui| {
        let kind = language.text(match track.kind {
            TrackKind::Audio => "Audio",
            TrackKind::Midi => "Instrument",
            TrackKind::Return => "Return",
            TrackKind::Group => "Group",
        });
        let badge = format!("{kind} · {}", track.number);
        let chip = theme::track_color(track.effective_color);
        menu::header(ui, &track.name, Some(chip), &badge);
        if let Some(color_index) =
            theme::track_palette::pick(ui, track_menu.language, Some(track.color))
        {
            input.commands.push(Command::SetTrackColor {
                track: track.id,
                color_index,
            });
            ui.close();
        }
        ui.separator();
        input.track_navigation = track_menu
            .navigation(ui, "")
            .map(|action| (track.id, action));
        ui.separator();
        track_menu.button(ui, Some(track.id), &mut input.add_track);
        ui.separator();
        let label = if track.kind == TrackKind::Group {
            "Delete group and its tracks"
        } else {
            "Delete tracks"
        };
        let danger = (Glyph::Trash, Some(theme::color(theme::DANGER)));
        if TrackMenu::command(ui, danger, language.text(label), "", true).clicked() {
            input.delete_track = Some(track.id);
            ui.close();
        }
        Some(track.id)
    });
    if linked {
        ui.allocate_ui_with_layout(
            egui::vec2(14.0, 28.0),
            egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
            |ui| group_link::linked_mark(ui, &track.name),
        );
    }
    if track.kind.editable() {
        links.arm_button(
            ui,
            stamp,
            track.id,
            &format!("Arm {}", track.name),
            28.0,
            &mut input.commands,
        );
    }
}

fn show_stop(
    ui: &mut Ui,
    track: &TrackColumn,
    language: Language,
    enabled: bool,
    input: &mut StudioInput,
) {
    let stop = ui
        .add_enabled_ui(enabled, |ui| {
            ui.add_sized([45.0, 28.0], Button::new(language.text("Stop")).truncate())
        })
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
    (launch.sample_rate != 0.0 && launch.playing).then(|| remaining as f64 / launch.sample_rate)
}

fn mark_color(ui: &Ui, response: &Response, index: usize) {
    mark(ui, response, theme::track_color(index));
}

fn mark(ui: &Ui, response: &Response, ink: egui::Color32) {
    let rect = response.rect;
    if rect.width() >= 12.0 {
        ui.painter().rect_filled(
            egui::Rect::from_min_size(
                rect.left_bottom() + egui::vec2(4.0, -5.0),
                egui::vec2(rect.width() - 8.0, 2.0),
            ),
            1.0,
            ink,
        );
    }
}

fn launch_button(
    ui: &mut Ui,
    size: [f32; 2],
    text: String,
    (state, mut fill, mut stroke): (LaunchState, egui::Color32, egui::Color32),
    enabled: bool,
    tooltip: &str,
    learn: (Stamp, ndms_session::LaunchTarget, &str),
) -> (Response, bool) {
    let learning = learning_launch(ui);
    let enabled = enabled || learning;
    let learn_tooltip;
    let tooltip = if learning {
        learn_tooltip = match learn.1 {
            ndms_session::LaunchTarget::Scene(_) => format!("MIDI Learn · Launch · {}", learn.2),
            ndms_session::LaunchTarget::Slot { scene, .. } => {
                format!("MIDI Learn · Launch · {} · Scene {}", learn.2, scene + 1)
            }
        };
        learn_tooltip.as_str()
    } else {
        tooltip
    };
    if learning {
        fill = theme::role("AccentSoft");
        stroke = theme::role("Accent");
    }
    // A delayed click must still target the same project revision and action.
    let response = ui
        .push_id(
            (learn.0.generation, learn.0.revision, state, learning),
            |ui| {
                if !enabled {
                    ui.disable();
                }
                ui.add_sized(
                    size,
                    Button::new(RichText::new(text))
                        .truncate()
                        .fill(fill)
                        .stroke(Stroke::new(1.0, stroke)),
                )
            },
        )
        .inner
        .on_hover_text(tooltip)
        .on_disabled_hover_text(tooltip);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, tooltip));
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    if learning {
        crate::midi_monitor::session_launch::pick(ui, &response, learn.0, learn.1);
    }
    (response, learning)
}

fn learning_launch(_ui: &Ui) -> bool {
    #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
    return crate::midi_monitor::session_launch::armed(_ui);
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    false
}
