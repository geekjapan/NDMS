// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::{
    sync::{
        Arc, Weak,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use ndms_mcp::{HostRequestError, ThemePreview};

use super::{render_surfaces, surface_info};

#[derive(Default)]
pub(crate) struct ScriptPreviews {
    worker: Option<JoinHandle<()>>,
    panel: Option<Preview>,
}

struct Preview {
    lease: Weak<()>,
    _visible: Arc<()>,
    summary: serde_json::Value,
    status: Status,
}

type Images = Vec<(&'static str, ColorImage)>;

enum Status {
    Rendering(Receiver<Result<Images, HostRequestError>>),
    Ready(Vec<(&'static str, TextureHandle)>),
    Failed,
}

impl ScriptPreviews {
    pub(crate) fn start(
        &mut self,
        ctx: &egui::Context,
        request: &ThemePreview,
        scene: super::PreviewScene,
        lease: Weak<()>,
    ) -> Result<(), &'static str> {
        if request.surfaces().is_empty() {
            return Err("No recognized theme preview surfaces");
        }
        if lease.strong_count() == 0 {
            return Err("Theme preview access expired");
        }
        if self.worker.as_ref().is_some_and(|job| !job.is_finished()) {
            return Err("A theme preview is already rendering");
        }

        let summary = request.summary();
        let request = request.clone();
        let visible = Arc::new(());
        let worker_visible = Arc::downgrade(&visible);
        let worker_lease = lease.clone();
        let (sender, receiver) = mpsc::sync_channel(1);
        let worker =
            thread::Builder::new()
                .name("ndms-script-theme-preview".into())
                .spawn(move || {
                    let cancelled =
                        || worker_lease.strong_count() == 0 || worker_visible.strong_count() == 0;
                    let result = render_surfaces(&request, scene, cancelled, |canvas| {
                        Ok(canvas.color_image())
                    })
                    .map(|images| {
                        request
                            .surfaces()
                            .iter()
                            .map(|&surface| surface_info(surface).0)
                            .zip(images)
                            .collect()
                    });
                    if !cancelled() {
                        let _ = sender.send(result);
                    }
                })
                .map_err(|_| "Could not start theme preview")?;
        self.worker = Some(worker);
        self.panel = Some(Preview {
            lease,
            _visible: visible,
            summary,
            status: Status::Rendering(receiver),
        });
        ctx.request_repaint();
        Ok(())
    }

    pub(crate) fn clear(&mut self) {
        self.panel = None;
    }

    pub(crate) fn show(&mut self, ui: &mut egui::Ui) {
        let Some(preview) = &mut self.panel else {
            return;
        };
        if preview.lease.strong_count() == 0 {
            self.clear();
            return;
        }
        let dismiss = ui.horizontal_wrapped(|ui| {
            ui.strong(loc("Theme preview"));
            ui.add(crate::theme::quiet_button(loc("Dismiss preview")))
                .clicked()
        });
        if dismiss.inner {
            self.clear();
            return;
        }

        if let Status::Rendering(receiver) = &preview.status {
            match receiver.try_recv() {
                Ok(Ok(images)) => {
                    preview.status = Status::Ready(
                        images
                            .into_iter()
                            .map(|(label, image)| {
                                let texture =
                                    ui.ctx().load_texture(label, image, TextureOptions::LINEAR);
                                (label, texture)
                            })
                            .collect(),
                    );
                }
                Ok(Err(_)) | Err(TryRecvError::Disconnected) => preview.status = Status::Failed,
                Err(TryRecvError::Empty) => {}
            }
        }
        match &preview.status {
            Status::Rendering(_) => {
                ui.label(loc("Rendering theme preview…"));
                ui.ctx().request_repaint_after(Duration::from_millis(50));
            }
            Status::Ready(images) => {
                let unknown = &preview.summary["unknown"];
                if unknown.as_array().is_some_and(|items| !items.is_empty()) {
                    ui.label(format!("Unknown surfaces {unknown}"));
                }
                ui.collapsing(loc("Preview details"), |ui| {
                    ui.monospace(preview.summary.to_string());
                });
                egui::ScrollArea::vertical()
                    .id_salt("script-theme-preview")
                    .max_height(260.0)
                    .show(ui, |ui| {
                        for (label, texture) in images {
                            ui.label(*label);
                            let size = texture.size_vec2();
                            let scale = (ui.available_width().max(0.0) / size.x).min(1.0);
                            ui.add(
                                egui::Image::new(texture)
                                    .fit_to_exact_size(size * scale)
                                    .alt_text(*label),
                            );
                        }
                    });
            }
            Status::Failed => {
                ui.label(loc("Could not render the theme preview."));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use eframe::egui::{
        Event, FullOutput, RawInput,
        accesskit::{Action, ActionRequest},
    };
    use ndms_mcp::{AppearanceLook, HostAction, ThemeAction, parse_script_theme_action};
    use serde_json::json;

    use super::*;

    fn request(surfaces: &[&str]) -> ThemePreview {
        let args = json!({
            "theme": super::super::theme::templates().studio.data().to_string(),
            "surfaces": surfaces,
        });
        let HostAction::Theme(ThemeAction::Render(preview)) =
            parse_script_theme_action("preview_theme", &args, None).unwrap()
        else {
            panic!("expected theme preview");
        };
        preview
    }

    fn frame(ctx: &egui::Context, previews: &mut ScriptPreviews, events: Vec<Event>) -> FullOutput {
        ctx.run(
            RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(360.0, 480.0),
                )),
                events,
                ..RawInput::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| previews.show(ui));
            },
        )
    }

    fn wait_for_worker(previews: &mut ScriptPreviews) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while previews
            .worker
            .as_ref()
            .is_some_and(|job| !job.is_finished())
        {
            assert!(Instant::now() < deadline, "theme preview worker timed out");
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn script_theme_preview_uses_the_draft_accent_unless_the_owner_overrides_it() {
        use crate::theme;
        let mut request = request(&["overview"]);
        let mut draft = request.theme.data().clone();
        draft["id"] = json!("synthetic-accent");
        draft["colors"]["Accent"] = json!("#CC3366");
        request.theme = ndms_mcp::theme_template(draft).unwrap();
        let render = |preview: &ThemePreview, accent| {
            let style = theme::Appearance {
                accent,
                ..Default::default()
            };
            render_surfaces(
                preview,
                (AppearanceLook::New, style).into(),
                || false,
                |canvas| Ok(canvas.color_image()),
            )
            .unwrap()
            .remove(0)
        };
        let original = render(&request, theme::Accent::Orange);
        assert!(
            original
                .pixels
                .contains(&egui::Color32::from_rgb(0xcc, 0x33, 0x66))
        );
        let user = render(&request, theme::Accent::Aqua);
        assert!(user.pixels != original.pixels);
        request.theme_accent = true;
        assert!(render(&request, theme::Accent::Aqua).pixels == original.pixels);
    }

    #[test]
    fn script_theme_preview_paints_only_requested_surfaces_and_can_be_dismissed() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut previews = ScriptPreviews::default();
        let lease = Arc::new(());
        previews
            .start(
                &ctx,
                &request(&["browser", "unknown surface", "top-bar", "browser"]),
                (AppearanceLook::New, Default::default()).into(),
                Arc::downgrade(&lease),
            )
            .unwrap();
        wait_for_worker(&mut previews);
        let output = frame(&ctx, &mut previews, Vec::new());
        let summary = &previews.panel.as_ref().unwrap().summary;
        assert_eq!(summary["unknown"], serde_json::json!(["unknown surface"]));
        assert_eq!(
            summary["rendered"],
            serde_json::json!(["top-bar", "browser"])
        );
        assert!(summary["validation"].is_object());
        let mut surfaces = Vec::new();
        let mut dismiss = None;
        for (id, node) in output.platform_output.accesskit_update.unwrap().nodes {
            match node.label().or(node.value()) {
                Some(label @ ("Top Bar" | "Browser")) => surfaces.push(label.to_owned()),
                Some("Dismiss preview") => dismiss = Some(id),
                _ => {}
            }
        }
        assert!(surfaces.contains(&"Top Bar".to_owned()));
        assert!(surfaces.contains(&"Browser".to_owned()));
        let uploads: Vec<_> = output
            .textures_delta
            .set
            .iter()
            .filter(|(id, _)| *id != egui::TextureId::Managed(0))
            .collect();
        assert_eq!(
            uploads
                .iter()
                .map(|(_, upload)| upload.image.size())
                .collect::<Vec<_>>(),
            [[1200, 68], [260, 355]],
        );
        for (_, upload) in &uploads {
            let egui::ImageData::Color(image) = &upload.image;
            assert!(image.pixels.iter().any(|pixel| *pixel != image.pixels[0]));
        }
        let dismissed = frame(
            &ctx,
            &mut previews,
            vec![Event::AccessKitActionRequest(ActionRequest {
                action: Action::Click,
                target: dismiss.expect("accessible dismiss button"),
                data: None,
            })],
        );
        for (id, _) in uploads {
            assert!(dismissed.textures_delta.free.contains(id));
        }
    }

    #[test]
    fn script_theme_preview_drops_results_and_rejects_expired_or_unknown_only_requests() {
        let ctx = egui::Context::default();
        let mut previews = ScriptPreviews::default();
        let request = request(&["top-bar"]);
        let owner = Arc::new(());
        let lease = Arc::downgrade(&owner);
        previews
            .start(
                &ctx,
                &request,
                (AppearanceLook::Classic, Default::default()).into(),
                lease.clone(),
            )
            .unwrap();
        wait_for_worker(&mut previews);
        drop(owner);

        let output = frame(&ctx, &mut previews, Vec::new());
        assert!(
            !output
                .textures_delta
                .set
                .iter()
                .any(|(_, delta)| delta.image.size() == [1200, 68])
        );
        assert!(previews.panel.is_none());
        assert!(
            previews
                .start(
                    &ctx,
                    &request,
                    (AppearanceLook::Classic, Default::default()).into(),
                    lease
                )
                .is_err()
        );
        let owner = Arc::new(());
        assert!(
            previews
                .start(
                    &ctx,
                    &self::request(&["unknown surface"]),
                    (AppearanceLook::New, Default::default()).into(),
                    Arc::downgrade(&owner),
                )
                .is_err()
        );
    }
}
