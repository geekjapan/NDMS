// SPDX-License-Identifier: AGPL-3.0-only
// ArrangementView.Automation.ShowPluginParamPicker at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::song::Song;
use egui::containers::menu::{MenuConfig, SubMenuButton};
use ndms_session::{DeviceId, PluginId};

pub(super) struct Card {
    track: TrackId,
    pub(super) device: DeviceId,
    pub(super) plugin: PluginId,
    slot: i64,
    pub(super) title: String,
    pub(super) readings: Vec<HostedFocus>,
}

/// On Linux it also says what the card's Open editor button says, because Learn opens the editor.
const LEARN_HELP: &str = if cfg!(target_os = "linux") {
    concat!(
        "Open the plug-in's editor. The first control you move there within 30 seconds becomes ",
        "this lane's target. This allows the plug-in to access your X11 display for this editor ",
        "session."
    )
} else {
    concat!(
        "Open the plug-in's editor. The first control you move there within 30 seconds becomes ",
        "this lane's target."
    )
};

/// A plug-in whose next touched control becomes its lane's target.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct LearnTarget {
    pub(crate) track: TrackId,
    pub(crate) device: DeviceId,
    pub(crate) plugin: PluginId,
}

pub(super) enum View {
    Follow(HostedFocus),
    Picked(HostedFocus),
}

impl View {
    pub(super) fn resolve<'a>(&'a self, owner: &'a Owner<'_>) -> Option<&'a HostedFocus> {
        match self {
            Self::Follow(focus) => Some(focus),
            Self::Picked(focus) => owner.card?.readings.iter().find(|entry| {
                entry.device == focus.device
                    && entry.plugin == focus.plugin
                    && entry.parameter == focus.parameter
                    && entry.name == focus.name
            }),
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
impl ArrangementLanes {
    pub(crate) fn prepare_card(
        &mut self,
        session: &ProjectSession,
        surface: crate::midi_monitor::hosted::Surface<'_>,
    ) {
        use crate::midi_monitor::hosted::writable;
        use std::collections::HashSet;
        self.card = None;
        let device = surface.device;
        let Some((slot, _)) = crate::devices_editor::parameter_device(
            session,
            device.track,
            device.id,
            device.plugin,
        ) else {
            return;
        };
        if device.generation != session.stamp().generation
            || device.plugin != surface.info.descriptor.id
            || surface.info.instrument != slot.is_none()
            || surface.readings.is_empty()
        {
            return;
        }
        let mut seen = HashSet::new();
        let mut duplicates = HashSet::new();
        let mut readings = vec![];
        for parameter in &surface.info.parameters {
            if !surface.readings.contains_key(&parameter.id) {
                continue;
            }
            if !seen.insert(parameter.id) {
                duplicates.insert(parameter.id);
                continue;
            }
            if writable(parameter)
                && let Some(normalized) = surface.normalized(parameter)
            {
                readings.push(HostedFocus {
                    stamp: session.stamp(),
                    track: device.track,
                    device: device.id,
                    plugin: device.plugin,
                    parameter: parameter.id,
                    name: parameter.name.clone(),
                    normalized,
                });
            }
        }
        readings.retain(|entry| !duplicates.contains(&entry.parameter));
        if !readings.is_empty() {
            self.card = Some(Card {
                track: device.track,
                device: device.id,
                plugin: device.plugin,
                title: surface.info.descriptor.name.clone(),
                slot: slot.map_or(-1, |slot| slot as i64),
                readings,
            });
        }
    }
}

impl ArrangementLanes {
    /// The plug-in that Learn was chosen for in a lane's menu.
    pub(crate) fn take_learn(&mut self) -> Option<LearnTarget> {
        self.rows.values_mut().find_map(|row| row.learn.take())
    }

    /// Remember the control that the plug-in's editor reported. The list of parameters that a
    /// lane may use is known only while the lanes are drawn.
    pub(crate) fn touched(&mut self, target: LearnTarget, parameter: u32) {
        self.touched = Some((target, parameter));
    }

    /// Point the lane of the plug-in at the reported control, as if it was picked from the
    /// list. A control that the list does not offer changes nothing.
    pub(crate) fn apply_touch(
        &mut self,
        session: &ProjectSession,
        song: &Song,
    ) -> Option<LearnTarget> {
        let (target, parameter) = self.touched.take()?;
        let LearnTarget {
            track,
            device,
            plugin,
        } = target;
        let track = (track != TrackId::MASTER).then_some(track);
        let shown = track.and_then(|id| song.track(id));
        // The plug-in may have another slot by now.
        let (_, slot, _) = session
            .hosted_automation_device(device, plugin)
            .filter(|(owner, _, _)| *owner == track && shown.is_some() == track.is_some())?;
        let slot = slot.map_or(-1, |slot| slot as i64);
        let owner = Owner {
            approved: &self.approved,
            card: self.card.as_ref(),
            ..Owner::new(session, shown)
        };
        let key = Address(3, slot, i64::from(parameter));
        let row = self.rows.entry(track).or_default();
        let offered = row.resolve(&owner, key).is_some()
            || owner.card_at(slot).is_some_and(|card| {
                card.device == device && card.readings.iter().any(|f| f.parameter == parameter)
            });
        offered.then(|| {
            row.select(&owner, key);
            target
        })
    }
}

impl Owner<'_> {
    pub(super) fn learn_target(&self, slot: i64) -> Option<LearnTarget> {
        let plugin = self.hosted_plugin(slot)?;
        let device = match (self.id(), usize::try_from(slot)) {
            (Some(track), Ok(slot)) => self.session.device_id(track, DeviceKind::Audio, slot),
            (Some(track), Err(_)) => self.session.device_id(track, DeviceKind::Instrument, 0),
            (None, Ok(slot)) => self.session.master_audio_device_id(slot),
            (None, Err(_)) => None,
        }?;
        Some(LearnTarget {
            track: self.id().unwrap_or(TrackId::MASTER),
            device,
            plugin,
        })
    }

    pub(super) fn card_at(&self, slot: i64) -> Option<&Card> {
        self.card
            .filter(|card| card.track == self.id().unwrap_or(TrackId::MASTER) && card.slot == slot)
    }

    pub(super) fn grant(&self, slot: i64) -> Option<&crate::playback::HostedAutomation> {
        let mut matches = self
            .approved
            .iter()
            .filter(|effect| effect.matches(self.session, self.id(), slot));
        let effect = matches.next()?;
        matches.next().is_none().then_some(effect)
    }

    pub(super) fn accepts(&self, slot: i64, commands: &[Command]) -> bool {
        let Some(effect) = self.grant(slot) else {
            return false;
        };
        let track = self.track.map(|track| track.number - 1);
        self.session
            .preview(self.session.stamp(), commands)
            .is_ok_and(|preview| effect.accepts(&preview, track, slot))
    }
}

pub(super) fn menu<'a>(
    ui: &mut Ui,
    title: String,
    parameters: impl Iterator<Item = (u32, &'a str)>,
    mut option: impl FnMut(&mut Ui, u32, String),
) -> bool {
    let mut learn = false;
    let (response, _) = SubMenuButton::new(&title)
        .config(MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside))
        .ui(ui, |ui| {
            ui.set_width(260.);
            learn = ui
                .button(crate::settings::loc(
                    "Learn (touch a control in the plug-in)",
                ))
                .on_hover_text(LEARN_HELP)
                .clicked();
            if learn {
                ui.close();
            }
            let id = ui.id().with(("hosted-search", &title));
            let frame = ui.ctx().cumulative_frame_nr();
            let mut filter = ui
                .data(|data| data.get_temp::<(u64, String)>(id))
                .filter(|(last, _)| last + 1 >= frame)
                .map(|(_, text)| text)
                .unwrap_or_default();
            let search = ui.add(
                egui::TextEdit::singleline(&mut filter)
                    .hint_text(crate::settings::loc("Filter parameters")),
            );
            ui.ctx()
                .accesskit_node_builder(search.id, |node| node.set_label("Filter parameters"));
            let query = filter.to_lowercase();
            ui.data_mut(|data| data.insert_temp(id, (frame, filter)));
            let matches = parameters
                .filter(|(_, name)| query.is_empty() || name.to_lowercase().contains(&query))
                .collect::<Vec<_>>();
            if matches.is_empty() {
                ui.label(crate::settings::loc("No matching parameters."));
            } else {
                let mut scroll = egui::ScrollArea::vertical().max_height(260.);
                if search.changed() {
                    scroll = scroll.vertical_scroll_offset(0.);
                }
                scroll.show_rows(
                    ui,
                    ui.spacing().interact_size.y,
                    matches.len(),
                    |ui, rows| {
                        for (id, name) in &matches[rows] {
                            option(ui, *id, format!("{name} · {id}"));
                        }
                    },
                );
            }
            if ui.button(crate::settings::loc("Cancel")).clicked() {
                ui.close();
            }
        });
    ui.ctx()
        .accesskit_node_builder(response.id, |node| node.set_label(title));
    learn
}
