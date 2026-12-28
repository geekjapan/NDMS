// SPDX-License-Identifier: AGPL-3.0-only
// Device window identity adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{self, Context, ScrollArea, Ui, ViewportBuilder, ViewportClass, ViewportId};
use ndms_session::{Command, DeviceId, ProjectSession, TrackId};

use crate::{settings::Language, theme};

use super::{Card, Chain, DeviceEditor, array, card_name, find_card, stage_values, track_name};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct Target {
    generation: u64,
    track: TrackId,
    device: DeviceId,
}

#[derive(Default)]
pub(super) enum EditorLocation {
    #[default]
    Docked,
    Opening(Target),
    Detached {
        target: Target,
        focus_dock: bool,
    },
    Returning(Target),
}

impl EditorLocation {
    pub(super) fn is_detached(&self) -> bool {
        matches!(self, Self::Detached { .. })
    }
}

#[derive(Clone, Copy)]
pub(super) struct DockControls {
    language: Language,
    restore: Option<Target>,
}

impl DeviceEditor {
    pub(crate) fn close_window(&mut self) {
        self.location = EditorLocation::Docked;
        self.racks.cancel_confirmation();
        self.cancel_instrument_transfer();
    }

    pub(crate) fn show_dock(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: Option<TrackId>,
        language: Language,
        commands: &mut Vec<Command>,
    ) {
        let restore = match self.location {
            EditorLocation::Opening(_) | EditorLocation::Detached { .. } => {
                ui.label(theme::secondary(match language {
                    Language::English => "Device editor is open in a separate window.",
                    Language::Japanese => "デバイスエディターを別ウィンドウで表示中です。",
                }));
                return;
            }
            EditorLocation::Returning(target) => {
                self.location = EditorLocation::Docked;
                Some(target)
            }
            EditorLocation::Docked => None,
        };
        let frame = ui.ctx().cumulative_frame_nr();
        let bounds = ui.clip_rect();
        ui.ctx().data_mut(|data| {
            data.insert_temp(egui::Id::new("palette-device-dock"), (frame, bounds));
        });
        self.refresh(session, track);
        self.show_chain(
            ui,
            session,
            track,
            language,
            commands,
            Some(DockControls { language, restore }),
        );
    }

    pub(super) fn pop_out_control(
        &mut self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        dock: DockControls,
    ) {
        let target = Target {
            generation: chain.session.stamp().generation,
            track: chain.track,
            device: card.id,
        };
        let help = match dock.language {
            Language::English => "Open this device in a separate window",
            Language::Japanese => "このデバイスを別ウィンドウで開く",
        };
        let button = ui
            .small_button(dock.language.text("Pop out"))
            .on_hover_text(help);
        button.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                button.enabled(),
                format!("{}: {help}", card_name(card)),
            )
        });
        if dock.restore == Some(target) && button.enabled() {
            button.request_focus();
            button.scroll_to_me(None);
        }
        if button.clicked() {
            self.racks.cancel_confirmation();
            self.cancel_instrument_transfer();
            self.select_one(Some(card.id));
            self.location = EditorLocation::Opening(target);
            ui.ctx().request_repaint();
        }
    }

    pub(crate) fn show_window(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        language: Language,
        blocked: bool,
        commands: &mut Vec<Command>,
        mut shortcuts: impl FnMut(&Context, bool),
    ) {
        if blocked {
            self.cancel_instrument_transfer();
        }
        let (target, focus_dock) = match self.location {
            EditorLocation::Docked => return,
            EditorLocation::Returning(_) => {
                self.location = EditorLocation::Docked;
                return;
            }
            EditorLocation::Opening(target) => {
                self.location = EditorLocation::Detached {
                    target,
                    focus_dock: true,
                };
                ctx.request_repaint();
                return;
            }
            EditorLocation::Detached { target, focus_dock } => (target, focus_dock),
        };
        let tracks = array(&session.document().manifest()["tracks"]);
        let Some((card, index, node)) = session
            .track_index(target.track)
            .filter(|_| target.generation == session.stamp().generation)
            .and_then(|index| {
                let node = tracks.get(index)?;
                Some((
                    find_card(session, target.track, node, target.device)?,
                    index,
                    node,
                ))
            })
        else {
            self.close_window();
            ctx.request_repaint();
            return;
        };
        let chain = Chain {
            session,
            track: target.track,
            tracks,
            node,
            len: stage_values(node, card.stage).len(),
            language,
        };
        if !blocked {
            self.refresh_device(session, Some(target.track), Some(target.device));
        }
        let title = format!("{} · {}", card_name(card), track_name(node, index));
        let mut open = true;
        let mut restore = false;
        let mut dock = false;
        let id = ViewportId::from_hash_of(("detached-device-editor", target));
        ctx.show_viewport_immediate(
            id,
            ViewportBuilder::default()
                .with_title(&title)
                .with_inner_size([480.0, 600.0])
                .with_min_inner_size([280.0, 240.0]),
            |ctx, class| {
                let has_dialog =
                    self.racks.has_confirmation() || self.instrument_transfer.is_some();
                let mut content = |ui: &mut Ui| {
                    if blocked {
                        ui.label(match language {
                            Language::English => "Finish the active operation to edit devices.",
                            Language::Japanese => {
                                "デバイスを編集するには、進行中の操作を完了してください。"
                            }
                        });
                        return;
                    }
                    let button = ui.button(match language {
                        Language::English => "Dock device editor",
                        Language::Japanese => "デバイスエディターをドックに戻す",
                    });
                    if focus_dock {
                        button.request_focus();
                    }
                    dock = button.clicked();
                    if !dock {
                        ScrollArea::vertical()
                            .show(ui, |ui| self.card(ui, card, chain, commands, None));
                    }
                };
                if class == ViewportClass::Embedded {
                    egui::Window::new(&title)
                        .id(egui::Id::new(("detached-device-editor", target)))
                        .open(&mut open)
                        .default_size([440.0, 570.0])
                        .min_width(260.0)
                        .collapsible(false)
                        .show(ctx, &mut content);
                } else if ctx.input(|input| input.viewport().close_requested()) {
                    open = false;
                    restore = ctx.input(|input| input.focused);
                } else {
                    if !has_dialog {
                        shortcuts(ctx, true);
                    }
                    egui::CentralPanel::default().show(ctx, &mut content);
                }
                if open && !dock && !blocked {
                    let showing_dialog =
                        self.racks.has_confirmation() || self.instrument_transfer.is_some();
                    self.racks
                        .show_confirmation(ctx, session, target.track, commands);
                    self.show_instrument_transfer(ctx, session, target.track, commands);
                    if class != ViewportClass::Embedded && !has_dialog && !showing_dialog {
                        shortcuts(ctx, false);
                    }
                }
                restore |= class == ViewportClass::Embedded || dock;
            },
        );
        if !open || dock {
            self.close_window();
            if restore && !blocked {
                self.location = EditorLocation::Returning(target);
            }
            ctx.request_repaint();
        } else {
            self.location = EditorLocation::Detached {
                target,
                focus_dock: false,
            };
        }
    }
}

#[cfg(test)]
mod tests;
