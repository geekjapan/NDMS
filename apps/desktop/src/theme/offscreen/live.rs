// SPDX-License-Identifier: AGPL-3.0-only
// Live surfaces follow SkinPreviewRenderer.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use crate::{Inspector, View, settings::Preferences};
use ThemePreviewSurface::{Browser, Overview, TopBar};

pub(crate) struct PreviewScene {
    pub(super) look: (AppearanceLook, theme::Appearance),
    pub(super) live: Option<Box<Snapshot>>,
}

impl From<(AppearanceLook, theme::Appearance)> for PreviewScene {
    fn from(look: (AppearanceLook, theme::Appearance)) -> Self {
        Self { look, live: None }
    }
}

pub(super) struct Snapshot {
    document: Arc<ProjectDocument>,
    assets: Assets,
    preferences: Preferences,
    selection: Option<(usize, Option<usize>)>,
    selected_device: Option<usize>,
    master_selected: bool,
    first_beat: f64,
    pixels_per_beat: f64,
    follow: bool,
    automation: bool,
    beat: f64,
    playing: bool,
    preparing: bool,
    view: View,
    inspector: Option<Inspector>,
    mixer: bool,
    browser: Option<BrowserState>,
    browser_visible: bool,
    editor: bool,
    devices: bool,
    maximized: bool,
    sizes: Sizes,
}

pub(super) struct Sizes {
    overview: [usize; 2],
    transport: [usize; 2],
    browser: [usize; 2],
}

impl Sizes {
    fn read(ctx: &Context) -> Self {
        let panel =
            |id: &str| egui::panel::PanelState::load(ctx, egui::Id::new(id)).map(|p| p.rect.size());
        let size = |part: ThemePreviewSurface, bounds: Option<egui::Vec2>| {
            let default = surface_info(part).1;
            let Some(bounds) = bounds.filter(|v| v.is_finite() && v.min_elem() >= 1.) else {
                return default;
            };
            // Keep the existing raster work limit even on a large or high-DPI monitor.
            let scale = (1920. / bounds.x).min(1080. / bounds.y).min(1.);
            [bounds.x, bounds.y].map(|n| (n * scale).round().max(1.) as usize)
        };
        Self {
            overview: size(Overview, ctx.input(|i| i.raw.screen_rect.map(|r| r.size()))),
            transport: size(TopBar, panel("transport")),
            browser: size(Browser, panel("sample-browser")),
        }
    }

    pub(super) fn get(&self, surface: ThemePreviewSurface) -> Option<[usize; 2]> {
        match surface {
            Overview => Some(self.overview),
            TopBar => Some(self.transport),
            Browser => Some(self.browser),
            _ => None,
        }
    }
}

impl Desktop {
    pub(crate) fn theme_preview_scene(
        &self,
        ctx: &Context,
        request: &ThemePreview,
    ) -> PreviewScene {
        let look = self.settings.offscreen_appearance();
        let wanted = request.surfaces();
        let Some(ws) = self.workspace.as_ref().filter(|_| {
            wanted
                .iter()
                .any(|s| matches!(s, Overview | TopBar | Browser))
        }) else {
            return look.into();
        };
        let a = &ws.arrangement;
        let selection = a
            .selection
            .and_then(|s| Some((ws.session.track_index(s.track)?, s.clip)));
        let selected_device = ws.selected_track().and_then(|track| {
            let id = self.device_editor.palette_anchor(&ws.session, track)?;
            ws.session.device_order().position(|d| d == id)
        });
        let mut assets = Assets::empty(false);
        assets.validation.clone_from(&ws.assets.validation);
        if wanted.contains(&Overview) {
            assets.waveforms.clone_from(&ws.assets.waveforms);
        }
        let show_detail = !ws.editor.is_floating();
        let browser_visible = self.browser_visible && !self.clip_maximized;
        let browser = (wanted.contains(&Browser) || browser_visible && wanted.contains(&Overview))
            .then(|| self.browser.theme_preview());
        let live = Snapshot {
            document: ws
                .session
                .document_identity()
                .upgrade()
                .expect("open document"),
            assets,
            preferences: self.settings.preview().clone(),
            selection,
            selected_device,
            master_selected: a.master_selected,
            first_beat: a.first_beat,
            pixels_per_beat: a.pixels_per_beat,
            follow: a.follow,
            automation: a.automation_mode,
            beat: self.playback.beat,
            playing: self.playback.playing,
            preparing: self.playback.preparing,
            view: self.view,
            inspector: self.show_inspector.then_some(self.inspector),
            mixer: self.show_mixer && !self.detached,
            browser,
            browser_visible,
            editor: show_detail && self.editor_visible,
            devices: show_detail && self.devices_detail_visible,
            maximized: self.clip_maximized,
            sizes: Sizes::read(ctx),
        };
        PreviewScene {
            look,
            live: Some(Box::new(live)),
        }
    }
}

impl Snapshot {
    pub(super) fn into_desktop(self, classic: bool) -> (Desktop, Sizes) {
        let mut desktop = Desktop::empty(None, Vec::new());
        desktop.settings.current = self.preferences;
        desktop.settings.current.classic = classic;
        desktop.settings.current.dock_sizes.assistant_shown = false;
        desktop.playback.beat = self.beat;
        desktop.playback.playing = self.playing;
        desktop.playback.preparing = self.preparing;
        desktop.view = self.view;
        desktop.show_inspector = self.inspector.is_some();
        desktop.inspector = self.inspector.unwrap_or_default();
        desktop.show_mixer = self.mixer;
        desktop.browser_visible = self.browser_visible;
        desktop.browser = self.browser.unwrap_or_default();
        desktop.editor_visible = self.editor;
        desktop.devices_detail_visible = self.devices;
        desktop.clip_maximized = self.maximized;

        // Session identifiers belong to the owner. Resolve them again by row in the snapshot.
        let session = ProjectSession::new((*self.document).clone());
        let mut arrangement = crate::arrangement::Arrangement::default();
        arrangement.first_beat = self.first_beat;
        arrangement.pixels_per_beat = self.pixels_per_beat;
        arrangement.follow = self.follow;
        arrangement.set_automation_mode(self.automation);
        arrangement.master_selected = self.master_selected;
        arrangement.selection = self.selection.and_then(|(row, clip)| {
            Some(Selection {
                track: session.track_id(row)?,
                clip,
            })
        });
        if let Some(selected) = arrangement.selection
            && let Some(device) = self
                .selected_device
                .and_then(|n| session.device_order().nth(n))
        {
            desktop
                .device_editor
                .select_palette_device(session.stamp(), selected.track, device);
        }
        desktop.workspace = Some(preview_workspace(session, self.assets, arrangement));
        (desktop, self.sizes)
    }
}
