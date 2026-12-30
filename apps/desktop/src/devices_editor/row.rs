// SPDX-License-Identifier: AGPL-3.0-only
// The row of device cards follows Nota DeviceChainView at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::f32::consts::FRAC_PI_2;

use eframe::egui::{
    self, Button, Margin, Rect, Response, RichText, ScrollArea, Sense, Stroke, Ui, UiBuilder, pos2,
    scroll_area::ScrollSource, vec2,
};
use ndms_session::{Command, DeviceId, DeviceKind, TrackId};

use super::{
    Card, Chain, DeviceEditor, available_devices, card_name, device_picker, effect_panel,
    external_midi, is_plugin, keys, kind, midi_panel, rack_kind, sampler,
    selection::bypassed,
    stage_label, stage_values,
    transfer::{DeviceDrag, HeaderDrag},
    unsupported, volt,
    window::{self, controls},
    xl,
};
use crate::{
    browser::device_drop,
    settings::Language,
    theme::{self, AMBER, LINE, PANEL, SUBTLE, WARNING, role_color},
};

/// Every card is this tall (DeviceCardKit.cs:75).
pub(super) const CARD_HEIGHT: f32 = 260.0;
/// The space between two cards and around the row (NotaGeometry.cs:92).
pub(super) const GAP: f32 = 6.0;
pub(super) const HEADER: f32 = 22.0;
const FOLDED: f32 = 28.0;
const SMALL: f32 = 260.0;
const LARGE: f32 = 700.0;
const ADD: f32 = 28.0;
const EMPTY_INSTRUMENT: f32 = 196.0;
const TOOLS: f32 = 236.0;
const KEY: f32 = 18.0;

/// A color of the theme's role, or the nearest color that the theme always has.
fn role(name: &str, fallback: egui::Color32) -> egui::Color32 {
    role_color(name, theme::color(fallback))
}

pub(super) fn is_folded(card: Card<'_>) -> bool {
    card.value["folded"].as_bool().unwrap_or(false)
}

/// What the header row of a card offers besides the name.
#[derive(Clone, Copy)]
pub(super) struct Header {
    pub(super) highlighted: bool,
    pub(super) draggable: bool,
    pub(super) removable: bool,
    pub(super) power: bool,
    pub(super) size: Option<Size>,
    pub(super) dock: Option<window::DockControls>,
}

#[derive(Clone, Copy)]
pub(super) struct Size {
    pub(super) index: usize,
    pub(super) current: xl::Size,
    pub(super) with_xl: bool,
}

#[derive(Default)]
pub(super) struct HeaderEdit {
    pub(super) size: Option<xl::Size>,
    pub(super) popped_out: bool,
    pub(super) remove: bool,
}

/// Marks a card in the stack for its content.
const STACK: &str = "device-stack";

/// How the row draws the chain of one track.
#[derive(Clone, Copy)]
pub(super) struct Row<'a> {
    pub(super) name: &'a str,
    pub(super) height: f32,
    /// Cards under each other, for a place too narrow for one.
    pub(super) stacked: bool,
    /// The card that is open in the panel over the row, and where that panel is.
    pub(super) panel: Option<(DeviceId, Rect)>,
    pub(super) dock: Option<window::DockControls>,
}

impl DeviceEditor {
    /// The size that the card keeps for itself, from its own parameter.
    pub(super) fn card_size(&self, card: Card<'_>, chain: Chain<'_>) -> Option<Size> {
        if is_plugin(card) {
            return None;
        }
        if let Some((index, current)) = xl::view(card) {
            return Some(Size {
                index,
                current,
                with_xl: true,
            });
        }
        let (index, small) = match card.stage {
            DeviceKind::Audio => effect_panel::compact_view(card),
            DeviceKind::Midi => midi_panel::view(card),
            DeviceKind::Instrument => self
                .instrument_values
                .as_ref()
                .filter(|cached| {
                    cached.stamp == chain.session.stamp() && cached.track == Some(chain.track)
                })
                .and_then(|cached| cached.values.as_ref()?.as_deref().ok())
                .and_then(|values| controls::instrument_view(kind(card)?, Some(values))),
        }?;
        Some(Size {
            index,
            current: if small {
                xl::Size::Small
            } else {
                xl::Size::Large
            },
            with_xl: false,
        })
    }

    /// The size keys of the header. The other cards draw theirs in the body.
    pub(super) fn header_size(&self, card: Card<'_>, chain: Chain<'_>) -> Option<Size> {
        match card.stage {
            DeviceKind::Audio => self.card_size(card, chain),
            DeviceKind::Instrument if matches!(kind(card), Some(keys::KIND | volt::KIND)) => {
                self.card_size(card, chain)
            }
            DeviceKind::Instrument | DeviceKind::Midi => None,
        }
    }

    /// The card's outer width: each body's own Width or WidthFor in Nota.
    pub(super) fn card_width(
        &self,
        ui: &Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        placement: xl::Placement,
    ) -> f32 {
        if is_folded(card) {
            return FOLDED;
        }
        if !matches!(placement, xl::Placement::Inline) {
            return SMALL;
        }
        if is_plugin(card) {
            return if ui.data(|data| data.get_temp(plugin_size(card.id))) == Some(true) {
                LARGE
            } else {
                SMALL
            };
        }
        if crate::custom_devices::kind(card.stage, card.value).is_some() {
            return match card.stage {
                _ if self.custom.has_free_card(card.id) => LARGE,
                DeviceKind::Audio => LARGE,
                DeviceKind::Midi => 300.0,
                DeviceKind::Instrument => 420.0,
            };
        }
        if rack_kind(card).is_some() {
            return LARGE;
        }
        if external_midi(card) {
            return SMALL;
        }
        if unsupported(card).is_some() {
            return if card.stage == DeviceKind::Instrument {
                170.0
            } else {
                190.0
            };
        }
        if card.stage == DeviceKind::Audio && kind(card) == Some(19) {
            return effect_panel::shutter::preferred_width(card.value);
        }
        match self.card_size(card, chain).map(|size| size.current) {
            Some(xl::Size::Small) => SMALL,
            _ if card.stage == DeviceKind::Instrument && kind(card) == Some(sampler::KIND) => 760.0,
            _ if card.stage == DeviceKind::Audio && kind(card) == Some(27) => 560.0,
            _ => LARGE,
        }
    }

    pub(super) fn show_row(
        &mut self,
        ui: &mut Ui,
        chain: Chain<'_>,
        row: Row<'_>,
        commands: &mut Vec<Command>,
    ) {
        let owner = chain.track;
        if row.stacked {
            let view = ui.clip_rect();
            ui.spacing_mut().item_spacing.y = GAP;
            ui.add(egui::Label::new(theme::strong(row.name, 15.0)).truncate());
            ui.separator();
            self.row_cards(ui, view, chain, row, commands);
            return;
        }
        ui.scope(|ui| {
            // A wheel that no control in a card took moves the row (DeviceChainView.cs:144-154).
            ui.style_mut().always_scroll_the_only_direction = true;
            // A mouse does not drag the row.
            let drag = ui.input(|input| input.has_touch_screen());
            ScrollArea::horizontal()
                .id_salt(("device-chain", owner))
                .scroll_source(ScrollSource {
                    drag,
                    ..ScrollSource::ALL
                })
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.style_mut().always_scroll_the_only_direction = false;
                    // A list that scrolls sideways keeps the height of what is around it, so
                    // the panel over the row would be part of it too.
                    let top = ui.max_rect().top();
                    let row_height = row.height + 2.0 * GAP;
                    let view = ui.clip_rect();
                    let view = view.intersect(view.with_min_y(top).with_max_y(top + row_height));
                    let empty = ui.interact(view, ui.id().with("empty"), Sense::CLICK);
                    if empty.clicked() {
                        self.select_one(None);
                    }
                    egui::Frame::new().inner_margin(GAP).show(ui, |ui| {
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = GAP;
                            self.row_cards(ui, view, chain, row, commands);
                        });
                    });
                });
        });
    }

    fn row_cards(
        &mut self,
        ui: &mut Ui,
        view: Rect,
        chain: Chain<'_>,
        row: Row<'_>,
        commands: &mut Vec<Command>,
    ) {
        let session = chain.session;
        let track = chain.track;
        let instruments = chain.node["type"].as_u64() == Some(1) && track != TrackId::MASTER;
        let target = if track == TrackId::MASTER {
            device_drop::Target::Master
        } else {
            device_drop::Target::track(track)
        };
        let mut cards = Vec::new();
        let mut dropped = false;
        for stage in [DeviceKind::Midi, DeviceKind::Instrument, DeviceKind::Audio] {
            if stage != DeviceKind::Audio && !instruments {
                continue;
            }
            let values = stage_values(chain.node, stage);
            let chain = Chain {
                len: values.len(),
                ..chain
            };
            if row.stacked {
                ui.push_id(stage_label(stage), |ui| {
                    self.stage_tools(ui, chain, stage, commands);
                });
            } else if stage == DeviceKind::Instrument && values.is_empty() {
                let rect = self.empty_instrument(ui, row.height);
                dropped |= device_drop::drop_on(ui, rect, session, target, Some(stage), None);
            }
            for (slot, value) in values.iter().enumerate() {
                let Some(id) = session.device_id(track, stage, slot) else {
                    continue;
                };
                let card = Card {
                    id,
                    stage,
                    slot,
                    value,
                };
                let placement = match row.panel {
                    _ if self.is_in_window(track, id) => xl::Placement::Away,
                    Some((owner, rect)) if owner == id => xl::Placement::Placeholder(rect),
                    _ => xl::Placement::Inline,
                };
                let rect = if row.stacked {
                    None
                } else {
                    let width = self.card_width(ui, card, chain, placement);
                    Some(ui.allocate_space(vec2(width, row.height)).1)
                };
                let rect = self.row_card(ui, rect, card, chain, commands, row.dock, placement);
                if stage == DeviceKind::Instrument {
                    dropped |= device_drop::drop_on(ui, rect, session, target, Some(stage), None);
                } else if track != TrackId::MASTER {
                    dropped |= device_drop::card_drop(
                        ui,
                        rect,
                        GAP,
                        row.stacked,
                        session,
                        track,
                        stage,
                        slot,
                    );
                }
                cards.push((card, rect));
            }
        }
        if row.stacked {
            self.add_key(ui, vec2(ui.available_width(), HEADER));
        } else {
            self.sends(ui, row.height, chain, commands);
            self.add_key(ui, vec2(ADD, row.height));
            self.tools(ui, chain, row, commands);
        }
        self.reorder(ui, view, chain, row.stacked, &cards, commands);
        if !dropped {
            device_drop::drop_on(ui, view, session, target, None, None);
        }
        let header = moved_focus(ui);
        if let Some(rect) = self.focused_control.take().or(header) {
            ui.scroll_to_rect(rect, None);
        }
    }

    /// Draws one card in its place in the row, or as tall as it needs in the stack.
    #[allow(clippy::too_many_arguments)]
    fn row_card(
        &mut self,
        ui: &mut Ui,
        place: Option<Rect>,
        card: Card<'_>,
        chain: Chain<'_>,
        commands: &mut Vec<Command>,
        dock: Option<window::DockControls>,
        placement: xl::Placement,
    ) -> Rect {
        let generation = chain.session.stamp().generation;
        // The separate window draws the same card, so its place in the row has its own identity.
        let name = if matches!(placement, xl::Placement::Away) {
            "device-card-away"
        } else {
            "device-card"
        };
        let builder = UiBuilder::new()
            .id((name, generation, card.id))
            .layout(egui::Layout::top_down(egui::Align::Min));
        let moving = egui::DragAndDrop::payload::<DeviceDrag>(ui.ctx())
            .is_some_and(|drag| drag.track == chain.track && drag.members.contains(&card.id));
        let mut draw = |ui: &mut Ui| {
            if moving {
                ui.multiply_opacity(0.55);
            }
            let _text = theme::device_card_text(ui);
            self.card_contents(ui, card, chain, commands, dock, placement);
        };
        let rect = if let Some(rect) = place {
            // Nothing on a card reaches the empty space behind it (DeviceChainView.cs:159-164).
            ui.interact(rect, ui.id().with(("card", card.id)), Sense::CLICK);
            let mut inner = ui.new_child(builder.max_rect(rect));
            inner.shrink_clip_rect(rect);
            draw(&mut inner);
            rect
        } else {
            let stack = egui::UiStackInfo::default().with_tag(STACK);
            ui.scope_builder(builder.ui_stack_info(stack), draw)
                .response
                .rect
        };
        if place.is_some() && self.is_selected(card.id) {
            // Outside the card, so its content keeps the size (Shell.cs, the selection ring).
            ui.painter().rect_stroke(
                rect.expand(2.0),
                theme::radius(theme::RadiusStep::Card, 4),
                Stroke::new(1.5, ui.visuals().selection.stroke.color),
                egui::StrokeKind::Outside,
            );
        }
        #[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
        crate::midi_monitor::marks::card(ui, rect, card.id);
        if place.is_some()
            && self.reveal == Some(card.id)
            && !matches!(placement, xl::Placement::Placeholder(_))
        {
            self.reveal = None;
            ui.scroll_to_rect(rect, None);
        }
        rect
    }

    /// The one line over a card's body: name, size, window, power and Remove
    /// (DeviceChainView.Shell.cs, BuildCardShell).
    pub(super) fn card_header(
        &mut self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        header: Header,
        commands: &mut Vec<Command>,
    ) -> (Response, HeaderEdit) {
        let name = card_name(card);
        let mut edit = HeaderEdit::default();
        let row = ui.horizontal(|ui| {
            ui.set_height(HEADER);
            ui.spacing_mut().item_spacing.x = 4.0;
            let sizes = header.size.map_or(0, |size| 2 + usize::from(size.with_xl));
            let keys = sizes
                + usize::from(header.dock.is_some())
                + usize::from(header.removable)
                + usize::from(header.power);
            let keys = keys as f32 * (KEY + ui.spacing().item_spacing.x);
            let title = title(
                ui,
                &name,
                vec2((ui.available_width() - keys).max(0.0), HEADER),
                header,
            );
            ui.spacing_mut().button_padding.x = 0.0;
            if let Some(size) = header.size {
                edit.size = size_keys(ui, chain.language, size);
            }
            if let Some(dock) = header.dock {
                edit.popped_out = self.pop_out_key(ui, card, chain, dock, vec2(KEY, HEADER));
            }
            if header.power {
                self.power_switch(ui, card, chain, &name, commands);
            }
            edit.remove = header.removable && remove_key(ui, &name);
            title
        });
        (row.inner, edit)
    }

    /// A folded card: power, the name from top to bottom, and Remove (DeviceChainView.Fold.cs).
    pub(super) fn folded_header(
        &self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        header: Header,
        commands: &mut Vec<Command>,
    ) -> (Response, HeaderEdit) {
        let name = card_name(card);
        let mut edit = HeaderEdit::default();
        let strip = ui.max_rect();
        ui.spacing_mut().button_padding = egui::Vec2::ZERO;
        ui.spacing_mut().item_spacing.y = 4.0;
        let title = ui
            .vertical_centered(|ui| {
                let handle = Rect::from_min_max(
                    strip.min + vec2(0.0, HEADER),
                    strip.max - vec2(0.0, HEADER),
                );
                let title = ui
                    .interact(handle, ui.id().with("folded-title"), header_sense(header))
                    .on_hover_text(&name);
                title.widget_info(|| {
                    egui::WidgetInfo::selected(
                        egui::WidgetType::Button,
                        title.enabled(),
                        header.highlighted,
                        &name,
                    )
                });
                let visuals = ui.style().interact_selectable(&title, header.highlighted);
                if title.hovered() || title.has_focus() {
                    ui.painter().rect_filled(handle, 2.0, visuals.weak_bg_fill);
                }
                let mut text = egui::text::LayoutJob::simple_singleline(
                    name.clone(),
                    theme::display(12.0),
                    visuals.text_color(),
                );
                text.wrap = egui::text::TextWrapping::truncate_at_width(handle.height());
                let text = ui.painter().layout_job(text);
                // Turned about its own corner, the text runs down from there and to the left.
                let corner = pos2(handle.center().x + 0.5 * text.size().y, handle.top());
                ui.painter().add(
                    egui::epaint::TextShape::new(corner, text, visuals.text_color())
                        .with_angle(FRAC_PI_2),
                );
                self.power_switch(ui, card, chain, &name, commands);
                title
            })
            .inner;
        if header.removable {
            let corner = pos2(strip.center().x - 0.5 * KEY, strip.bottom() - HEADER);
            let mut end = ui.new_child(
                UiBuilder::new().max_rect(Rect::from_min_size(corner, vec2(KEY, HEADER))),
            );
            edit.remove = remove_key(&mut end, &name);
        }
        (title, edit)
    }

    /// The bypass switch at the end of a header: on while the device works (SwitchTrack.cs).
    fn power_switch(
        &self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        name: &str,
        commands: &mut Vec<Command>,
    ) {
        let off = bypassed(card);
        ui.add_enabled_ui(self.can_bypass(card, chain, !off), |ui| {
            let (rect, mut response) = ui.allocate_exact_size(vec2(KEY, HEADER), Sense::click());
            let rail = Rect::from_center_size(rect.center(), vec2(18.0, 10.0));
            let (fill, knob, x) = if off {
                (
                    role("WellTrack", LINE),
                    role("TextTertiary", SUBTLE),
                    rail.left() + 5.0,
                )
            } else {
                (
                    role("Accent", AMBER),
                    role("TextOnAccent", PANEL),
                    rail.right() - 5.0,
                )
            };
            let painter = ui.painter();
            painter.rect_filled(rail, 5.0, fill);
            let at = pos2(x, rail.center().y);
            painter.rect_filled(Rect::from_center_size(at, vec2(7.0, 7.0)), 3.5, knob);
            if response.has_focus() {
                let ring = ui.visuals().widgets.active.fg_stroke;
                painter.rect_stroke(rail.expand(2.0), 5.0, ring, egui::StrokeKind::Outside);
            }
            response = response
                .on_hover_text(format!("Bypass {name}"))
                .on_disabled_hover_text("Plug-in playback requires explicit activation.");
            response.widget_info(|| {
                egui::WidgetInfo::selected(
                    egui::WidgetType::Checkbox,
                    response.enabled(),
                    off,
                    format!("Bypass {name}"),
                )
            });
            if response.clicked() {
                commands.push(Command::SetDeviceBypass {
                    device: card.id,
                    bypassed: !off,
                });
            }
        });
    }

    /// The place of the instrument on a track that has none (DeviceChainView.Instruments.cs).
    fn empty_instrument(&mut self, ui: &mut Ui, height: f32) -> Rect {
        let (rect, response) =
            ui.allocate_exact_size(vec2(EMPTY_INSTRUMENT, height), Sense::click());
        let response =
            response.on_hover_text(crate::settings::loc("Choose an instrument in the browser"));
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                response.enabled(),
                crate::settings::loc("Drop an instrument here, or press to browse instruments"),
            )
        });
        let edge = if response.hovered() || response.has_focus() {
            role("BorderStrong", SUBTLE)
        } else {
            role("BorderDefault", LINE)
        };
        dashed(ui, rect.shrink(0.5), edge);
        for (text, y) in [
            ("Drop instrument here", -9.0),
            ("click to browse instruments", 9.0),
        ] {
            ui.painter().text(
                rect.center() + vec2(0.0, y),
                egui::Align2::CENTER_CENTER,
                text,
                theme::display(12.0),
                theme::color(SUBTLE),
            );
        }
        self.find_instrument |= response.clicked();
        rect
    }

    /// The Inspector has no room to drag between cards that are open, so it keeps keys for that.
    pub(super) fn stacked_keys(
        &mut self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        commands: &mut Vec<Command>,
    ) {
        ui.horizontal_wrapped(|ui| {
            if card.stage == DeviceKind::Instrument {
                for (label, copy) in [("Move to track…", false), ("Copy to track…", true)] {
                    if ui.button(label).clicked() {
                        self.begin_instrument_transfer(card, chain, copy);
                    }
                }
            } else {
                let last = card.slot + 1 >= chain.len;
                for (label, slot) in [
                    ("Move up", card.slot.checked_sub(1)),
                    ("Move down", (!last).then_some(card.slot + 1)),
                ] {
                    if ui.add_enabled(slot.is_some(), Button::new(label)).clicked()
                        && let Some(index) = slot
                    {
                        commands.push(chain.move_card(card.id, index));
                    }
                }
            }
            if ui.button(crate::settings::loc("Remove")).clicked() {
                self.remove_cards(chain, &[card], commands);
            }
        });
    }

    fn add_key(&mut self, ui: &mut Ui, size: egui::Vec2) {
        let (rect, add) = ui.allocate_exact_size(size, Sense::click());
        let add = add.on_hover_text("Add an audio effect: search the browser");
        add.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                add.enabled(),
                "Add an audio effect",
            )
        });
        if add.hovered() || add.has_focus() {
            let fill = role("SurfaceHover", theme::color(LINE));
            ui.painter().rect_filled(rect, 4.0, fill);
        }
        // Its outline shows only while a device is dragged, so an empty dock stays quiet.
        if device_drop::is_dragging(ui.ctx()) {
            dashed(ui, rect.shrink(0.5), role("BorderStrong", SUBTLE));
        }
        let style = ui.style().interact(&add);
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "+",
            theme::display(16.0),
            style.text_color(),
        );
        self.find_effect |= add.clicked();
    }

    /// NDMS keeps its pickers after the row: Nota adds devices from the browser alone.
    fn tools(&mut self, ui: &mut Ui, chain: Chain<'_>, row: Row<'_>, commands: &mut Vec<Command>) {
        let (_, rect) = ui.allocate_space(vec2(TOOLS, row.height));
        let mut inner = ui.new_child(
            UiBuilder::new()
                .id_salt("tools")
                .max_rect(rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        inner.shrink_clip_rect(rect);
        ScrollArea::vertical()
            .id_salt("tools")
            .auto_shrink([false, false])
            .show(&mut inner, |ui| {
                ui.add(egui::Label::new(theme::strong(row.name, 15.0)).truncate());
                for stage in [DeviceKind::Midi, DeviceKind::Instrument, DeviceKind::Audio] {
                    if stage == DeviceKind::Audio
                        || chain.node["type"].as_u64() == Some(1) && chain.track != TrackId::MASTER
                    {
                        let chain = Chain {
                            len: stage_values(chain.node, stage).len(),
                            ..chain
                        };
                        ui.push_id(stage_label(stage), |ui| {
                            self.stage_tools(ui, chain, stage, commands);
                        });
                    }
                }
            });
    }

    fn stage_tools(
        &mut self,
        ui: &mut Ui,
        chain: Chain<'_>,
        stage: DeviceKind,
        commands: &mut Vec<Command>,
    ) {
        let Chain { session, track, .. } = chain;
        ui.horizontal_wrapped(|ui| {
            let label = ui.add(
                egui::Label::new(theme::strong(stage_label(stage), 13.0)).sense(Sense::click()),
            );
            if track == TrackId::MASTER {
                let label = "Add audio effect";
                if let Some(kind) = device_picker(ui, label, available_devices(stage)) {
                    commands.push(Command::AppendMasterBuiltinEffect { kind, preset: None });
                }
                return;
            }
            self.stage_clipboard(ui, &label, chain, commands);
            let target = device_drop::Target::track(track);
            device_drop::drop_on(ui, label.rect, session, target, Some(stage), None);
            if ui.is_enabled()
                && label
                    .dnd_hover_payload::<crate::custom_devices::library::Drag>()
                    .is_some_and(|drag| drag.entry.stage() == stage)
            {
                ui.painter().rect_stroke(
                    label.rect.expand(2.0),
                    2.0,
                    ui.visuals().selection.stroke,
                    egui::StrokeKind::Outside,
                );
                if let Some(drag) =
                    label.dnd_release_payload::<crate::custom_devices::library::Drag>()
                {
                    match (*drag).clone().insert(session, track) {
                        Ok(command) => commands.push(command),
                        Err(error) => {
                            ui.label(RichText::new(error).color(WARNING));
                        }
                    }
                }
            }
            let label = match stage {
                DeviceKind::Instrument => {
                    let index = session.track_index(track).expect("shown track");
                    commands.extend(self.choose_instrument(ui, session, track, index));
                    return;
                }
                DeviceKind::Midi => "Add MIDI effect",
                DeviceKind::Audio => "Add audio effect",
            };
            if let Some(builtin_kind) = device_picker(ui, label, available_devices(stage)) {
                commands.push(Command::InsertDevice {
                    track,
                    kind: stage,
                    builtin_kind,
                    index: chain.len,
                });
            }
        });
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        if stage == DeviceKind::Audio && track != TrackId::MASTER {
            self.plugins.catalog(
                ui,
                session,
                track,
                chain.len,
                &self.rack_plugin_visibility,
                commands,
            );
        }
    }

    /// Shows where the dragged cards land, and moves them there when they are let go
    /// (DeviceChainView.Clipboard.cs:700-822).
    fn reorder(
        &self,
        ui: &Ui,
        view: Rect,
        chain: Chain<'_>,
        stacked: bool,
        cards: &[(Card<'_>, Rect)],
        commands: &mut Vec<Command>,
    ) {
        if !self.can_drag(ui) {
            return;
        }
        let Some(drag) = egui::DragAndDrop::payload::<DeviceDrag>(ui.ctx()).filter(|drag| {
            drag.stamp == chain.session.stamp()
                && drag.track == chain.track
                && drag.stage != DeviceKind::Instrument
        }) else {
            return;
        };
        let Some((pointer, release)) = drag.header.pointer_in(ui, view) else {
            return;
        };
        let mut current: Vec<_> = cards
            .iter()
            .filter(|(card, _)| card.stage == drag.stage)
            .copied()
            .collect();
        let Some(&(_, last)) = current.last() else {
            return;
        };
        let past = |rect: Rect| {
            if stacked {
                // An open card is long, so its name is what the pointer passes.
                pointer.y > rect.top() + 1.0 + 0.5 * HEADER
            } else {
                pointer.x > rect.center().x
            }
        };
        let gap = current.iter().take_while(|(_, rect)| past(*rect)).count();
        let (beside, after) = current
            .get(gap)
            .map_or((last, true), |(_, rect)| (*rect, false));
        device_drop::insertion_line(ui, beside, GAP, stacked, after);
        if release.is_none() {
            return;
        }
        egui::DragAndDrop::clear_payload(ui.ctx());
        let (moved, mut order): (Vec<_>, Vec<_>) = current
            .iter()
            .copied()
            .partition(|(card, _)| drag.members.contains(&card.id));
        let at = gap - moved.iter().filter(|(card, _)| card.slot < gap).count();
        order.splice(at..at, moved);
        for (index, item) in order.into_iter().enumerate() {
            let device = item.0.id;
            if current[index].0.id != device {
                let old = current
                    .iter()
                    .position(|(card, _)| card.id == device)
                    .expect("reordered device");
                let item = current.remove(old);
                current.insert(index, item);
                commands.push(chain.move_card(device, index));
            }
        }
    }

    pub(super) fn can_drag(&self, ui: &Ui) -> bool {
        ui.is_enabled()
            && !self.racks.has_confirmation()
            && self.instrument_transfer.is_none()
            && !ui.input(HeaderDrag::input_interrupted)
    }
}

/// The Inspector, which Nota does not have, is narrower than the smallest card.
pub(super) fn is_narrow(ui: &Ui) -> bool {
    ui.available_width() < SMALL + 2.0 * GAP
}

/// Whether this card is in the stack, where it is as tall as its content.
pub(super) fn is_stacked(ui: &Ui) -> bool {
    ui.stack().iter().any(|ui| ui.info.tags.contains(STACK))
}

/// Whether the card is close enough to the view to draw its body. One card's width to either
/// side stays drawn, so Tab moves into the controls of a neighbor.
pub(super) fn is_near_view(ui: &Ui) -> bool {
    ui.ctx()
        .content_rect()
        .expand2(vec2(LARGE, CARD_HEIGHT))
        .intersects(ui.max_rect())
}

/// Where the keyboard focus went, when it has just moved to a control in this part of the row.
pub(super) fn moved_focus(ui: &Ui) -> Option<Rect> {
    let focused = ui.memory(|memory| memory.focused());
    let last = ui.id().with("followed-focus");
    let moved = ui.data_mut(|data| {
        let last = data.get_temp_mut_or_default::<Option<egui::Id>>(last);
        std::mem::replace(last, focused) != focused
    });
    let pressed = ui.input(|input| input.pointer.any_down() || input.pointer.any_released());
    // Reading a response while a button goes down takes the focus from a control that has just
    // asked for it.
    if !moved || pressed {
        return None;
    }
    let control = ui.ctx().read_response(focused?)?;
    (control.layer_id == ui.layer_id() && ui.min_rect().contains(control.rect.center()))
        .then_some(control.rect)
}

fn plugin_size(device: DeviceId) -> egui::Id {
    egui::Id::new(("plugin-card-full", device))
}

/// The card of a plug-in keeps its size outside the song, as in Nota (PluginCard.cs:62).
pub(super) fn remember_plugin_size(ui: &Ui, device: DeviceId, full: bool) {
    ui.data_mut(|data| data.insert_temp(plugin_size(device), full));
}

fn header_sense(header: Header) -> Sense {
    if header.draggable {
        Sense::click_and_drag()
    } else {
        Sense::click()
    }
}

fn title(ui: &mut Ui, name: &str, size: egui::Vec2, header: Header) -> Response {
    ui.scope(|ui| {
        ui.set_max_width(size.x);
        ui.add(
            Button::new(theme::strong(name, 13.0))
                .selected(header.highlighted)
                .sense(header_sense(header))
                .truncate()
                .min_size(size),
        )
        .on_hover_text(name)
    })
    .inner
}

fn size_keys(ui: &mut Ui, language: Language, size: Size) -> Option<xl::Size> {
    let mut picked = None;
    for (label, value, english, japanese) in xl::SIZES {
        if value == xl::Size::Xl && !size.with_xl {
            continue;
        }
        let selected = size.current == value;
        let help = controls::localized(language, english, japanese);
        let key = ui
            .add(
                Button::selectable(selected, RichText::new(label).size(10.0))
                    .min_size(vec2(KEY, KEY)),
            )
            .on_hover_text(help);
        key.widget_info(|| {
            egui::WidgetInfo::selected(
                egui::WidgetType::SelectableLabel,
                key.enabled(),
                selected,
                help,
            )
        });
        if key.clicked() && !selected {
            picked = Some(value);
        }
    }
    picked
}

/// The Remove key at the end of a card's header.
fn remove_key(ui: &mut Ui, name: &str) -> bool {
    let key = ui
        .add(
            Button::new("×")
                .frame_when_inactive(false)
                .min_size(vec2(KEY, KEY)),
        )
        .on_hover_text("Remove device");
    key.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            key.enabled(),
            format!("Remove {name}"),
        )
    });
    key.clicked()
}

fn dashed(ui: &Ui, rect: Rect, color: egui::Color32) {
    let corners = [
        rect.left_top(),
        rect.right_top(),
        rect.right_bottom(),
        rect.left_bottom(),
        rect.left_top(),
    ];
    ui.painter().extend(egui::Shape::dashed_line(
        &corners,
        Stroke::new(1.0, color),
        4.0,
        3.0,
    ));
}

/// The frame of a card in the row. A folded card keeps its strip free of side padding.
pub(super) fn card_frame(folded: bool) -> egui::Frame {
    let margin = if folded {
        Margin::symmetric(2, 0)
    } else {
        Margin {
            left: 6,
            right: 6,
            top: 0,
            bottom: 4,
        }
    };
    egui::Frame::new()
        .inner_margin(margin)
        .fill(role_color("SurfaceCard", theme::color(PANEL)))
        .corner_radius(theme::radius(theme::RadiusStep::Card, 4))
        .stroke(Stroke::new(1.0, role("BorderDefault", LINE)))
}

#[cfg(test)]
pub(super) mod tests;
