// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use eframe::{egui, glow};
use serde::{Deserialize, Serialize};

use super::Language;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Presentation {
    #[default]
    Synchronized,
    Immediate,
}

#[derive(Default)]
pub(crate) struct Startup {
    file: Option<PathBuf>,
    saved: Presentation,
    safe: bool,
    invalid: bool,
}

impl Startup {
    pub(crate) fn load(root: Option<&Path>, safe: bool) -> Self {
        let file = root.map(|root| root.join("graphics.json"));
        let mut startup = Self {
            file,
            safe,
            ..Self::default()
        };
        if let Some(path) = &startup.file {
            match fs::read(path) {
                Ok(bytes) => match serde_json::from_slice(&bytes) {
                    Ok(saved) => startup.saved = saved,
                    Err(_) => startup.invalid = true,
                },
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(_) => startup.invalid = true,
            }
        }
        startup
    }

    pub(crate) fn vsync(&self) -> bool {
        self.safe || self.saved == Presentation::Synchronized
    }

    fn save(&self, presentation: Presentation) -> io::Result<()> {
        let file = self.file.as_deref().ok_or(io::ErrorKind::NotFound)?;
        let directory = file.parent().ok_or(io::ErrorKind::NotFound)?;
        fs::create_dir_all(directory)?;
        let mut temp = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer(&mut temp, &presentation)?;
        temp.flush()?;
        temp.as_file().sync_all()?;
        temp.persist(file)?;
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Graphics {
    startup: Startup,
    driver: Option<Driver>,
    pub(super) save_error: Option<String>,
    pub(super) frame_rate: FrameRate,
}

struct Driver {
    renderer: String,
    vendor: String,
    version: String,
}

impl Graphics {
    pub(super) fn initialize(
        &mut self,
        startup: Startup,
        creation: &eframe::CreationContext<'_>,
    ) -> Presentation {
        use glow::HasContext as _;

        self.driver = creation.gl.as_ref().map(|gl| {
            // eframe calls its app creator with the OpenGL context current on this thread.
            unsafe {
                Driver {
                    renderer: gl.get_parameter_string(glow::RENDERER),
                    vendor: gl.get_parameter_string(glow::VENDOR),
                    version: gl.get_parameter_string(glow::VERSION),
                }
            }
        });
        let saved = startup.saved;
        self.startup = startup;
        saved
    }

    pub(super) fn needs_repair(&self) -> bool {
        self.startup.invalid
    }

    pub(super) fn save(&mut self, presentation: Presentation) -> io::Result<()> {
        self.startup.save(presentation)?;
        self.startup.invalid = false;
        Ok(())
    }

    pub(super) fn show(
        &self,
        ui: &mut egui::Ui,
        language: Language,
        presentation: &mut Presentation,
        show_fps: &mut bool,
    ) {
        let tr = |text: &'static str| language.text(text);
        ui.strong(tr("In use"));
        if let Some(driver) = &self.driver {
            ui.label(format!("{} · {}", driver.renderer, driver.vendor));
            ui.label(format!("OpenGL · {}", driver.version));
        } else {
            ui.label(tr("Renderer details unavailable"));
        }
        ui.small(tr(
            "This build uses OpenGL. CPU and GPU selection is unavailable.",
        ));
        if self.startup.safe {
            ui.small(tr(
                "Safe graphics startup requested the default presentation.",
            ));
        } else if self.startup.invalid {
            ui.small(tr(
                "Graphics preferences could not be read. This run uses the default presentation.",
            ));
        }
        ui.separator();
        ui.strong(tr("Frame presentation"));
        ui.label(tr(if self.startup.vsync() {
            "This run requests vertical sync."
        } else {
            "This run requests immediate presentation."
        }));
        ui.add_enabled_ui(self.startup.file.is_some(), |ui| {
            ui.radio_value(
                presentation,
                Presentation::Synchronized,
                tr("Vertical sync (default)"),
            );
            ui.radio_value(presentation, Presentation::Immediate, tr("Immediate"));
        });
        ui.small(tr(
            "Applies after restarting. The display driver controls swap timing.",
        ));
        ui.separator();
        ui.checkbox(show_fps, tr("Show desktop frame rate"));
    }
}

#[derive(Default)]
pub(super) struct FrameRate {
    sample: Option<(u64, f64)>,
    fps: Option<f64>,
}

impl FrameRate {
    pub(super) fn update(&mut self, ctx: &egui::Context, enabled: bool) {
        let (now, minimized) =
            ctx.input(|input| (input.time, input.viewport().minimized.unwrap_or(false)));
        if !enabled || minimized {
            *self = Self::default();
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(33));
        let frame = ctx.cumulative_frame_nr();
        let (start_frame, start_time) = *self.sample.get_or_insert((frame, now));
        if now - start_time >= 0.5 {
            self.fps = Some((frame - start_frame) as f64 / (now - start_time));
            self.sample = Some((frame, now));
        }
    }

    pub(super) fn label(&self, enabled: bool) -> Option<String> {
        enabled.then(|| {
            self.fps
                .map_or_else(|| "— FPS".into(), |fps| format!("{fps:.0} FPS"))
        })
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Context, Event, FullOutput, RawInput, accesskit};

    use super::*;
    use crate::settings::{Preferences, Settings, tests::Store};

    #[test]
    fn f2119_standard_and_safe_startup_use_vsync() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let normal = Startup::load(Some(path), false);
        assert!(normal.vsync());
        assert!(Startup::load(None, false).vsync());

        normal.save(Presentation::Immediate).unwrap();
        assert!(!Startup::load(Some(path), false).vsync());
        assert!(Startup::load(Some(path), true).vsync());
        assert!(!Startup::load(Some(path), false).vsync());

        fs::write(path.join("graphics.json"), b"\"unavailable_mode\"").unwrap();
        let invalid = Startup::load(Some(path), false);
        assert!(invalid.vsync());
        assert!(invalid.invalid);
    }

    fn settings_frame(ctx: &Context, settings: &mut Settings, events: Vec<Event>) -> FullOutput {
        ctx.run(
            RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(440.0, 460.0),
                )),
                events,
                ..RawInput::default()
            },
            |ctx| settings.show(ctx, true, &[], &[], None, |_, _, _| ()),
        )
    }

    fn settings_click(
        ctx: &Context,
        settings: &mut Settings,
        prior: &FullOutput,
        label: &str,
    ) -> FullOutput {
        let target = settings_nodes(prior)
            .find_map(|(id, node)| (node.label() == Some(label)).then_some(*id))
            .unwrap_or_else(|| panic!("missing Settings control {label}"));
        settings_frame(
            ctx,
            settings,
            vec![Event::AccessKitActionRequest(accesskit::ActionRequest {
                action: accesskit::Action::Click,
                target,
                data: None,
            })],
        )
    }

    fn settings_nodes(
        output: &FullOutput,
    ) -> impl Iterator<Item = &(accesskit::NodeId, accesskit::Node)> {
        output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
    }

    #[test]
    fn f2119_apply_repairs_an_invalid_file_even_when_the_default_is_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("graphics.json");
        fs::write(&file, b"invalid").unwrap();
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        let mut settings = Settings::default();
        settings.graphics.startup = Startup::load(Some(root.path()), false);
        for action in ["Cancel", "Apply"] {
            settings.open_graphics();
            let output = settings_frame(&ctx, &mut settings, vec![]);
            settings_click(&ctx, &mut settings, &output, action);
            assert_eq!(settings.graphics.needs_repair(), action == "Cancel");
            let saved = Startup::load(Some(root.path()), false);
            assert_eq!(saved.invalid, action == "Cancel");
            assert!(saved.vsync());
        }
    }

    #[test]
    fn f2119_graphics_controls_apply_cancel_and_reopen() {
        let root = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        let mut settings = Settings {
            graphics: Graphics {
                startup: Startup::load(Some(root.path()), false),
                driver: Some(Driver {
                    renderer: "Test renderer".into(),
                    vendor: "Test vendor".into(),
                    version: "4.1".into(),
                }),
                ..Graphics::default()
            },
            ..Settings::default()
        };
        let mut storage = Store::default();
        let legacy = Preferences::load(Some(&storage));
        assert!(!legacy.show_graphics_fps);

        settings.open();
        let general = settings_frame(&ctx, &mut settings, vec![]);
        let graphics = settings_click(&ctx, &mut settings, &general, "Graphics");
        assert!(settings_nodes(&graphics).any(|(_, node)| {
            node.value().or_else(|| node.label()) == Some("Test renderer · Test vendor")
        }));
        let opt_in = settings_click(&ctx, &mut settings, &graphics, "Immediate");
        let draft = settings_click(&ctx, &mut settings, &opt_in, "Show desktop frame rate");
        assert!(settings.preview().show_graphics_fps);
        assert_eq!(
            settings.preview().graphics_presentation,
            Presentation::Immediate
        );
        settings_click(&ctx, &mut settings, &draft, "Cancel");
        assert!(Startup::load(Some(root.path()), false).vsync());
        assert_eq!(settings.graphics_fps_label(), None);

        settings.open_graphics();
        let graphics = settings_frame(&ctx, &mut settings, vec![]);
        let opt_in = settings_click(&ctx, &mut settings, &graphics, "Immediate");
        let draft = settings_click(&ctx, &mut settings, &opt_in, "Show desktop frame rate");
        settings_click(&ctx, &mut settings, &draft, "Apply");
        assert!(!settings.is_open());
        assert!(settings.graphics_fps_label().is_some());
        assert!(settings.graphics.startup.vsync());
        assert!(!Startup::load(Some(root.path()), false).vsync());
        eframe::set_value(&mut storage, "preferences", &settings.current);
        assert!(Preferences::load(Some(&storage)).show_graphics_fps);
    }

    #[test]
    fn f2119_frame_rate_uses_completed_frames_and_stops_when_disabled() {
        let ctx = Context::default();
        let mut rate = FrameRate::default();
        let mut frame = |time, enabled| {
            let output = ctx.run(
                RawInput {
                    time: Some(time),
                    ..RawInput::default()
                },
                |ctx| rate.update(ctx, enabled),
            );
            let repaint = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            (rate.label(enabled), repaint)
        };
        assert_eq!(frame(0.0, false).0, None);
        assert_eq!(frame(0.5, true).0.as_deref(), Some("— FPS"));
        for i in 1..30 {
            frame(0.5 + f64::from(i) / 60.0, true);
        }
        let (label, repaint) = frame(1.0, true);
        assert_eq!(label.as_deref(), Some("60 FPS"));
        assert!(!repaint.is_zero() && repaint <= Duration::from_millis(33));
        assert_eq!(frame(1.1, false), (None, Duration::MAX));
        assert_eq!(frame(3.0, true).0.as_deref(), Some("— FPS"));
    }
}
