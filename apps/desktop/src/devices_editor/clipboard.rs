// SPDX-License-Identifier: AGPL-3.0-only

use eframe::egui::{self, Context, Response, Ui};
use ndms_session::{Command, DeviceSnapshot, ProjectSession, Stamp};

use crate::arrangement::{ClipClipboardAction, clipboard_shortcut, delete_pressed};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Copy,
    Cut,
    Paste,
    Duplicate,
    Delete,
}

pub(super) fn key(ui: &Ui, response: &Response) -> Option<Action> {
    if !response.enabled()
        || !response.has_focus()
        || egui::Popup::is_any_open(ui.ctx())
        || !ui.input(|input| input.focused)
    {
        return None;
    }
    if let Some(key) = ui.input_mut(clipboard_shortcut) {
        return Some(match key {
            ClipClipboardAction::Copy => Action::Copy,
            ClipClipboardAction::Cut => Action::Cut,
            ClipClipboardAction::Paste | ClipClipboardAction::PasteLinked => Action::Paste,
        });
    }
    if ui.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, egui::Key::D)) {
        return Some(Action::Duplicate);
    }
    delete_pressed(ui).then_some(Action::Delete)
}

pub(super) fn menu(
    ui: &mut Ui,
    can_copy: bool,
    can_paste: bool,
    can_duplicate: bool,
    has_child: bool,
) -> Option<Action> {
    use crate::theme::menu::{self, Clipboard};
    let action = menu::clipboard(
        ui,
        menu::Object::Device,
        can_copy,
        can_paste,
        None,
        Some(can_duplicate),
    );
    if has_child && menu::delete(ui, menu::Object::Device, "Delete", true) {
        return Some(Action::Delete);
    }
    action.map(|action| match action {
        Clipboard::Copy => Action::Copy,
        Clipboard::Cut => Action::Cut,
        Clipboard::Paste | Clipboard::PasteLinked => Action::Paste,
        Clipboard::Duplicate => Action::Duplicate,
    })
}

fn clipboard_id() -> egui::Id {
    egui::Id::new("devices-editor-clipboard")
}

pub(super) fn get(ctx: &Context, stamp: Stamp) -> Vec<DeviceSnapshot> {
    ctx.data_mut(|data| {
        let Some((generation, devices)) =
            data.get_temp::<(u64, Vec<DeviceSnapshot>)>(clipboard_id())
        else {
            return Vec::new();
        };
        if generation != stamp.generation {
            data.remove::<(u64, Vec<DeviceSnapshot>)>(clipboard_id());
            return Vec::new();
        }
        devices
    })
}

pub(super) fn set(ctx: &Context, stamp: Stamp, devices: Vec<DeviceSnapshot>) {
    ctx.data_mut(|data| data.insert_temp(clipboard_id(), (stamp.generation, devices)));
}

pub(super) fn apply(
    ui: &Ui,
    session: &ProjectSession,
    commands: &mut Vec<Command>,
    batch: Vec<Command>,
    notice: Option<&str>,
) -> bool {
    if batch.is_empty() {
        return false;
    }
    match session.preview(session.stamp(), &batch) {
        Ok(_) => {
            report(ui, session.stamp(), notice.map(str::to_owned));
            commands.extend(batch);
            true
        }
        Err(error) => {
            report(ui, session.stamp(), Some(error.to_string()));
            false
        }
    }
}

pub(super) fn paste_notice(skipped: usize, drops_routes: bool) -> Option<String> {
    match (skipped, drops_routes) {
        (0, false) => None,
        (0, true) => Some("Pasted without external routing.".into()),
        (skipped, false) => Some(format!("Skipped {skipped} incompatible devices.")),
        (skipped, true) => Some(format!(
            "Skipped {skipped} incompatible devices. Pasted without external routing."
        )),
    }
}

const NOTICE: &str = "devices-editor-clipboard-notice";

#[derive(Clone)]
struct Notice {
    generation: u64,
    revision: Option<u64>,
    message: String,
}

pub(super) fn report(ui: &Ui, stamp: Stamp, message: Option<String>) {
    ui.data_mut(|data| {
        data.insert_temp(
            egui::Id::new(NOTICE),
            message.map(|message| Notice {
                generation: stamp.generation,
                revision: None,
                message,
            }),
        );
    });
}

pub(super) fn report_ungroup(ctx: &Context, stamp: Stamp, message: String) {
    ctx.data_mut(|data| {
        data.insert_temp(
            egui::Id::new(NOTICE),
            Some(Notice {
                generation: stamp.generation,
                revision: Some(stamp.revision),
                message,
            }),
        );
    });
}

pub(super) fn show_notice(ui: &mut Ui, session: &ProjectSession) {
    let stamp = session.stamp();
    let notice = ui.data(|data| data.get_temp::<Option<Notice>>(egui::Id::new(NOTICE)));
    if let Some(Some(notice)) = notice
        && notice.generation == stamp.generation
        && notice
            .revision
            .is_none_or(|revision| revision == stamp.revision)
    {
        ui.label(crate::theme::secondary(notice.message));
    }
}
