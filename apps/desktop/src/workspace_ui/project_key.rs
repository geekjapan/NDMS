// SPDX-License-Identifier: AGPL-3.0-only
// Based on Nota's KeyPicker.cs. Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{
    Button, Popup, PopupCloseBehavior, Rect, SetOpenCommand, Ui, WidgetInfo, WidgetType, vec2,
};
use ndms_project::ProjectKey;
use ndms_session::{Command, ProjectSession};

use super::project_focus;
use crate::{Action, settings::Translation, theme::*};

#[cfg(test)]
mod tests;

pub(super) fn show(
    ui: &mut Ui,
    session: &ProjectSession,
    language: &Translation,
    blocked: bool,
    actions: &mut Vec<Action>,
) {
    let tr = |text| language.text(text);
    let stamp = session.stamp();
    let current = session.document().project_key();
    let value = current.map_or("—", ProjectKey::short);
    let cell = ui
        .add_enabled(
            !blocked,
            Button::new(digits(format!("{}  {value}", tr("KEY")), 12.0)).min_size(vec2(68.0, 28.0)),
        )
        .on_hover_text(tr("Project key"));
    cell.widget_info(|| {
        WidgetInfo::labeled(
            WidgetType::Button,
            !blocked,
            format!("{} · {value}", tr("Project key")),
        )
    });
    let cell = project_focus(ui, cell);
    let popup = Popup::menu(&cell).close_behavior(PopupCloseBehavior::CloseOnClickOutside);
    let id = popup.get_id();
    let draft = ui
        .data(|data| data.get_temp::<(u64, bool)>(id))
        .filter(|(generation, _)| *generation == stamp.generation);
    let open = Popup::is_id_open(ui.ctx(), id) && draft.is_some();
    let popup = popup.open_memory(if blocked || (cell.clicked() && open) {
        Some(SetOpenCommand::Bool(false))
    } else if cell.clicked() {
        Some(SetOpenCommand::Bool(true))
    } else if !open {
        Some(SetOpenCommand::Bool(false))
    } else {
        None
    });
    popup.show(|ui| {
        let mut minor = current.map_or(draft.is_some_and(|(_, minor)| minor), ProjectKey::is_minor);
        pick(ui, session, language, &mut minor, actions);
        ui.data_mut(|data| data.insert_temp(id, (stamp.generation, minor)));
    });
    if !Popup::is_id_open(ui.ctx(), id) {
        ui.data_mut(|data| data.remove::<(u64, bool)>(id));
    }
}

pub(super) fn pick(
    ui: &mut Ui,
    session: &ProjectSession,
    language: &Translation,
    minor: &mut bool,
    actions: &mut Vec<Action>,
) {
    let tr = |text| language.text(text);
    let current = session.document().project_key();
    let mut edit = None;
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            if let Some(key) = current {
                let relative = key_at((key.tonic() + if *minor { 3 } else { 9 }) % 12, !*minor);
                ui.strong(long_name(key, language));
                ui.label(secondary(format!(
                    "{} · {}",
                    tr("Relative key"),
                    long_name(relative, language)
                )));
            } else {
                ui.strong(tr("No key"));
                ui.label(secondary(tr("Pick a tonic")));
            }
        });
        for (mode, label) in [(false, tr("Major")), (true, tr("Minor"))] {
            let choice = ui.selectable_label(*minor == mode, label);
            if project_focus(ui, choice).clicked() && *minor != mode {
                *minor = mode;
                edit = current.map(|key| Some(key_at(key.tonic(), mode)));
            }
        }
    });
    if let Some(key) = keyboard(ui, *minor, current, language) {
        edit = Some(Some(key));
        ui.close();
    }
    let clear = ui.add(quiet_button(tr("No key")));
    if project_focus(ui, clear).clicked() {
        edit = Some(None);
        ui.close();
    }
    if let Some(key) = edit {
        actions.push(Action::PanelCommands(
            session.stamp(),
            vec![Command::SetProjectKey { key }],
        ));
    }
}

fn keyboard(
    ui: &mut Ui,
    minor: bool,
    current: Option<ProjectKey>,
    language: &Translation,
) -> Option<ProjectKey> {
    let (_, rect) = ui.allocate_space(vec2(278.0, 64.0));
    let mut picked = None;
    for (keys, size) in [
        (
            &[
                (0, 0),
                (2, 40),
                (4, 80),
                (5, 120),
                (7, 160),
                (9, 200),
                (11, 240),
            ][..],
            vec2(38.0, 64.0),
        ),
        (
            &[(1, 25), (3, 65), (6, 145), (8, 185), (10, 225)][..],
            vec2(28.0, 34.0),
        ),
    ] {
        for &(tonic, x) in keys {
            let key = key_at(tonic, minor);
            let label = tonic_name(key);
            let slot = Rect::from_min_size(rect.min + vec2(x as f32, 0.0), size);
            let response = ui.place(
                slot,
                Button::new(label)
                    .min_size(size)
                    .selected(current == Some(key)),
            );
            response.widget_info(|| {
                WidgetInfo::selected(
                    WidgetType::SelectableLabel,
                    true,
                    current == Some(key),
                    long_name(key, language),
                )
            });
            if project_focus(ui, response).clicked() {
                picked = Some(key);
            }
        }
    }
    picked
}

fn key_at(tonic: u8, minor: bool) -> ProjectKey {
    ProjectKey::from_tonic(tonic, minor).expect("picker tonic is in one octave")
}

fn tonic_name(key: ProjectKey) -> &'static str {
    key.short().trim_end_matches('m')
}

fn long_name(key: ProjectKey, language: &Translation) -> String {
    format!(
        "{} {}",
        tonic_name(key),
        language.text(if key.is_minor() { "Minor" } else { "Major" })
    )
}
