// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

pub(crate) fn supported(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("sf2") || ext.eq_ignore_ascii_case("sfz"))
}

#[derive(Clone)]
pub(crate) struct Instrument {
    pub path: PathBuf,
    pub stamp: Stamp,
}

impl Instrument {
    pub(super) fn new(path: &Path, stamp: Stamp) -> Self {
        Self {
            path: path.into(),
            stamp,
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
}

impl BrowserState {
    pub(super) fn show_mosaic_files(&mut self, ui: &mut Ui, stamp: Stamp, blocked: bool) {
        let mut select = None;
        ui.collapsing("Mosaic · SF2 / SFZ", |ui| {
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
