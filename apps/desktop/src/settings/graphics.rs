// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    cell::RefCell,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    rc::Rc,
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

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Rendering {
    #[default]
    Automatic,
    HardwareAccelerated,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub(super) struct Options {
    rendering: Rendering,
    pub(super) presentation: Presentation,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StoredOptions {
    Current(Options),
    Legacy(Presentation),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Mode {
    #[default]
    Saved,
    Safe,
    Recovered,
    Interrupted,
    Deferred,
}

#[derive(Clone, Default)]
pub(crate) struct Startup {
    file: Option<PathBuf>,
    saved: Options,
    mode: Mode,
    invalid: bool,
    pending: Option<Rc<Pending>>,
}

const RECOVERY_NOTICE: &str =
    "Saved graphics settings failed to initialize. This run uses default graphics settings.";
const INTERRUPTION_NOTICE: &str = "A previous startup with these graphics settings ended before its first frame was confirmed. This run uses default graphics settings.";
const DEFERRED_NOTICE: &str =
    "Graphics startup recovery is unavailable. This run uses default graphics settings.";

impl Startup {
    pub(crate) fn load(root: Option<&Path>, safe: bool) -> Self {
        let mut startup = Self {
            file: root.map(|root| root.join("graphics.json")),
            mode: if safe { Mode::Safe } else { Mode::Saved },
            ..Self::default()
        };
        if let Some(path) = &startup.file {
            match fs::read(path) {
                Ok(bytes) => match serde_json::from_slice(&bytes) {
                    Ok(StoredOptions::Current(saved)) => startup.saved = saved,
                    Ok(StoredOptions::Legacy(presentation)) => {
                        startup.saved.presentation = presentation;
                    }
                    Err(_) => startup.invalid = true,
                },
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(_) => startup.invalid = true,
            }
            // CGL reports an unavailable accelerated pixel format as an error. The
            // pinned EGL/WGL paths can supply an empty iterator to eframe's config picker.
            if !cfg!(target_os = "macos") && startup.saved.rendering != Rendering::Automatic {
                startup.saved.rendering = Rendering::Automatic;
                startup.invalid = true;
            }
            if !safe
                && startup.saved != Options::default()
                && startup.rejected() == Some(startup.saved)
            {
                startup.mode = Mode::Recovered;
            }
        }
        startup
    }

    fn effective(&self) -> Options {
        match self.mode {
            Mode::Saved => self.saved,
            Mode::Safe | Mode::Recovered | Mode::Interrupted | Mode::Deferred => Options::default(),
        }
    }

    pub(crate) fn configure(&self, options: &mut eframe::NativeOptions) {
        let effective = self.effective();
        options.renderer = eframe::Renderer::Glow;
        options.vsync = effective.presentation == Presentation::Synchronized;
        options.hardware_acceleration = match effective.rendering {
            Rendering::Automatic => eframe::HardwareAcceleration::Preferred,
            Rendering::HardwareAccelerated => eframe::HardwareAcceleration::Required,
        };
    }

    pub(crate) fn launch(
        mut self,
        mut attempt: impl FnMut(Self, &mut bool) -> eframe::Result,
    ) -> eframe::Result {
        self.prepare_pending();
        let mut app_started = false;
        let result = attempt(self.clone(), &mut app_started);
        let Some(pending) = self.pending.take() else {
            return result;
        };
        if !pending.is_active() {
            return result;
        }
        let Err(
            error @ (eframe::Error::NoGlutinConfigs(..)
            | eframe::Error::Glutin(_)
            | eframe::Error::OpenGL(_)),
        ) = result
        else {
            pending.complete();
            return result;
        };

        eprintln!("Could not initialize the saved graphics settings: {error}");
        if let Some(file) = self.failure_file() {
            match write_options(&file, self.saved) {
                Ok(()) => pending.complete(),
                Err(error) => eprintln!("Could not save the graphics startup failure: {error}"),
            }
        }
        drop(pending);
        if app_started {
            return Err(error);
        }
        self.mode = Mode::Recovered;
        attempt(self, &mut app_started)
    }

    fn prepare_pending(&mut self) {
        if self.effective() == Options::default() {
            return;
        }
        let Some(root) = self.file.as_deref().and_then(Path::parent) else {
            self.mode = Mode::Deferred;
            return;
        };
        let result = Pending::lock(root).and_then(|lock| {
            if self.rejected() == Some(self.saved) {
                return Ok((Mode::Recovered, None));
            }
            let pending = Pending::begin(root, lock, self.saved)?;
            let mode = if pending.is_some() {
                Mode::Saved
            } else {
                Mode::Interrupted
            };
            Ok((mode, pending))
        });
        match result {
            Ok((mode, pending)) => {
                self.mode = mode;
                self.pending = pending.map(Rc::new);
            }
            Err(error) => {
                eprintln!("Could not track graphics startup: {error}");
                self.mode = Mode::Deferred;
            }
        }
    }

    fn failure_file(&self) -> Option<PathBuf> {
        self.file
            .as_ref()
            .map(|file| file.with_file_name("graphics-failed.json"))
    }

    fn rejected(&self) -> Option<Options> {
        let bytes = fs::read(self.failure_file()?).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn save(&self, options: Options) -> io::Result<()> {
        let file = self.file.as_deref().ok_or(io::ErrorKind::NotFound)?;
        write_options(file, options)?;
        let root = file.parent().ok_or(io::ErrorKind::NotFound)?;
        let records = [
            root.join(Pending::FILE_NAME),
            file.with_file_name("graphics-failed.json"),
        ];
        if records.iter().any(|record| record.exists())
            && let Ok(_lock) = Pending::lock(root)
        {
            for record in records {
                if Pending::read(&record).ok().flatten() == Some(options)
                    && let Err(error) = fs::remove_file(record)
                    && error.kind() != io::ErrorKind::NotFound
                {
                    return Err(error);
                }
            }
        }
        Ok(())
    }
}

struct Pending {
    lock: RefCell<Option<File>>,
    path: PathBuf,
}

impl Pending {
    const FILE_NAME: &str = "graphics-start.pending";

    fn lock(root: &Path) -> io::Result<File> {
        fs::create_dir_all(root)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join("graphics-start.lock"))?;
        file.try_lock().map_err(io::Error::from)?;
        Ok(file)
    }

    fn begin(root: &Path, lock: File, options: Options) -> io::Result<Option<Self>> {
        let path = root.join(Self::FILE_NAME);
        if Self::read(&path)? == Some(options) {
            return Ok(None);
        }
        write_options(&path, options)?;
        Ok(Some(Self {
            lock: RefCell::new(Some(lock)),
            path,
        }))
    }

    fn read(path: &Path) -> io::Result<Option<Options>> {
        match fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn is_active(&self) -> bool {
        self.lock.borrow().is_some()
    }

    fn complete(&self) {
        let mut lock = self.lock.borrow_mut();
        if lock.is_some() {
            if let Err(error) = fs::remove_file(&self.path)
                && error.kind() != io::ErrorKind::NotFound
            {
                eprintln!("Could not clear the graphics startup marker: {error}");
            }
            lock.take();
        }
    }
}

fn write_options(file: &Path, options: Options) -> io::Result<()> {
    let directory = file.parent().ok_or(io::ErrorKind::NotFound)?;
    fs::create_dir_all(directory)?;
    let mut temp = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer(&mut temp, &options)?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    temp.persist(file)?;
    Ok(())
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
    ) -> Options {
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

    pub(super) fn recovery_notice(&self) -> Option<&'static str> {
        match self.startup.mode {
            Mode::Recovered => Some(RECOVERY_NOTICE),
            Mode::Interrupted => Some(INTERRUPTION_NOTICE),
            Mode::Deferred => Some(DEFERRED_NOTICE),
            Mode::Saved | Mode::Safe => None,
        }
    }

    pub(super) fn observe_startup_frame(
        &mut self,
        ctx: &egui::Context,
        previous_frame: Option<f32>,
    ) {
        if let Some(pending) = &self.startup.pending {
            if previous_frame.is_some() {
                pending.complete();
                self.startup.pending = None;
            } else {
                ctx.request_repaint();
            }
        }
    }

    pub(super) fn can_restart(&self, options: Options) -> bool {
        if self.startup.mode == Mode::Safe {
            return self.startup.file.is_some();
        }
        self.startup.file.is_some()
            && self.startup.mode != Mode::Deferred
            && options != self.startup.effective()
            && !(matches!(self.startup.mode, Mode::Recovered | Mode::Interrupted)
                && options == self.startup.saved)
    }

    pub(super) fn save(&mut self, options: Options) -> io::Result<()> {
        self.startup.save(options)?;
        self.startup.invalid = false;
        Ok(())
    }

    pub(super) fn show(
        &self,
        ui: &mut egui::Ui,
        language: Language,
        options: &mut Options,
        show_fps: &mut bool,
    ) {
        let tr = |text: &'static str| language.text(text);
        ui.strong(tr("In use"));
        if let Some(driver) = &self.driver {
            ui.label(format!("{} · {}", driver.renderer, driver.vendor));
            ui.label(&driver.version);
        } else {
            ui.label(tr("Renderer details unavailable"));
        }
        if self.startup.mode == Mode::Safe {
            ui.small(tr(
                "Safe graphics startup uses default settings for this launch.",
            ));
        } else if let Some(notice) = self.recovery_notice() {
            ui.label(tr(notice));
            ui.small(tr(
                "Choose new graphics settings and apply them before restarting.",
            ));
            if ui.button(tr("Use default graphics settings")).clicked() {
                *options = Options::default();
            }
        } else if self.startup.invalid {
            ui.small(tr(
                "Some graphics preferences could not be read. Defaults apply to those options.",
            ));
        }
        ui.separator();
        ui.strong(tr("Rendering"));
        if cfg!(target_os = "macos") {
            ui.add_enabled_ui(self.startup.file.is_some(), |ui| {
                ui.radio_value(
                    &mut options.rendering,
                    Rendering::Automatic,
                    tr("Automatic OpenGL"),
                );
                ui.radio_value(
                    &mut options.rendering,
                    Rendering::HardwareAccelerated,
                    tr("Require hardware-accelerated OpenGL"),
                );
            });
        } else {
            ui.label(tr("Automatic OpenGL"));
        }
        ui.small(tr("This build uses OpenGL with system-selected drivers."));
        ui.separator();
        ui.strong(tr("Frame presentation"));
        ui.label(tr(
            if self.startup.effective().presentation == Presentation::Synchronized {
                "This run requests vertical sync."
            } else {
                "This run requests immediate presentation."
            },
        ));
        ui.add_enabled_ui(self.startup.file.is_some(), |ui| {
            ui.radio_value(
                &mut options.presentation,
                Presentation::Synchronized,
                tr("Vertical sync (default)"),
            );
            ui.radio_value(
                &mut options.presentation,
                Presentation::Immediate,
                tr("Immediate"),
            );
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

    fn native(startup: &Startup) -> eframe::NativeOptions {
        let mut options = eframe::NativeOptions::default();
        startup.configure(&mut options);
        options
    }

    fn rejected_open_gl() -> eframe::Error {
        eframe::Error::OpenGL("synthetic renderer failure".to_owned().into())
    }

    #[test]
    fn f2119_standard_and_safe_startup_use_vsync() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let file = path.join("graphics.json");
        assert!(native(&Startup::load(Some(path), false)).vsync);
        assert!(native(&Startup::load(None, false)).vsync);

        fs::write(&file, br#""immediate""#).unwrap();
        let normal = native(&Startup::load(Some(path), false));
        assert!(!normal.vsync);
        assert_eq!(normal.renderer, eframe::Renderer::Glow);
        assert_eq!(
            normal.hardware_acceleration,
            eframe::HardwareAcceleration::Preferred
        );
        assert!(native(&Startup::load(Some(path), true)).vsync);
        assert!(!native(&Startup::load(Some(path), false)).vsync);
        assert_eq!(fs::read(&file).unwrap(), br#""immediate""#);

        fs::write(&file, br#""unavailable_mode""#).unwrap();
        let invalid = Startup::load(Some(path), false);
        assert!(native(&invalid).vsync);
        assert!(invalid.invalid);
    }

    #[test]
    fn f2119_explicit_hardware_request_preserves_presentation() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("graphics.json");
        fs::write(
            &file,
            br#"{"rendering":"hardware_accelerated","presentation":"immediate"}"#,
        )
        .unwrap();
        let startup = Startup::load(Some(root.path()), false);
        let expected = if cfg!(target_os = "macos") {
            eframe::HardwareAcceleration::Required
        } else {
            eframe::HardwareAcceleration::Preferred
        };
        assert_eq!(native(&startup).hardware_acceleration, expected);
        assert!(!native(&startup).vsync);
        let safe = native(&Startup::load(Some(root.path()), true));
        assert_eq!(
            safe.hardware_acceleration,
            eframe::HardwareAcceleration::Preferred
        );
        assert!(safe.vsync);
    }

    #[test]
    fn f2119_renderer_failure_retries_defaults_without_changing_saved_settings() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("graphics.json");
        fs::write(&file, br#""immediate""#).unwrap();
        let mut presentations = Vec::new();
        Startup::load(Some(root.path()), false)
            .launch(|attempt, app_started| {
                presentations.push(native(&attempt).vsync);
                if native(&attempt).vsync {
                    *app_started = true;
                    Ok(())
                } else {
                    Err(rejected_open_gl())
                }
            })
            .unwrap();
        assert_eq!(presentations, [false, true]);
        assert_eq!(fs::read(&file).unwrap(), br#""immediate""#);
        assert!(native(&Startup::load(Some(root.path()), false)).vsync);

        assert!(!root.path().join("graphics-start.pending").exists());
        let receipt = root.path().join("graphics-failed.json");
        let recorded_failure = fs::read(&receipt).unwrap();
        let mut attempts = 0;
        assert!(
            Startup::load(Some(root.path()), true)
                .launch(|attempt, _| {
                    attempts += 1;
                    assert!(native(&attempt).vsync);
                    Err(rejected_open_gl())
                })
                .is_err()
        );
        assert_eq!(attempts, 1);
        assert_eq!(fs::read(&receipt).unwrap(), recorded_failure);

        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        let mut settings = Settings::default();
        settings.graphics.startup = Startup::load(Some(root.path()), false);
        settings.current.graphics_options = settings.graphics.startup.saved;
        settings.open_graphics();
        let view = settings_frame(&ctx, &mut settings, vec![]);
        assert!(
            settings_nodes(&view).any(|(_, node)| {
                node.value().or_else(|| node.label()) == Some(RECOVERY_NOTICE)
            })
        );
        let draft = settings_click(&ctx, &mut settings, &view, "Use default graphics settings");
        assert_eq!(fs::read(&file).unwrap(), br#""immediate""#);
        settings_click(&ctx, &mut settings, &draft, "Apply");
        let next = Startup::load(Some(root.path()), false);
        assert!(native(&next).vsync);
        assert_eq!(next.saved, Options::default());
        assert_eq!(next.mode, Mode::Saved);
    }

    #[test]
    fn f2119_app_errors_and_completed_runs_do_not_reject_graphics_settings() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("graphics.json"), br#""immediate""#).unwrap();
        for (started, drew, result) in [
            (false, false, Ok(())),
            (
                true,
                false,
                Err(eframe::Error::AppCreation(
                    io::Error::other("synthetic app error").into(),
                )),
            ),
            (true, true, Err(rejected_open_gl())),
        ] {
            let mut result = Some(result);
            let mut calls = 0;
            let _ = Startup::load(Some(root.path()), false).launch(|attempt, app_started| {
                calls += 1;
                assert!(!native(&attempt).vsync);
                *app_started = started;
                if drew {
                    let mut graphics = Graphics {
                        startup: attempt,
                        ..Graphics::default()
                    };
                    graphics.observe_startup_frame(&Context::default(), Some(0.01));
                }
                result.take().unwrap()
            });
            assert_eq!(calls, 1);
            assert!(!root.path().join("graphics-failed.json").exists());
            assert!(!root.path().join(Pending::FILE_NAME).exists());
            assert!(!native(&Startup::load(Some(root.path()), false)).vsync);
        }
    }

    #[test]
    fn f2119_pending_startup_clears_only_after_swap_timing() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let marker = path.join("graphics-start.pending");
        fs::write(path.join("graphics.json"), br#""immediate""#).unwrap();

        Startup::load(Some(path), false)
            .launch(|attempt, started| {
                *started = true;
                assert!(!native(&attempt).vsync);
                let active_marker = fs::read(&marker).unwrap();
                let mut graphics = Graphics {
                    startup: attempt,
                    ..Graphics::default()
                };
                let ctx = Context::default();
                let _ = ctx.run(RawInput::default(), |ctx| {
                    graphics.observe_startup_frame(ctx, None)
                });
                assert_eq!(fs::read(&marker).unwrap(), active_marker);

                Startup::load(Some(path), false).launch(|parallel, _| {
                    assert_eq!(parallel.mode, Mode::Deferred);
                    assert!(native(&parallel).vsync);
                    Ok(())
                })?;
                assert_eq!(fs::read(&marker).unwrap(), active_marker);
                let parallel_settings = Startup::load(Some(path), true);
                parallel_settings.save(Options::default()).unwrap();
                let saved_choice = Options {
                    presentation: Presentation::Immediate,
                    ..Options::default()
                };
                parallel_settings.save(saved_choice).unwrap();
                assert_eq!(fs::read(&marker).unwrap(), active_marker);

                graphics.observe_startup_frame(&ctx, Some(0.01));
                assert!(!marker.exists());
                Ok(())
            })
            .unwrap();

        Startup::load(Some(path), false)
            .launch(|attempt, _| {
                assert!(!native(&attempt).vsync);
                assert!(marker.exists());
                Ok(())
            })
            .unwrap();
        assert!(!marker.exists());
    }

    #[test]
    fn f2119_interrupted_trial_recovers_exact_options_without_claiming_a_graphics_error() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let config = path.join("graphics.json");
        let marker = path.join("graphics-start.pending");
        let saved = Options {
            presentation: Presentation::Immediate,
            ..Options::default()
        };
        fs::write(&config, br#""immediate""#).unwrap();
        let lock = Pending::lock(path).unwrap();
        drop(Pending::begin(path, lock, saved).unwrap().unwrap());
        let interrupted = fs::read(&marker).unwrap();

        for safe in [true, false] {
            Startup::load(Some(path), safe)
                .launch(|attempt, _| {
                    assert!(native(&attempt).vsync);
                    let graphics = Graphics {
                        startup: attempt,
                        ..Graphics::default()
                    };
                    assert_eq!(
                        graphics.recovery_notice(),
                        (!safe).then_some(INTERRUPTION_NOTICE)
                    );
                    Ok(())
                })
                .unwrap();
            assert_eq!(fs::read(&marker).unwrap(), interrupted);
            assert_eq!(fs::read(&config).unwrap(), br#""immediate""#);
            assert!(!path.join("graphics-failed.json").exists());
        }

        let startup = Startup::load(Some(path), false);
        startup.save(Options::default()).unwrap();
        Startup::load(Some(path), false)
            .launch(|attempt, _| {
                assert_eq!(attempt.mode, Mode::Saved);
                assert!(native(&attempt).vsync);
                Ok(())
            })
            .unwrap();
        assert_eq!(fs::read(&marker).unwrap(), interrupted);

        startup.save(saved).unwrap();
        assert!(!marker.exists());
        Startup::load(Some(path), false)
            .launch(|attempt, _| {
                assert!(!native(&attempt).vsync);
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn f2119_graphics_error_after_app_creation_before_swap_is_not_retried_in_process() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        fs::write(path.join("graphics.json"), br#""immediate""#).unwrap();
        let mut attempts = 0;

        assert!(
            Startup::load(Some(path), false)
                .launch(|_, app_started| {
                    attempts += 1;
                    *app_started = true;
                    Err(rejected_open_gl())
                })
                .is_err()
        );
        assert_eq!(attempts, 1);
        assert_eq!(Startup::load(Some(path), false).mode, Mode::Recovered);
        assert!(!path.join("graphics-start.pending").exists());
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
            assert!(native(&saved).vsync);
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
            settings.preview().graphics_options.presentation,
            Presentation::Immediate
        );
        settings_click(&ctx, &mut settings, &draft, "Cancel");
        assert!(native(&Startup::load(Some(root.path()), false)).vsync);
        assert_eq!(settings.graphics_fps_label(), None);

        settings.open_graphics();
        let graphics = settings_frame(&ctx, &mut settings, vec![]);
        let graphics =
            if cfg!(target_os = "macos") {
                settings_click(
                    &ctx,
                    &mut settings,
                    &graphics,
                    "Require hardware-accelerated OpenGL",
                )
            } else {
                assert!(!settings_nodes(&graphics).any(|(_, node)| {
                    node.label() == Some("Require hardware-accelerated OpenGL")
                }));
                graphics
            };
        let opt_in = settings_click(&ctx, &mut settings, &graphics, "Immediate");
        let draft = settings_click(&ctx, &mut settings, &opt_in, "Show desktop frame rate");
        settings_click(&ctx, &mut settings, &draft, "Apply and restart");
        assert!(!settings.is_open());
        assert_eq!(
            settings.take_settings_restart(),
            Some(crate::settings::Restart::Graphics)
        );
        assert!(settings.graphics_fps_label().is_some());
        assert!(native(&settings.graphics.startup).vsync);
        let next = native(&Startup::load(Some(root.path()), false));
        assert!(!next.vsync);
        #[cfg(target_os = "macos")]
        assert_eq!(
            next.hardware_acceleration,
            eframe::HardwareAcceleration::Required
        );
        eframe::set_value(&mut storage, "preferences", &settings.current);
        assert!(Preferences::load(Some(&storage)).show_graphics_fps);
    }

    #[test]
    fn f2119_safe_graphics_can_apply_and_request_a_normal_restart() {
        let root = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        let mut settings = Settings::default();
        settings.graphics.startup = Startup::load(Some(root.path()), true);
        settings.open_graphics();

        let view = settings_frame(&ctx, &mut settings, vec![]);
        let draft = settings_click(&ctx, &mut settings, &view, "Immediate");
        settings_click(&ctx, &mut settings, &draft, "Apply and restart");
        assert_eq!(
            settings.take_settings_restart(),
            Some(crate::settings::Restart::Graphics)
        );
        assert!(native(&settings.graphics.startup).vsync);
        assert!(!native(&Startup::load(Some(root.path()), false)).vsync);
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
