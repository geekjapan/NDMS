// SPDX-License-Identifier: AGPL-3.0-only
// Selection gestures follow Nota's DeviceSelection.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use std::{collections::HashSet, sync::Weak};

use ndms_project::ProjectDocument;

use eframe::egui::{self, Button, Modifiers, Ui};
use ndms_racks::{grouping, links::LinkOwner};
use ndms_session::{
    Command, DeviceClipboardDestination, DeviceId, DeviceKind, DeviceSnapshot, ProjectSession,
    Stamp, TrackId,
};

use super::{
    Card, CardLayout, Chain, DeviceEditor, card_name,
    clipboard::{self, Action},
    is_plugin, kind, rack_kind, stage_values, track_name,
    transfer::{DeviceDrag, HeaderDrag, effect_transfer_commands},
};
use crate::theme::menu;

#[derive(Default)]
pub(super) struct ChainSelection {
    owner: Option<(u64, TrackId)>,
    members: Vec<DeviceId>,
    anchor: Option<DeviceId>,
    pending: Option<PendingSelection>,
    group_shortcut: Option<(u64, egui::Id, bool)>,
    seen: Option<Stamp>,
    history: Vec<(Weak<ProjectDocument>, Vec<DeviceId>)>,
}

// Preview creates different IDs from the committed edit. Resolve the new cards after commit.
struct PendingSelection {
    stamp: Stamp,
    track: TrackId,
    previous: HashSet<DeviceId>,
    document: Weak<ProjectDocument>,
    selection: Vec<DeviceId>,
    edit: SelectionEdit,
}

enum SelectionEdit {
    Group(Vec<(DeviceKind, Option<i32>, DeviceId)>),
    Ungroup(DeviceId, egui::Context, String),
    Insert(usize),
    Cut(Vec<DeviceId>),
}

impl DeviceEditor {
    fn follow_edit(&mut self, chain: Chain<'_>, edit: SelectionEdit) {
        let cards = chain_cards(chain);
        self.selection.pending = Some(PendingSelection {
            stamp: chain.session.stamp(),
            track: chain.track,
            previous: cards.iter().map(|card| card.id).collect(),
            document: chain.session.document_identity(),
            selection: cards
                .iter()
                .filter(|card| self.is_selected(card.id))
                .map(|card| card.id)
                .collect(),
            edit,
        });
    }

    pub(super) fn resolve_selection(&mut self, session: &ProjectSession) {
        let stamp = session.stamp();
        if self.selection.seen.replace(stamp) == Some(stamp) {
            return;
        }
        self.selection
            .history
            .retain(|(doc, _)| doc.strong_count() > 0);
        let current = session.document_identity();
        let Some(pending) = self.selection.pending.take() else {
            if let Some((_, ids)) = self
                .selection
                .history
                .iter()
                .rev()
                .find(|(doc, _)| doc.ptr_eq(&current))
            {
                self.show_selection(ids.clone());
            }
            return;
        };
        if stamp.generation != pending.stamp.generation
            || stamp.revision != pending.stamp.revision + 1
        {
            return;
        }
        let Some(index) = session.track_index(pending.track) else {
            return;
        };
        let node = &session.document().manifest()["tracks"][index];
        let cards = track_cards(session, pending.track, node);
        let added: Vec<_> = cards
            .iter()
            .filter(|card| !pending.previous.contains(&card.id))
            .copied()
            .collect();
        let removed = |id| !cards.iter().any(|card| card.id == id);
        match pending.edit {
            SelectionEdit::Group(original)
                if added.len() == 1
                    && rack_kind(added[0]).is_some()
                    && original.iter().all(|(_, _, id)| removed(*id)) =>
            {
                self.compare.wrap(added[0].id, original);
            }
            SelectionEdit::Ungroup(id, ctx, notice) if removed(id) => {
                self.compare.unwrap_cards(id, &added);
                clipboard::report_ungroup(&ctx, stamp, notice);
            }
            SelectionEdit::Insert(count) if added.len() == count => {}
            SelectionEdit::Cut(ids) if added.is_empty() && ids.iter().copied().all(removed) => {}
            _ => return,
        }
        if self.selection.owner == Some((stamp.generation, pending.track)) {
            let ids: Vec<_> = added.iter().map(|card| card.id).collect();
            self.selection
                .history
                .retain(|(doc, _)| !doc.ptr_eq(&pending.document));
            self.selection
                .history
                .push((pending.document, pending.selection));
            self.selection.history.push((current, ids.clone()));
            self.show_selection(ids);
        }
    }

    fn show_selection(&mut self, ids: Vec<DeviceId>) {
        self.select_one(ids.first().copied());
        self.selection.members = ids;
        self.reveal = self.selected;
    }

    pub(crate) fn selected_for_script(&self, workspace: &crate::Workspace) -> Option<DeviceId> {
        let track = workspace.selected_track()?;
        let session = &workspace.session;
        if self.selection.owner != Some((session.stamp().generation, track)) {
            return None;
        }
        let selected = self.selected?;
        if session.device_id(track, DeviceKind::Instrument, 0) == Some(selected)
            && session
                .plugin_id(selected)
                .is_ok_and(|plugin| plugin.is_some())
        {
            return Some(selected);
        }
        let row = session.track_index(track)?;
        let chain = crate::song::array(&session.document().manifest()["tracks"][row]["devices"]);
        (0..chain.len()).find_map(|slot| {
            session
                .device_id_at_track_index(row, DeviceKind::Audio, slot)
                .filter(|&id| id == selected)
        })
    }

    pub(crate) fn palette_anchor(
        &self,
        session: &ProjectSession,
        track: TrackId,
    ) -> Option<DeviceId> {
        (self.selection.owner == Some((session.stamp().generation, track)))
            .then_some(self.selected)
            .flatten()
    }

    pub(crate) fn select_palette_device(&mut self, stamp: Stamp, track: TrackId, device: DeviceId) {
        self.track_selection(Some((stamp.generation, track)));
        self.select_one(Some(device));
        self.reveal = Some(device);
    }

    pub(super) fn track_selection(&mut self, owner: Option<(u64, TrackId)>) {
        if self.selection.owner.is_some() && self.selection.owner != owner {
            self.selection.history.clear();
            self.select_one(None);
            self.last_header_click = None;
        }
        self.selection.owner = owner;
    }

    pub(super) fn select_one(&mut self, device: Option<DeviceId>) {
        self.selected = device;
        self.selection.members.clear();
        self.selection.anchor = device;
    }

    pub(super) fn is_selected(&self, device: DeviceId) -> bool {
        self.selected == Some(device) || self.selection.members.contains(&device)
    }

    pub(super) fn select_card(&mut self, device: DeviceId, chain: Chain<'_>, modifiers: Modifiers) {
        let cards = chain_cards(chain);
        if modifiers.shift {
            let anchor = self.selection.anchor.or(self.selected);
            if let Some(first) = cards.iter().position(|card| Some(card.id) == anchor)
                && let Some(last) = cards.iter().position(|card| card.id == device)
            {
                self.selection.members = cards[first.min(last)..=first.max(last)]
                    .iter()
                    .map(|card| card.id)
                    .collect();
                self.selected = Some(device);
                return;
            }
        } else if modifiers.command || modifiers.ctrl {
            let was_selected = self.is_selected(device);
            self.selection.members = cards
                .iter()
                .filter(|card| {
                    if card.id == device {
                        !was_selected
                    } else {
                        self.is_selected(card.id)
                    }
                })
                .map(|card| card.id)
                .collect();
            self.selection.anchor = Some(device);
            self.selected = if was_selected {
                self.selection.members.last().copied()
            } else {
                Some(device)
            };
            return;
        }
        self.select_one(Some(device));
    }

    pub(crate) fn show_master_chain(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        language: crate::settings::Language,
        commands: &mut Vec<Command>,
    ) {
        if self.detached_target().is_some() {
            self.show_dock(ui, session, None, language, commands);
            return;
        }
        self.track_selection(Some((session.stamp().generation, TrackId::MASTER)));
        self.cancel_instrument_transfer();
        self.refresh(session, Some(TrackId::MASTER));
        let manifest = session.document().manifest();
        let node = &manifest["master"];
        let chain = Chain {
            session,
            track: TrackId::MASTER,
            tracks: crate::song::array(&manifest["tracks"]),
            node,
            len: stage_values(node, DeviceKind::Audio).len(),
            language,
        };
        ui.label(crate::theme::strong("Master · Audio Effects", 15.0));
        ui.separator();
        egui::ScrollArea::vertical()
            .id_salt("master-device-chain")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let cards = chain_cards(chain);
                if cards.is_empty() {
                    ui.label(crate::theme::secondary("No audio effects"));
                }
                for &card in &cards {
                    ui.push_id(card.id, |ui| {
                        let name = card_name(card);
                        let title = ui
                            .add(
                                Button::new(crate::theme::strong(&name, 13.0))
                                    .selected(self.is_selected(card.id))
                                    .sense(egui::Sense::click_and_drag())
                                    .min_size(egui::vec2(ui.available_width(), 22.0))
                                    .truncate(),
                            )
                            .on_hover_text(name);
                        if title.clicked() {
                            self.select_card(card.id, chain, ui.input(|input| input.modifiers));
                        } else if title.secondary_clicked() && !self.is_selected(card.id) {
                            self.select_one(Some(card.id));
                        }
                        self.header_drag(ui, &title, card, chain, commands);
                        title.context_menu(|ui| {
                            let selected: Vec<_> = cards
                                .iter()
                                .copied()
                                .filter(|card| self.is_selected(card.id))
                                .collect();
                            move_to_track_menu(ui, chain, &selected, commands);
                        });
                        #[cfg(any(
                            target_os = "macos",
                            all(
                                any(windows, target_os = "linux"),
                                any(target_arch = "x86_64", target_arch = "aarch64")
                            )
                        ))]
                        if self.selected == Some(card.id) {
                            self.plugins.show_master_parameters(ui, session, card);
                        }
                        if self.is_selected(card.id) && kind(card) == Some(4) && !is_plugin(card) {
                            let observer = self
                                .device_meters
                                .as_ref()
                                .and_then(|m| m.effect(session, chain.track, card.slot))
                                .map(|(_, observer)| observer);
                            if let Some(gain) =
                                super::effect_panel::master_gain_match(ui, card, observer)
                            {
                                self.effect_request = Some(super::EffectTarget {
                                    stamp: session.stamp(),
                                    track: chain.track,
                                    device: card.id,
                                    slot: card.slot,
                                    request: super::EffectRequest::MasterUtilityGain(gain),
                                });
                            }
                        }
                        if self.selected == Some(card.id) && rack_kind(card).is_some() {
                            let _text = crate::theme::device_card_text(ui);
                            self.card_body(ui, card, chain, commands, CardLayout::default());
                        }
                    });
                }
            });
        if ui.is_enabled() {
            self.racks
                .show_confirmation(ui.ctx(), session, TrackId::MASTER, commands);
        }
    }

    pub(super) fn header_drag(
        &self,
        ui: &Ui,
        title: &egui::Response,
        card: Card<'_>,
        chain: Chain<'_>,
        commands: &mut Vec<Command>,
    ) {
        if !title.enabled()
            || self.racks.has_confirmation()
            || self.instrument_transfer.is_some()
            || ui.input(HeaderDrag::input_interrupted)
        {
            return;
        }
        let stamp = chain.session.stamp();
        if title.drag_started_by(egui::PointerButton::Primary) {
            let selected = if self.is_selected(card.id) {
                chain_cards(chain)
                    .into_iter()
                    .filter(|member| self.is_selected(member.id))
                    .collect()
            } else {
                vec![card]
            };
            title.dnd_set_drag_payload(DeviceDrag::new(
                title.id,
                stamp,
                chain.track,
                card.stage,
                &selected,
            ));
        }
        if card.stage == DeviceKind::Instrument {
            return;
        }
        let Some(drag) = egui::DragAndDrop::payload::<DeviceDrag>(ui.ctx()) else {
            return;
        };
        if drag.stamp != stamp || drag.track != chain.track || drag.stage != card.stage {
            return;
        }
        let Some((pointer, release)) = drag.header.pointer_in(ui, title.interact_rect) else {
            return;
        };
        if release.is_none() && !title.contains_pointer() {
            return;
        }
        let after = pointer.y > title.rect.center().y;
        let y = if after {
            title.rect.bottom()
        } else {
            title.rect.top()
        };
        ui.painter().hline(
            title.rect.x_range(),
            y,
            egui::Stroke::new(2.0, ui.visuals().selection.stroke.color),
        );

        if release.is_some() {
            egui::DragAndDrop::clear_payload(ui.ctx());
            let cards = chain_cards(chain);
            let mut current: Vec<_> = cards
                .iter()
                .filter(|candidate| candidate.stage == card.stage)
                .copied()
                .collect();
            let (moved, mut remaining): (Vec<_>, Vec<_>) = current
                .iter()
                .copied()
                .partition(|candidate| drag.members.contains(&candidate.id));
            let gap = card.slot + usize::from(after);
            let at = gap
                - moved
                    .iter()
                    .filter(|candidate| candidate.slot < gap)
                    .count();
            remaining.splice(at..at, moved);
            for (index, candidate) in remaining.into_iter().enumerate() {
                if current[index].id != candidate.id {
                    let old = current
                        .iter()
                        .position(|card| card.id == candidate.id)
                        .expect("reordered device");
                    let item = current.remove(old);
                    current.insert(index, item);
                    let device = candidate.id;
                    commands.push(if chain.track == TrackId::MASTER {
                        Command::MoveMasterDeviceCard { device, index }
                    } else {
                        Command::MoveDevice { device, index }
                    });
                }
            }
        }
    }

    // The shell consumes track grouping before drawing the device cards. Route
    // the configured shortcut back to the same focused header for this frame.
    pub(crate) fn capture_group_shortcut(
        &mut self,
        ctx: &egui::Context,
        settings: &crate::settings::Preferences,
    ) {
        use crate::settings::Shortcut::{GroupDevices, UngroupDevices};
        let Some(focus) = ctx.memory(|memory| memory.focused()) else {
            return;
        };
        let ungroup = ctx.input_mut(|input| {
            if !input.focused || input.events.contains(&egui::Event::WindowFocused(false)) {
                return None;
            }
            let ungroup = settings.consume(input, UngroupDevices);
            (ungroup || settings.consume(input, GroupDevices)).then_some(ungroup)
        });
        self.selection.group_shortcut =
            ungroup.map(|value| (ctx.cumulative_frame_nr(), focus, value));
    }

    fn group_cards(
        &mut self,
        ui: &Ui,
        chain: Chain<'_>,
        selected: &[Card<'_>],
        commands: &mut Vec<Command>,
        group: Command,
    ) {
        let devices = match selected {
            [card] => card_name(*card),
            _ => format!("{} devices", selected.len()),
        };
        let has = |stage| selected.iter().any(|member| member.stage == stage);
        let rack = if has(DeviceKind::Instrument) {
            "an Instrument Rack"
        } else if has(DeviceKind::Midi) {
            "a MIDI Effect Rack"
        } else {
            "an Audio Effect Rack"
        };
        let mut notice = format!("Put {devices} in {rack}.");
        if selected
            .iter()
            .any(|member| member.value["builtinKind"] == 28)
        {
            notice.push_str(
                " Custom effects start bypassed. Review and approve each effect in its rack, then clear Bypass device.",
            );
        }
        if clipboard::apply(ui, chain.session, commands, vec![group], Some(&notice)) {
            self.follow_edit(
                chain,
                SelectionEdit::Group(
                    selected
                        .iter()
                        .map(|card| (card.stage, kind(*card), card.id))
                        .collect(),
                ),
            );
        }
    }

    fn ungroup_card(
        &mut self,
        ui: &Ui,
        chain: Chain<'_>,
        commands: &mut Vec<Command>,
        rack: DeviceId,
    ) {
        let result = match chain.session.preview_ungroup_device_card(rack) {
            Ok(result) => result,
            Err(error) => {
                clipboard::report(ui, chain.session.stamp(), Some(error.to_string()));
                return;
            }
        };
        let count = result.restored;
        let noun = if count == 1 { "device" } else { "devices" };
        let removed = match (result.macros_dropped, result.chain_mix_dropped) {
            (true, true) => " Removed macro mappings and chain settings.",
            (true, false) => " Removed macro mappings.",
            (false, true) => " Removed chain settings.",
            (false, false) => "",
        };
        let notice = format!("Ungrouped {count} {noun}.{removed}");
        commands.push(Command::UngroupDeviceCard { rack });
        self.follow_edit(
            chain,
            SelectionEdit::Ungroup(rack, ui.ctx().clone(), notice),
        );
    }

    pub(super) fn header_keys(
        &mut self,
        ui: &Ui,
        title: &egui::Response,
        chain: Chain<'_>,
        commands: &mut Vec<Command>,
    ) {
        if !title.enabled()
            || !title.has_focus()
            || self.racks.has_confirmation()
            || egui::Popup::is_any_open(&title.ctx)
        {
            return;
        }
        if title
            .ctx
            .input_mut(|input| input.consume_key(Modifiers::NONE, egui::Key::Escape))
        {
            self.select_one(None);
            self.last_header_click = None;
        }
        if let Some((frame, focus, ungroup)) = self.selection.group_shortcut.take()
            && frame == ui.ctx().cumulative_frame_nr()
            && focus == title.id
        {
            let selected: Vec<_> = chain_cards(chain)
                .into_iter()
                .filter(|card| self.is_selected(card.id))
                .collect();
            if ungroup {
                if let [rack] = selected.as_slice()
                    && rack_kind(*rack).is_some()
                {
                    self.ungroup_card(ui, chain, commands, rack.id);
                } else {
                    let reason = "Select a rack to take its devices out.".to_owned();
                    clipboard::report(ui, chain.session.stamp(), Some(reason));
                }
            } else {
                match group_selection(&selected, chain) {
                    Ok(group) => self.group_cards(ui, chain, &selected, commands, group),
                    Err(reason) => {
                        clipboard::report(ui, chain.session.stamp(), Some(reason.into()));
                    }
                }
            }
            return;
        }
        if let Some(action) = clipboard::key(ui, title) {
            let selected: Vec<_> = chain_cards(chain)
                .into_iter()
                .filter(|card| self.is_selected(card.id))
                .collect();
            self.clipboard_action(ui, chain, &selected, commands, action);
        }
    }

    pub(super) fn stage_clipboard(
        &mut self,
        ui: &Ui,
        response: &egui::Response,
        chain: Chain<'_>,
        commands: &mut Vec<Command>,
    ) {
        if response.clicked() || response.secondary_clicked() {
            response.request_focus();
            self.select_one(None);
        }
        let snapshots = clipboard::get(ui.ctx(), chain.session.stamp());
        let can_paste = snapshots
            .iter()
            .any(|clip| takes_snapshot(chain, &[], &snapshots, clip));
        let mut paste = matches!(clipboard::key(ui, response), Some(Action::Paste));
        response.context_menu(|ui| {
            paste |= ui.add_enabled(can_paste, Button::new("Paste")).clicked();
            if paste {
                ui.close();
            }
        });
        if paste {
            self.clipboard_action(ui, chain, &[], commands, Action::Paste);
        }
    }

    fn clipboard_action(
        &mut self,
        ui: &Ui,
        chain: Chain<'_>,
        selected: &[Card<'_>],
        commands: &mut Vec<Command>,
        action: Action,
    ) {
        let stamp = chain.session.stamp();
        let snapshots = match action {
            Action::Delete => {
                self.remove_cards(chain, selected, commands);
                return;
            }
            Action::Paste => clipboard::get(ui.ctx(), stamp),
            Action::Copy | Action::Cut | Action::Duplicate => {
                let devices = selected.iter().filter(|card| {
                    action != Action::Duplicate || card.stage != DeviceKind::Instrument
                });
                let captured = chain
                    .session
                    .snapshot_track_devices(devices.map(|card| card.id));
                let snapshots = match captured {
                    Ok(snapshots) if !snapshots.is_empty() => snapshots,
                    Ok(_) => return,
                    Err(error) => {
                        clipboard::report(ui, stamp, Some(error.to_string()));
                        return;
                    }
                };
                if action == Action::Copy {
                    clipboard::set(ui.ctx(), stamp, snapshots);
                    clipboard::report(ui, stamp, None);
                    return;
                }
                if action == Action::Cut {
                    let removes = selected
                        .iter()
                        .map(|card| Command::RemoveDevice { device: card.id })
                        .collect();
                    if clipboard::apply(ui, chain.session, commands, removes, None) {
                        clipboard::set(ui.ctx(), stamp, snapshots);
                        self.follow_edit(
                            chain,
                            SelectionEdit::Cut(selected.iter().map(|card| card.id).collect()),
                        );
                    }
                    return;
                }
                snapshots
            }
        };
        let mut batch = Vec::new();
        let mut drops_cc = false;
        for stage in [DeviceKind::Midi, DeviceKind::Instrument, DeviceKind::Audio] {
            let at = if stage == DeviceKind::Instrument {
                0
            } else {
                selected
                    .iter()
                    .filter(|card| card.stage == stage)
                    .map(|card| card.slot + 1)
                    .max()
                    .unwrap_or_else(|| stage_values(chain.node, stage).len())
            };
            let mut runs = selected
                .chunk_by(|a, b| a.stage == b.stage && a.slot + 1 == b.slot)
                .filter(|run| run[0].stage == stage)
                .flat_map(|run| std::iter::repeat_n(run[0].slot + run.len(), run.len()));
            for (index, snapshot) in snapshots
                .iter()
                .filter(|clip| {
                    clip.kind() == stage && takes_snapshot(chain, selected, &snapshots, clip)
                })
                .enumerate()
            {
                drops_cc |= snapshot.has_midi_route();
                let at = if action == Action::Duplicate {
                    runs.next().expect("one snapshot per selected effect")
                } else {
                    at
                };
                batch.push(Command::PasteDeviceClipboard {
                    destination: DeviceClipboardDestination::Track {
                        track: chain.track,
                        index: at + index,
                    },
                    snapshot: snapshot.clone(),
                });
            }
        }
        let skipped = snapshots.len() - batch.len();
        let notice = clipboard::paste_notice(skipped, drops_cc);
        if batch.is_empty() && skipped > 0 {
            clipboard::report(
                ui,
                stamp,
                Some("This track cannot take the copied devices.".into()),
            );
            return;
        }
        let inserted = batch.len();
        if clipboard::apply(ui, chain.session, commands, batch, notice.as_deref()) {
            self.follow_edit(chain, SelectionEdit::Insert(inserted));
        }
    }

    pub(super) fn bypass_checkbox(
        &self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        name: &str,
        commands: &mut Vec<Command>,
    ) {
        let mut bypassed = bypassed(card);
        let response = ui
            .add_enabled(
                self.can_bypass(card, chain, !bypassed),
                egui::Checkbox::new(&mut bypassed, "Bypass"),
            )
            .on_hover_text(format!("Bypass {name}"))
            .on_disabled_hover_text("Plug-in playback requires explicit activation.");
        response.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::Checkbox,
                response.enabled(),
                bypassed,
                format!("Bypass {name}"),
            )
        });
        if response.changed() {
            commands.push(Command::SetDeviceBypass {
                device: card.id,
                bypassed,
            });
        }
    }

    fn can_bypass(&self, card: Card<'_>, chain: Chain<'_>, bypass: bool) -> bool {
        if bypass || !bypassed(card) || !is_plugin(card) {
            return true;
        }
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        return self.plugins.processing_allowed(chain.session, card);
        #[cfg(not(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        )))]
        {
            let _ = chain;
            false
        }
    }

    pub(super) fn begin_instrument_transfer(
        &mut self,
        card: Card<'_>,
        chain: Chain<'_>,
        copy: bool,
    ) {
        let selection: Vec<_> = if copy || !self.is_selected(card.id) {
            vec![card]
        } else {
            chain_cards(chain)
                .into_iter()
                .filter(|member| self.is_selected(member.id))
                .collect()
        };
        self.instrument_transfer = Some(super::transfer::InstrumentTransfer::new(
            card,
            &selection,
            chain.session,
            chain.track,
            copy,
            None,
        ));
    }

    pub(super) fn selection_menu(
        &mut self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        commands: &mut Vec<Command>,
        single_device: impl FnOnce(&mut Self, &mut Ui),
    ) {
        let cards = chain_cards(chain);
        let selected: Vec<_> = cards
            .iter()
            .copied()
            .filter(|member| self.is_selected(member.id))
            .collect();
        let multiple = selected.len() > 1;
        let copyable =
            |card: &Card<'_>| DeviceSnapshot::supports_track_device(card.stage, card.value);
        let can_copy = !selected.is_empty() && selected.iter().all(copyable);
        let mut effects = selected
            .iter()
            .filter(|card| card.stage != DeviceKind::Instrument)
            .peekable();
        let can_duplicate = effects.peek().is_some() && effects.all(copyable);
        let snapshots = clipboard::get(ui.ctx(), chain.session.stamp());
        let can_paste = snapshots
            .iter()
            .any(|clip| takes_snapshot(chain, &selected, &snapshots, clip));
        if multiple {
            menu::header(
                ui,
                &format!("{} devices selected", selected.len()),
                None,
                "",
            );
        } else {
            menu::header(ui, &card_name(card), None, &format!("#{}", card.slot + 1));
            single_device(self, ui);
        }
        if let Some(action) = clipboard::menu(ui, can_copy, can_paste, can_duplicate, false) {
            self.clipboard_action(ui, chain, &selected, commands, action);
        }
        ui.separator();
        for (label, folded) in [
            (if multiple { "Fold selected" } else { "Fold" }, true),
            (
                if multiple {
                    "Unfold selected"
                } else {
                    "Unfold"
                },
                false,
            ),
        ] {
            let needs_change =
                |member: &Card<'_>| member.value["folded"].as_bool().unwrap_or(false) != folded;
            if selected.iter().any(needs_change) && ui.button(label).clicked() {
                commands.extend(selected.iter().filter(|member| needs_change(member)).map(
                    |member| Command::SetDeviceFolded {
                        device: member.id,
                        folded,
                    },
                ));
                ui.close();
            }
        }

        if multiple {
            for (label, bypass) in [("Bypass selected", true), ("Enable selected", false)] {
                let enabled = selected.iter().any(|member| bypassed(*member) != bypass)
                    && selected
                        .iter()
                        .all(|member| self.can_bypass(*member, chain, bypass));
                if ui.add_enabled(enabled, Button::new(label)).clicked() {
                    commands.extend(
                        selected
                            .iter()
                            .filter(|member| bypassed(**member) != bypass)
                            .map(|member| Command::SetDeviceBypass {
                                device: member.id,
                                bypassed: bypass,
                            }),
                    );
                    ui.close();
                }
            }
        }

        let group = group_selection(&selected, chain);
        if let Ok(group) = group {
            if ui.button("Group into rack").clicked() {
                self.group_cards(ui, chain, &selected, commands, group);
                ui.close();
            }
        } else if let [rack] = selected.as_slice()
            && matches!(
                rack_kind(*rack),
                Some(
                    ndms_racks::RackKind::Audio
                        | ndms_racks::RackKind::Midi
                        | ndms_racks::RackKind::Instrument
                )
            )
        {
            if ui.button("Ungroup rack").clicked() {
                self.ungroup_card(ui, chain, commands, rack.id);
                ui.close();
            }
        } else if multiple && let Err(reason) = group {
            ui.add_enabled(false, Button::new("Group into rack"))
                .on_disabled_hover_text(reason);
        }

        if card.stage != DeviceKind::Instrument {
            for (label, direction) in [("Move up", -1), ("Move down", 1)] {
                let moves = move_selection(&cards, &selected, card.stage, direction);
                if ui
                    .add_enabled(!moves.is_empty(), Button::new(label))
                    .clicked()
                {
                    commands.extend(moves);
                    ui.close();
                }
            }
        }
        if let Some(instrument) = selected
            .iter()
            .find(|member| member.stage == DeviceKind::Instrument)
        {
            if ui.button("Move to track").clicked() {
                self.begin_instrument_transfer(*instrument, chain, false);
                ui.close();
            }
        } else if can_copy {
            move_to_track_menu(ui, chain, &selected, commands);
        }
        let label = if multiple {
            "Remove selected"
        } else {
            "Remove"
        };
        if menu::delete(ui, menu::Object::Device, label, !selected.is_empty()) {
            self.remove_cards(chain, &selected, commands);
        }
    }

    pub(super) fn remove_cards(
        &mut self,
        chain: Chain<'_>,
        selected: &[Card<'_>],
        commands: &mut Vec<Command>,
    ) {
        let removal: Vec<_> = selected
            .iter()
            .map(|card| Command::RemoveDevice { device: card.id })
            .collect();
        if selected.iter().any(|card| rack_kind(*card).is_some())
            || selected.len() > 1
                && selected
                    .iter()
                    .any(|card| card.stage == DeviceKind::Instrument)
        {
            let subject = if let [card] = selected {
                card_name(*card)
            } else {
                let index = chain.session.track_index(chain.track).expect("shown track");
                format!(
                    "{} devices from {}",
                    selected.len(),
                    track_name(chain.node, index)
                )
            };
            self.racks
                .request_removal(chain.session.stamp(), chain.track, subject, removal);
        } else {
            commands.extend(removal);
        }
    }
}

fn move_to_track_menu(
    ui: &mut Ui,
    chain: Chain<'_>,
    selected: &[Card<'_>],
    commands: &mut Vec<Command>,
) {
    ui.menu_button("Move to track", |ui| {
        let mut has_destination = false;
        for (index, destination) in chain.tracks.iter().enumerate() {
            let Some(track) = chain
                .session
                .track_id(index)
                .filter(|track| *track != chain.track)
            else {
                continue;
            };
            if destination["type"].as_u64() != Some(1)
                && selected
                    .iter()
                    .any(|member| member.stage == DeviceKind::Midi)
            {
                continue;
            }
            has_destination = true;
            let name = track_name(destination, index);
            if selected.iter().any(|member| {
                ndms_session::effect_uses_sidechain(chain.node, member.stage, member.slot, index)
            }) {
                ui.add_enabled(false, Button::new(format!("{name} (sidechain source)")));
                continue;
            }
            if ui.button(name).clicked() {
                commands.extend(effect_transfer_commands(
                    selected,
                    destination,
                    track,
                    false,
                ));
                ui.close();
            }
        }
        if chain.track != TrackId::MASTER
            && selected.iter().all(|card| card.stage == DeviceKind::Audio)
        {
            has_destination = true;
            if ui.button("Master").clicked() {
                commands.extend(effect_transfer_commands(
                    selected,
                    &chain.session.document().manifest()["master"],
                    TrackId::MASTER,
                    false,
                ));
                ui.close();
            }
        }
        if !has_destination {
            ui.label("No compatible destination tracks.");
        }
    });
}

fn bypassed(card: Card<'_>) -> bool {
    card.value["bypassed"].as_bool().unwrap_or(false)
}

fn chain_cards(chain: Chain<'_>) -> Vec<Card<'_>> {
    track_cards(chain.session, chain.track, chain.node)
}

fn track_cards<'a>(
    session: &ProjectSession,
    track: TrackId,
    node: &'a serde_json::Value,
) -> Vec<Card<'a>> {
    [DeviceKind::Midi, DeviceKind::Instrument, DeviceKind::Audio]
        .into_iter()
        .flat_map(|stage| {
            stage_values(node, stage)
                .iter()
                .enumerate()
                .filter_map(move |(slot, value)| {
                    let id = session.device_id(track, stage, slot)?;
                    Some(Card {
                        id,
                        stage,
                        slot,
                        value,
                    })
                })
        })
        .collect()
}

fn takes_snapshot(
    chain: Chain<'_>,
    selected: &[Card<'_>],
    snapshots: &[DeviceSnapshot],
    clip: &DeviceSnapshot,
) -> bool {
    match clip.kind() {
        DeviceKind::Audio => true,
        DeviceKind::Midi => chain.node["type"] == 1,
        DeviceKind::Instrument => {
            chain.node["type"] == 1
                && (snapshots.len() > 1
                    || selected.is_empty()
                    || selected
                        .iter()
                        .any(|card| card.stage == DeviceKind::Instrument))
        }
    }
}

/// The edit that groups the selection, or why it cannot be grouped. The reasons follow
/// `DeviceSelection.Shape` and `GroupRefusalText` in Nota DAW.
fn group_selection(selected: &[Card<'_>], chain: Chain<'_>) -> Result<Command, &'static str> {
    const APART: &str = "Select devices next to each other.";
    const REFUSED: &str = "These devices cannot be grouped.";
    if selected.is_empty() {
        return Err("Select devices to put them in a rack.");
    }
    let run = |stage| {
        let mut slots = selected
            .iter()
            .filter(|card| card.stage == stage)
            .map(|card| card.slot);
        let Some(first) = slots.next() else {
            return Ok((0, 0));
        };
        let mut count = 1;
        for slot in slots {
            if slot != first + count {
                return Err(APART);
            }
            count += 1;
        }
        i32::try_from(first)
            .and_then(|first| Ok((first, i32::try_from(count)?)))
            .map_err(|_| REFUSED)
    };
    let midi = run(DeviceKind::Midi)?;
    let effects = run(DeviceKind::Audio)?;
    let instrument = selected
        .iter()
        .find(|card| card.stage == DeviceKind::Instrument);
    if instrument.is_none() && midi.1 > 0 && effects.1 > 0 {
        return Err("Select the instrument too. MIDI and audio effects share only its rack.");
    }
    let before_instrument = stage_values(chain.node, DeviceKind::Midi).len() as i32;
    if instrument.is_some()
        && (midi.1 > 0 && midi.0 + midi.1 != before_instrument || effects.1 > 0 && effects.0 != 0)
    {
        return Err(APART);
    }
    if selected
        .iter()
        .any(|card| card.stage != DeviceKind::Instrument && rack_kind(*card).is_some())
    {
        return Err("A rack cannot go inside another rack.");
    }
    if instrument.is_some_and(|card| !grouping::can_group_instrument(card.value)) {
        return Err("This instrument cannot go in a rack.");
    }
    if selected.iter().any(|card| {
        card.stage == DeviceKind::Midi
            && !kind(*card).is_some_and(|kind| super::midi_kind(kind).is_some())
    }) {
        return Err("A MIDI Effect Rack holds built-in MIDI effects only.");
    }
    let index = chain.session.track_index(chain.track).ok_or(REFUSED)?;
    if selected
        .iter()
        .any(|card| !DeviceSnapshot::supports_track_device(card.stage, card.value))
        || grouping::plan_group(
            chain.session.document().manifest(),
            LinkOwner::Track(index),
            midi,
            instrument.is_some(),
            effects,
        )
        .is_err()
    {
        return Err(REFUSED);
    }
    Ok(Command::GroupDeviceCards {
        track: chain.track,
        midi,
        instrument: instrument.is_some(),
        effects,
    })
}

fn move_selection(
    cards: &[Card<'_>],
    selected: &[Card<'_>],
    stage: DeviceKind,
    direction: isize,
) -> Vec<Command> {
    let mut slots: Vec<_> = cards
        .iter()
        .filter(|card| card.stage == stage)
        .map(|card| selected.iter().any(|member| member.id == card.id))
        .collect();
    let mut moves = Vec::new();
    let selected = selected.iter().filter(|card| card.stage == stage);
    let mut move_card = |card: &Card<'_>| {
        if let Some(index) = card.slot.checked_add_signed(direction)
            && slots.get(index) == Some(&false)
        {
            slots.swap(index, card.slot);
            moves.push(Command::MoveDevice {
                device: card.id,
                index,
            });
        }
    };
    if direction > 0 {
        selected.rev().for_each(&mut move_card);
    } else {
        selected.for_each(&mut move_card);
    }
    moves
}

#[cfg(test)]
mod tests;
