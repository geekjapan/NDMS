// SPDX-License-Identifier: AGPL-3.0-only
// Follows Nota AutomationLaneVisibility and ArrangementView at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::settings::loc;
use ndms_session::AutomationTarget;
use std::collections::BTreeSet;

#[derive(Default)]
pub(super) struct Visibility {
    flipped: BTreeSet<Option<TrackId>>,
    explicit: bool,
}

impl Visibility {
    pub(super) fn shows(&self, all: bool, id: Option<TrackId>) -> bool {
        all ^ self.flipped.contains(&id)
    }

    pub(super) fn toggle(&mut self, id: Option<TrackId>) {
        self.explicit = true;
        if !self.flipped.remove(&id) {
            self.flipped.insert(id);
        }
    }
}

pub(crate) fn automation_notice(
    session: &ProjectSession,
    commands: &[Command],
) -> Option<&'static str> {
    if session.move_kept_device_automation() {
        Some(
            "Device automation stayed on the source track. Only volume and pan followed the clips.",
        )
    } else if let [Command::SetAutomationLock { enabled }] = commands {
        Some(if *enabled {
            "Envelopes locked. Clip moves keep automation in place."
        } else {
            "Envelopes follow clips."
        })
    } else {
        None
    }
}

impl Arrangement {
    pub(crate) fn prepare_hosted_automation(
        &mut self,
        session: &ProjectSession,
        playback: &crate::playback::Playback,
        _editor: &crate::devices_editor::DeviceEditor,
    ) {
        self.lanes.approved = playback.hosted_automation(session);
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        if let Some(surface) = _editor.hosted_automation_surface(session)
            && self.hosted_lane_visible(session, surface.device.track)
        {
            self.lanes.prepare_card(session, surface);
        }
    }

    pub(super) fn lock_envelopes(
        &self,
        ui: &mut Ui,
        header: Rect,
        session: &ProjectSession,
        commands: &mut Vec<Command>,
    ) {
        let locked = session.automation_locked();
        let rect = Rect::from_center_size(header.right_center() - vec2(115., 0.), vec2(62., 20.));
        if ui
            .place(rect, Button::new(loc("Lock")).selected(locked))
            .on_hover_text(loc(
                "Lock envelopes to keep automation in place when moving or copying clips",
            ))
            .clicked()
        {
            commands.push(Command::SetAutomationLock { enabled: !locked });
        }
    }

    pub(crate) fn set_automation_mode(&mut self, on: bool) {
        self.automation_mode = on;
        self.automation.flipped.clear();
        self.automation.explicit = true;
        self.sizing.changed = true;
        self.drag = None;
        self.adsr_drag = None;
        self.range_drag = None;
        self.lanes.cancel();
    }

    pub(super) fn master_lane_visible(&self, session: &ProjectSession) -> bool {
        self.automation.shows(self.automation_mode, None)
            || (!self.automation.explicit && self.tempo_lane.showing_tempo(session))
    }

    pub(super) fn toggle_automation_lane(&mut self, id: Option<TrackId>, session: &ProjectSession) {
        // Materialize the default Tempo lane before the first explicit toggle.
        if self.automation.shows(self.automation_mode, None) != self.master_lane_visible(session) {
            self.automation.toggle(None);
        }
        self.automation.toggle(id);
        self.sizing.changed = true;
        self.lanes.cancel();
    }

    pub(super) fn lane_switch(
        &mut self,
        ui: &mut Ui,
        id: Option<TrackId>,
        rect: Rect,
        session: &ProjectSession,
        name: &str,
    ) {
        let shown = if id.is_none() {
            self.master_lane_visible(session)
        } else {
            self.automation.shows(self.automation_mode, id)
        };
        let overridden = session.overridden_automation(id).count();
        let label = if overridden > 0 {
            format!("{name} automation lane · {overridden} overridden")
        } else {
            format!("{name} automation lane")
        };
        let response = ui
            .interact(rect, ui.id().with(("lane-visible", id)), Sense::click())
            .on_hover_text(format!("Show or hide · {label}"));
        let (fill, ink) = if overridden > 0 {
            (themed(if shown { AMBER_WELL } else { WELL }), themed(AMBER))
        } else if shown {
            (themed(AMBER), themed(WELL))
        } else if response.hovered() {
            (themed(SELECTED), themed(INK))
        } else {
            (role_color("TrackOff", themed(WELL)), themed(MUTED))
        };
        ui.painter()
            .rect_filled(rect, radius(RadiusStep::Switch, 3), fill);
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            "A",
            readable(11.),
            ink,
        );
        response
            .widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, true, shown, &label));
        if response.clicked() {
            self.toggle_automation_lane(id, session);
        }
    }

    pub(super) fn restore_lanes(&mut self, song: &Song, indices: Option<&[i64]>) {
        self.automation = Visibility::default();
        self.lanes = Default::default();
        let Some(indices) = indices else { return };
        let shown: BTreeSet<_> = indices.iter().copied().collect();
        self.automation.explicit = true;
        for (index, id) in lane_indices(song) {
            if shown.contains(&index) != self.automation_mode {
                self.automation.flipped.insert(id);
            }
        }
    }

    pub(super) fn saved_lanes(&self, song: &Song) -> Option<Vec<i64>> {
        self.automation.explicit.then(|| {
            lane_indices(song)
                .filter_map(|(index, id)| {
                    self.automation
                        .shows(self.automation_mode, id)
                        .then_some(index)
                })
                .collect()
        })
    }

    pub(crate) fn reveal_automation_control(
        &mut self,
        session: &ProjectSession,
        song: &Song,
        id: Option<TrackId>,
        target: AutomationTarget,
    ) -> bool {
        let track = match id {
            Some(id) => {
                let Some(track) = song.track(id) else {
                    return false;
                };
                Some(track)
            }
            None => None,
        };
        if !self.lanes.follow(session, track, target) {
            return false;
        }
        self.reveal_parameter_lane(session, id);
        true
    }

    fn reveal_parameter_lane(&mut self, session: &ProjectSession, id: Option<TrackId>) {
        if let Some(id) = id {
            if !self.automation.shows(self.automation_mode, Some(id)) {
                self.toggle_automation_lane(Some(id), session);
            }
            self.select(id);
            self.reveal_track = Some(id);
        } else {
            self.select_master();
            self.show_master_parameter();
        }
    }

    fn show_master_parameter(&mut self) {
        if !self.automation.shows(self.automation_mode, None) {
            self.automation.toggle(None);
            self.sizing.changed = true;
        }
        self.tempo_lane.select_parameter();
    }

    pub(crate) fn follow_automation_control(
        &mut self,
        session: &ProjectSession,
        song: &Song,
        target: AutomationTarget,
    ) -> bool {
        match target {
            AutomationTarget::Volume { track } | AutomationTarget::Pan { track } => {
                self.automation.shows(self.automation_mode, Some(track))
                    && song
                        .track(track)
                        .is_some_and(|track| self.lanes.follow(session, Some(track), target))
            }
            AutomationTarget::Device { .. }
            | AutomationTarget::HostedDevice { .. }
            | AutomationTarget::RackCustom { .. } => song.tracks.iter().any(|track| {
                self.automation.shows(self.automation_mode, Some(track.id))
                    && self.lanes.follow(session, Some(track), target)
            }),
            AutomationTarget::MasterPan
            | AutomationTarget::MasterVolume
            | AutomationTarget::MasterDevice { .. }
                if self.master_lane_visible(session)
                    && self.lanes.follow(session, None, target) =>
            {
                self.show_master_parameter();
                true
            }
            _ => false,
        }
    }

    pub(crate) fn reveal_hosted_control(
        &mut self,
        session: &ProjectSession,
        focus: crate::devices_editor::HostedFocus,
    ) -> bool {
        let owner = focus.owner();
        if !self.lanes.follow_hosted(session, focus) {
            return false;
        }
        self.reveal_parameter_lane(session, owner);
        true
    }

    /// Hands Learn from a lane's menu to the plug-in's editor, and a touched control back to the
    /// lane. Returns why Learn cannot start.
    pub(crate) fn follow_learn(
        &mut self,
        ctx: &egui::Context,
        session: &ProjectSession,
        editor: &mut crate::devices_editor::DeviceEditor,
    ) -> Option<&'static str> {
        if let Some((target, parameter)) = editor.poll_lane_learn(ctx) {
            self.lanes.touched(target, parameter);
            ctx.request_repaint();
        }
        let target = self.lanes.take_learn()?;
        ctx.request_repaint();
        editor.learn_lane(session, target).err()
    }

    /// Runs before the lanes are drawn. The touched control becomes the target of its lane.
    pub(super) fn apply_touch(&mut self, session: &ProjectSession, song: &Song) {
        if let Some(target) = self.lanes.apply_touch(session, song)
            && target.track == TrackId::MASTER
        {
            self.show_master_parameter();
        }
    }

    fn hosted_lane_visible(&self, session: &ProjectSession, track: TrackId) -> bool {
        if track == TrackId::MASTER {
            self.master_lane_visible(session)
        } else {
            self.automation.shows(self.automation_mode, Some(track))
        }
    }

    pub(crate) fn follow_hosted_control(
        &mut self,
        session: &ProjectSession,
        focus: crate::devices_editor::HostedFocus,
    ) -> bool {
        let track = focus.track;
        if !self.hosted_lane_visible(session, track) || !self.lanes.follow_hosted(session, focus) {
            return false;
        }
        if track == TrackId::MASTER {
            self.show_master_parameter();
        }
        true
    }

    pub(crate) fn automation_preview(
        &self,
        stamp: Stamp,
    ) -> Option<&crate::editor::AutomationPreview> {
        self.lanes.preview(stamp)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn show_automation_track(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: &Track,
        song: &Song,
        rect: Rect,
        scale: Scale<'_>,
        canonical: Scale<'_>,
        take: Option<&crate::record::live_audio::AudioTake>,
        output: &mut ArrangementInput,
    ) {
        let painter = ui.painter().with_clip_rect(rect);
        for clip in &track.clips {
            let mapping = if matches!(clip.content, ClipContent::Audio { .. }) {
                canonical
            } else {
                scale
            };
            let left = mapping.x(clip.start);
            let right = mapping.x(clip.end);
            if left >= rect.right() || right <= rect.left() {
                continue;
            }
            let area =
                Rect::from_min_max(pos2(left, rect.top() + 2.), pos2(right, rect.bottom() - 2.));
            let color =
                track_color(track.color).gamma_multiply(if clip.active { 0.20 } else { 0.07 });
            painter.rect_filled(area, 2.0, color);
            if area.width() > 20. {
                painter.with_clip_rect(area).text(
                    area.left_bottom() + vec2(4., -2.),
                    Align2::LEFT_BOTTOM,
                    &clip.title,
                    readable(10.),
                    themed(MUTED),
                );
            }
        }
        if let Some(take) = take {
            audio_take::paint(&painter, rect, canonical, &song.tempo, take);
        }
        let grid = self.edit_grid(song);
        let pressed = self.lanes.show(
            ui,
            session,
            Some(track),
            rect,
            scale,
            &grid,
            self.playhead,
            &mut output.commands,
        );
        self.lanes.target_label(
            ui,
            session,
            Some(track),
            rect,
            crate::editor::LaneKind::Parameter,
        );
        if !self.was_playing && pressed.is_some() {
            output.seek = pressed;
        }
    }
}

fn lane_indices(song: &Song) -> impl Iterator<Item = (i64, Option<TrackId>)> + '_ {
    std::iter::once((-1, None)).chain(
        song.tracks
            .iter()
            .enumerate()
            .map(|(index, track)| (index as i64, Some(track.id))),
    )
}

impl crate::Desktop {
    /// Show the lane of each control that hardware moves. Nota begins an automation
    /// write there (ControlApplier.cs:62-69,117,231-254), except for the master fader.
    pub(crate) fn follow_controller(&mut self, commands: &[Command], ctx: &egui::Context) {
        let Some(workspace) = &mut self.workspace else {
            return;
        };
        let (session, song) = (&workspace.session, &workspace.song);
        let view = &mut workspace.arrangement;
        for command in commands {
            let followed = match session.recordable_parameter(command) {
                Some((AutomationTarget::MasterVolume, _)) | None => false,
                Some((target, _)) => view.follow_automation_control(session, song, target),
            };
            if followed {
                ctx.request_repaint();
            }
        }
    }
}
