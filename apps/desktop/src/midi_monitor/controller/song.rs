// SPDX-License-Identifier: AGPL-3.0-only
// Per-song assignments follow Nota ControllerOverrides and ControllerService at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_session::{ControllerOverride as Change, ControllerTarget as Target};

use super::*;
use crate::midi_monitor::mapping;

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
    picker: Option<Target>,
    allow_transport: bool,
}

impl Song {
    pub(super) fn sync(&mut self, session: Option<&ProjectSession>, changed_project: bool) -> bool {
        let changes = session
            .map(ProjectSession::controller_overrides)
            .unwrap_or_default();
        if changed_project {
            self.picker = None;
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
        if !enabled || !signal.learnable() {
            return None;
        }
        if let Some((track, param)) = mixer(target) {
            mapping::apply_song_track(track, param, signal, was_pressed, session, edits);
        } else if target == Target::Master {
            let current = surface::master(session);
            edits.master = Some((current, signal.value));
        } else if target == Target::CueLevel {
            edits.cue_level = Some((mapping::cue_level(session), signal.value));
        }
        None
    }
}

impl Controller {
    pub(super) fn song_ui(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        selected: Option<TrackId>,
    ) {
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
