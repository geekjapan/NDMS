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
}

impl ModularHeaders<'_> {
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        peaks: &[[f32; 2]],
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
                arrangement.sync_selection(session, song);
                let open = arrangement.selection.map(|selection| selection.track);
                arrangement.sizing.slim_groups(ui, song, open);
                let outline = Outline::new(session, song);
                let links = GroupLinks::read(session);
                let rows = Rows::new(&arrangement.sizing, &outline.rows, song, |_| 0.);
                let mix = header_mix::HeaderMix::read(
                    ui,
                    session,
                    song,
                    arrangement.playhead,
                    None,
                    false,
                );
                ui.spacing_mut().item_spacing.y = 0.;
                let scroll = rows.show(
                    egui::ScrollArea::vertical()
                        .id_salt("modular-header-scroll")
                        .auto_shrink([false, false]),
                    ui,
                    0.,
                    |ui, range, top| {
                        arrangement.sizing.scroll_resize(ui, false);
                        for index in range {
                            let track = &song.tracks[outline.rows[index]];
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
                            if let Some(levels) = peaks.get(track.number - 1) {
                                for (channel, &peak) in levels.iter().enumerate() {
                                    let width = (rect.width() - 8.)
                                        * ((20. * peak.max(1e-5).log10() + 60.) / 60.)
                                            .clamp(0., 1.);
                                    let start =
                                        rect.left_bottom() + vec2(4., -5. + 2. * channel as f32);
                                    // MeterBar.cs:103
                                    let tone =
                                        role(if peak > 1. { "MeterOver" } else { "MeterSafe" });
                                    ui.painter().line_segment(
                                        [start, start + vec2(width, 0.)],
                                        Stroke::new(1.5, tone),
                                    );
                                }
                            }
                            let edge = Rect::from_min_size(rect.right_bottom(), egui::Vec2::ZERO);
                            arrangement.row_resize_handles(
                                ui,
                                (rect, edge),
                                track,
                                song,
                                &outline,
                                (top, false),
                            );
                        }
                    },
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
                arrangement.sizing.advance(ui, scroll.inner);
            });
        arrangement.sizing.column_handle(ui, bounds, columns);
        input.commands.extend(result.commands);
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
        if result.selection_detail.is_some() {
            ui.ctx().request_repaint();
        }
        hovered
    }
}
