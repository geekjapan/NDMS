// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use eframe::{egui, wgpu};
use serde::{Deserialize, Serialize};

use super::Rendering;

pub(crate) const PROBE: &str = "--ndms-graphics-adapters";

pub(crate) fn probe_adapters() -> eframe::Result {
    serde_json::to_writer(std::io::stdout(), &Adapters::detect())
        .map_err(|error| eframe::Error::AppCreation(error.into()))
}

pub(super) enum Probe {
    Idle,
    Running(Child, Instant),
    Ready(Adapters),
}

impl Default for Probe {
    fn default() -> Self {
        Self::Ready(Adapters::default())
    }
}

impl Probe {
    pub fn poll(&mut self, ctx: &egui::Context) -> Option<&Adapters> {
        if matches!(self, Self::Idle) {
            let child = std::env::current_exe().and_then(|exe| {
                Command::new(exe)
                    .arg(PROBE)
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
            });
            *self = match child {
                Ok(child) => Self::Running(child, Instant::now()),
                Err(_) => Self::Ready(Adapters::default()),
            };
        }
        if let Self::Running(child, started) = self {
            let result = match child.try_wait() {
                Ok(None) if started.elapsed() < Duration::from_secs(5) => {
                    ctx.request_repaint_after(Duration::from_millis(100));
                    return None;
                }
                Ok(Some(status)) if status.success() => child
                    .stdout
                    .take()
                    .and_then(|output| serde_json::from_reader(output).ok()),
                _ => None,
            };
            *self = Self::Ready(result.unwrap_or_default());
        }
        match self {
            Self::Ready(adapters) => Some(adapters),
            _ => None,
        }
    }
}

impl Drop for Probe {
    fn drop(&mut self) {
        if let Self::Running(child, _) = self {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Adapters {
    pub methods: Vec<Rendering>,
    pub can_choose_card: bool,
}

impl Adapters {
    fn detect() -> Self {
        let mut available = Self::default();
        #[cfg(target_os = "linux")]
        if x11_available(true) {
            available.methods.push(Rendering::Glx);
        }

        #[cfg(windows)]
        if super::native::angle_available() {
            available.methods.push(Rendering::Angle);
        }

        let backends = wgpu::Instance::enabled_backend_features();
        if backends.is_empty() {
            return available;
        }
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends,
            ..Default::default()
        });
        let (mut integrated, mut discrete) = (false, false);
        for adapter in instance.enumerate_adapters(backends) {
            let info = adapter.get_info();
            let method = match info.backend {
                wgpu::Backend::Gl if cfg!(target_os = "linux") => Rendering::Egl,
                wgpu::Backend::Vulkan => Rendering::Vulkan,
                wgpu::Backend::Metal => Rendering::Metal,
                wgpu::Backend::Dx12 if info.device_type == wgpu::DeviceType::Cpu => continue,
                wgpu::Backend::Dx12 => {
                    integrated |= info.device_type == wgpu::DeviceType::IntegratedGpu;
                    discrete |= info.device_type == wgpu::DeviceType::DiscreteGpu;
                    Rendering::Direct3D
                }
                _ => continue,
            };
            if !available.methods.contains(&method) {
                available.methods.push(method);
            }
        }
        available.can_choose_card = integrated && discrete;
        available
    }
}

#[cfg(target_os = "linux")]
pub(super) fn x11_available(require_glx: bool) -> bool {
    use x11_dl::{glx::Glx, xlib::Xlib};

    let Ok(x) = Xlib::open() else {
        return false;
    };
    // winit may not have opened a display yet. This connection stays on this thread.
    unsafe {
        (x.XInitThreads)();
        let display = (x.XOpenDisplay)(std::ptr::null());
        if display.is_null() {
            return false;
        }
        let mut error = 0;
        let mut event = 0;
        let supported = !require_glx
            || Glx::open()
                .is_ok_and(|glx| (glx.glXQueryExtension)(display, &mut error, &mut event) != 0);
        (x.XCloseDisplay)(display);
        supported
    }
}

pub(super) fn current_opengl_api() -> &'static str {
    #[cfg(target_os = "linux")]
    if let Ok(glx) = x11_dl::glx::Glx::open() {
        // glutin can fall back to EGL when the native display fails.
        return if unsafe { (glx.glXGetCurrentContext)() }.is_null() {
            "EGL"
        } else {
            "GLX"
        };
    }
    #[cfg(windows)]
    if !unsafe { windows_sys::Win32::Graphics::OpenGL::wglGetCurrentContext() }.is_null() {
        return "WGL";
    }
    "OpenGL"
}
