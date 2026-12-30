// SPDX-License-Identifier: AGPL-3.0-only
// Track inspector controls follow Nota TrackInspectorView.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use eframe::egui::{self, Button, ComboBox, Ui};
use ndms_session::{Command, MidiInputRouting, RecordInput, Stamp, TrackId};
use serde_json::Value;

use super::BrowserTarget;
use crate::{
    Action,
    arrangement::Arrangement,
    editor::articulation,
    freeze,
    record::input_setup::{InputLayout, SharedInputs},
    settings::{Language, Translation},
    song::track_title,
    theme,
};

pub(crate) struct Controls<'a> {
    pub(crate) arrangement: &'a mut Arrangement,
    pub(crate) articulation: &'a mut articulation::Panel,
    pub(crate) actions: &'a mut Vec<Action>,
    pub(crate) freeze: freeze::Availability,
    pub(crate) language: Language,
    pub(crate) can_edit: bool,
    pub(crate) cue_output: crate::mixer::CueOutput,
    pub(crate) input_layout: Option<InputLayout<'a>>,
}

#[derive(Default)]
pub(super) struct State {
    name: Option<NameEdit>,
}

struct NameEdit {
    stamp: Stamp,
    track: TrackId,
    shown: String,
    text: String,
    automatic: bool,
}

impl NameEdit {
    fn changed(&self) -> bool {
        let trimmed = self.text.trim();
        self.text != self.shown && trimmed != self.shown && !(self.automatic && trimmed.is_empty())
    }
}

impl State {
    pub(super) fn finish_name(&mut self, target: &BrowserTarget<'_>) -> Option<Command> {
        let edit = self.name.take()?;
        if target.blocked || edit.stamp != target.session.stamp() || !edit.changed() {
            return None;
        }
        let track = edit.track;
        let name = edit.text.trim();
        Some(if name.is_empty() {
            Command::ResetTrackName { track }
        } else {
            Command::RenameTrack {
                track,
                name: name.to_owned(),
            }
        })
    }

    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        target: &BrowserTarget<'_>,
        controls: Option<Controls<'_>>,
    ) -> Vec<Command> {
        let tr = &Translation::shared(ui.ctx());
        let session = target.session;
        let stamp = session.stamp();
        let manifest = session.document().manifest();
        ui.label(theme::strong(tr.text("Track inspector"), 15.0));
        let mut commands = Vec::new();
        if self.name.as_ref().is_some_and(|edit| {
            target.blocked || edit.stamp != stamp || Some(edit.track) != target.selected_track
        }) {
            commands.extend(self.finish_name(target));
        }
        let Some((track, index)) = target
            .selected_track
            .and_then(|track| session.track_index(track).map(|index| (track, index)))
        else {
            self.name = None;
            if target.master_selected {
                ui.label(track_name(&manifest["master"], tr.text("Master")));
                ui.label(theme::secondary(tr.text(
                    "Every track ends up here. Its devices are in the Devices panel.",
                )));
            } else {
                ui.label(theme::secondary(tr.text("Select a track to inspect it.")));
            }
            return commands;
        };

        let tracks = manifest["tracks"]
            .as_array()
            .expect("selected track has a row");
        let node = &tracks[index];
        let kind = node["type"].as_u64().unwrap_or(0);
        ui.label(theme::secondary(match kind {
            0 => tr.text("Audio track"),
            1 => tr.text("Instrument track"),
            2 => tr.text("Return track"),
            3 => tr.text("Group track"),
            _ => tr.text("Track"),
        }));
        egui::ScrollArea::vertical()
            .id_salt(("browser track", track))
            .show(ui, |ui| {
                let live = crate::mixer::group_link::GroupLinks::live(ui.ctx(), stamp);
                if let Some(links) = &live
                    && let Some(mut armed) = links.armed(track)
                    && ui.checkbox(&mut armed, tr.text("Arm")).changed()
                {
                    commands.extend(links.arm_click(ui, track));
                }
                ui.add_enabled_ui(!target.blocked, |ui| {
                    let edit = self.name.get_or_insert_with(|| {
                        let shown = track_title(node, index);
                        NameEdit {
                            stamp,
                            track,
                            text: shown.clone(),
                            shown,
                            automatic: node["name"].as_str().is_none_or(|s| s.trim().is_empty()),
                        }
                    });
                    let label = ui.label(tr.text("Track name"));
                    let field = theme::text_edit(
                        ui,
                        egui::TextEdit::singleline(&mut edit.text)
                            .id_salt(("browser track name", track))
                            .desired_width(f32::INFINITY),
                    )
                    .labelled_by(label.id);
                    let rename = ui.add_enabled(edit.changed(), Button::new(tr.text("Rename")));
                    if field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Escape))
                    {
                        self.name = None;
                    } else if field.lost_focus() || rename.clicked() {
                        commands.extend(self.finish_name(target));
                    }
                    ui.horizontal_wrapped(|ui| {
                        for (field, label) in [
                            ("mute", tr.text("Mute")),
                            ("solo", tr.text("Solo")),
                            ("armed", tr.text("Arm")),
                        ] {
                            if (field == "solo" && kind == 2)
                                || (field == "armed" && (kind > 1 || live.is_some()))
                            {
                                continue;
                            }
                            let mut value = node[field].as_bool().unwrap_or(false);
                            if !ui.checkbox(&mut value, label).changed() {
                                continue;
                            }
                            if field == "armed" {
                                commands.extend(
                                    crate::mixer::group_link::GroupLinks::read(session)
                                        .arm_click(ui, track),
                                );
                            } else {
                                commands.push(match field {
                                    "mute" => Command::SetMute { track, value },
                                    _ => Command::SetSolo { track, value },
                                });
                            }
                        }
                        let fallback = crate::mixer::CueOutput::Disabled;
                        let cue_output = controls
                            .as_ref()
                            .map_or(&fallback, |controls| &controls.cue_output);
                        if cue_output.show_track_keys(tracks) {
                            let name = track_title(node, index);
                            ui.add_enabled_ui(
                                controls.as_ref().is_none_or(|controls| controls.can_edit),
                                |ui| {
                                    crate::mixer::cue_key(
                                        ui,
                                        [24.0, 24.0],
                                        track,
                                        &name,
                                        node["cue"] == true,
                                        &mut commands,
                                    );
                                },
                            );
                        }
                    });

                    let language = controls
                        .as_ref()
                        .map_or(Language::English, |controls| controls.language);
                    ui.menu_button(tr.text("Track color"), |ui| {
                        let current = node["colorIndex"].as_i64().unwrap_or(-1);
                        if let Some(color_index) =
                            theme::track_palette::pick(ui, language, Some(current))
                        {
                            commands.push(Command::SetTrackColor { track, color_index });
                            ui.close();
                        }
                    });

                    if kind == 0 {
                        audio_input(
                            ui,
                            target,
                            (track, index),
                            tracks,
                            controls.as_ref().and_then(|controls| controls.input_layout),
                            language,
                            &mut commands,
                        );
                    }
                    if kind == 1 {
                        midi_input(ui, target, track, index, tracks, &mut commands);
                    }
                });

                if let Some(controls) = controls {
                    if kind != 2 {
                        ui.add_enabled_ui(controls.can_edit, |ui| {
                            controls.arrangement.track_height_presets(
                                ui,
                                Some(track),
                                controls.language,
                            );
                        });
                    }
                    ui.horizontal_wrapped(|ui| {
                        for &edit in freeze::Edit::entries(session, track) {
                            let blocked = controls.freeze.blocked_for(edit, session, track);
                            let response = edit.control(ui, 1, controls.language, blocked);
                            if crate::workspace_ui::project_focus(ui, response).clicked() {
                                controls.actions.push(Action::TrackFreeze(
                                    stamp,
                                    edit,
                                    vec![track],
                                ));
                            }
                        }
                    });
                    if kind == 1 {
                        ui.add_enabled_ui(controls.can_edit, |ui| {
                            controls
                                .articulation
                                .inspector(ui, session, track, controls.actions);
                        });
                    }
                }
            });
        commands
    }
}

fn track_name<'a>(node: &'a Value, fallback: &'a str) -> &'a str {
    node["name"]
        .as_str()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(fallback)
}

fn audio_input(
    ui: &mut Ui,
    target: &BrowserTarget<'_>,
    (track, index): (TrackId, usize),
    tracks: &[Value],
    layout: Option<InputLayout<'_>>,
    language: Language,
    commands: &mut Vec<Command>,
) {
    if record_input_choices(
        ui,
        target.session,
        (track, index),
        tracks,
        InputList::Inspector(layout),
        language,
        commands,
    ) {
        let mut value = tracks[index]["monitor"].as_bool().unwrap_or(false);
        if ui
            .checkbox(
                &mut value,
                Translation::shared(ui.ctx()).text("Monitor on record"),
            )
            .changed()
        {
            commands.push(Command::SetInputMonitor { track, value });
        }
    }
}

pub(crate) fn record_input_menu(
    ui: &mut Ui,
    session: &ndms_session::ProjectSession,
    target: (TrackId, usize),
    tracks: &[Value],
    language: Language,
    commands: &mut Vec<Command>,
) {
    record_input_choices(
        ui,
        session,
        target,
        tracks,
        InputList::Menu,
        language,
        commands,
    );
}

/// The input of an audio track beside its levels in the header, read as `name`
/// (ArrangementView.cs:3038).
pub(crate) fn record_input_picker(
    ui: &mut Ui,
    session: &ndms_session::ProjectSession,
    target: (TrackId, usize),
    tracks: &[Value],
    name: &str,
    language: Language,
    commands: &mut Vec<Command>,
) {
    record_input_choices(
        ui,
        session,
        target,
        tracks,
        InputList::Header(name),
        language,
        commands,
    );
}

/// Where a track's inputs are listed.
#[derive(Clone, Copy)]
enum InputList<'a> {
    Inspector(Option<InputLayout<'a>>),
    Menu,
    /// In a header, under this name.
    Header(&'a str),
}

fn record_input_choices(
    ui: &mut Ui,
    session: &ndms_session::ProjectSession,
    (track, index): (TrackId, usize),
    tracks: &[Value],
    list: InputList<'_>,
    language: Language,
    commands: &mut Vec<Command>,
) -> bool {
    let tr = &Translation::shared(ui.ctx());
    let menu = egui::containers::menu::is_in_menu(ui);
    let node = &tracks[index];
    let source = node["recordInput"]
        .as_i64()
        .or_else(|| node["recordInput"].is_null().then_some(0));
    let source_track = source
        .filter(|&source| source >= 2)
        .and_then(|source| usize::try_from(source - 2).ok())
        .filter(|&source| source != index)
        .filter(|&source| source < tracks.len());
    let hardware = crate::record::hardware_channels(node).ok();
    let layout = match list {
        InputList::Inspector(layout) => layout,
        InputList::Menu | InputList::Header(_) => None,
    };
    // Menus and headers have no layout of their own. They share the chosen device's.
    let shared = SharedInputs::get(ui.ctx()).filter(|_| layout.is_none());
    let caption = match source {
        Some(0) => layout
            .zip(hardware)
            .map(|(layout, (first, width))| layout.track_caption(first, width, language))
            .or_else(|| {
                let (first, width) = hardware?;
                let shared = shared.as_ref()?;
                if matches!(list, InputList::Header(_)) {
                    Some(shared.layout().short_label(first, width, tr))
                } else {
                    Some(shared.caption(first, width, language))
                }
            })
            .unwrap_or_else(|| tr.text("Hardware channels").into()),
        Some(-1) => tr.text("Master output").into(),
        Some(recorded) if recorded >= 2 => source_track.map_or_else(
            || tr.text("Unavailable track").into(),
            |row| track_title(&tracks[row], row),
        ),
        _ => tr.text("Unavailable input").into(),
    };

    let choices = |ui: &mut Ui| {
        let mut pick = None;
        if let (InputList::Header(_), Some(shared)) = (list, &shared) {
            // Every input alone, then the pairs (ArrangementView.cs:3038-3060, 2934-2949).
            let layout = shared.layout();
            let own = hardware.filter(|_| source == Some(0));
            for (first, width) in layout.choices_with(own) {
                if ui
                    .selectable_label(
                        own == Some((first, width)),
                        layout.short_label(first, width, tr),
                    )
                    .clicked()
                {
                    pick = Some(RecordInput::Hardware {
                        first: first + 1,
                        width,
                    });
                }
            }
        } else if let Some(layout) = layout {
            egui::ScrollArea::vertical()
                .max_height(200.0)
                .show(ui, |ui| {
                    if source == Some(0)
                        && let Some((first, width)) = hardware
                        && !layout.is_standard_choice(first, width)
                    {
                        ui.add_enabled(
                            false,
                            egui::Button::selectable(
                                true,
                                layout.track_caption(first, width, language),
                            ),
                        );
                    }
                    for (first, width) in layout.choices() {
                        if ui
                            .selectable_label(
                                source == Some(0) && hardware == Some((first, width)),
                                layout.label(first, width),
                            )
                            .clicked()
                        {
                            pick = Some(RecordInput::Hardware {
                                first: first + 1,
                                width,
                            });
                        }
                    }
                });
        } else if let Some(shared) = &shared {
            let current = hardware.filter(|_| source == Some(0));
            if let Some((first, width)) = shared_inputs(ui, shared, current, language) {
                pick = Some(RecordInput::Hardware {
                    first: first + 1,
                    width,
                });
            }
        } else if ui
            .selectable_label(source == Some(0), tr.text("Hardware channels"))
            .clicked()
        {
            pick = Some(RecordInput::SavedHardware);
        }
        if ui
            .selectable_label(source == Some(-1), tr.text("Master output"))
            .clicked()
        {
            pick = Some(RecordInput::Master);
        }
        for (row, source_track) in tracks.iter().enumerate().filter(|(row, _)| *row != index) {
            if ui
                .selectable_label(
                    source == Some(row as i64 + 2),
                    track_title(source_track, row),
                )
                .clicked()
                && let Some(source) = session.track_id(row)
            {
                pick = Some(RecordInput::Track { track: source });
            }
        }
        if let Some(input) = pick {
            commands.push(Command::SetTrackRecordInput { track, input });
            if menu {
                ui.close();
            }
        }
    };
    if menu {
        let short = shared.as_ref().zip(hardware.filter(|_| source == Some(0)));
        let caption = match short {
            Some((shared, (first, width))) => shared.layout().short_label(first, width, tr),
            None if source == Some(0) => language.text("Ext").into(),
            None => caption,
        };
        let heading = format!("{} · {caption}", language.text("Record input"));
        ui.menu_button(heading, |ui| {
            egui::ScrollArea::vertical()
                .max_height(200.0)
                .show(ui, choices);
            ui.separator();
            if ui.button(tr.text("Audio I/O setup…")).clicked() {
                SharedInputs::open_setup(ui.ctx());
                ui.close();
            }
        });
    } else if let InputList::Header(name) = list {
        ui.scope(|ui| {
            let spacing = ui.spacing_mut();
            spacing.interact_size.y = 14.0;
            spacing.button_padding.y = 0.0;
            spacing.icon_width = 10.0;
            let response = ComboBox::from_id_salt("header-record-input")
                .width(ui.available_width())
                .truncate()
                .selected_text(egui::RichText::new(&caption).size(10.0))
                .show_ui(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(200.0)
                        .show(ui, choices);
                })
                .response
                .on_hover_text(name);
            ui.ctx()
                .accesskit_node_builder(response.id, |node| node.set_label(name));
        });
    } else {
        ui.label(tr.text("Record input"));
        ComboBox::from_id_salt("browser record input")
            .selected_text(caption)
            .truncate()
            .show_ui(ui, choices);
    }
    source == Some(0) || source_track.is_some()
}

/// Every input that is on, then the pairs. A large interface groups them
/// (RecordInputPick.cs:46, InputPickList.cs:27).
fn shared_inputs(
    ui: &mut Ui,
    shared: &SharedInputs,
    current: Option<(u16, u8)>,
    language: Language,
) -> Option<(u16, u8)> {
    const GROUPED_PAST: usize = 16;
    let tr = Translation::shared(ui.ctx());
    let layout = shared.layout();
    if let Some((first, width)) = current
        && !layout.is_standard_choice(first, width)
    {
        let label = shared.caption(first, width, language);
        ui.add_enabled(false, Button::selectable(true, label));
    }
    let (mono, pairs): (Vec<_>, Vec<_>) = layout.choices().partition(|&(_, width)| width == 1);
    let grouped = mono.len() > GROUPED_PAST;
    let mut pick = None;
    let mut list = |ui: &mut Ui, inputs: &[(u16, u8)]| {
        for &(first, width) in inputs {
            let chosen = current == Some((first, width));
            if ui
                .selectable_label(chosen, layout.label(first, width))
                .clicked()
            {
                pick = Some((first, width));
            }
        }
    };
    for (name, inputs) in [("Mono inputs", &mono), ("Stereo pairs", &pairs)] {
        if grouped && !inputs.is_empty() {
            ui.menu_button(tr.text(name), |ui| {
                egui::ScrollArea::vertical()
                    .max_height(260.0)
                    .show(ui, |ui| list(ui, inputs));
            });
        } else {
            list(ui, inputs);
        }
    }
    pick
}

fn midi_input(
    ui: &mut Ui,
    target: &BrowserTarget<'_>,
    track: TrackId,
    index: usize,
    tracks: &[Value],
    commands: &mut Vec<Command>,
) {
    let tr = &Translation::shared(ui.ctx());
    let node = &tracks[index];
    let mut sources: Vec<_> = if let Some(rows) = node["midiFromTracks"].as_array() {
        rows.iter()
            .filter_map(|row| {
                row.as_u64()
                    .and_then(|row| target.session.track_id(row as usize))
            })
            .collect()
    } else {
        node["midiFrom"]
            .as_u64()
            .and_then(|row| target.session.track_id(row as usize))
            .into_iter()
            .collect()
    };
    let selection = match MidiInputRouting::from_track(node) {
        MidiInputRouting::All(mask) => {
            let channels = crate::mixer::midi_channels(mask);
            tr.format("All inputs · {0}", &[tr.text(&channels)])
        }
        MidiInputRouting::Ports(ports) if ports.is_empty() => tr.text("No input").into(),
        MidiInputRouting::Ports(ports) => {
            let names = crate::midi_monitor::ports::overview(ui.ctx());
            ports
                .iter()
                .map(|port| {
                    let channels = crate::mixer::midi_channels(port.channels);
                    names.input(node, &port.uid, &format!(" · {channels}"))
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
    };
    ui.horizontal(|ui| {
        if ui.small_button(tr.text("Ports and channels…")).clicked() {
            crate::midi_monitor::ports::open(ui.ctx(), target.session, track, node);
        }
        ui.add(egui::Label::new(theme::secondary(&selection)).truncate())
            .on_hover_text(selection);
    });
    ui.horizontal(|ui| {
        ui.label(tr.text("MIDI from"));
        ComboBox::from_id_salt("browser MIDI input")
            .width(ui.available_width())
            .truncate()
            .selected_text(if sources.is_empty() {
                tr.text("None").to_owned()
            } else {
                tr.count("{0} tracks", "{0} track", sources.len())
            })
            .show_ui(ui, |ui| {
                for (row, source) in tracks
                    .iter()
                    .enumerate()
                    .filter(|(row, node)| *row != index && node["type"] == 1)
                {
                    let Some(id) = target.session.track_id(row) else {
                        continue;
                    };
                    let mut selected = sources.contains(&id);
                    if ui
                        .checkbox(&mut selected, track_title(source, row))
                        .changed()
                    {
                        if selected {
                            sources.push(id);
                        } else {
                            sources.retain(|&source| source != id);
                        }
                        commands.push(Command::SetTrackMidiSources {
                            track,
                            sources: sources.clone(),
                        });
                    }
                }
            });
    });
}
