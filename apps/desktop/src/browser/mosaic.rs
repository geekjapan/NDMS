// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use crate::settings::loc;

pub(crate) fn supported(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("sf2") || ext.eq_ignore_ascii_case("sfz"))
}

#[derive(Clone)]
pub(crate) struct Instrument {
    pub path: PathBuf,
    pub stamp: Stamp,
    pub from_library: bool,
}

impl Instrument {
    pub(crate) fn new(path: &Path, stamp: Stamp) -> Self {
        Self {
            path: path.into(),
            stamp,
            from_library: true,
        }
    }

    pub(super) fn external(path: PathBuf, stamp: Stamp) -> Self {
        Self {
            path,
            stamp,
            from_library: false,
        }
    }

    pub(super) fn queue(self, ctx: &Context) {
        ctx.data_mut(|data| data.insert_temp("mosaic-new-track".into(), Some(self)));
    }

    pub(crate) fn take(ctx: &Context) -> Option<Self> {
        ctx.data_mut(|data| {
            data.remove_temp::<Option<Self>>("mosaic-new-track".into())
                .flatten()
        })
    }

    pub(crate) fn drop_on(ui: &Ui, rect: egui::Rect, stamp: Stamp) -> Option<Self> {
        if !ui.is_enabled() || !ui.rect_contains_pointer(rect) {
            return None;
        }
        let source = egui::DragAndDrop::payload::<Self>(ui.ctx()).filter(|s| s.stamp == stamp)?;
        device_drop::highlight(ui, rect, None);
        if !ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary)) {
            return None;
        }
        egui::DragAndDrop::clear_payload(ui.ctx());
        Some((*source).clone())
    }

    pub(super) fn drop_to_new_track(ui: &Ui, rect: egui::Rect, stamp: Stamp) -> bool {
        if let Some(source) = Self::drop_on(ui, rect, stamp) {
            source.queue(ui.ctx());
            return true;
        }
        if !ui.is_enabled() || !ui.input(|i| {
            matches!(i.raw.dropped_files.as_slice(), [file] if file.path.as_deref().is_some_and(supported))
        }) {
            return false;
        }
        if let Some(point) = crate::midi_drop::external_drop_position(ui)
            && ui.clip_rect().intersect(rect).contains(point)
            && ui.ctx().layer_id_at(point) == Some(ui.layer_id())
            && let Some(path) = ui.input_mut(|i| i.raw.dropped_files.pop()?.path)
        {
            Self::external(path, stamp).queue(ui.ctx());
            return true;
        }
        false
    }
}

impl BrowserState {
    pub(super) fn show_mosaic_files(&mut self, ui: &mut Ui, stamp: Stamp, blocked: bool) {
        let mut select = None;
        ui.collapsing(loc("Mosaic · SF2 / SFZ"), |ui| {
            egui::ScrollArea::vertical()
                .id_salt("mosaic-files")
                .max_height(140.)
                .show_rows(ui, 22., self.mosaic_rows.len(), |ui, range| {
                    for &index in &self.mosaic_rows[range] {
                        let Some(entry) = self.library.get(index) else {
                            continue;
                        };
                        let response = ui.add_enabled(
                            !blocked,
                            egui::Button::new(&entry.name)
                                .sense(Sense::click_and_drag())
                                .truncate()
                                .frame(false),
                        );
                        if response.clicked() {
                            select = Some(entry.path.clone());
                        }
                        response.dnd_set_drag_payload(Instrument::new(&entry.path, stamp));
                        response.on_hover_text(&entry.detail);
                    }
                });
        });
        if let Some(path) = select
            && self.locate_clip_file(path).is_ok()
        {
            self.reload_sample(self.preferences.sample_player.auto);
        }
    }
}
