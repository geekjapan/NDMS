// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Context};
use ndms_mcp::{
    AppearanceAction, HostAction, HostRequest, HostRequestError, McpServer, ThemeAction,
    ThemeDraft, ThemeReceipt, theme_template,
};
use ndms_session::Stamp;

use crate::{settings::Settings, theme, workspace_ui::PreviewScene};

mod save;
use save::SavedTheme;

#[derive(Default)]
pub(super) struct Reviews {
    share: bool,
    allow_changes: bool,
    allow_save: bool,
    allow_render: bool,
    live_preview: bool,
    render: Option<std::thread::JoinHandle<()>>,
    pending: Option<HostRequest>,
    saved: Option<SavedTheme>,
    replacement: Option<SavedTheme>,
}

impl Reviews {
    pub(super) fn controls(&mut self, ui: &mut egui::Ui, server: &mut McpServer) {
        if ui
            .checkbox(&mut self.share, "Share the current desktop appearance")
            .on_hover_text(loc(
                "Includes the desktop's loaded themes and their color, font, and radius settings.",
            ))
            .changed()
            && !self.share
        {
            server.set_appearance_view(None);
        }
        ui.checkbox(
            &mut self.allow_changes,
            loc("Review desktop appearance changes"),
        );
        ui.checkbox(
            &mut self.allow_save,
            loc("Review theme saves and replacements"),
        );
        ui.checkbox(
            &mut self.allow_render,
            loc("Allow offscreen theme previews"),
        )
        .on_hover_text(loc(
            "Use a sample workspace by default. Requests may use the current Appearance look.",
        ));
        if self.allow_render {
            if crate::settings::settings_switch(
                ui,
                &mut self.live_preview,
                "Include the current project and browser in theme previews",
            )
            .changed()
            {
                // Invalidate pending replies before publishing the new scope on the next sync.
                server.set_theme_render_enabled(false);
            }
            ui.small(loc("Local clients can see track names, searches, file names and paths in images. This permission ends when you change projects."));
        } else {
            self.revoke_live_preview(server);
        }
    }

    pub(super) fn revoke_live_preview(&mut self, server: &mut McpServer) {
        if std::mem::take(&mut self.live_preview) {
            server.set_theme_render_enabled(false);
        }
    }

    pub(super) fn preview_scene(
        &self,
        app: &crate::Desktop,
        ctx: &Context,
        request: &HostRequest,
    ) -> PreviewScene {
        if self.allow_render
            && self.live_preview
            && !app.settings.has_script_preview()
            && !app.show_welcome
            && self.render.as_ref().is_none_or(|job| job.is_finished())
            && let HostAction::Theme(ThemeAction::Render(preview)) = request.action()
        {
            return app.theme_preview_scene(ctx, preview);
        }
        app.settings.offscreen_appearance().into()
    }

    pub(super) fn sync(&mut self, server: &mut McpServer, settings: &mut Settings) {
        if !self.allow_save {
            self.saved = None;
            self.replacement = None;
        }
        if !self.allow_changes {
            settings.revert_mcp_theme();
        }
        self.sync_view(server, settings);
        server.set_theme_save_enabled(self.allow_save);
        server.set_theme_render_enabled(self.allow_render);
    }

    pub(super) fn sync_view(&self, server: &mut McpServer, settings: &Settings) {
        let private = settings.has_script_preview();
        server.set_appearance_requests_enabled(self.allow_changes && !private);
        server.set_desktop_appearance(
            (self.share && !private).then(|| {
                (
                    settings.mcp_appearance_view(),
                    theme::templates(),
                    settings.mcp_user_theme_view(),
                )
            }),
            settings.mcp_preview_id().map(str::to_owned),
        );
    }

    fn permitted(&self, action: &HostAction) -> bool {
        match action {
            HostAction::Appearance(_)
            | HostAction::Theme(ThemeAction::TryOn(_) | ThemeAction::Revert) => self.allow_changes,
            HostAction::Theme(ThemeAction::Save(_) | ThemeAction::Update(_)) => self.allow_save,
            _ => false,
        }
    }

    pub(super) fn submit(
        &mut self,
        request: HostRequest,
        stamp: Stamp,
        scene: PreviewScene,
        settings: &Settings,
    ) {
        if matches!(request.action(), HostAction::Theme(ThemeAction::Render(_))) {
            if !self.allow_render || self.render.as_ref().is_some_and(|job| !job.is_finished()) {
                request.finish(Err(HostRequestError::Unavailable), stamp);
                return;
            }
            self.render = std::thread::Builder::new()
                .name("ndms-theme-preview".into())
                .spawn(move || {
                    let HostAction::Theme(ThemeAction::Render(preview)) = request.action() else {
                        unreachable!();
                    };
                    let images = crate::workspace_ui::render_theme(preview, scene, || {
                        request.is_cancelled()
                    });
                    request.finish_theme_preview(stamp, images);
                })
                .ok();
            return;
        }
        if !self.permitted(request.action()) || self.pending.is_some() {
            request.finish(Err(HostRequestError::Unavailable), stamp);
        } else {
            self.replacement = match request.action() {
                HostAction::Theme(ThemeAction::Update(draft)) => {
                    let Some(target) = self.update_target(settings, draft) else {
                        let _ = request.commit_theme(stamp, |_| Ok(receipt(settings, false)));
                        return;
                    };
                    Some(target)
                }
                _ => None,
            };
            self.pending = Some(request);
        }
    }

    pub(super) fn show(&mut self, ctx: &Context, stamp: Stamp, settings: &mut Settings) -> bool {
        let Some(request) = self.pending.take() else {
            return false;
        };
        if !self.permitted(request.action())
            || conflicts_with_script(request.action(), settings)
            || stamp != request.expected_stamp()
            || request.is_cancelled()
        {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return false;
        }
        if matches!(request.action(), HostAction::Theme(ThemeAction::TryOn(draft)) if !settings.supports_mcp_theme(draft))
            || matches!(request.action(), HostAction::Theme(ThemeAction::Save(draft) | ThemeAction::Update(draft)) if filename(draft).is_none())
        {
            request.finish(Err(HostRequestError::Unavailable), stamp);
            return false;
        }
        let (message, button) = prompt(request.action());
        enum Choice {
            Decline,
            Approve,
            Install,
        }
        let modal = egui::Modal::new("mcp-appearance-review".into()).show(ctx, |ui| {
            ui.set_width(380.);
            ui.heading(loc("Review desktop appearance request"));
            ui.label(message);
            if let Some(file) = &self.replacement {
                ui.label(file.path.display().to_string());
            }
            ui.horizontal_wrapped(|ui| {
                if ui.button(loc("Decline")).clicked() {
                    return Some(Choice::Decline);
                }
                if matches!(request.action(), HostAction::Theme(ThemeAction::Save(_)))
                    && settings.themes_root().is_some()
                    && !settings.is_open()
                    && ui.button(loc("Save in Themes")).clicked()
                {
                    return Some(Choice::Install);
                }
                ui.button(button).clicked().then_some(Choice::Approve)
            })
            .inner
        });
        match modal.inner {
            Some(Choice::Approve) => {
                self.approve(ctx, stamp, settings, request, choose_destination)
            }
            Some(Choice::Install) => {
                let root = settings.themes_root().unwrap().to_owned();
                self.approve(ctx, stamp, settings, request, |name| Some(root.join(name)));
            }
            Some(Choice::Decline) => request.finish(Err(HostRequestError::Denied), stamp),
            None if modal.should_close() => request.finish(Err(HostRequestError::Denied), stamp),
            None => self.pending = Some(request),
        }
        true
    }
}

pub(crate) fn prompt(action: &HostAction) -> (String, &'static str) {
    match action {
        HostAction::Appearance(action) => (
            match action {
                AppearanceAction::SetLook(look) => format!("Set the look to {}", look.label()),
                AppearanceAction::ApplyTheme(look) => {
                    format!("Wear and store {}", look.label())
                }
                AppearanceAction::ApplyBuiltIn(theme) => {
                    format!("Wear and store {}", theme.label())
                }
                AppearanceAction::ApplyUserTheme(draft) => {
                    format!("Wear and store {} ({})", name(draft), draft.id())
                }
            },
            "Apply appearance",
        ),
        HostAction::Theme(ThemeAction::TryOn(draft)) => {
            (format!("Temporarily wear {}", name(draft)), "Try on")
        }
        HostAction::Theme(ThemeAction::Revert) => {
            ("Restore the stored appearance".to_owned(), "Restore")
        }
        HostAction::Theme(ThemeAction::Save(draft)) => (
            format!(
                "Save {} as a new theme file ({}.json)",
                name(draft),
                draft.id()
            ),
            "Choose location…",
        ),
        HostAction::Theme(ThemeAction::Update(draft)) => (
            format!(
                "Replace the saved theme {} with {}? This changes the file without applying the theme.",
                draft.id(),
                name(draft)
            ),
            "Replace this theme",
        ),

        HostAction::Theme(ThemeAction::Render(preview)) => (
            format!(
                "Show {} previews of {} here. Overview, transport and browser use your current workspace. The script receives no images.",
                preview.surfaces().len(),
                name(&preview.theme)
            ),
            "Show previews",
        ),
        _ => unreachable!("expected an appearance request"),
    }
}

pub(crate) fn choose_destination(filename: &str) -> Option<PathBuf> {
    crate::chooser::FileDialog::new()
        .set_title("Save standalone theme")
        .set_file_name(filename)
        .add_filter("Theme JSON", &["json"])
        .save_file()
}

fn conflicts_with_script(action: &HostAction, settings: &Settings) -> bool {
    settings.has_script_preview()
        && matches!(
            action,
            HostAction::Appearance(_)
                | HostAction::Theme(ThemeAction::TryOn(_) | ThemeAction::Revert)
        )
}

impl Reviews {
    fn approve(
        &mut self,
        ctx: &Context,
        stamp: Stamp,
        settings: &mut Settings,
        request: HostRequest,
        choose_destination: impl FnOnce(&str) -> Option<PathBuf>,
    ) {
        if request.is_cancelled() || conflicts_with_script(request.action(), settings) {
            request.finish(Err(HostRequestError::Disconnected), stamp);
            return;
        }
        match request.action() {
            HostAction::Appearance(_) => {
                let _ = request.commit_desktop_appearance(stamp, |action| {
                    if settings.apply_mcp_appearance(ctx, action) {
                        Ok((
                            settings.mcp_appearance_view(),
                            Some(settings.mcp_user_theme_view()),
                        ))
                    } else {
                        Err(HostRequestError::Unavailable)
                    }
                });
            }
            HostAction::Theme(ThemeAction::TryOn(_) | ThemeAction::Revert) => {
                let _ = request.commit_theme(stamp, |action| {
                    match action {
                        ThemeAction::TryOn(theme) if settings.try_mcp_theme(ctx, theme) => {}
                        ThemeAction::TryOn(_) => return Err(HostRequestError::Unavailable),
                        ThemeAction::Revert => settings.revert_mcp_theme(),
                        ThemeAction::Save(_) | ThemeAction::Update(_) | ThemeAction::Render(_) => {
                            unreachable!("wear or revert only")
                        }
                    }
                    Ok(receipt(settings, false))
                });
            }
            HostAction::Theme(ThemeAction::Save(draft) | ThemeAction::Update(draft)) => {
                let previous = self.replacement.take();
                let path = if matches!(request.action(), HostAction::Theme(ThemeAction::Update(_)))
                {
                    previous.as_ref().map(|file| file.path.clone())
                } else {
                    filename(draft).as_deref().and_then(choose_destination)
                };
                let Some(path) = path else {
                    request.finish(Err(HostRequestError::Denied), stamp);
                    return;
                };
                let _ = request.commit_theme(stamp, |action| {
                    let (ThemeAction::Save(draft) | ThemeAction::Update(draft)) = action else {
                        unreachable!("save action required")
                    };
                    let installed = path.parent() == settings.themes_root();
                    let saved = SavedTheme::write(&path, draft, previous.as_ref(), installed);
                    let success = saved.is_some();
                    if success {
                        self.saved = saved;
                        if installed {
                            settings.reload_user_themes();
                        }
                    }
                    Ok(receipt(settings, success))
                });
            }
            _ => request.finish(Err(HostRequestError::Unavailable), stamp),
        }
    }
}

fn receipt(settings: &Settings, saved: bool) -> ThemeReceipt {
    ThemeReceipt {
        preview: settings.mcp_preview_id().map(str::to_owned),
        worn: settings.mcp_appearance_view().worn,
        saved,
    }
}

fn name(theme: &ThemeDraft) -> &str {
    theme.data()["name"].as_str().expect("validated theme name")
}

pub(crate) fn filename(theme: &ThemeDraft) -> Option<String> {
    let id = theme.id();
    (id.len() <= 120
        && !matches!(
            id,
            "ndms-studio"
                | "ndms-classic"
                | "studio-dark"
                | "studio-light"
                | "ember-graphite"
                | "ember-paper"
        ))
    .then(|| format!("{id}.json"))
}

pub(crate) fn save_fresh(path: &Path, draft: &ThemeDraft) -> bool {
    SavedTheme::write(path, draft, None, false).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_theme_save_keeps_existing_files_and_rejects_renames() {
        let directory = tempfile::tempdir().unwrap();
        let mut data = theme::templates().studio.data().clone();
        data["id"] = serde_json::json!("synthetic");
        let draft = theme_template(data).unwrap();
        let target = directory.path().join("synthetic.json");
        assert!(!save_fresh(&directory.path().join("other.json"), &draft));
        assert!(save_fresh(&target, &draft));
        let original = std::fs::read(&target).unwrap();
        let mut changed = draft.data().clone();
        changed["name"] = serde_json::json!("Other");
        assert!(!save_fresh(&target, &theme_template(changed).unwrap()));
        assert_eq!(std::fs::read(target).unwrap(), original);
    }
}

#[cfg(test)]
mod offscreen_tests;

#[cfg(test)]
pub(super) mod http_tests;
