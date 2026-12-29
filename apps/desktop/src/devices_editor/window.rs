// SPDX-License-Identifier: AGPL-3.0-only
// Device window identity adapted from Nota DAW. Copyright (c) 2026 Nota DAW Team and contributors.

use eframe::egui::{self, Context, ScrollArea, Ui, ViewportBuilder, ViewportClass, ViewportId};
use ndms_session::{Command, DeviceId, DeviceKind, ProjectSession, RackEdit, Stamp, TrackId};

use crate::{settings::Language, theme};

use super::{
    Card, Chain, DeviceEditor, array, card_name, device_owner, find_card, kind, mosaic,
    stage_values,
};

mod child;
pub(super) mod controls;
pub(super) use child::{
    ChildAddress, ChildOpen, ChildWindow, PageMode, child_pop_out, rack_child_device,
    rack_child_open_controls, rack_command,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct Target {
    generation: u64,
    track: TrackId,
    device: DeviceId,
    child: Option<ChildAddress>,
}

impl Target {
    fn viewport(self) -> ViewportId {
        ViewportId::from_hash_of(("detached-device-editor", self))
    }

    fn new(parent: Card<'_>, chain: Chain<'_>, child: Option<ChildAddress>) -> Self {
        Self {
            generation: chain.session.stamp().generation,
            track: chain.track,
            device: parent.id,
            child,
        }
    }

    fn bring_forward(self, ctx: &Context) {
        ctx.send_viewport_cmd_to(self.viewport(), egui::ViewportCommand::Focus);
    }

    /// The device, the name of its track or the Master, and the row that holds it.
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

#[derive(Default)]
pub(super) enum EditorLocation {
    #[default]
    Docked,
    Opening(Target),
    Detached {
        target: Target,
        focus_dock: bool,
    },
    Returning(Target, Option<PageMode>),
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
    pub(crate) fn detached_target(&self) -> Option<(ViewportId, TrackId)> {
        match self.location {
            EditorLocation::Detached { target, .. } => Some((target.viewport(), target.track)),
            _ => None,
        }
    }

    pub(crate) fn close_window(&mut self) {
        self.location = EditorLocation::Docked;
        self.child_window = None;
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
        let (restore, restore_mode) = match self.location {
            EditorLocation::Returning(target, mode) => {
                self.location = EditorLocation::Docked;
                ((track == Some(target.track)).then_some(target), mode)
            }
            EditorLocation::Docked => (None, None),
            _ if super::row::is_narrow(ui) => {
                ui.label(theme::secondary(match language {
                    Language::English => "Device editor is open in a separate window.",
                    Language::Japanese => "デバイスエディターを別ウィンドウで表示中です。",
                }));
                return;
            }
            _ => (None, None),
        };
        if root_dock {
            let frame = ui.ctx().cumulative_frame_nr();
            let bounds = ui.clip_rect();
            ui.ctx().data_mut(|data| {
                data.insert_temp(egui::Id::new("palette-device-dock"), (frame, bounds));
            });
        }
        self.refresh(session, track);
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
            None,
        );
    }

    /// The device whose card, or a device inside it, is in the separate window.
    pub(super) fn window_device(&self) -> Option<DeviceId> {
        match self.location {
            EditorLocation::Opening(target) | EditorLocation::Detached { target, .. } => {
                Some(target.device)
            }
            _ => None,
        }
    }

    /// Whether the separate window shows this card in place of the row.
    pub(super) fn is_in_window(&self, track: TrackId, device: DeviceId) -> bool {
        matches!(
            self.location,
            EditorLocation::Opening(target) | EditorLocation::Detached { target, .. }
                if target.track == track && target.device == device && target.child.is_none()
        )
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
        let open = self.is_in_window(chain.track, card.id);
        let help = if open {
            controls::localized(dock.language, "Show window", "ウィンドウを表示")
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
        if open {
            target.bring_forward(ui.ctx());
        } else {
            self.open_detached(ui.ctx(), target, None);
        }
        !open
    }

    /// What the row shows in place of a card that is in the separate window.
    pub(super) fn show_away(&mut self, ui: &mut Ui, card: Card<'_>, chain: Chain<'_>) {
        let caption = controls::localized(
            chain.language,
            "Open in its own window",
            "別ウィンドウで表示中",
        );
        let help = controls::localized(
            chain.language,
            "The editor is open in its own window. Press to bring it forward.",
            "エディターは別ウィンドウにあります。押すと前面に出します。",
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
            Target::new(card, chain, None).bring_forward(ui.ctx());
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
        self.open_detached(
            ctx,
            target,
            Some(ChildWindow::new(target, chain.session, mode)),
        );
    }

    fn open_detached(&mut self, ctx: &Context, target: Target, child: Option<ChildWindow>) {
        self.racks.cancel_confirmation();
        self.cancel_instrument_transfer();
        self.select_one(Some(target.device));
        self.child_window = child;
        self.location = EditorLocation::Opening(target);
        ctx.request_repaint();
    }

    pub(crate) fn finish_child_window_edit(
        &mut self,
        session: &ProjectSession,
        stamp: Stamp,
        commands: &[Command],
    ) {
        if let Some(child) = &mut self.child_window {
            child.finish_edit(session, stamp, commands);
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
        let EditorLocation::Detached { target, .. } = self.location else {
            return false;
        };
        target.device == rack
            && target.child
                == Some(ChildAddress::Rack {
                    outer_chain,
                    chain,
                    stage,
                    slot,
                })
            && target.resolve(session).is_some()
            && self
                .child_window
                .as_ref()
                .is_some_and(|child| child.tracks_document(session.document()))
    }

    pub(crate) fn finish_rack_sample_assignment(
        &mut self,
        session: &ProjectSession,
        previous: &std::sync::Weak<ndms_project::ProjectDocument>,
    ) {
        if let Some(child) = &mut self.child_window {
            child.finish_sample_assignment(session, previous);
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
            EditorLocation::Returning(..) => {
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
        let Some((card, track_name, node)) = target.resolve(session) else {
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
        self.focus_instrument(target.device);
        let mut child = self.child_window.take();
        let mut mode = child.as_ref().map_or(PageMode::Gui, |child| child.mode);
        let (child_page, mut own) =
            match child.as_mut().and_then(|child| child.resolve(card, chain)) {
                Some((page, preset, own)) => (Some((page, preset)), Some(own)),
                None => (None, None),
            };
        if target.child.is_some() && child_page.is_none() {
            self.close_window();
            ctx.request_repaint();
            return;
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
        let id = target.viewport();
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
                        ui.label(match language {
                            Language::English => "Finish the active operation to edit devices.",
                            Language::Japanese => {
                                "デバイスを編集するには、進行中の操作を完了してください。"
                            }
                        });
                        return;
                    }
                    ui.horizontal_wrapped(|ui| {
                        let button = ui.button(match language {
                            Language::English => "Dock device editor",
                            Language::Japanese => "デバイスエディターをドックに戻す",
                        });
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
                    if target.child.is_none() {
                        edits.extend(controls::track_preset(ui, card, chain));
                    } else if let Some(address) = target.child
                        && let Some(preset) =
                            controls::child_preset(ui, language, stage, builtin, preset_id)
                        && let Some(patch) = preset.patch(true)
                    {
                        if preset.id == "mosaic/Init" {
                            if let ChildAddress::Rack {
                                outer_chain, chain, ..
                            } = address
                            {
                                let mosaic = mosaic::Target::Rack {
                                    rack: card.id,
                                    outer_chain,
                                    chain,
                                };
                                edits.push(mosaic.command(ndms_session::MosaicEdit::ResetCard));
                                preset_id = None;
                            }
                        } else {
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
                        if let (Some((page, _)), Some(address), Some(own)) =
                            (child_page, target.child, own.as_deref_mut())
                        {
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
                                        drum_audition: false,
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
                                        own,
                                        sampler: &mut self.sampler,
                                        mosaic: &mut self.mosaic,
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
                        .id(egui::Id::new(("detached-device-editor", target)))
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
        if matches!(self.location, EditorLocation::Opening(_)) {
            return;
        }
        if !open || dock {
            self.close_window();
            if restore && !blocked {
                self.location =
                    EditorLocation::Returning(target, child.as_ref().map(|child| child.entry_mode));
            }
            ctx.request_repaint();
        } else {
            if let Some(child) = &mut child {
                child.mode = mode;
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
            self.child_window = child;
            self.location = EditorLocation::Detached {
                target,
                focus_dock: false,
            };
        }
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
