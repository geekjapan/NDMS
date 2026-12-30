// SPDX-License-Identifier: AGPL-3.0-only
// Rack card drag and clipboard gestures follow Nota RackCard.Clipboard.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use crate::settings::loc;
use eframe::egui::{self, Button, Response, Ui, collapsing_header::CollapsingState};
use ndms_racks::RackKind;
use ndms_session::{
    Command, DeviceClipboardDestination, DeviceClipboardSource, DeviceId, DeviceKind,
    DeviceSnapshot, RackEdit, Stamp,
};

use super::authoring::{CHILD_LIMIT, chain_limit, edit_name};
use super::{ChainDetails, ChildAddress, ChildDetails, RackEditor, RackPlace};
use crate::devices_editor::clipboard::{self, Action};
use crate::devices_editor::transfer::HeaderDrag;
use crate::theme::menu::{self, Glyph};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Location {
    rack: DeviceId,
    outer_chain: Option<usize>,
    stamp: Stamp,
    viewport: egui::ViewportId,
}

#[derive(Clone, Copy)]
struct Drag {
    header: HeaderDrag,
    location: Location,
    chain: usize,
    kind: DeviceKind,
    slot: usize,
}

fn location(ui: &Ui, edit: &mut RackEditor<'_>) -> Location {
    let rack = edit.device();
    let (session, outer_chain, _) = edit.clipboard_context();
    Location {
        rack,
        outer_chain,
        stamp: session.stamp(),
        viewport: ui.ctx().viewport_id(),
    }
}

fn drag_valid(ui: &Ui) -> bool {
    ui.input(|input| !input.key_pressed(egui::Key::Escape) && !HeaderDrag::input_interrupted(input))
}

pub(super) fn dragging_here(ui: &Ui, edit: &mut RackEditor<'_>) -> bool {
    let location = location(ui, edit);
    egui::DragAndDrop::payload::<Drag>(ui.ctx()).is_some_and(|drag| drag.location == location)
}

fn accept(ui: &Ui, title: &Response, location: Location) -> Option<(Drag, egui::Pos2, bool)> {
    let drag = egui::DragAndDrop::payload::<Drag>(ui.ctx())?;
    if !title.enabled() || !drag_valid(ui) || drag.location != location {
        return None;
    }
    let (pointer, release) = drag.header.pointer_in(ui, title.interact_rect)?;
    (release.is_some() || title.contains_pointer()).then_some((*drag, pointer, release.is_some()))
}

fn count(chain: &ChainDetails, kind: DeviceKind) -> usize {
    chain
        .devices
        .iter()
        .filter_map(|child| child.address)
        .find(|address| address.kind == kind)
        .map_or(0, |address| address.count)
}

fn takes(rack: RackKind, chain: usize, kind: DeviceKind) -> bool {
    match kind {
        DeviceKind::Midi => rack == RackKind::Midi || (rack == RackKind::Instrument && chain < 16),
        DeviceKind::Audio => rack != RackKind::Midi,
        DeviceKind::Instrument => false,
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "header joins child state and rack coordinates"
)]
pub(super) fn header(
    ui: &mut Ui,
    rack_kind: RackKind,
    chain: &ChainDetails,
    index: usize,
    child: &ChildDetails,
    address: ChildAddress,
    edit: &mut RackEditor<'_>,
    body: impl FnOnce(&mut Ui, &mut RackEditor<'_>),
) {
    let location = location(ui, edit);
    let place = |slot| RackPlace::Device {
        chain: index,
        stage: address.kind,
        slot,
    };
    if !drag_valid(ui) && egui::DragAndDrop::has_payload_of_type::<Drag>(ui.ctx()) {
        egui::DragAndDrop::clear_payload(ui.ctx());
    }
    let id = ui.make_persistent_id("rack-child-header");
    let mut clicked = false;
    let mut header =
        CollapsingState::load_with_default_open(ui.ctx(), id, false).show_header(ui, |ui| {
            let title = ui.add_sized(
                [ui.available_width().max(1.0), ui.spacing().interact_size.y],
                Button::selectable(
                    edit.is_selected(index, address.kind, address.slot),
                    &child.name,
                )
                .truncate()
                .sense(egui::Sense::click_and_drag()),
            );
            clicked = title.clicked();
            if clicked || title.drag_started_by(egui::PointerButton::Primary) {
                edit.select(place(address.slot));
            }
            if clicked || title.secondary_clicked() || title.drag_started() {
                title.request_focus();
            }
            if title.drag_started_by(egui::PointerButton::Primary)
                && title.enabled()
                && drag_valid(ui)
            {
                title.dnd_set_drag_payload(Drag {
                    header: HeaderDrag(title.id),
                    location,
                    chain: index,
                    kind: address.kind,
                    slot: address.slot,
                });
            }

            if let Some((drag, pointer, released)) = accept(ui, &title, location)
                && drag.chain == index
                && drag.kind == address.kind
            {
                let after = pointer.y > title.rect.center().y;
                let gap = address.slot + usize::from(after);
                let destination = gap - usize::from(drag.slot < gap);
                if destination != drag.slot {
                    ui.painter().hline(
                        title.rect.x_range(),
                        if after {
                            title.rect.bottom()
                        } else {
                            title.rect.top()
                        },
                        egui::Stroke::new(2.0, ui.visuals().selection.stroke.color),
                    );
                    if released {
                        egui::DragAndDrop::clear_payload(ui.ctx());
                        if edit.apply_checked(
                            ui,
                            RackEdit::MoveChild {
                                chain: index,
                                kind: drag.kind,
                                slot: drag.slot,
                                index: destination,
                            },
                        ) {
                            edit.select(place(destination));
                        }
                    }
                }
            }
            let mut action = clipboard::key(ui, &title);
            title.context_menu(|ui| {
                let can_paste = snapshots(ui, location.stamp, rack_kind, chain, index)
                    .next()
                    .is_some();
                action = clipboard::menu(ui, child.can_copy, can_paste, child.can_copy, true);
            });
            if let Some(action) = action {
                run(
                    ui,
                    rack_kind,
                    chain,
                    index,
                    Some((child, address)),
                    edit,
                    action,
                );
            }
        });
    if clicked {
        header.toggle();
    }
    header.body(|ui| body(ui, edit));
}

pub(super) fn chain_row(
    ui: &Ui,
    title: &Response,
    rack_kind: RackKind,
    chains: &[ChainDetails],
    index: usize,
    edit: &mut RackEditor<'_>,
) -> bool {
    let chain = &chains[index];
    let moved = drop_on_chain(ui, title, rack_kind, chain, index, edit);
    let location = location(ui, edit);
    if title.clicked() || title.secondary_clicked() {
        title.request_focus();
    }
    let mut paste = matches!(clipboard::key(ui, title), Some(Action::Paste));
    // The name field stays open while it is clicked.
    let popup = egui::Popup::context_menu(title)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    popup.show(|ui| {
        menu::header(ui, &chain.name, None, &format!("Chain {}", index + 1));
        menu::submenu(ui, Glyph::Edit, loc("Rename"), |ui| {
            if let Some(name) = edit_name(
                ui,
                "Chain name",
                chain.controls.name(),
                location.stamp,
                false,
            ) {
                edit.apply(RackEdit::SetChainName { chain: index, name });
                ui.close();
            }
        });
        let room = chains.len() < chain_limit(rack_kind);
        if menu::item(ui, Glyph::Duplicate, loc("Duplicate"), room, "") {
            edit.apply(RackEdit::DuplicateChain {
                chain: index,
                index: chains.len(),
            });
        }
        ui.separator();
        let can_paste = snapshots(ui, location.stamp, rack_kind, chain, index)
            .next()
            .is_some();
        paste |= menu::item(ui, Glyph::Paste, loc("Paste"), can_paste, "");
        if chains.len() > 1 {
            ui.separator();
            if menu::danger(ui, loc("Delete chain"), true) {
                edit.remove(chain.name.clone(), RackEdit::RemoveChain { chain: index });
            }
        }
    });
    if paste {
        run(ui, rack_kind, chain, index, None, edit, Action::Paste);
    }
    moved
}

pub(super) fn drop_on_chain(
    ui: &Ui,
    title: &Response,
    rack_kind: RackKind,
    chain: &ChainDetails,
    index: usize,
    edit: &mut RackEditor<'_>,
) -> bool {
    let location = location(ui, edit);
    let mut moved = false;
    if let Some((drag, _, released)) = accept(ui, title, location)
        && drag.chain != index
        && takes(rack_kind, index, drag.kind)
        && count(chain, drag.kind) < CHILD_LIMIT
    {
        ui.painter().rect_stroke(
            title.rect,
            2.0,
            ui.visuals().selection.stroke,
            egui::StrokeKind::Inside,
        );
        if released {
            egui::DragAndDrop::clear_payload(ui.ctx());
            moved = edit.apply_checked(
                ui,
                RackEdit::MoveChildToChain {
                    chain: drag.chain,
                    kind: drag.kind,
                    slot: drag.slot,
                    destination: index,
                },
            );
            if moved {
                edit.select(RackPlace::Device {
                    chain: index,
                    stage: drag.kind,
                    slot: count(chain, drag.kind),
                });
            }
        }
    }
    moved
}

fn snapshots(
    ui: &Ui,
    stamp: Stamp,
    kind: RackKind,
    chain: &ChainDetails,
    index: usize,
) -> impl Iterator<Item = DeviceSnapshot> {
    clipboard::get(ui.ctx(), stamp)
        .into_iter()
        .filter(move |clip| {
            takes(kind, index, clip.kind())
                && clip.can_paste_in_rack()
                && count(chain, clip.kind()) < CHILD_LIMIT
        })
}

fn run(
    ui: &Ui,
    rack_kind: RackKind,
    chain: &ChainDetails,
    index: usize,
    child: Option<(&ChildDetails, ChildAddress)>,
    edit: &mut RackEditor<'_>,
    action: Action,
) {
    let rack = edit.device();
    if action == Action::Paste {
        let (session, outer_chain, commands) = edit.clipboard_context();
        let mut batch = Vec::new();
        let mut pasted = None;
        let mut drops_routes = false;
        let total = clipboard::get(ui.ctx(), session.stamp()).len();
        let snapshots: Vec<_> = snapshots(ui, session.stamp(), rack_kind, chain, index).collect();
        for kind in [DeviceKind::Midi, DeviceKind::Audio] {
            let at = child
                .map(|(_, address)| address)
                .filter(|address| address.kind == kind)
                .map_or_else(|| count(chain, kind), |address| address.slot + 1);
            for (offset, snapshot) in snapshots
                .iter()
                .filter(|clip| clip.kind() == kind)
                .enumerate()
            {
                drops_routes |= snapshot.has_external_key() || snapshot.has_midi_route();
                if offset == 0 {
                    // The first audio effect takes the selection, else the first MIDI effect.
                    pasted = Some(RackPlace::Device {
                        chain: index,
                        stage: kind,
                        slot: at,
                    });
                }
                batch.push(Command::PasteDeviceClipboard {
                    destination: DeviceClipboardDestination::Rack {
                        rack,
                        outer_chain,
                        chain: index,
                        index: at + offset,
                    },
                    snapshot: snapshot.clone(),
                });
            }
        }
        let skipped = total - batch.len();
        if batch.is_empty() && skipped > 0 {
            clipboard::report(
                ui,
                session.stamp(),
                Some("This chain cannot take the copied devices.".into()),
            );
            return;
        }
        let notice = clipboard::paste_notice(skipped, drops_routes);
        if clipboard::apply(ui, session, commands, batch, notice.as_deref())
            && let Some(pasted) = pasted
        {
            edit.select(pasted);
        }
        return;
    }

    let Some((child, ChildAddress { kind, slot, .. })) = child else {
        return;
    };
    let removal = RackEdit::RemoveChild {
        chain: index,
        kind,
        slot,
    };
    match action {
        Action::Delete => edit.remove(child.name.clone(), removal),
        Action::Duplicate if child.can_copy => {
            let copy = RackEdit::DuplicateChild {
                chain: index,
                kind,
                slot,
                index: slot + 1,
            };
            let copied = edit.apply_checked(ui, copy);
            if copied {
                edit.select(RackPlace::Device {
                    chain: index,
                    stage: kind,
                    slot: slot + 1,
                });
            }
        }
        Action::Copy | Action::Cut if child.can_copy => {
            let capture = |edit: &mut RackEditor<'_>| {
                let (session, outer_chain, _) = edit.clipboard_context();
                session.snapshot_device(DeviceClipboardSource::Rack {
                    rack,
                    outer_chain,
                    chain: index,
                    kind,
                    slot,
                })
            };
            match capture(edit) {
                Ok(snapshot) if action == Action::Copy || edit.apply_checked(ui, removal) => {
                    let (session, _, _) = edit.clipboard_context();
                    clipboard::set(ui.ctx(), session.stamp(), vec![snapshot]);
                    if action == Action::Cut {
                        edit.select(RackPlace::Nothing);
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    let (session, _, _) = edit.clipboard_context();
                    clipboard::report(ui, session.stamp(), Some(error.to_string()));
                }
            }
        }
        _ => {}
    }
}
