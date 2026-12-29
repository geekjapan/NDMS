// SPDX-License-Identifier: AGPL-3.0-only
// Preview arguments, surface names and content ordering follow Nota DAW at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors.

use serde_json::{Value, json};

use crate::{AppearanceLook, HostAction, HostRequest, HostRequestError, ThemeAction, ThemeDraft};

pub(crate) const MAX_SURFACE_NAMES: usize = 32;
pub(crate) const MAX_NAME_BYTES: usize = 64;
const MAX_PNG_BYTES: usize = 1_048_576;
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemePreviewSurface {
    Overview,
    TopBar,
    Arrangement,
    Mixer,
    DeviceRack,
    PianoRoll,
    Browser,
    Preferences,
    Menu,
    Dialog,
}

impl ThemePreviewSurface {
    const ALL: [Self; 10] = [
        Self::Overview,
        Self::TopBar,
        Self::Arrangement,
        Self::Mixer,
        Self::DeviceRack,
        Self::PianoRoll,
        Self::Browser,
        Self::Preferences,
        Self::Menu,
        Self::Dialog,
    ];

    fn metadata(self) -> (&'static str, &'static str) {
        match self {
            Self::Overview => (
                "overview",
                "The main workspace with a sample project or the owner's shared project",
            ),
            Self::TopBar => (
                "top-bar",
                "The transport row with sample or shared tempo and position",
            ),
            Self::Arrangement => ("arrangement", "Track headers, MIDI and audio clips"),
            Self::Mixer => (
                "mixer",
                "Channel strips and master for the synthetic project",
            ),
            Self::DeviceRack => (
                "device-rack",
                "A track instrument and effects in the device inspector",
            ),
            Self::PianoRoll => (
                "piano-roll",
                "The clip editor with synthetic notes and velocity",
            ),
            Self::Browser => (
                "browser",
                "The browser with sample entries or the owner's shared view",
            ),
            Self::Preferences => (
                "preferences",
                "The Settings panel with the Appearance controls",
            ),
            Self::Menu => ("menu", "The File menu and its project commands"),
            Self::Dialog => (
                "dialog",
                "The unsaved changes confirmation for the synthetic project",
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ThemePreview {
    pub theme: ThemeDraft,
    pub look: Option<AppearanceLook>,
    pub theme_accent: bool,
    surfaces: Vec<ThemePreviewSurface>,
    unknown: Vec<Option<String>>,
}

impl ThemePreview {
    pub fn surfaces(&self) -> &[ThemePreviewSurface] {
        &self.surfaces
    }

    pub(crate) fn parse(args: &Value) -> Result<Result<Self, Value>, String> {
        let look = args["look"].as_str().unwrap_or_default().trim();
        let look = if look.is_empty() {
            None
        } else if look.eq_ignore_ascii_case("new") {
            Some(AppearanceLook::New)
        } else if look.eq_ignore_ascii_case("classic") {
            Some(AppearanceLook::Classic)
        } else {
            return Err("Look must be new or classic".into());
        };
        let names = args["surfaces"].as_array();
        let mut wanted = Vec::new();
        let mut unknown: Vec<Option<String>> = Vec::new();
        for name in names.into_iter().flatten() {
            let name = if name.is_null() {
                None
            } else {
                Some(
                    name.as_str()
                        .filter(|name| name.len() <= MAX_NAME_BYTES)
                        .ok_or("Invalid preview surface name")?,
                )
            };
            if let Some(surface) = ThemePreviewSurface::ALL
                .into_iter()
                .find(|surface| Some(surface.metadata().0) == name)
            {
                wanted.push(surface);
            } else if !unknown.iter().any(|previous| previous.as_deref() == name) {
                unknown.push(name.map(str::to_owned));
            }
        }
        let surfaces = ThemePreviewSurface::ALL
            .into_iter()
            .filter(|surface| names.is_none_or(Vec::is_empty) || wanted.contains(surface))
            .collect();
        Ok(
            ThemeDraft::parse(args["theme"].as_str().unwrap_or_default())
                .map(|theme| Self {
                    theme,
                    look,
                    surfaces,
                    unknown,
                    theme_accent: args["accent"]
                        .as_str()
                        .is_some_and(|accent| accent.eq_ignore_ascii_case("theme")),
                })
                .map_err(|validation| header(&validation, &[], &[])),
        )
    }

    pub fn summary(&self) -> Value {
        header(self.theme.validation(), &self.surfaces, &self.unknown)
    }

    fn content(&self, images: Vec<Vec<u8>>) -> Result<Vec<Value>, HostRequestError> {
        if images.len() != self.surfaces.len()
            || images
                .iter()
                .any(|png| png.len() > MAX_PNG_BYTES || !png.starts_with(PNG_SIGNATURE))
        {
            return Err(HostRequestError::Failed);
        }
        let mut content = vec![text(self.summary().to_string())];
        for (surface, png) in self.surfaces.iter().zip(images) {
            let (name, description) = surface.metadata();
            content.push(text(format!("{name} — {description}")));
            content.push(json!({"type":"image", "data":crate::protocol::encode_base64(&png), "mimeType":"image/png"}));
        }
        Ok(content)
    }
}

fn header(
    validation: &Value,
    rendered: &[ThemePreviewSurface],
    unknown: &[Option<String>],
) -> Value {
    let rendered: Vec<_> = rendered
        .iter()
        .map(|surface| surface.metadata().0)
        .collect();
    json!({"validation":validation, "rendered":rendered, "unknown":unknown})
}

fn text(text: String) -> Value {
    json!({"type":"text", "text":text})
}

impl HostRequest {
    /// Return offscreen images only while this owner publication and project stamp are current.
    pub fn finish_theme_preview(
        self,
        stamp: ndms_session::Stamp,
        images: Result<Vec<Vec<u8>>, HostRequestError>,
    ) {
        let images = images.and_then(|images| {
            let HostAction::Theme(ThemeAction::Render(preview)) = &self.action else {
                return Err(HostRequestError::Unavailable);
            };
            preview.content(images)
        });
        let published = self.publications.lock().expect("MCP catalog lock");
        let owner_stamp = self.owner_stamp.lock().expect("MCP stamp lock");
        let result = if stamp != self.stamp
            || *owner_stamp != Some(stamp)
            || self.reply.is_closed()
            || published.host.version != self.version
            || !published.host.enabled(self.tool)
        {
            Err(HostRequestError::Disconnected)
        } else {
            images
        };
        let response = crate::protocol::content_response(self.rpc_id, result, stamp);
        let _ = self.reply.send(response);
    }
}
