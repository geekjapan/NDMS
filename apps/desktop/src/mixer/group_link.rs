// SPDX-License-Identifier: AGPL-3.0-only
// Arm behavior follows Nota TrackArm.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use crate::settings::loc;
use eframe::egui::{Context, Id};
use std::collections::BTreeMap;
use std::sync::Arc;

use eframe::egui::{Label, Ui, WidgetInfo, WidgetType};
use ndms_session::{Command, ProjectSession, Stamp, TrackId};

use crate::arrangement::{accent_key, link_root, state_key};
use crate::song::array;
use crate::theme::{role, secondary};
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
    recording: bool,
}

impl GroupLinks {
    pub(crate) fn read(session: &ProjectSession) -> Self {
        let source = array(&session.document().manifest()["tracks"]);
        let mut member_counts = BTreeMap::new();
        let tracks = source
            .iter()
            .enumerate()
            .filter(|(_, track)| matches!(track["type"].as_u64().unwrap_or(0), 0 | 1 | 3))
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
            recording: false,
        }
    }

    pub(crate) fn publish_recording(
        ctx: &Context,
        current: Option<(&ProjectSession, Option<&BTreeMap<TrackId, bool>>)>,
    ) {
        let live = current.map(|(session, changes)| {
            let mut links = Self::read(session);
            links.recording = true;
            if let Some(changes) = changes {
                for (track, &armed) in changes {
                    if let Some(row) = links.tracks.get_mut(track) {
                        row.armed = armed;
                    }
                }
            }
            (session.stamp(), Arc::new(links))
        });
        let id = Id::new("recording-arm-links");
        ctx.data_mut(|data| {
            if let Some(live) = live {
                data.insert_temp(id, live);
            } else {
                data.remove::<(Stamp, Arc<Self>)>(id);
            }
        });
    }

    pub(crate) fn live(ctx: &Context, stamp: Stamp) -> Option<Arc<Self>> {
        let (current, links) =
            ctx.data(|data| data.get_temp::<(Stamp, Arc<Self>)>(Id::new("recording-arm-links")))?;
        (current == stamp).then_some(links)
    }

    pub(crate) fn armed(&self, track: TrackId) -> Option<bool> {
        self.tracks.get(&track).map(|t| t.armed)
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
                    candidate.armed && (!arm || additive || self.recording)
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
        self.arm_button_sized(ui, stamp, track, label, [22.0, height], commands);
    }

    pub(crate) fn arm_button_sized(
        &self,
        ui: &mut Ui,
        stamp: Stamp,
        track: TrackId,
        label: &str,
        size: [f32; 2],
        commands: &mut Vec<Command>,
    ) {
        let live = Self::live(ui.ctx(), stamp);
        let links = live.as_deref().unwrap_or(self);
        let Some(target) = links.tracks.get(&track) else {
            return;
        };
        let response = ui
            .push_id(("arm", track, stamp.generation, stamp.revision), |ui| {
                // MixerView.cs:1210-1212.
                let ink = role(if target.armed { "RecordInk" } else { "Record" });
                ui.add_sized(size, state_key("●", target.armed, role("Record"), ink))
            })
            .inner
            .on_hover_text(loc(
                "Arm for recording. Alt bypasses the link. Command/Ctrl adds to the armed tracks.",
            ));
        response.widget_info(|| {
            WidgetInfo::selected(
                WidgetType::Checkbox,
                response.enabled(),
                target.armed,
                label,
            )
        });
        if project_focus(ui, response).clicked() {
            commands.extend(links.arm_click(ui, track));
        }
    }
}

pub(crate) fn linked_mark(ui: &mut Ui, name: &str) {
    let response = ui
        .add(Label::new(secondary("🔗")).selectable(false))
        .on_hover_text(loc("Linked track"));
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
    link_button_sized(ui, stamp, track, name, on, [22.0, height])
}

pub(crate) fn link_button_sized(
    ui: &mut Ui,
    stamp: Stamp,
    track: TrackId,
    name: &str,
    on: bool,
    size: [f32; 2],
) -> Option<Command> {
    let response = ui
        .push_id(
            ("group-link", track, stamp.generation, stamp.revision),
            |ui| ui.add_sized(size, accent_key("🔗", on)),
        )
        .inner
        .on_hover_text(loc("Link tracks for arming and Arrangement clip edits."));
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
