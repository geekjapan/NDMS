// SPDX-License-Identifier: AGPL-3.0-only
// Per-song assignments follow Nota ControllerOverrides and ControllerService at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{ControllerOverride as Change, ControllerTarget as Target};

use super::*;
use crate::midi_monitor::mapping;
use crate::midi_monitor::mapping::MappingRange;
use ndms_session::{SongMidiMapping, SongMidiTarget};

const TRANSPORT: [(Target, ProfileAction, &str); 6] = [
    (Target::Play, ProfileAction::Play, "Play"),
    (Target::Stop, ProfileAction::Stop, "Stop"),
    (Target::Record, ProfileAction::Record, "Record"),
    (Target::Loop, ProfileAction::Loop, "Loop"),
    (Target::Rewind, ProfileAction::Bar(-1), "Rewind"),
    (Target::Forward, ProfileAction::Bar(1), "Forward"),
];

fn track_target(track: TrackId, parameter: Parameter) -> Option<Target> {
    Some(match parameter {
        Parameter::Gain => Target::Gain(track),
        Parameter::Pan => Target::Pan(track),
        Parameter::Mute => Target::Mute(track),
        Parameter::Solo => Target::Solo(track),
        Parameter::Cue => Target::Cue(track),
        _ => return None,
    })
}

fn mixer(target: Target) -> Option<(TrackId, Parameter)> {
    Some(match target {
        Target::Gain(t) => (t, Parameter::Gain),
        Target::Pan(t) => (t, Parameter::Pan),
        Target::Mute(t) => (t, Parameter::Mute),
        Target::Solo(t) => (t, Parameter::Solo),
        Target::Cue(t) => (t, Parameter::Cue),
        _ => return None,
    })
}

pub(super) fn pickup(
    target: Target,
    session: &ProjectSession,
) -> Option<(crate::midi_monitor::profiles::Target, f64)> {
    use crate::midi_monitor::profiles::Target as Key;
    if target == Target::Master {
        return Some((Key::Master, surface::master(session)));
    }
    let (track, param) = mixer(target)?;
    if !matches!(param, Parameter::Gain | Parameter::Pan) {
        return None;
    }
    Some((
        Key::Track(track, param),
        mapping::current(session, track, param)?,
    ))
}

fn label(target: Target, session: &ProjectSession) -> String {
    if let Some((track, param)) = mixer(target) {
        return format!(
            "{} · {} · {}",
            session.track_index(track).unwrap_or_default() + 1,
            track_name(session, track).unwrap_or_default(),
            param.label()
        );
    }
    match target {
        Target::Master => "Master volume",
        Target::CueLevel => "Cue level",
        _ => TRANSPORT
            .iter()
            .find(|t| t.0 == target)
            .map_or("Transport", |t| t.2),
    }
    .into()
}

fn key(control: Control) -> String {
    let message = if control.kind == Kind::Cc {
        "cc"
    } else {
        "note"
    };
    format!("{message}:{}:{}", control.channel + 1, control.number)
}

#[derive(Default)]
pub(super) struct Song {
    changes: Vec<(Target, Change)>,
    pub(super) learn: bool,
    learned: Vec<SongMidiMapping>,
    picker: Option<Target>,
    allow_transport: bool,
}

impl Song {
    pub(super) fn sync(&mut self, session: Option<&ProjectSession>, changed_project: bool) -> bool {
        self.learned = session
            .into_iter()
            .flat_map(ProjectSession::song_midi_mappings)
            .collect();
        let changes = session
            .map(ProjectSession::controller_overrides)
            .unwrap_or_default();
        if changed_project {
            self.picker = None;
            self.learn = false;
        }
        if changed_project || self.changes != changes {
            self.changes = changes;
            self.allow_transport = false;
            return true;
        }
        false
    }

    pub(super) fn revoke(&mut self) {
        self.allow_transport = false;
    }

    fn unbound(&self, target: Target) -> bool {
        self.changes.contains(&(target, Change::Unbind))
    }

    pub(super) fn track_unbound(&self, track: TrackId, parameter: Parameter) -> bool {
        track_target(track, parameter).is_some_and(|t| self.unbound(t))
    }

    pub(super) fn blocks_action(&self, action: ProfileAction) -> bool {
        TRANSPORT
            .iter()
            .any(|&(target, role, _)| action == role && self.unbound(target))
    }

    pub(super) fn master_unbound(&self) -> bool {
        self.unbound(Target::Master)
    }

    pub(super) fn pin(&self, runtime: &Runtime, control: Control) -> Option<Target> {
        if self.changes.is_empty() {
            return None;
        }
        let active = runtime.active.as_ref()?;
        if !active.pinnable(control) {
            return None;
        }
        let message = key(control);
        self.changes
            .iter()
            .find_map(|(target, change)| match change {
                Change::Pin {
                    profile, control, ..
                } if *profile == active.id && *control == message => Some(*target),
                _ => None,
            })
    }

    pub(super) fn apply_pin(
        &self,
        target: Target,
        signal: Signal,
        was_pressed: bool,
        session: &ProjectSession,
        edits: &mut Edits,
        enabled: bool,
    ) -> Option<ProfileAction> {
        if let Some(&(_, action, _)) = TRANSPORT.iter().find(|row| row.0 == target) {
            return (self.allow_transport && signal.pressed() && !was_pressed).then_some(action);
        }
        if enabled {
            apply(
                SongMidiTarget::Mixer(target),
                None,
                MappingRange::default(),
                signal,
                was_pressed,
                session,
                edits,
            );
        }
        None
    }

    pub(super) fn claims(&self, control: Control) -> bool {
        control
            .launch_source()
            .is_some_and(|source| self.learned.iter().any(|m| m.mapping.source == source))
    }

    pub(super) fn dispatch(
        &self,
        signal: Signal,
        was_pressed: bool,
        session: &ProjectSession,
        edits: &mut Edits,
    ) {
        for row in &self.learned {
            let m = row.mapping;
            if Some(m.source) == signal.control.launch_source() {
                let range = MappingRange {
                    min: m.min,
                    max: m.max,
                    invert: m.invert,
                };
                apply(
                    row.target,
                    row.parameter_id.as_deref(),
                    range,
                    signal,
                    was_pressed,
                    session,
                    edits,
                );
            }
        }
    }
}

fn apply(
    target: SongMidiTarget,
    parameter_id: Option<&str>,
    range: MappingRange,
    signal: Signal,
    was_pressed: bool,
    session: &ProjectSession,
    edits: &mut Edits,
) {
    let target = match target {
        SongMidiTarget::Mixer(Target::Master) => {
            if signal.learnable() {
                edits.master = Some((surface::master(session), range.apply(signal.value)));
            }
            return;
        }
        SongMidiTarget::Mixer(Target::CueLevel) => LearnTarget::CueLevel,
        SongMidiTarget::Mixer(target) => {
            let Some((t, p)) = mixer(target) else {
                return;
            };
            LearnTarget::Fixed(t, p)
        }
        SongMidiTarget::Device {
            device,
            parameter,
            custom,
        } => {
            let Some(target) =
                device::Target::from_song(session, device, parameter, custom, parameter_id)
            else {
                return;
            };
            LearnTarget::Device(target)
        }
    };
    mapping::apply_song(target, range, signal, was_pressed, session, edits);
}

pub(super) fn bind(
    session: &ProjectSession,
    control: Control,
    target: LearnTarget,
) -> Result<Command, &'static str> {
    let source = control
        .launch_source()
        .ok_or("Use a MIDI CC or note to learn into a song.")?;
    let (target, name) = match target {
        LearnTarget::Fixed(track, param) if session.track_index(track).is_some() => (
            SongMidiTarget::Mixer(track_target(track, param).ok_or("Select a mixer control.")?),
            param.label().to_owned(),
        ),
        LearnTarget::Master => (
            SongMidiTarget::Mixer(Target::Master),
            "Master volume".to_owned(),
        ),
        LearnTarget::CueLevel => (
            SongMidiTarget::Mixer(Target::CueLevel),
            "Cue level".to_owned(),
        ),
        LearnTarget::Device(d) => d
            .song_target(session)
            .ok_or("Select an available built-in or Custom device parameter.")?,
        _ => return Err("Select a fixed track, Cue level or a device parameter."),
    };
    Ok(Command::SetSongMidiMapping {
        target,
        mapping: Some(LaunchMapping::new(source)),
        name,
    })
}

impl Controller {
    pub(super) fn song_ui(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        selected: Option<TrackId>,
    ) {
        let learn = ui.add_enabled(
            self.input_connected() && !self.listening_paused,
            egui::Checkbox::new(&mut self.song.learn, "Save MIDI Learn in song"),
        );
        if learn
            .on_hover_text("Save fixed mixer, Cue and built-in or Custom device controls with the song. Use a MIDI CC or note.")
            .changed()
        {
            self.pending = None;
            self.follow_selection = false;
        }
        for (
            i,
            SongMidiMapping {
                target,
                mapping: binding,
                name,
                ..
            },
        ) in self.song.learned.iter().enumerate()
        {
            ui.push_id(("song-midi", i), |ui| {
                ui.horizontal_wrapped(|ui| {
                    let title = match target {
                        SongMidiTarget::Mixer(t) => label(*t, session),
                        SongMidiTarget::Device {
                            device, parameter, ..
                        } => session
                            .song_midi_device(*device)
                            .map(|(t, stage, _)| {
                                format!(
                                    "{} · {stage:?} · {} · {name}",
                                    track_name(session, t).unwrap_or_default(),
                                    parameter.saturating_add(1)
                                )
                            })
                            .unwrap_or_else(|| name.clone()),
                    };
                    let mut m = *binding;
                    ui.label(format!(
                        "Song · {} → {title}",
                        gamepad::source_label(m.source)
                    ));
                    ui.add(
                        egui::DragValue::new(&mut m.min)
                            .range(0.0..=1.0)
                            .speed(0.01)
                            .prefix("Min "),
                    );
                    ui.add(
                        egui::DragValue::new(&mut m.max)
                            .range(0.0..=1.0)
                            .speed(0.01)
                            .prefix("Max "),
                    );
                    ui.checkbox(&mut m.invert, "Invert");
                    let remove = ui
                        .add(quiet_button("Remove"))
                        .on_hover_text(format!("Remove song mapping to {title}"))
                        .clicked();
                    if m != *binding || remove {
                        self.song_mapping_edit = Some((
                            session.stamp(),
                            Command::SetSongMidiMapping {
                                target: *target,
                                mapping: (!remove).then_some(m),
                                name: name.clone(),
                            },
                        ));
                    }
                })
            });
        }
        let mut edit = None;
        ui.collapsing("Song controller assignments", |ui| {
            let mut targets = Vec::new();
            if let Some(track) = selected.filter(|t| session.track_index(*t).is_some()) {
                targets.extend([
                    Target::Gain(track),
                    Target::Pan(track),
                    Target::Mute(track),
                    Target::Solo(track),
                    Target::Cue(track),
                ]);
            }
            targets.extend([Target::Master, Target::CueLevel]);
            targets.extend(TRANSPORT.map(|t| t.0));
            let mut target = self
                .song
                .picker
                .filter(|t| targets.contains(t))
                .unwrap_or(targets[0]);
            egui::ComboBox::from_id_salt("song-controller-target")
                .selected_text(label(target, session))
                .show_ui(ui, |ui| {
                    for t in targets {
                        ui.selectable_value(&mut target, t, label(t, session));
                    }
                });
            self.song.picker = Some(target);
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(!self.song.unbound(target), quiet_button("Unbind"))
                    .clicked()
                {
                    edit = Some((target, Change::Unbind));
                }
                let active = self.profile.active.as_ref().filter(|p| {
                    p.protocol.is_none() && self.input_connected() && !self.listening_paused
                });
                ui.add_enabled_ui(active.is_some(), |ui| {
                    ui.menu_button("Pin to control", |ui| {
                        if let Some(profile) = active {
                            ui.label(&profile.name);
                            egui::ScrollArea::vertical()
                                .max_height(225.0)
                                .show(ui, |ui| {
                                    for control in profile.pinnable_controls() {
                                        if ui.button(control.label()).clicked() {
                                            edit = Some((
                                                target,
                                                Change::Pin {
                                                    profile: profile.id.clone(),
                                                    control: key(control),
                                                    label: control.label(),
                                                },
                                            ));
                                            ui.close();
                                        }
                                    }
                                });
                        }
                    });
                })
                .response
                .on_hover_text(
                    "Connect a generic controller profile to pin an absolute CC or note.",
                );
            });
            if self.song.changes.iter().any(|(t, c)| {
                matches!(c, Change::Pin { .. }) && TRANSPORT.iter().any(|entry| entry.0 == *t)
            }) {
                ui.checkbox(
                    &mut self.song.allow_transport,
                    "Allow pinned transport buttons this session",
                );
            }
            for (i, (t, change)) in self.song.changes.iter().enumerate() {
                let description = match change {
                    Change::Unbind => "Unbound".to_owned(),
                    Change::Pin {
                        profile,
                        control,
                        label,
                    } => format!("Pinned · {profile} · {label} ({control})"),
                    Change::Reset => continue,
                };
                ui.push_id(i, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(format!("{} · {description}", label(*t, session)));
                        if ui.add(quiet_button("Back to default")).clicked() {
                            edit = Some((*t, Change::Reset));
                        }
                    })
                });
            }
        });
        if let Some((target, change)) = edit {
            self.song_mapping_edit = Some((
                session.stamp(),
                Command::SetControllerOverride { target, change },
            ));
        }
    }
}
