// SPDX-License-Identifier: AGPL-3.0-only

use crate::settings::loc;
use std::{
    cell::RefCell,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use eframe::{egui, egui_wgpu, glow, wgpu};
use ndms_project::LockedFile;
use serde::{Deserialize, Serialize};

use super::Language;

mod adapters;
pub(crate) mod native;
use adapters::Probe;
pub(crate) use adapters::{PROBE, probe_adapters};

#[cfg(windows)]
const ANGLE_FALLBACK: &str = "NDMS_GRAPHICS_ANGLE_FALLBACK";
const CPU_FALLBACK: &str = "NDMS_GRAPHICS_CPU_FALLBACK";
#[cfg(target_os = "linux")]
const X11_FALLBACK: &str = "NDMS_GRAPHICS_X11_FALLBACK";

pub(crate) fn clear_restart_override(command: &mut std::process::Command) {
    command.env_remove(CPU_FALLBACK);
    #[cfg(windows)]
    command.env_remove(ANGLE_FALLBACK);
    #[cfg(target_os = "linux")]
    command.env_remove(X11_FALLBACK);
}

// eframe owns its winit loop. Switching integrations after initialization
// failed needs a fresh process. No project has been opened at this point.
fn relaunch(flag: &str) -> eframe::Result {
    use std::{env, process::Command};
    let mut command =
        Command::new(env::current_exe().map_err(|e| eframe::Error::AppCreation(e.into()))?);
    command.args(env::args_os().skip(1)).env(flag, "1");
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        Err(eframe::Error::AppCreation(command.exec().into()))
    }
    #[cfg(windows)]
    {
        command
            .spawn()
            .map_err(|e| eframe::Error::AppCreation(e.into()))?;
        std::process::exit(0)
    }
}

mod glutin {
    pub(super) const EMPTY_CONFIG_PANIC: &str =
        "failed to find a matching configuration for creating glutin config";

    pub(super) fn catch_empty_config(
        app_started: &mut bool,
        attempt: impl FnOnce(&mut bool) -> eframe::Result,
    ) -> eframe::Result {
        use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

        match catch_unwind(AssertUnwindSafe(|| attempt(app_started))) {
            Ok(result) => result,
            Err(payload) => {
                let message = payload
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| payload.downcast_ref::<&str>().copied());
                if !*app_started && message == Some(EMPTY_CONFIG_PANIC) {
                    Err(eframe::Error::OpenGL(EMPTY_CONFIG_PANIC.to_owned().into()))
                } else {
                    resume_unwind(payload);
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn use_x11(method: super::Rendering) -> bool {
        use super::Rendering;

        method == Rendering::Glx
            || std::env::var_os(super::X11_FALLBACK).is_some()
            || (matches!(method, Rendering::Vulkan | Rendering::Software)
                && super::adapters::x11_available(false))
    }

    #[cfg(target_os = "linux")]
    pub(super) fn retry_x11(startup: &super::Startup) -> eframe::Result {
        // winit won't create another event loop after an unsuccessful build.
        if let Some(pending) = &startup.pending {
            pending.complete();
        }
        super::relaunch(super::X11_FALLBACK)
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Presentation {
    #[default]
    #[serde(alias = "", alias = "automatic")]
    Synchronized,
    Immediate,
    #[serde(rename = "low-latency")]
    LowLatency,
    Compatibility,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Rendering {
    #[default]
    #[serde(alias = "")]
    Automatic,
    HardwareAccelerated,
    Egl,
    Glx,
    Vulkan,
    Metal,
    #[serde(rename = "opengl")]
    OpenGl,
    Wgl,
    Angle,
    #[serde(rename = "dx12")]
    Direct3D,
    #[serde(alias = "cpu")]
    Software,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
enum Card {
    #[default]
    #[serde(alias = "")]
    Automatic,
    PowerSaving,
    HighPerformance,
}

impl Rendering {
    fn allows_card(self) -> bool {
        matches!(self, Self::Automatic | Self::Angle | Self::Direct3D)
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub(crate) struct Options {
    rendering: Rendering,
    card: Card,
    pub(super) presentation: Presentation,
}

impl Options {
    fn read(bytes: &[u8]) -> (Self, bool) {
        use serde_json::Value;

        fn field<T: serde::de::DeserializeOwned + Default>(
            value: Option<&Value>,
            invalid: &mut bool,
        ) -> T {
            let Some(value) = value else {
                return T::default();
            };
            value
                .as_str()
                .and_then(|s| {
                    serde_json::from_value(Value::String(s.trim().to_ascii_lowercase())).ok()
                })
                .unwrap_or_else(|| {
                    *invalid = true;
                    T::default()
                })
        }

        let Ok(json) = serde_json::from_slice::<Value>(bytes) else {
            return (Self::default(), true);
        };
        let mut invalid = false;
        let mut saved = match &json {
            Value::Object(values) => Self {
                rendering: field(values.get("rendering"), &mut invalid),
                presentation: field(values.get("presentation"), &mut invalid),
                card: field(values.get("card"), &mut invalid),
            },
            Value::String(_) => Self {
                presentation: field(Some(&json), &mut invalid),
                ..Self::default()
            },
            _ => return (Self::default(), true),
        };
        let supported = match saved.rendering {
            Rendering::Automatic | Rendering::Software => true,
            Rendering::Glx | Rendering::Egl => cfg!(target_os = "linux"),
            Rendering::Vulkan => cfg!(any(target_os = "linux", windows)),
            Rendering::Wgl | Rendering::Angle | Rendering::Direct3D => cfg!(windows),
            Rendering::Metal | Rendering::HardwareAccelerated | Rendering::OpenGl => {
                cfg!(target_os = "macos")
            }
        };
        if !supported {
            saved.rendering = Rendering::Automatic;
            invalid = true;
        }
        if !cfg!(windows) {
            saved.card = Card::Automatic;
            if matches!(
                saved.presentation,
                Presentation::LowLatency | Presentation::Compatibility
            ) {
                saved.presentation = Presentation::Synchronized;
                invalid = true;
            }
        }
        (saved, invalid)
    }

    fn backend(self) -> Option<wgpu::Backends> {
        match self.rendering {
            Rendering::Egl => Some(wgpu::Backends::GL),
            Rendering::Vulkan => Some(wgpu::Backends::VULKAN),
            Rendering::Metal => Some(wgpu::Backends::METAL),
            Rendering::Direct3D => Some(wgpu::Backends::DX12),
            Rendering::Automatic
                if cfg!(windows)
                    && (self.card != Card::Automatic
                        || matches!(
                            self.presentation,
                            Presentation::LowLatency | Presentation::Compatibility
                        )) =>
            {
                Some(wgpu::Backends::DX12)
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Mode {
    #[default]
    Saved,
    Safe,
    SoftwareFallback,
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

const SOFTWARE_FALLBACK_NOTICE: &str =
    "Default graphics failed to initialize. This run uses CPU rendering.";
const RECOVERY_NOTICE: &str =
    "Saved graphics settings failed to initialize. This run uses default graphics settings.";
const INTERRUPTION_NOTICE: &str =
    "The previous start ended before its first frame. Graphics settings were reset to Automatic.";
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
                Ok(bytes) => (startup.saved, startup.invalid) = Options::read(&bytes),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(_) => startup.invalid = true,
            }
        }
        startup
    }

    fn effective(&self) -> Options {
        let mut options = match self.mode {
            Mode::Saved => self.saved,
            Mode::Safe | Mode::SoftwareFallback => Options {
                rendering: Rendering::Software,
                ..Options::default()
            },
            Mode::Recovered | Mode::Interrupted | Mode::Deferred => Options::default(),
        };
        if !options.rendering.allows_card() {
            options.card = Card::Automatic;
        }
        if options.rendering == Rendering::Wgl
            && matches!(
                options.presentation,
                Presentation::LowLatency | Presentation::Compatibility
            )
        {
            options.presentation = Presentation::Synchronized;
        }
        options
    }

    pub(crate) fn prepare_attempt(&self) -> eframe::Result {
        if self.mode == Mode::SoftwareFallback
            && std::env::var_os(CPU_FALLBACK).is_none_or(|v| v != "1")
        {
            return relaunch(CPU_FALLBACK);
        }
        Ok(())
    }

    pub(crate) fn resume_fallback(&mut self) {
        #[cfg(windows)]
        if self.mode != Mode::Safe && std::env::var_os(ANGLE_FALLBACK).is_some_and(|v| v == "1") {
            self.mode = Mode::Recovered;
        }
        if self.mode != Mode::Safe && std::env::var_os(CPU_FALLBACK).is_some_and(|v| v == "1") {
            self.mode = Mode::SoftwareFallback;
        }
    }

    pub(crate) fn native_method(&self) -> Option<native::Method> {
        let options = self.effective();
        match options.rendering {
            Rendering::Software => Some(native::Method::Cpu),
            #[cfg(windows)]
            Rendering::Angle => Some(native::Method::Angle(options)),
            _ => None,
        }
    }

    /// GraphicsStartup.cs 120-130.
    fn log(&self) {
        use crate::activity_log::{info, warn};
        match self.mode {
            Mode::Safe => info("Graphics · CPU drawing (safe graphics mode)"),
            Mode::Saved if self.saved == Options::default() => info("Graphics · Automatic"),
            Mode::Saved => info(&format!(
                "Graphics · rendering {:?}, card {:?}, presentation {:?}",
                self.saved.rendering, self.saved.card, self.saved.presentation
            )),
            Mode::Interrupted => {
                warn("Graphics · Automatic: the previous start never drew a frame")
            }
            Mode::Recovered => warn("Graphics · Automatic: the saved method could not start"),
            Mode::Deferred => warn("Graphics · Automatic: the start could not be tracked"),
            Mode::SoftwareFallback => {
                warn("Graphics · CPU drawing: the default method could not start")
            }
        }
    }

    fn uses_cpu(&self) -> bool {
        self.effective().rendering == Rendering::Software
    }

    pub(crate) fn configure(&self, options: &mut eframe::NativeOptions) {
        let effective = self.effective();
        options.renderer = eframe::Renderer::Glow;
        options.vsync = effective.presentation != Presentation::Immediate;
        options.hardware_acceleration = match effective.rendering {
            Rendering::HardwareAccelerated => eframe::HardwareAcceleration::Required,
            _ => eframe::HardwareAcceleration::Preferred,
        };
        #[cfg(target_os = "linux")]
        if glutin::use_x11(effective.rendering) {
            options.event_loop_builder = Some(Box::new(|builder| {
                use winit::platform::x11::EventLoopBuilderExtX11;
                builder.with_x11();
            }));
        }
        let Some(backends) = effective.backend() else {
            return;
        };
        options.renderer = eframe::Renderer::Wgpu;
        let mut setup = egui_wgpu::WgpuSetupCreateNew::default();
        setup.instance_descriptor.backends = backends;
        setup.power_preference = match effective.card {
            Card::Automatic => wgpu::PowerPreference::None,
            Card::PowerSaving => wgpu::PowerPreference::LowPower,
            Card::HighPerformance => wgpu::PowerPreference::HighPerformance,
        };
        if backends == wgpu::Backends::DX12 {
            let dx = &mut setup.instance_descriptor.backend_options.dx12;
            match effective.presentation {
                Presentation::LowLatency => {
                    dx.latency_waitable_object = wgpu::wgt::Dx12UseFrameLatencyWaitableObject::Wait
                }
                Presentation::Compatibility => {
                    dx.presentation_system = wgpu::wgt::Dx12SwapchainKind::DxgiFromHwnd;
                    dx.latency_waitable_object = wgpu::wgt::Dx12UseFrameLatencyWaitableObject::None;
                }
                _ => {}
            }
        }
        options.wgpu_options.wgpu_setup = setup.into();
        options.wgpu_options.present_mode = match effective.presentation {
            Presentation::Immediate => wgpu::PresentMode::AutoNoVsync,
            Presentation::Compatibility => wgpu::PresentMode::Fifo,
            Presentation::LowLatency | Presentation::Synchronized => wgpu::PresentMode::AutoVsync,
        };
        options.wgpu_options.desired_maximum_frame_latency = match effective.presentation {
            Presentation::LowLatency => Some(1),
            Presentation::Compatibility => Some(2),
            _ => None,
        };
    }

    pub(crate) fn launch(
        mut self,
        mut attempt: impl FnMut(Self, &mut bool) -> eframe::Result,
    ) -> eframe::Result {
        self.prepare_pending();
        let mut app_started = false;
        #[cfg(target_os = "linux")]
        let missing_display =
            self.effective().rendering == Rendering::Glx && !adapters::x11_available(true);
        #[cfg(not(target_os = "linux"))]
        let missing_display = false;
        let result = if missing_display {
            Err(eframe::Error::OpenGL(
                "GLX requires an X11 display with GLX support"
                    .to_owned()
                    .into(),
            ))
        } else if self.effective().backend().is_none() && self.native_method().is_none() {
            glutin::catch_empty_config(&mut app_started, |started| attempt(self.clone(), started))
        } else {
            attempt(self.clone(), &mut app_started)
        };
        #[cfg(target_os = "linux")]
        if !app_started
            && matches!(
                result,
                Err(eframe::Error::WinitEventLoop(
                    winit::error::EventLoopError::Os(_)
                ))
            )
            && !glutin::use_x11(self.effective().rendering)
            && (std::env::var_os("WAYLAND_DISPLAY").is_some()
                || std::env::var_os("WAYLAND_SOCKET").is_some())
            && adapters::x11_available(false)
        {
            return glutin::retry_x11(&self);
        }
        let Some(pending) = self.pending.take() else {
            if !app_started
                && self.effective() == Options::default()
                && let Err(error) = &result
                && is_graphics_error(error)
            {
                eprintln!("Could not initialize default graphics: {error}");
                self.mode = Mode::SoftwareFallback;
                return attempt(self, &mut app_started);
            }
            return result;
        };
        if !pending.is_active() {
            return result;
        }
        let Err(error) = result else {
            pending.complete();
            return result;
        };
        if !is_graphics_error(&error) {
            pending.complete();
            return Err(error);
        }

        eprintln!("Could not initialize the saved graphics settings: {error}");
        if app_started || self.uses_cpu() {
            // No frame was drawn. The marker stays, so the next start goes back to Automatic
            // (GraphicsStartup.cs 62-72).
            return Err(error);
        }
        // The next method draws in this start, and the next start tries the saved one again
        // (GraphicsStartup.cs 73-78 and 107).
        pending.complete();
        #[cfg(windows)]
        if self.saved.rendering == Rendering::Angle {
            // The native ANGLE loop and eframe cannot share winit's event loop.
            return relaunch(ANGLE_FALLBACK);
        }
        self.mode = Mode::Recovered;
        self.launch(attempt)
    }

    fn prepare_pending(&mut self) {
        if self.mode != Mode::Saved || self.effective() == Options::default() {
            return;
        }
        let Some(root) = self.file.as_deref().and_then(Path::parent) else {
            self.mode = Mode::Deferred;
            return;
        };
        let result = Pending::lock(root).and_then(|lock| {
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
                if mode == Mode::Interrupted {
                    self.saved = Options::default();
                }
                self.pending = pending.map(Rc::new);
            }
            Err(error) => {
                eprintln!("Could not track graphics startup: {error}");
                self.mode = Mode::Deferred;
            }
        }
    }

    fn save(&self, options: Options) -> io::Result<()> {
        let file = self.file.as_deref().ok_or(io::ErrorKind::NotFound)?;
        let previous = match fs::read(file) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        write_preferences(file, options, previous.as_deref())?;
        let root = file.parent().ok_or(io::ErrorKind::NotFound)?;
        let marker = root.join(Pending::FILE_NAME);
        if marker.exists()
            && let Ok(_lock) = Pending::lock(root)
            && Pending::read(&marker).ok().flatten() == Some(options)
            && let Err(error) = fs::remove_file(marker)
            && error.kind() != io::ErrorKind::NotFound
        {
            return Err(error);
        }
        Ok(())
    }
}

fn is_graphics_error(error: &eframe::Error) -> bool {
    matches!(
        error,
        eframe::Error::NoGlutinConfigs(..)
            | eframe::Error::Glutin(_)
            | eframe::Error::OpenGL(_)
            | eframe::Error::Wgpu(_)
    )
}

struct Pending {
    lock: RefCell<Option<LockedFile>>,
    path: PathBuf,
}

impl Pending {
    const FILE_NAME: &str = "graphics-start.pending";

    fn lock(root: &Path) -> io::Result<LockedFile> {
        fs::create_dir_all(root)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join("graphics-start.lock"))?;
        Ok(LockedFile::try_exclusive(file)?)
    }

    fn begin(root: &Path, lock: LockedFile, options: Options) -> io::Result<Option<Self>> {
        let path = root.join(Self::FILE_NAME);
        if Self::read(&path)? == Some(options) {
            // The lock excludes live trials. Re-read the preferences because a
            // different instance may have saved a new choice since our launch.
            let config = root.join("graphics.json");
            let bytes = fs::read(&config)?;
            if Options::read(&bytes) != (options, false) {
                return Err(io::Error::other(
                    "Graphics preferences changed during recovery",
                ));
            }
            write_preferences(&config, Options::default(), Some(&bytes))?;
            fs::remove_file(&path)?;
            return Ok(None);
        }
        write_json(&path, options)?;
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

// An explicit Apply can also repair a corrupt file or migrate the old
// presentation string. A valid object may carry keys from a newer version.
fn write_preferences(file: &Path, options: Options, previous: Option<&[u8]>) -> io::Result<()> {
    use serde_json::Value;
    let Some(Value::Object(mut fields)) =
        previous.and_then(|bytes| serde_json::from_slice(bytes).ok())
    else {
        return write_json(file, options);
    };
    if let Value::Object(changes) = serde_json::to_value(options)? {
        fields.extend(changes);
    }
    write_json(file, fields)
}

fn write_json(file: &Path, options: impl Serialize) -> io::Result<()> {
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
    adapters: Probe,
    pub(super) save_error: Option<String>,
    pub(super) frame_rate: FrameRate,
}

pub(crate) struct Driver {
    renderer: String,
    vendor: String,
    version: String,
}

impl Driver {
    pub(crate) fn from_eframe(creation: &eframe::CreationContext<'_>) -> Option<Self> {
        use glow::HasContext as _;

        if let Some(state) = &creation.wgpu_render_state {
            let info = state.adapter.get_info();
            let api = match info.backend {
                wgpu::Backend::Gl => "EGL",
                wgpu::Backend::Vulkan => "Vulkan",
                wgpu::Backend::Metal => "Metal",
                wgpu::Backend::Dx12 => "Direct3D 12",
                other => other.to_str(),
            };
            let device = match info.device_type {
                wgpu::DeviceType::Cpu => "CPU",
                wgpu::DeviceType::IntegratedGpu => "Integrated GPU",
                wgpu::DeviceType::DiscreteGpu => "Discrete GPU",
                wgpu::DeviceType::VirtualGpu => "Virtual GPU",
                wgpu::DeviceType::Other => "",
            };
            Some(Driver {
                renderer: info.name,
                vendor: api.into(),
                version: [device, &info.driver, &info.driver_info]
                    .into_iter()
                    .filter(|field| !field.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · "),
            })
        } else {
            creation.gl.as_ref().map(|gl| {
                // eframe calls its app creator with the OpenGL context current on this thread.
                unsafe {
                    Driver {
                        renderer: gl.get_parameter_string(glow::RENDERER),
                        vendor: gl.get_parameter_string(glow::VENDOR),
                        version: format!(
                            "{} · {}",
                            adapters::current_opengl_api(),
                            gl.get_parameter_string(glow::VERSION)
                        ),
                    }
                }
            })
        }
    }
}

impl Graphics {
    pub(super) fn initialize(&mut self, startup: Startup, driver: Option<Driver>) -> Options {
        self.adapters = Probe::Idle;
        self.driver = driver;
        if let Some(driver) = &self.driver {
            eprintln!(
                "Graphics · {} · {} · {}",
                driver.renderer, driver.vendor, driver.version
            );
        }
        startup.log();
        let saved = startup.saved;
        self.startup = startup;
        saved
    }

    pub(super) fn needs_repair(&self) -> bool {
        self.startup.invalid
    }

    /// The notice for the main window. A method that fell back is told on this page alone
    /// (MainWindow.Recovery.cs 123-133).
    pub(super) fn startup_notice(&self) -> Option<&'static str> {
        self.recovery_notice()
            .filter(|_| self.startup.mode != Mode::Recovered)
    }

    fn recovery_notice(&self) -> Option<&'static str> {
        match self.startup.mode {
            Mode::Recovered => Some(RECOVERY_NOTICE),
            Mode::Interrupted => Some(INTERRUPTION_NOTICE),
            Mode::Deferred => Some(DEFERRED_NOTICE),
            Mode::SoftwareFallback => Some(SOFTWARE_FALLBACK_NOTICE),
            Mode::Saved | Mode::Safe => None,
        }
    }

    pub(super) fn observe_startup_frame(
        &mut self,
        ctx: &egui::Context,
        previous_frame: Option<f32>,
    ) {
        if matches!(self.adapters, Probe::Running(..)) {
            self.adapters.poll(ctx);
        }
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
        if self.startup.mode == Mode::Saved {
            return self.startup.file.is_some() && options != self.startup.saved;
        }
        self.startup.file.is_some()
            && self.startup.mode != Mode::Deferred
            && options != self.startup.effective()
            && !(matches!(
                self.startup.mode,
                Mode::Recovered | Mode::Interrupted | Mode::SoftwareFallback
            ) && options == self.startup.saved)
    }

    pub(super) fn save(&mut self, options: Options) -> io::Result<()> {
        self.startup.save(options)?;
        self.startup.invalid = false;
        Ok(())
    }

    pub(super) fn show(
        &mut self,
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
            ui.small(tr("Safe graphics uses CPU rendering for this launch."));
        }
        if let Some(notice) = self.recovery_notice() {
            ui.label(tr(notice));
            if matches!(
                self.startup.mode,
                Mode::Recovered | Mode::Deferred | Mode::SoftwareFallback
            ) {
                ui.small(tr(
                    "Choose new graphics settings and apply them before restarting.",
                ));
                if ui.button(tr("Use default graphics settings")).clicked() {
                    *options = Options::default();
                }
            }
        } else if self.startup.invalid {
            ui.small(tr(
                "Some graphics preferences could not be read. Defaults apply to those options.",
            ));
        }
        ui.separator();
        ui.strong(tr("Rendering"));
        let adapters = self.adapters.poll(ui.ctx());
        let has = |method| adapters.is_some_and(|a| a.methods.contains(&method));
        ui.add_enabled_ui(self.startup.file.is_some(), |ui| {
            ui.radio_value(
                &mut options.rendering,
                Rendering::Automatic,
                tr("Automatic"),
            );
            for (method, label) in [
                (Rendering::Angle, "ANGLE (Direct3D)"),
                (Rendering::Direct3D, "Direct3D 12"),
                (Rendering::Metal, "Metal"),
                (Rendering::Egl, "EGL"),
                (Rendering::Glx, "GLX"),
                (Rendering::Vulkan, "Vulkan (experimental)"),
            ] {
                if has(method) {
                    ui.radio_value(&mut options.rendering, method, tr(label));
                }
            }
            if cfg!(windows) {
                ui.radio_value(&mut options.rendering, Rendering::Wgl, loc("OpenGL (WGL)"));
            }
            if cfg!(target_os = "macos") {
                ui.radio_value(&mut options.rendering, Rendering::OpenGl, loc("OpenGL"));
                ui.radio_value(
                    &mut options.rendering,
                    Rendering::HardwareAccelerated,
                    tr("Require hardware-accelerated OpenGL"),
                );
            }
            ui.radio_value(
                &mut options.rendering,
                Rendering::Software,
                tr("Software rendering (CPU)"),
            );
            if adapters.is_none() {
                ui.small(tr("Checking graphics adapters…"));
            }
            if cfg!(windows) {
                card_choice(ui, options, language);
            }
        });
        ui.separator();
        ui.strong(tr("Frame presentation"));
        ui.label(tr(match self.startup.effective().presentation {
            _ if self.startup.uses_cpu() => "CPU rendering uses the system compositor.",
            Presentation::Synchronized => "This run requests vertical sync.",
            Presentation::Immediate => "This run requests immediate presentation.",
            Presentation::LowLatency => "This run requests low latency.",
            Presentation::Compatibility => "This run requests compatibility mode.",
        }));
        ui.add_enabled_ui(
            self.startup.file.is_some() && options.rendering != Rendering::Software,
            |ui| {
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
                if cfg!(windows) {
                    windows_presentation(ui, options, language);
                }
            },
        );
        ui.small(tr(
            "Applies after restarting. The display driver controls swap timing.",
        ));
        ui.separator();
        ui.checkbox(show_fps, tr("Show desktop frame rate"));
    }
}

/// Windows always offers the card, whatever it finds (PreferencesWindow.Graphics.cs 77-91).
fn card_choice(ui: &mut egui::Ui, options: &mut Options, language: Language) {
    let tr = |text: &'static str| language.text(text);
    ui.separator();
    ui.strong(tr("Graphics card"));
    ui.add_enabled_ui(options.rendering.allows_card(), |ui| {
        ui.radio_value(&mut options.card, Card::Automatic, tr("Automatic"));
        ui.radio_value(&mut options.card, Card::PowerSaving, tr("Power saving"));
        ui.radio_value(
            &mut options.card,
            Card::HighPerformance,
            tr("High performance"),
        );
    });
    if !options.rendering.allows_card() {
        ui.small(tr(
            "Graphics card selection requires Automatic, ANGLE or Direct3D 12.",
        ));
    }
}

/// Windows offers both for every rendering method (PreferencesWindow.Graphics.cs 93-109).
fn windows_presentation(ui: &mut egui::Ui, options: &mut Options, language: Language) {
    let tr = |text: &'static str| language.text(text);
    let presentation = &mut options.presentation;
    ui.radio_value(presentation, Presentation::LowLatency, tr("Low latency"));
    ui.radio_value(
        presentation,
        Presentation::Compatibility,
        tr("Compatibility"),
    );
    if options.rendering == Rendering::Wgl {
        ui.small(tr("With OpenGL, both use vertical sync."));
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

    fn wgpu_setup(options: &eframe::NativeOptions) -> &egui_wgpu::WgpuSetupCreateNew {
        assert_eq!(options.renderer, eframe::Renderer::Wgpu);
        let egui_wgpu::WgpuSetup::CreateNew(setup) = &options.wgpu_options.wgpu_setup else {
            panic!("the selected backend needs its own device");
        };
        setup
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn f0038_selects_only_the_requested_api_and_preserves_existing_values() {
        let root = tempfile::tempdir().unwrap();
        let load = |rendering: &str| {
            fs::write(root.path().join("graphics.json"), format!(
                r#"{{"rendering":"{rendering}","card":"power-saving","presentation":"immediate"}}"#
            )).unwrap();
            let startup = Startup::load(Some(root.path()), false);
            assert!(!native(&startup).vsync);
            startup
        };
        for (id, backend) in [
            (" EGL ", wgpu::Backends::GL),
            ("vulkan", wgpu::Backends::VULKAN),
        ] {
            let options = native(&load(id));
            let setup = wgpu_setup(&options);
            assert_eq!(setup.instance_descriptor.backends, backend);
            assert_eq!(setup.power_preference, wgpu::PowerPreference::None);
            assert_eq!(
                options.wgpu_options.present_mode,
                wgpu::PresentMode::AutoNoVsync
            );
        }
        let glx = native(&load("glx"));
        assert_eq!(glx.renderer, eframe::Renderer::Glow);
        assert!(glx.event_loop_builder.is_some());
        for id in ["metal", "wgl", "angle", "", "automatic"] {
            let options = native(&load(id));
            assert_eq!(options.renderer, eframe::Renderer::Glow);
            assert!(options.event_loop_builder.is_none());
        }
        assert_eq!(load("cpu").effective(), load("software").effective());
    }

    #[test]
    fn f2119_angle_and_dx12_are_distinct_and_cpu_overrides_both() {
        for (id, method) in [("angle", Rendering::Angle), ("dx12", Rendering::Direct3D)] {
            let json = format!(
                r#"{{"rendering":"{id}","card":"high-performance","presentation":"low-latency"}}"#
            );
            let saved: Options = serde_json::from_str(&json).unwrap();
            assert_eq!(saved.rendering, method);
            assert_eq!(serde_json::to_value(saved).unwrap()["rendering"], id);
            let startup = Startup {
                saved,
                ..Startup::default()
            };
            assert_eq!(startup.effective().card, Card::HighPerformance);
            assert_eq!(
                startup.effective().backend().is_some(),
                method == Rendering::Direct3D
            );
            assert_eq!(
                startup.native_method().is_some(),
                cfg!(windows) && method == Rendering::Angle
            );
            let (loaded, invalid) = Options::read(json.as_bytes());
            assert_eq!(invalid, !cfg!(windows));
            assert_eq!(
                loaded.rendering,
                if cfg!(windows) {
                    method
                } else {
                    Rendering::Automatic
                }
            );
            let safe = Startup {
                mode: Mode::Safe,
                ..startup
            };
            assert!(matches!(safe.native_method(), Some(native::Method::Cpu)));
            assert_eq!(safe.effective().card, Card::Automatic);
        }
    }

    #[test]
    fn f2119_native_card_and_presentation_requests_reach_the_renderer() {
        for (card, expected) in [
            (Card::PowerSaving, wgpu::PowerPreference::LowPower),
            (
                Card::HighPerformance,
                wgpu::PowerPreference::HighPerformance,
            ),
        ] {
            let mut startup = Startup {
                saved: Options {
                    rendering: Rendering::Direct3D,
                    card,
                    presentation: Presentation::LowLatency,
                },
                ..Startup::default()
            };
            let options = native(&startup);
            let setup = wgpu_setup(&options);
            assert_eq!(setup.instance_descriptor.backends, wgpu::Backends::DX12);
            assert_eq!(setup.power_preference, expected);
            assert_eq!(options.wgpu_options.desired_maximum_frame_latency, Some(1));
            startup.saved.presentation = Presentation::Compatibility;
            let options = native(&startup);
            assert_eq!(options.wgpu_options.present_mode, wgpu::PresentMode::Fifo);
            assert_eq!(options.wgpu_options.desired_maximum_frame_latency, Some(2));
            startup.saved.rendering = Rendering::Metal;
            let options = native(&startup);
            assert_eq!(
                wgpu_setup(&options).instance_descriptor.backends,
                wgpu::Backends::METAL
            );
            assert_eq!(
                wgpu_setup(&options).power_preference,
                wgpu::PowerPreference::None
            );
        }
    }

    #[cfg(any(target_os = "linux", windows))]
    #[test]
    fn f2119_failed_wgpu_and_default_start_try_software_once_before_giving_up() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("graphics.json");
        let saved = br#"{"rendering":"vulkan","presentation":"immediate"}"#;
        fs::write(&file, saved).unwrap();
        let mut attempts = Vec::new();
        let result = Startup::load(Some(root.path()), false).launch(|attempt, _| {
            let method = attempt.effective().rendering;
            attempts.push(method);
            if method == Rendering::Vulkan {
                return Err(egui_wgpu::WgpuError::NoSurfaceFormatsAvailable.into());
            }
            Err(rejected_open_gl())
        });
        assert!(result.is_err());
        assert_eq!(
            attempts,
            [Rendering::Vulkan, Rendering::Automatic, Rendering::Software]
        );
        assert_eq!(fs::read(file).unwrap(), saved);
        assert!(!root.path().join(Pending::FILE_NAME).exists());
        // GraphicsStartup.cs 73-78: the next start begins with the saved method again.
        assert_eq!(
            Startup::load(Some(root.path()), false)
                .effective()
                .rendering,
            Rendering::Vulkan
        );
    }

    #[test]
    fn f2119_unavailable_rendering_does_not_discard_valid_presentation() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("graphics.json");
        for rendering in [r#""invalid""#, "true", "42", "[]"] {
            let text = format!(r#"{{"rendering":{rendering},"presentation":"immediate"}}"#);
            fs::write(&file, &text).unwrap();
            let startup = Startup::load(Some(root.path()), false);
            assert!(startup.invalid);
            assert!(!native(&startup).vsync);
            assert_eq!(native(&startup).renderer, eframe::Renderer::Glow);
            assert_eq!(fs::read_to_string(&file).unwrap(), text);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn f0038_graphics_apply_and_restart_selects_a_linux_renderer() {
        let root = tempfile::tempdir().unwrap();
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        let mut settings = Settings::default();
        settings.graphics.startup = Startup::load(Some(root.path()), false);
        settings.open_graphics();
        let without_adapters = settings_frame(&ctx, &mut settings, vec![]);
        assert!(!settings_nodes(&without_adapters).any(|(_, node)| {
            matches!(
                node.label(),
                Some("EGL" | "GLX" | "Metal" | "Graphics card")
            ) || node.label().is_some_and(|label| label.contains("Vulkan"))
        }));
        settings.graphics.adapters = Probe::Ready(adapters::Adapters {
            methods: vec![Rendering::Egl, Rendering::Glx, Rendering::Vulkan],
        });
        let view = settings_frame(&ctx, &mut settings, vec![]);
        assert!(settings_nodes(&view).any(|(_, node)| node.label() == Some("GLX")));
        let view = settings_click(&ctx, &mut settings, &view, "EGL");
        settings_click(&ctx, &mut settings, &view, "Cancel");
        assert!(!root.path().join("graphics.json").exists());
        settings.open_graphics();
        let view = settings_frame(&ctx, &mut settings, vec![]);
        // en.json 6550 and PreferencesWindow.Graphics.cs 182
        let view = settings_click(&ctx, &mut settings, &view, "Vulkan (experimental)");
        settings_click(&ctx, &mut settings, &view, "Apply and restart");
        assert_eq!(
            settings.take_settings_restart(),
            Some(crate::settings::Restart::Graphics)
        );
        let next = native(&Startup::load(Some(root.path()), false));
        assert_eq!(next.renderer, eframe::Renderer::Wgpu);
        assert_eq!(
            native(&settings.graphics.startup).renderer,
            eframe::Renderer::Glow
        );
    }

    #[test]
    fn f2119_windows_offers_the_card_and_both_presentations_for_every_method() {
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        for rendering in [
            Rendering::Automatic,
            Rendering::Angle,
            Rendering::Direct3D,
            Rendering::Vulkan,
            Rendering::Wgl,
        ] {
            let mut options = Options {
                rendering,
                card: Card::PowerSaving,
                presentation: Presentation::LowLatency,
            };
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    card_choice(ui, &mut options, Language::English);
                    windows_presentation(ui, &mut options, Language::English);
                });
            });
            let find = |label: &str| {
                let (_, node) = settings_nodes(&output)
                    .find(|(_, node)| node.label() == Some(label))
                    .unwrap_or_else(|| panic!("{rendering:?}: {label}"));
                (node.is_disabled(), node.toggled())
            };
            let on = Some(egui::accesskit::Toggled::True);
            let off = Some(egui::accesskit::Toggled::False);
            let card_off = matches!(rendering, Rendering::Vulkan | Rendering::Wgl);
            assert_eq!(find("Power saving"), (card_off, on), "{rendering:?}");
            assert_eq!(find("High performance"), (card_off, off), "{rendering:?}");
            assert_eq!(find("Low latency"), (false, on), "{rendering:?}");
            assert_eq!(find("Compatibility"), (false, off), "{rendering:?}");
        }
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
        let mut fallen_back = None;
        // GraphicsStartup.cs 73-78 and 107: every start tries the saved method first.
        for _ in 0..2 {
            let mut presentations = Vec::new();
            Startup::load(Some(root.path()), false)
                .launch(|attempt, app_started| {
                    presentations.push(native(&attempt).vsync);
                    if native(&attempt).vsync {
                        *app_started = true;
                        fallen_back = Some(attempt);
                        Ok(())
                    } else {
                        Err(rejected_open_gl())
                    }
                })
                .unwrap();
            assert_eq!(presentations, [false, true]);
            assert_eq!(fs::read(&file).unwrap(), br#""immediate""#);
            assert!(!root.path().join("graphics-start.pending").exists());
        }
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

        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        let mut settings = Settings::default();
        settings.graphics.startup = fallen_back.unwrap();
        settings.current.graphics_options = settings.graphics.startup.saved;
        assert_eq!(settings.graphics_recovery_notice(), None);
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
    fn f2119_explicit_cpu_never_retries_hardware_in_the_same_launch() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("graphics.json");
        let saved = br#"{"rendering":"software","presentation":"immediate"}"#;
        fs::write(&file, saved).unwrap();
        let startup = Startup::load(Some(root.path()), false);
        let safe = Startup::load(None, true);
        assert!(native(&safe).vsync);
        assert_eq!(safe.effective().rendering, Rendering::Software);
        assert!(!native(&startup).vsync);

        let mut attempts = Vec::new();
        startup
            .launch(|attempt, _| {
                attempts.push((attempt.effective().rendering, native(&attempt).vsync));
                Err(rejected_open_gl())
            })
            .unwrap_err();
        assert_eq!(attempts, [(Rendering::Software, false)]);
        assert_eq!(fs::read(file).unwrap(), saved);
        next_start_is_automatic(root.path());
    }

    /// GraphicsStartup.cs 62-72: no frame was drawn, so the next start is Automatic.
    fn next_start_is_automatic(root: &Path) {
        let mut modes = Vec::new();
        Startup::load(Some(root), false)
            .launch(|attempt, _| {
                modes.push((attempt.mode, attempt.effective()));
                Ok(())
            })
            .unwrap();
        assert_eq!(modes, [(Mode::Interrupted, Options::default())]);
        assert!(!root.join(Pending::FILE_NAME).exists());
        let next = Startup::load(Some(root), false);
        assert_eq!((next.saved, next.mode), (Options::default(), Mode::Saved));
    }

    #[test]
    fn f2119_safe_mode_never_retries_hardware_or_consumes_the_failed_start_marker() {
        let root = tempfile::tempdir().unwrap();
        let saved = root.path().join("graphics.json");
        let pending = root.path().join(Pending::FILE_NAME);
        fs::write(&saved, br#""immediate""#).unwrap();
        fs::write(&pending, br#"{"presentation":"immediate"}"#).unwrap();

        let mut attempts = Vec::new();
        Startup::load(Some(root.path()), true)
            .launch(|attempt, app_started| {
                attempts.push(attempt.effective().rendering);
                glutin::catch_empty_config(app_started, |_| {
                    panic!("{}", glutin::EMPTY_CONFIG_PANIC)
                })
            })
            .unwrap_err();
        assert_eq!(attempts, [Rendering::Software]);
        assert_eq!(fs::read(&saved).unwrap(), br#""immediate""#);
        assert_eq!(
            fs::read(&pending).unwrap(),
            br#"{"presentation":"immediate"}"#
        );
        assert!(!root.path().join("graphics-failed.json").exists());
    }

    #[test]
    fn f2119_safe_software_does_not_retry_unrelated_or_post_creation_panics() {
        use std::panic::{AssertUnwindSafe, catch_unwind, panic_any};

        for (started, message) in [
            (false, "unrelated panic"),
            (true, glutin::EMPTY_CONFIG_PANIC),
        ] {
            let mut attempts = 0;
            let panic = catch_unwind(AssertUnwindSafe(|| {
                Startup::load(None, true).launch(|_, app_started| {
                    attempts += 1;
                    glutin::catch_empty_config(app_started, |app_started| {
                        *app_started = started;
                        panic_any(message);
                    })
                })
            }))
            .unwrap_err();
            assert_eq!(panic.downcast_ref::<&str>(), Some(&message));
            assert_eq!(attempts, 1);
        }

        let mut attempts = 0;
        let result = Startup::load(None, true).launch(|_, app_started| {
            attempts += 1;
            *app_started = true;
            Err(rejected_open_gl())
        });
        assert!(matches!(result, Err(eframe::Error::OpenGL(_))));
        assert_eq!(attempts, 1);
    }

    #[test]
    fn f2119_restart_clears_the_one_shot_fallback_before_retrying_the_new_renderer() {
        let mut command = std::process::Command::new("ndms-desktop");
        clear_restart_override(&mut command);
        assert!(
            command
                .get_envs()
                .any(|(name, value)| name == CPU_FALLBACK && value.is_none())
        );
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
    fn f2119_a_finished_trial_ends_its_lock_while_another_process_still_inherits_it() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path();
        let saved = Options {
            presentation: Presentation::Immediate,
            ..Options::default()
        };
        let settings = Startup::load(Some(path), false);
        settings.save(saved).unwrap();
        // A process launched during a trial shares its open file until exec.
        let mut inherited = Vec::new();
        let mut trial = |result: eframe::Result| {
            let mut result = Some(result);
            Startup::load(Some(path), false).launch(|attempt, app_started| {
                assert_eq!(attempt.mode, Mode::Saved);
                *app_started = true;
                let lock = attempt.pending.as_ref().unwrap().lock.borrow();
                inherited.push(lock.as_ref().unwrap().try_clone().unwrap());
                assert!(Pending::lock(path).is_err());
                result.take().unwrap()
            })
        };
        trial(Ok(())).unwrap();
        trial(Err(rejected_open_gl())).unwrap_err();
        settings.save(saved).unwrap();
        trial(Ok(())).unwrap();

        let lock = Pending::lock(path).unwrap();
        inherited.push(lock.try_clone().unwrap());
        drop(Pending::begin(path, lock, saved).unwrap().unwrap());
        Startup::load(Some(path), false)
            .launch(|attempt, _| {
                assert_eq!(attempt.mode, Mode::Interrupted);
                Ok(())
            })
            .unwrap();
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
            if safe {
                assert_eq!(fs::read(&marker).unwrap(), interrupted);
                assert_eq!(fs::read(&config).unwrap(), br#""immediate""#);
            } else {
                assert!(!marker.exists());
                assert_eq!(Startup::load(Some(path), false).saved, Options::default());
            }
            assert!(!path.join("graphics-failed.json").exists());
        }

        let startup = Startup::load(Some(path), false);
        assert_eq!(startup.mode, Mode::Saved);
        startup
            .clone()
            .launch(|attempt, _| {
                assert_eq!(attempt.mode, Mode::Saved);
                assert!(native(&attempt).vsync);
                Ok(())
            })
            .unwrap();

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
    fn f2119_interrupted_reset_preserves_other_fields_and_newer_settings() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("graphics.json");
        let marker = dir.path().join(Pending::FILE_NAME);
        for concurrent in [false, true] {
            let bytes = br#"{"rendering":"cpu","presentation":"immediate","extra":[1,2]}"#;
            fs::write(&file, bytes).unwrap();
            fs::write(&marker, bytes).unwrap();
            let startup = Startup::load(Some(dir.path()), false);
            if concurrent {
                fs::write(&file, br#"{"presentation":"immediate","extra":[1,2]}"#).unwrap();
            }
            startup
                .launch(|attempt, _| {
                    assert!(matches!(attempt.mode, Mode::Interrupted | Mode::Deferred));
                    assert_eq!(attempt.effective(), Options::default());
                    Ok(())
                })
                .unwrap();
            let json: serde_json::Value =
                serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
            assert_eq!(json["extra"], serde_json::json!([1, 2]));
            let next = Startup::load(Some(dir.path()), false);
            assert_eq!(next.saved.rendering, Rendering::Automatic);
            assert_eq!(
                next.saved.presentation == Presentation::Immediate,
                concurrent
            );
            assert_eq!(marker.exists(), concurrent);
        }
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
        next_start_is_automatic(path);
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
        let config = root.path().join("graphics.json");
        fs::write(&config, br#"{"extra":[41,42]}"#).unwrap();
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::install_offscreen(&ctx, false);
        let mut settings = Settings::default();
        settings.graphics.startup = Startup::load(Some(root.path()), true);
        settings.open_graphics();
        let view = settings_frame(&ctx, &mut settings, vec![]);
        let view = settings_click(&ctx, &mut settings, &view, "Immediate");
        let draft = settings_click(&ctx, &mut settings, &view, "Software rendering (CPU)");
        settings_click(&ctx, &mut settings, &draft, "Apply and restart");
        assert_eq!(
            settings.take_settings_restart(),
            Some(crate::settings::Restart::Graphics)
        );
        assert!(native(&settings.graphics.startup).vsync);
        let saved = Startup::load(Some(root.path()), false);
        assert!(!native(&saved).vsync);
        assert!(saved.uses_cpu());
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(config).unwrap()).unwrap();
        assert_eq!(saved["extra"], serde_json::json!([41, 42]));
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
