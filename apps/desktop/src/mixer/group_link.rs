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

struct ArmTrack {
    root: Option<usize>,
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
                        root,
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
        self.tracks
            .get(&track)
            .and_then(|track| track.root)
            .is_some_and(|root| self.member_counts[&root] > 1)
    }

    pub(crate) fn arm_button(
        &self,
        ui: &mut Ui,
        stamp: Stamp,
        track: TrackId,
        name: &str,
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
                format!("Arm {name}"),
            )
        });
        if project_focus(ui, response).clicked() {
            let modifiers = ui.input(|input| input.modifiers);
            let arm = !target.armed;
            commands.extend(self.tracks.iter().filter_map(|(&id, candidate)| {
                let targeted = id == track
                    || (!modifiers.alt && target.root.is_some() && target.root == candidate.root);
                let value = if targeted {
                    arm
                } else {
                    candidate.armed && (!arm || modifiers.command)
                };
                (candidate.armed != value).then_some(Command::SetArmed { track: id, value })
            }));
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
