// SPDX-License-Identifier: AGPL-3.0-only
// Header placement follows Nota MainWindow.FitModularBesideHeaders at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;

pub(crate) struct ModularHeaders<'a> {
    pub(crate) arrangement: &'a mut Arrangement,
    pub(crate) song: &'a Song,
    pub(crate) menu: TrackMenu<'a>,
    pub(crate) show_cue: bool,
    pub(crate) processing: Vec<TrackId>,
    pub(crate) mixer: crate::mixer::compact::Readout<'a>,
    pub(crate) playing: bool,
}

/// The caption band is as high as the canvas's toolbar beside it (HeadersOnly.cs:23).
const CAPTION: f32 = 34.;

impl ModularHeaders<'_> {
    /// The Arrangement's header column with the timeline put away: the tracks scroll, and the
    /// Returns and Master stay below them (ArrangementView.HeadersOnly.cs).
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        input: &mut crate::studio::StudioInput,
    ) -> Option<(TrackId, Rect)> {
        let arrangement = &mut *self.arrangement;
        let song = self.song;
        let bounds = ui.available_rect_before_wrap();
        let columns = arrangement.columns(bounds);
        let panel = match arrangement.track_headers {
            TrackHeadersSide::Left => egui::SidePanel::left("modular-headers"),
            TrackHeadersSide::Right => egui::SidePanel::right("modular-headers"),
        };
        let mut result = ArrangementInput::default();
        let mut hovered = None;
        panel
            .resizable(false)
            .exact_width(columns.split(bounds).0.width())
            .frame(egui::Frame::NONE.fill(themed(PANEL)))
            .show_inside(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.;
                let (caption, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), CAPTION), Sense::hover());
                ui.put(
                    caption.shrink2(vec2(12., 0.)),
                    egui::Label::new(secondary(self.menu.language.text("Tracks")))
                        .halign(egui::Align::LEFT),
                );
                ui.painter().hline(
                    caption.x_range(),
                    caption.bottom() - 0.5,
                    Stroke::new(1.0, themed(LINE)),
                );
                let body = ui.available_rect_before_wrap();

                arrangement.sync_selection(session, song);
                let open = arrangement.selection.map(|selection| selection.track);
                arrangement.sizing.slim_groups(ui, song, open);
                arrangement.lanes.begin(session);
                let outline = Outline::new(session, song);
                let links = GroupLinks::read(session);
                let (regular, returned) = outline.rows.split_at(outline.regular_count);
                let rows = Rows::new(&arrangement.sizing, regular, song, |_| 0.);
                let return_rows = Rows::new(&arrangement.sizing, returned, song, |_| 0.);
                let footer = arrangement.sizing.footer(body, return_rows.bottom());
                let mix = header_mix::HeaderMix::read(
                    ui,
                    session,
                    song,
                    arrangement.playhead,
                    self.mixer.tracks,
                    self.playing,
                );
                let mut cards = |ui: &mut Ui, pinned: bool, range: std::ops::Range<usize>, top| {
                    let (tracks, rows) = if pinned {
                        (returned, &return_rows)
                    } else {
                        (regular, &rows)
                    };
                    arrangement.sizing.scroll_resize(ui, pinned);
                    for index in range {
                        let track = &song.tracks[tracks[index]];
                        let (rect, _) = ui.allocate_exact_size(
                            vec2(ui.available_width(), rows.height(index)),
                            Sense::hover(),
                        );
                        arrangement.track_header(
                            ui,
                            rect,
                            track,
                            session,
                            song,
                            &outline,
                            &links,
                            &mix,
                            self.menu,
                            self.show_cue,
                            self.processing.contains(&track.id),
                            &mut result,
                        );
                        let visible = rect.intersect(ui.clip_rect());
                        if ui.input(|i| {
                            i.pointer
                                .interact_pos()
                                .is_some_and(|p| visible.contains(p))
                        }) {
                            hovered = Some((track.id, visible));
                        }
                        // The column takes drops as it does beside the timeline (ArrangementView.cs:426).
                        let beat = arrangement.first_beat;
                        if device_drop::timeline_drop(
                            ui, visible, session, track.id, 0, beat, false,
                        ) {
                            device_drop::highlight(ui, visible, None);
                        }
                        if track.kind == "MIDI" {
                            let drop = KitDrop::take(ui, visible, session.stamp(), Some(track.id));
                            result.kit_drop = drop.or(result.kit_drop.take());
                        }
                        let edge = Rect::from_min_size(rect.right_bottom(), egui::Vec2::ZERO);
                        arrangement.row_resize_handles(
                            ui,
                            (rect, edge),
                            track,
                            song,
                            &outline,
                            (top, pinned),
                        );
                    }
                    if !pinned {
                        return;
                    }
                    let row = footer.master;
                    let builder = egui::UiBuilder::new().id(ui.id().with("master-row"));
                    ui.scope_builder(builder, |ui| {
                        arrangement.master_card(
                            ui,
                            session,
                            song,
                            row,
                            self.mixer,
                            self.playing,
                            self.menu.language,
                            &mut result,
                        );
                        ui.painter().hline(
                            row.x_range(),
                            row.top(),
                            Stroke::new(1.0, themed(LINE)),
                        );
                        let visible = row.intersect(footer.view);
                        let target = device_drop::Target::Master;
                        if device_drop::drop_on(ui, visible, session, target, None, None) {
                            device_drop::highlight(ui, visible, None);
                        }
                        let edge = Rect::from_min_size(row.right_bottom(), egui::Vec2::ZERO);
                        arrangement.sizing.master_handles(ui, row, edge);
                    });
                };
                let scroll = rows.show(
                    egui::ScrollArea::vertical()
                        .id_salt("modular-header-scroll")
                        .max_height((footer.view.top() - body.top()).max(0.))
                        .auto_shrink([false, false]),
                    ui,
                    0.,
                    |ui, range, top| cards(ui, false, range, top),
                );
                let below = Rect::from_min_max(
                    pos2(
                        body.left(),
                        (scroll.inner + rows.bottom()).max(scroll.inner_rect.top()),
                    ),
                    scroll.inner_rect.max,
                );
                let mut pane = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt("modular-returns")
                        .max_rect(footer.view),
                );
                pane.set_clip_rect(ui.clip_rect().intersect(footer.view));
                let shown = return_rows.show(
                    footer.scroll("modular-return-rows"),
                    &mut pane,
                    footer.master.height(),
                    |ui, range, top| cards(ui, true, range, top),
                );
                if below.is_positive() {
                    let target = device_drop::Target::NewTrack {
                        beat: arrangement.first_beat,
                        after: None,
                    };
                    device_drop::drop_on(ui, below, session, target, None, None);
                    let drop = KitDrop::take(ui, below, session.stamp(), None);
                    result.kit_drop = drop.or(result.kit_drop.take());
                }
                arrangement.sizing.footer_offset = shown.state.offset.y;
                ui.painter().hline(
                    body.x_range(),
                    footer.view.top(),
                    Stroke::new(1.0, themed(LINE)),
                );
                arrangement.finish_header_drag(
                    ui,
                    song,
                    &outline,
                    session,
                    scroll.inner_rect,
                    bounds.top(),
                    scroll.inner,
                    &rows,
                    &mut result.commands,
                );
                arrangement.lanes.end();
                arrangement.sizing.advance(ui, scroll.inner);
            });
        arrangement.sizing.column_handle(ui, bounds, columns);
        input.commands.extend(result.commands);
        input.kit_drop = result.kit_drop;
        input.add_track = result.add_track;
        input.track_navigation = result.track_navigation;
        if let Some((edit, tracks)) = result.track_edit {
            input
                .window_actions
                .push(crate::Action::TrackEdit(session.stamp(), edit, tracks));
        }
        if let Some((edit, tracks)) = result.track_freeze {
            input
                .window_actions
                .push(crate::Action::TrackFreeze(session.stamp(), edit, tracks));
        }
        if let Some(detail) = result.selection_detail {
            input
                .window_actions
                .push(crate::Action::ShowSelectionDetail(detail));
        }
        hovered
    }
}
