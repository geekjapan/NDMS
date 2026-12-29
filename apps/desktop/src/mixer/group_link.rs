// SPDX-License-Identifier: AGPL-3.0-only
// Arm behavior follows Nota TrackArm.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::BTreeMap;

use eframe::egui::{Label, Ui, WidgetInfo, WidgetType};
use ndms_session::{Command, ProjectSession, Stamp, TrackId};

use crate::arrangement::{link_root, state_button};
use crate::song::array;
use crate::theme::{SOLO, WARNING, secondary};
use crate::workspace_ui::project_focus;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ArmSet {
    Track(TrackId),
    Linked(usize),
}

struct ArmTrack {
    set: ArmSet,
    instrument: bool,
    armed: bool,
}

pub(crate) struct GroupLinks {
    tracks: BTreeMap<TrackId, ArmTrack>,
    member_counts: BTreeMap<usize, usize>,
}

impl GroupLinks {
    pub(crate) fn read(session: &ProjectSession) -> Self {
        let source = array(&session.document().manifest()["tracks"]);
        let mut member_counts = BTreeMap::new();
        let tracks = source
            .iter()
            .enumerate()
            .filter(|(_, track)| matches!(track["type"].as_u64().unwrap_or(0), 0 | 1))
            .filter_map(|(index, track)| {
                let id = session.track_id(index)?;
                let root = link_root(source, index);
                if let Some(root) = root {
                    *member_counts.entry(root).or_insert(0) += 1;
                }
                Some((
                    id,
                    ArmTrack {
                        set: root.map_or(ArmSet::Track(id), ArmSet::Linked),
                        instrument: track["type"] == 1,
                        armed: track["armed"] == true,
                    },
                ))
            })
            .collect();
        Self {
            tracks,
            member_counts,
        }
    }

    pub(crate) fn linked(&self, track: TrackId) -> bool {
        self.tracks.get(&track).is_some_and(
            |track| matches!(track.set, ArmSet::Linked(root) if self.member_counts[&root] > 1),
        )
    }

    pub(crate) fn follow_selection(&self, track: TrackId) -> Vec<Command> {
        let Some(target) = self.tracks.get(&track) else {
            return Vec::new();
        };
        if !target.instrument || target.armed {
            return Vec::new();
        }
        let mut previous = None;
        for candidate in self
            .tracks
            .values()
            .filter(|candidate| candidate.armed && candidate.set != target.set)
        {
            if !candidate.instrument || previous.is_some_and(|set| set != candidate.set) {
                return Vec::new();
            }
            previous = Some(candidate.set);
        }
        self.arm_commands(track, target, true, false, true)
    }

    fn arm_commands(
        &self,
        track: TrackId,
        target: &ArmTrack,
        arm: bool,
        additive: bool,
        linked: bool,
    ) -> Vec<Command> {
        self.tracks
            .iter()
            .filter_map(|(&id, candidate)| {
                let targeted = id == track || linked && target.set == candidate.set;
                let value = if targeted {
                    arm
                } else {
                    candidate.armed && (!arm || additive)
                };
                (candidate.armed != value).then_some(Command::SetArmed { track: id, value })
            })
            .collect()
    }

    pub(crate) fn arm_click(&self, ui: &Ui, track: TrackId) -> Vec<Command> {
        let Some(target) = self.tracks.get(&track) else {
            return Vec::new();
        };
        let modifiers = ui.input(|input| input.modifiers);
        self.arm_commands(
            track,
            target,
            !target.armed,
            modifiers.command,
            !modifiers.alt,
        )
    }

    pub(crate) fn arm_button(
        &self,
        ui: &mut Ui,
        stamp: Stamp,
        track: TrackId,
        label: &str,
        height: f32,
        commands: &mut Vec<Command>,
    ) {
        let Some(target) = self.tracks.get(&track) else {
            return;
        };
        let response = ui
            .push_id(("arm", track, stamp.generation, stamp.revision), |ui| {
                ui.add_sized([22.0, height], state_button("●", target.armed, WARNING))
            })
            .inner
            .on_hover_text(
                "Arm for recording. Alt bypasses the link. Command/Ctrl adds to the armed tracks.",
            );
        response.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::Checkbox,
                response.enabled(),
                target.armed,
                label,
            )
        });
        if project_focus(ui, response).clicked() {
            commands.extend(self.arm_click(ui, track));
        }
    }
}

pub(crate) fn linked_mark(ui: &mut Ui, name: &str) {
    let response = ui
        .add(Label::new(secondary("🔗")).selectable(false))
        .on_hover_text("Linked track");
    response.widget_info(|| {
        WidgetInfo::labeled(WidgetType::Label, true, format!("Linked track {name}"))
    });
}

pub(crate) fn link_button(
    ui: &mut Ui,
    stamp: Stamp,
    track: TrackId,
    name: &str,
    on: bool,
    height: f32,
) -> Option<Command> {
    let response = ui
        .push_id(
            ("group-link", track, stamp.generation, stamp.revision),
            |ui| ui.add_sized([22.0, height], state_button("🔗", on, SOLO)),
        )
        .inner
        .on_hover_text("Link tracks for arming and Arrangement clip edits.");
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::Checkbox,
            response.enabled(),
            on,
            format!("Link tracks in {name}"),
        )
    });
    project_focus(ui, response)
        .clicked()
        .then_some(Command::SetGroupLink { track, on: !on })
}
