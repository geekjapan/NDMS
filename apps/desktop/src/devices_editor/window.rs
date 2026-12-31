// SPDX-License-Identifier: AGPL-3.0-only
// Device window identity adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use std::collections::BTreeMap;

use eframe::egui::{
    self, Context, Id, LayerId, Order, ScrollArea, Ui, ViewportBuilder, ViewportClass,
    ViewportCommand, ViewportId,
};
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, RackEdit, Stamp, TrackId};

use crate::{settings::Language, theme};

use super::{
    Card, Chain, DeviceEditor, array, card_name, device_owner, find_card, kind, mosaic,
    stage_values,
};

use child::ChildWindow;

mod child;
pub(super) mod controls;
pub(super) use child::{
    ChildAddress, ChildOpen, PageMode, child_pop_out, rack_child_device, rack_child_open_controls,
    rack_command,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct Target {
    generation: u64,
    track: TrackId,
    device: DeviceId,
    child: Option<ChildAddress>,
}

impl Target {
    fn new(parent: Card<'_>, chain: Chain<'_>, child: Option<ChildAddress>) -> Self {
        Self {
            generation: chain.session.stamp().generation,
            track: chain.track,
            device: parent.id,
            child,
        }
    }

    fn resolve(self, session: &ProjectSession) -> Option<(Card<'_>, String, &serde_json::Value)> {
        if self.generation != session.stamp().generation {
            return None;
        }
        let (node, name) = device_owner(session, self.track)?;
        Some((
            find_card(session, self.track, node, self.device)?,
            name,
            node,
        ))
    }
}

/// The device editors that have a window of their own. Nota opens one per device
/// (`DeviceChainView.Window.cs`) and one per press inside a rack (`RackCardView.cs`).
#[derive(Default)]
pub(super) struct Windows {
    open: Vec<DeviceWindow>,
    opened: u64,
    /// The key in the dock that takes the focus back from a closed window.
    returning: Option<(Target, Option<PageMode>)>,
    /// A window is being drawn, not the dock.
    pub(super) drawing: bool,
    presets: child::Presets,
}

impl Windows {
    /// Whether a device of a track is shown in its own window instead of the dock.
    pub(super) fn hold(&self, track: TrackId, device: DeviceId) -> bool {
        self.open.iter().any(|window| {
            window.child.is_none() && (window.target.track, window.target.device) == (track, device)
        })
    }

    /// Whether any separate window shows this device or a child inside it.
    pub(super) fn has_device(&self, device: DeviceId) -> bool {
        self.open
            .iter()
            .any(|window| window.target.device == device)
    }

    pub(super) fn surfaces(&mut self) -> impl Iterator<Item = &mut Surface> {
        self.open.iter_mut().map(|window| &mut window.surface)
    }
}

struct DeviceWindow {
    /// Names the window for as long as it is open, wherever its device moves.
    id: u64,
    /// How many windows were open before it. They cascade where the platform has one window.
    place: usize,
    target: Target,
    stage: DeviceKind,
    opening: bool,
    focus_dock: bool,
    child: Option<ChildWindow>,
    surface: Surface,
}

impl DeviceWindow {
    fn viewport(&self) -> ViewportId {
        ViewportId::from_hash_of(self.key())
    }

    fn key(&self) -> (&'static str, u64) {
        ("detached-device-editor", self.id)
    }

    /// Where the window appears on a platform that has only one.
    fn embedded_at(&self, ctx: &Context) -> egui::Pos2 {
        let step = 24.0 * (self.place % 8) as f32;
        ctx.available_rect().left_top() + egui::Vec2::splat(16.0 + step)
    }
}

/// What an editor remembers about the device that it shows. The dock and every window have
/// their own, so that two devices can be edited side by side.
#[derive(Default)]
pub(super) struct Surface {
    pub(super) racks: super::RackInspector,
    rack_owner: Option<DeviceId>,
    pub(super) mosaic: mosaic::Editor,
    transfer: Option<super::transfer::InstrumentTransfer>,
    instrument_values: Option<super::InstrumentValues>,
    instrument_owner: Option<DeviceId>,
    aurora: super::aurora::Editor,
    sampler: super::sampler::Editor,
    rhythm_waveform: super::sampler::source::Source,
    grain: super::grain::Editor,
    automation_support: BTreeMap<DeviceId, super::AutomationSupport>,
    automation: BTreeMap<DeviceId, super::AutomationEditor>,
}

impl Surface {
    fn swap(&mut self, editor: &mut DeviceEditor, rack_child: bool) {
        use std::mem::swap;
        swap(&mut self.racks, &mut editor.racks);
        swap(&mut self.rack_owner, &mut editor.rack_owner);
        swap(&mut self.mosaic, &mut editor.mosaic);
        swap(&mut self.transfer, &mut editor.instrument_transfer);
        swap(&mut self.instrument_values, &mut editor.instrument_values);
        swap(&mut self.instrument_owner, &mut editor.instrument_owner);
        if rack_child {
            swap(&mut self.aurora, &mut editor.aurora);
        } else {
            editor.aurora.swap_view(&mut self.aurora);
        }
        swap(&mut self.sampler, &mut editor.sampler);
        swap(&mut self.rhythm_waveform, &mut editor.rhythm_waveform);
        swap(&mut self.grain, &mut editor.grain);
        swap(&mut self.automation_support, &mut editor.automation_support);
        swap(&mut self.automation, &mut editor.automation);
    }

    /// Exchange what is remembered about one device of a track with the dock.
    fn hand_over(&mut self, editor: &mut DeviceEditor, stage: DeviceKind) {
        if stage == DeviceKind::Instrument {
            self.swap(editor, false);
        } else {
            // The instrument of the track stays in the dock.
            std::mem::swap(&mut self.racks, &mut editor.racks);
            std::mem::swap(&mut self.rack_owner, &mut editor.rack_owner);
            std::mem::swap(&mut self.automation_support, &mut editor.automation_support);
            std::mem::swap(&mut self.automation, &mut editor.automation);
        }
    }
}
#[derive(Clone, Copy)]
pub(super) struct DockControls {
    pub(super) language: Language,
    restore: Option<Target>,
    restore_mode: Option<PageMode>,
}

impl DockControls {
    pub(super) fn restoring_child(self) -> bool {
        self.restore.is_some_and(|target| target.child.is_some())
    }

    pub(super) fn for_card(mut self, card: Card<'_>, chain: Chain<'_>) -> Self {
        self.restore = self.restore.filter(|target| {
            target.generation == chain.session.stamp().generation
                && target.track == chain.track
                && target.device == card.id
        });
        self
    }

    pub(super) fn window(language: Language) -> Self {
        Self {
            language,
            restore: None,
            restore_mode: None,
        }
    }
}

impl DeviceEditor {
    /// The track of the device that this window shows.
    pub(crate) fn window_track(&self, viewport: ViewportId) -> Option<TrackId> {
        self.windows
            .open
            .iter()
            .find(|window| !window.opening && window.viewport() == viewport)
            .map(|window| window.target.track)
    }

    /// The window that was opened last.
    #[cfg(test)]
    pub(crate) fn detached_target(&self) -> Option<(ViewportId, TrackId)> {
        let window = self.windows.open.last().filter(|window| !window.opening)?;
        Some((window.viewport(), window.target.track))
    }

    pub(crate) fn close_windows(&mut self) {
        self.windows.open.clear();
        self.windows.returning = None;
        self.cancel_dialogs();
    }

    pub(super) fn cancel_dialogs(&mut self) {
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
        self.show_hosted_chain(ui, session, track, language, commands, true);
    }

    pub(crate) fn show_clip_chain(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: Option<TrackId>,
        language: Language,
        commands: &mut Vec<Command>,
    ) {
        self.show_hosted_chain(ui, session, track, language, commands, false);
    }

    fn show_hosted_chain(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        track: Option<TrackId>,
        language: Language,
        commands: &mut Vec<Command>,
        root_dock: bool,
    ) {
        let (restore, restore_mode) = match self.windows.returning.take() {
            Some((target, mode)) => ((track == Some(target.track)).then_some(target), mode),
            None => (None, None),
        };
        if root_dock {
            let frame = ui.ctx().cumulative_frame_nr();
            let bounds = ui.clip_rect();
            ui.ctx().data_mut(|data| {
                data.insert_temp(egui::Id::new("palette-device-dock"), (frame, bounds));
            });
        }
        self.refresh(session, track);
        let area = ui.max_rect();
        self.show_chain(
            ui,
            session,
            track,
            language,
            commands,
            Some(DockControls {
                language,
                restore,
                restore_mode,
            }),
        );
        // A sample dropped beside the cards goes where the track takes one
        // (DeviceChainView.Drop.cs:108).
        if let Some(target) =
            track.and_then(|track| crate::arrangement::clip_sample_target(session, track))
        {
            super::sampler::FileDrop::drop_on(ui, area, session.stamp(), target);
        }
    }

    pub(crate) fn script_target(
        &self,
        ws: &crate::Workspace,
    ) -> Option<crate::custom_devices::Device> {
        let track = ws.selected_track()?;
        let session = &ws.session;
        let row = session.track_index(track)?;
        let stage = DeviceKind::Audio;
        let focused = self.palette_anchor(session, track);
        let device = array(&session.document().manifest()["tracks"][row]["devices"])
            .iter()
            .enumerate()
            .filter_map(|(index, value)| {
                crate::custom_devices::kind(stage, value)?;
                let id = session.device_id_at_track_index(row, stage, index)?;
                session
                    .plugin_id(id)
                    .ok()?
                    .is_none()
                    .then_some(crate::custom_devices::Device { track, id, stage })
            })
            .min_by_key(|d| Some(d.id) != focused)?;
        self.custom.can_edit_script().then_some(device)
    }

    pub(crate) fn edit_script(
        &mut self,
        ctx: &Context,
        stamp: Stamp,
        device: crate::custom_devices::Device,
    ) {
        self.select_palette_device(stamp, device.track, device.id);
        self.custom.edit_script = Some((stamp, device));
        self.open_detached(
            ctx,
            Target {
                generation: stamp.generation,
                track: device.track,
                device: device.id,
                child: None,
            },
            device.stage,
            None,
        );
    }

    /// Whether a separate window shows this card in place of the row.
    pub(super) fn is_in_window(&self, track: TrackId, device: DeviceId) -> bool {
        self.windows.hold(track, device)
    }

    /// The key that opens the card in a separate window, or brings that window forward.
    pub(super) fn pop_out_key(
        &mut self,
        ui: &mut Ui,
        card: Card<'_>,
        chain: Chain<'_>,
        dock: DockControls,
        size: egui::Vec2,
    ) -> bool {
        let target = Target::new(card, chain, None);
        let open = self.windows.hold(chain.track, card.id);
        let help = if open {
            controls::localized(
                dock.language,
                "Show the device's window",
                "このデバイスのウィンドウを表示",
            )
        } else {
            pop_out_hint(dock.language)
        };
        let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
        let button = response.on_hover_text(help);
        let style = ui.style().interact(&button);
        if button.hovered() || button.has_focus() {
            ui.painter().rect(
                rect.shrink(1.0),
                style.corner_radius,
                style.weak_bg_fill,
                style.bg_stroke,
                egui::StrokeKind::Inside,
            );
        }
        // A window with an arrow that leaves it. The bundled fonts have no such glyph.
        let stroke = egui::Stroke::new(1.2, style.text_color());
        let frame = egui::Rect::from_center_size(rect.center(), egui::vec2(9.0, 9.0));
        let painter = ui.painter();
        painter.line(
            vec![
                frame.center_top(),
                frame.left_top(),
                frame.left_bottom(),
                frame.right_bottom(),
                frame.right_center(),
            ],
            stroke,
        );
        painter.line_segment([frame.center(), frame.right_top()], stroke);
        painter.line(
            vec![
                frame.right_top() - egui::vec2(3.5, 0.0),
                frame.right_top(),
                frame.right_top() + egui::vec2(0.0, 3.5),
            ],
            stroke,
        );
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
        if !button.clicked() {
            return false;
        }
        self.open_detached(ui.ctx(), target, card.stage, None);
        !open
    }

    /// What the row shows in place of a card that is in the separate window.
    pub(super) fn show_away(&mut self, ui: &mut Ui, card: Card<'_>, chain: Chain<'_>) {
        let caption = chain.language.text("Open in its own window");
        let help = chain.language.text(
            "The editor is open in its own window. Click to bring it forward; \
             close the window to bring the editor back to the card.",
        );
        let mut size = ui.available_size();
        if super::row::is_stacked(ui) {
            size.y = 0.0;
        }
        let place = ui
            .add(
                egui::Button::new(theme::secondary(caption))
                    .frame_when_inactive(false)
                    .min_size(size),
            )
            .on_hover_text(help);
        if place.clicked() {
            self.select_one(Some(card.id));
            self.show_device_window_again(ui.ctx(), card, chain);
        }
    }

    pub(super) fn open_child(
        &mut self,
        ctx: &Context,
        parent: Card<'_>,
        chain: Chain<'_>,
        ChildOpen { address, mode }: ChildOpen,
    ) {
        let target = Target::new(parent, chain, Some(address));
        if let Some(child) = ChildWindow::new(chain.session, target.device, address, mode) {
            self.open_detached(ctx, target, parent.stage, Some(child));
        }
    }

    /// Bring the window of a device in the dock forward.
    pub(super) fn show_device_window_again(
        &mut self,
        ctx: &Context,
        card: Card<'_>,
        chain: Chain<'_>,
    ) {
        self.open_detached(ctx, Target::new(card, chain, None), card.stage, None);
    }

    fn open_detached(
        &mut self,
        ctx: &Context,
        target: Target,
        stage: DeviceKind,
        child: Option<ChildWindow>,
    ) {
        self.cancel_dialogs();
        if !self.windows.drawing {
            self.select_one(Some(target.device));
        }
        ctx.request_repaint();
        if child.is_none()
            && let Some(window) = self
                .windows
                .open
                .iter()
                .find(|window| window.child.is_none() && window.target == target)
        {
            ctx.send_viewport_cmd_to(window.viewport(), ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd_to(window.viewport(), ViewportCommand::Focus);
            ctx.request_repaint_of(window.viewport());
            ctx.move_to_top(LayerId::new(Order::Middle, Id::new(window.key())));
            return;
        }
        let mut surface = Surface::default();
        if child.is_none() && !self.windows.drawing {
            // The editor leaves the dock for the window with what it shows.
            surface.hand_over(self, stage);
        }
        self.windows.opened += 1;
        self.windows.open.push(DeviceWindow {
            id: self.windows.opened,
            place: self.windows.open.len() + usize::from(self.windows.drawing),
            target,
            stage,
            opening: true,
            focus_dock: true,
            child,
            surface,
        });
    }

    pub(crate) fn finish_child_window_edit(
        &mut self,
        session: &ProjectSession,
        stamp: Stamp,
        commands: &[Command],
    ) {
        for window in &mut self.windows.open {
            if let Some(child) = &mut window.child {
                child.finish_edit(&mut self.windows.presets, session, stamp, commands);
            }
        }
    }

    pub(crate) fn matches_rack_sample_popup(
        &self,
        session: &ProjectSession,
        destination: &ndms_session::PreparedSampleTarget,
    ) -> bool {
        use ndms_session::PreparedSampleTarget;
        let (rack, outer_chain, chain, stage, slot) = match *destination {
            PreparedSampleTarget::RackSamplerPopup {
                rack,
                outer_chain,
                chain,
            } => (rack, outer_chain, chain, DeviceKind::Instrument, 0),
            PreparedSampleTarget::RackChamber {
                rack,
                outer_chain,
                chain,
                slot,
            } => (rack, outer_chain, chain, DeviceKind::Audio, slot),
            _ => return false,
        };
        let address = ChildAddress::Rack {
            outer_chain,
            chain,
            stage,
            slot,
        };
        self.windows.open.iter().any(|window| {
            window.target.device == rack
                && window.target.resolve(session).is_some()
                && window
                    .child
                    .as_ref()
                    .is_some_and(|child| child.address(session) == Some(address))
        })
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
        self.windows.returning = None;
        if blocked {
            self.cancel_instrument_transfer();
        }
        let ids: Vec<_> = self.windows.open.iter().map(|window| window.id).collect();
        for id in ids {
            let position = |windows: &Windows| windows.open.iter().position(|w| w.id == id);
            let Some(index) = position(&self.windows) else {
                continue;
            };
            let mut window = self.windows.open.remove(index);
            if std::mem::take(&mut window.opening) {
                self.windows.open.insert(index, window);
                ctx.request_repaint();
                continue;
            }
            let rack_child = window.child.is_some();
            window.surface.swap(self, rack_child);
            self.windows.drawing = true;
            let next = self.show_device_window(
                ctx,
                session,
                language,
                blocked,
                commands,
                &mut shortcuts,
                &mut window,
            );
            self.windows.drawing = false;
            window.surface.swap(self, rack_child);
            match next {
                After::Keep => self.windows.open.insert(index, window),
                After::Close { restore } => {
                    let target = window.target;
                    let shown = self.shows_track((target.generation, target.track));
                    if restore && !blocked && window.child.is_none() && shown {
                        // The card gets its editor back.
                        self.select_one(Some(target.device));
                    }
                    if window.child.is_none()
                        && target.resolve(session).is_some()
                        && self.selected == Some(target.device)
                        && !self.racks.has_confirmation()
                        && self.instrument_transfer.is_none()
                    {
                        window.surface.racks.cancel_confirmation();
                        window.surface.transfer = None;
                        window.surface.hand_over(self, window.stage);
                    }
                    if restore && !blocked {
                        let mode = window.child.as_ref().map(|child| child.entry_mode);
                        self.windows.returning = Some((window.target, mode));
                    }
                    ctx.request_repaint();
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn show_device_window(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        language: Language,
        blocked: bool,
        commands: &mut Vec<Command>,
        shortcuts: &mut impl FnMut(&Context, bool),
        window: &mut DeviceWindow,
    ) -> After {
        if blocked {
            self.cancel_instrument_transfer();
        }
        let id = window.viewport();
        let window_id = Id::new(window.key());
        let at = window.embedded_at(ctx);
        let DeviceWindow {
            target,
            focus_dock,
            child,
            ..
        } = window;
        if target.generation != session.stamp().generation {
            return After::Close { restore: false };
        }
        if let Some(child) = child {
            target.child = child.address(session);
        }
        let target = *target;
        let focus_dock = std::mem::take(focus_dock);
        let tracks = array(&session.document().manifest()["tracks"]);
        let resolved = target
            .resolve(session)
            .filter(|_| child.is_none() || target.child.is_some());
        let Some((card, track_name, node)) = resolved else {
            return match child {
                Some(child) => {
                    show_unavailable(ctx, language, (window_id, at), id, child, shortcuts)
                }
                // Like Nota, the window of a device ends with it.
                None => After::Close { restore: false },
            };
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
        let mut mode = child.as_ref().map_or(PageMode::Gui, |child| child.mode);
        let child_page = child
            .as_mut()
            .zip(target.child)
            .and_then(|(child, address)| {
                let preset = self.windows.presets.of(session, child);
                Some((child.resolve(address, card, chain)?, preset))
            });
        if target.child.is_some() && child_page.is_none() {
            return After::Close { restore: false };
        }
        let (name, location, stage, builtin) = match child_page {
            Some((page, _)) => (
                &page.name,
                format!("{track_name} · {}", page.location),
                page.stage,
                page.builtin,
            ),
            None => (
                &card_name(card),
                format!(
                    "{track_name} · {} {}",
                    controls::stage_name(card.stage),
                    card.slot + 1
                ),
                card.stage,
                kind(card).unwrap_or(-1),
            ),
        };
        let view = match child_page {
            Some((page, _)) => page.view,
            None if stage == DeviceKind::Midi => super::midi_panel::view(card),
            None if stage == DeviceKind::Instrument => self
                .instrument_values
                .as_ref()
                .filter(|cached| {
                    cached.stamp == session.stamp() && cached.track == Some(target.track)
                })
                .and_then(|cached| {
                    controls::instrument_view(
                        builtin,
                        cached.values.as_ref()?.as_ref().ok().map(Vec::as_slice),
                    )
                }),
            _ => None,
        };
        let [width, height] = match view {
            Some((_, true)) => [280.0, 600.0],
            Some((_, false)) => [720.0, 600.0],
            None if stage == DeviceKind::Audio && matches!(builtin, 0 | 13) => [960.0, 600.0],
            // Auto Filter, Forge and Prism: the centre and side columns with their last rows.
            None if stage == DeviceKind::Audio && matches!(builtin, 7 | 17 | 21) => [720.0, 720.0],
            // CardWidth of the Sampler, Physical, Aurora, Bass, Grain, and Rhythm cards.
            None if stage == DeviceKind::Instrument && builtin == 1 => [780.0, 600.0],
            None if stage == DeviceKind::Instrument
                && (matches!(builtin, 2 | 5 | 7 | 10) || builtin == super::rhythm::KIND) =>
            {
                [720.0, 600.0]
            }
            None => [480.0, 600.0],
        };
        let title = format!("{name} · {track_name}");
        let voices = self
            .device_meters
            .as_ref()
            .and_then(|meters| match target.child {
                Some(address) => address.voice_count(chain, meters),
                None if stage == DeviceKind::Instrument => {
                    meters.active_voices(session, target.track)
                }
                _ => None,
            });
        let mut preset_id = child_page.and_then(|(_, preset)| preset);
        let mut child_commands = Vec::new();
        let plugins = if child_page.is_some_and(|(page, _)| page.drum_rack.is_some()) {
            self.browser_plugin_catalog(session.stamp().generation)
        } else {
            Vec::new()
        };
        #[cfg(any(
            target_os = "macos",
            all(
                any(windows, target_os = "linux"),
                any(target_arch = "x86_64", target_arch = "aarch64")
            )
        ))]
        let mut rack_activation = None;
        let mut open = true;
        let mut restore = false;
        let mut dock = false;
        crate::window_chrome::MAIN_CHROME.secondary(
            ctx,
            id,
            ViewportBuilder::default()
                .with_title(&title)
                .with_inner_size([width, height])
                .with_min_inner_size([280.0, 240.0]),
            language,
            |ctx, class| {
                let has_dialog = self.owns_dialog(true);
                let mut content = |ui: &mut Ui| {
                    if blocked {
                        ui.label(language.text("Finish the active operation to edit devices."));
                        return;
                    }
                    ui.horizontal_wrapped(|ui| {
                        let button = ui.button(language.text("Dock device editor"));
                        if focus_dock {
                            button.request_focus();
                        }
                        dock = button.clicked();
                        if class == ViewportClass::Embedded
                            || crate::window_chrome::MAIN_CHROME
                                == crate::window_chrome::Chrome::Native
                            || ctx.input(|input| input.viewport().fullscreen == Some(true))
                        {
                            ui.add(egui::Label::new(theme::strong(&title, 13.0)).truncate())
                                .on_hover_text(&title);
                        }
                    });
                    if dock {
                        return;
                    }
                    let edits = if child_page.is_some() {
                        &mut child_commands
                    } else {
                        &mut *commands
                    };
                    ui.horizontal_wrapped(|ui| {
                        if child_page
                            .is_some_and(|(page, _)| page.has_gui() && page.drum_rack.is_none())
                        {
                            mode.show(ui, language);
                        }
                        if let Some((index, mini)) = view
                            && let Some(next) = controls::size(ui, language, mini)
                        {
                            if let Some(address) = target.child {
                                address.write(
                                    card,
                                    chain,
                                    vec![(index, f32::from(next))],
                                    None,
                                    edits,
                                );
                            } else {
                                edits.push(Command::SetDeviceParameter {
                                    device: card.id,
                                    index,
                                    value: f64::from(next),
                                });
                            }
                        }
                        if let Some((page, _)) = child_page {
                            if let Some(bypass) = page.bypass
                                && let Some(bypassed) =
                                    controls::child_bypass(ui, language, name, bypass)
                                && let Some(address) = target.child
                            {
                                address.write(card, chain, Vec::new(), Some(bypassed), edits);
                            }
                        } else {
                            self.bypass_checkbox(ui, card, chain, name, edits);
                        }
                    });
                    let mosaic = (stage == DeviceKind::Instrument && builtin == mosaic::KIND)
                        .then_some(match target.child {
                            None => Some(mosaic::Target::Track {
                                track: chain.track,
                                device: card.id,
                            }),
                            Some(ChildAddress::Rack {
                                outer_chain, chain, ..
                            }) => Some(mosaic::Target::Rack {
                                rack: card.id,
                                outer_chain,
                                chain,
                            }),
                            Some(ChildAddress::Rhythm { .. }) => None,
                        })
                        .flatten();
                    if let Some(target) = mosaic {
                        self.mosaic
                            .sounds(ui, session, target, (language, false), edits);
                    } else if target.child.is_none() {
                        edits.extend(controls::track_preset(ui, card, chain));
                    } else if let Some(address) = target.child
                        && let Some(preset) =
                            controls::child_preset(ui, language, stage, builtin, preset_id)
                        && let Some(patch) = preset.patch(true)
                    {
                        let values = patch
                            .values
                            .into_iter()
                            .enumerate()
                            .filter_map(|(index, value)| Some((index, value?)))
                            .filter(|(index, _)| address.supports_parameter(builtin, *index))
                            .collect();
                        if stage == DeviceKind::Instrument && builtin == super::sampler::KIND {
                            address.write_sampler(card, None, None, values, edits);
                        } else {
                            address.write(card, chain, values, None, edits);
                            if let Some(source) = patch.grain_source
                                && let ChildAddress::Rack {
                                    outer_chain, chain, ..
                                } = address
                            {
                                edits.push(rack_command(
                                    card.id,
                                    outer_chain,
                                    RackEdit::LoadGrainSource { chain, source },
                                ));
                            }
                        }
                        preset_id = Some(&preset.id);
                    }
                    egui::TopBottomPanel::bottom(ui.id().with("device-window-status")).show_inside(
                        ui,
                        |ui| {
                            controls::footer(
                                ui,
                                language,
                                &location,
                                voices,
                                controls::badge(stage, builtin),
                            )
                        },
                    );
                    ScrollArea::vertical().show(ui, |ui| {
                        if let (Some((page, _)), Some(address)) = (child_page, target.child) {
                            let _text = theme::device_card_text(ui);
                            if let Some((_, mini)) = view {
                                ui.set_max_width(if mini { 260.0 } else { 700.0 });
                            }
                            if let Some(outer_chain) = page.drum_rack {
                                #[cfg(any(
                                    target_os = "macos",
                                    all(
                                        any(windows, target_os = "linux"),
                                        any(target_arch = "x86_64", target_arch = "aarch64")
                                    )
                                ))]
                                let queued = self.plugins.rack_request.take();
                                let open = self.racks.show_detached_drum(
                                    ui,
                                    chain,
                                    card,
                                    outer_chain,
                                    edits,
                                    super::racks::RackSurface {
                                        dock: Some(DockControls::window(language)),
                                        meters: self.device_meters.as_ref(),
                                        plugins: &plugins,
                                        plugin_visibility: &self.rack_plugin_visibility,
                                        #[cfg(any(
                                            target_os = "macos",
                                            all(
                                                any(windows, target_os = "linux"),
                                                any(
                                                    target_arch = "x86_64",
                                                    target_arch = "aarch64"
                                                )
                                            )
                                        ))]
                                        hosted: Some(&mut self.plugins),
                                    },
                                );
                                #[cfg(any(
                                    target_os = "macos",
                                    all(
                                        any(windows, target_os = "linux"),
                                        any(target_arch = "x86_64", target_arch = "aarch64")
                                    )
                                ))]
                                {
                                    if let Some((request, _)) = &self.plugins.rack_request {
                                        rack_activation =
                                            request.enabled.then(|| request.activation_command());
                                    } else {
                                        self.plugins.rack_request = queued;
                                    }
                                }
                                if let Some(open) = open {
                                    self.open_child(ui.ctx(), card, chain, open);
                                }
                            } else if let Some(place) = page.custom {
                                self.racks.show_detached_custom(
                                    ui,
                                    chain,
                                    card,
                                    place,
                                    page.bypass.is_some_and(|(bypassed, _)| bypassed),
                                    edits,
                                    super::racks::RackSurface {
                                        dock: Some(DockControls::window(language)),
                                        meters: self.device_meters.as_ref(),
                                        plugins: &[],
                                        plugin_visibility: &self.rack_plugin_visibility,
                                        #[cfg(any(
                                            target_os = "macos",
                                            all(
                                                any(windows, target_os = "linux"),
                                                any(
                                                    target_arch = "x86_64",
                                                    target_arch = "aarch64"
                                                )
                                            )
                                        ))]
                                        hosted: None,
                                    },
                                );
                            } else {
                                page.show(
                                    ui,
                                    mode,
                                    child::Context {
                                        effect_request: &mut self.effect_request,
                                        address,
                                        chain,
                                        parent: card,
                                        meters: self.device_meters.as_ref(),
                                    },
                                    edits,
                                    child::Editors {
                                        aurora: &mut self.aurora,
                                        grain: &mut self.grain,
                                        sampler: &mut self.sampler,
                                        mosaic: &mut self.mosaic,
                                        playhead: self.playhead,
                                    },
                                );
                            }
                        } else {
                            self.card(ui, card, chain, edits);
                        }
                    });
                };
                if class == ViewportClass::Embedded {
                    egui::Window::new(&title)
                        .id(window_id)
                        .default_pos(at)
                        .open(&mut open)
                        .default_size([width - 20.0, height - 30.0])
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
                if open && !dock {
                    let showing_dialog = self.owns_dialog(true);
                    if !blocked {
                        let rack_edits = if child_page.is_some() {
                            &mut child_commands
                        } else {
                            &mut *commands
                        };
                        self.show_dialogs(ctx, session, target.track, true, rack_edits);
                    }
                    if class != ViewportClass::Embedded && !has_dialog && !showing_dialog {
                        shortcuts(ctx, false);
                    }
                }
                restore |= class == ViewportClass::Embedded || dock;
            },
        );
        if !open || dock {
            return After::Close { restore };
        }
        if let Some(child) = child {
            child.mode = mode;
            child.shown = (title, [width, height]);
            #[cfg(any(
                target_os = "macos",
                all(
                    any(windows, target_os = "linux"),
                    any(target_arch = "x86_64", target_arch = "aarch64")
                )
            ))]
            if child_commands.is_empty()
                && let Some(command) = rack_activation
            {
                child.expect_edit(session.stamp(), &[command], preset_id);
            }
            child.expect_edit(session.stamp(), &child_commands, preset_id);
            commands.extend(child_commands);
        }
        After::Keep
    }
}

/// What becomes of a window once it was drawn.
enum After {
    Keep,
    /// `restore` gives the focus back to the dock.
    Close {
        restore: bool,
    },
}

/// The device left its rack. Nota keeps the window, and shows the device again when an undo
/// brings it back (`DeviceEditTarget`).
fn show_unavailable(
    ctx: &Context,
    language: Language,
    (window_id, at): (Id, egui::Pos2),
    id: ViewportId,
    child: &ChildWindow,
    shortcuts: &mut impl FnMut(&Context, bool),
) -> After {
    let (title, size) = &child.shown;
    let mut open = true;
    let mut restore = false;
    let content = |ui: &mut Ui| {
        ui.label(theme::secondary(
            language.text("This device is no longer in the rack."),
        ));
    };
    crate::window_chrome::MAIN_CHROME.secondary(
        ctx,
        id,
        ViewportBuilder::default()
            .with_title(title)
            .with_inner_size(*size)
            .with_min_inner_size([280.0, 240.0]),
        language,
        |ctx, class| {
            if class == ViewportClass::Embedded {
                egui::Window::new(title)
                    .id(window_id)
                    .default_pos(at)
                    .open(&mut open)
                    .min_width(260.0)
                    .collapsible(false)
                    .show(ctx, content);
                restore = true;
            } else if ctx.input(|input| input.viewport().close_requested()) {
                open = false;
                restore = ctx.input(|input| input.focused);
            } else {
                shortcuts(ctx, true);
                egui::CentralPanel::default().show(ctx, content);
                shortcuts(ctx, false);
            }
        },
    );
    if open {
        After::Keep
    } else {
        After::Close { restore }
    }
}

fn pop_out_hint(language: Language) -> &'static str {
    controls::localized(
        language,
        "Open this device in a separate window",
        "このデバイスを別ウィンドウで開く",
    )
}

#[cfg(test)]
mod tests;
