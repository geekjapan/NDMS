// SPDX-License-Identifier: AGPL-3.0-only
//! The Windows build may ship a private ANGLE pair next to the executable.
//! All viewports use the same GLES context and font atlas, with one surface per HWND.

use std::{
    collections::HashMap, error::Error, os::windows::fs::MetadataExt, path::Path, sync::Arc,
};

use eframe::{
    egui, egui_glow,
    glow::{self, HasContext},
};
use egui_winit::winit::window::{Window, WindowId};
use khronos_egl as egl;
use libloading::{Library, os::windows as loader};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE, DXGI_GPU_PREFERENCE_MINIMUM_POWER,
    IDXGIAdapter1, IDXGIFactory6,
};

use super::super::{Card, Options, Presentation};
use super::{Driver, platform};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
type Egl = egl::DynamicInstance<egl::EGL1_5>;

fn load_pair() -> Result<(Egl, Library)> {
    let executable = std::env::current_exe()?;
    let dir = executable
        .parent()
        .ok_or("Missing application directory")?
        .join("angle");
    let gles = dir.join("libGLESv2.dll");
    let egl = dir.join("libEGL.dll");
    let regular = |path: &Path, directory: bool| {
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        path.symlink_metadata().is_ok_and(|m| {
            m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
                && if directory { m.is_dir() } else { m.is_file() }
        })
    };
    // Check the complete pair before executing either DLL. Never search the
    // working directory or PATH for a renderer or any of its dependencies.
    if !dir.is_absolute() || !regular(&dir, true) || !regular(&gles, false) || !regular(&egl, false)
    {
        return Err("The bundled ANGLE runtime is unavailable".into());
    }
    let flags = loader::LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | loader::LOAD_LIBRARY_SEARCH_SYSTEM32;
    unsafe {
        let gles = loader::Library::load_with_flags(gles, flags)?;
        let api = loader::Library::load_with_flags(egl, flags)?;
        Ok((Egl::load_required_from(api.into())?, gles.into()))
    }
}

fn preferred_luid(card: Card) -> Option<(u32, u32)> {
    let preference = match card {
        Card::Automatic => return None,
        Card::PowerSaving => DXGI_GPU_PREFERENCE_MINIMUM_POWER,
        Card::HighPerformance => DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE,
    };
    // DXGI 1.6 ranks the cards. On earlier Windows versions let ANGLE choose.
    unsafe {
        let factory = CreateDXGIFactory1::<IDXGIFactory6>().ok()?;
        let adapter: IDXGIAdapter1 = factory.EnumAdapterByGpuPreference(0, preference).ok()?;
        let luid = adapter.GetDesc1().ok()?.AdapterLuid;
        Some((luid.HighPart as u32, luid.LowPart))
    }
}

pub(super) struct Renderer {
    painter: Option<egui_glow::Painter>,
    surfaces: HashMap<WindowId, egl::Surface>,
    api: Egl,
    gles: Library,
    display: egl::Display,
    config: egl::Config,
    context: egl::Context,
    interval: i32,
}

impl Renderer {
    pub(super) fn open(options: Options) -> Result<Self> {
        let (api, gles) = load_pair()?;
        let extensions = api.query_string(None, egl::EXTENSIONS)?.to_str()?;
        let attrs = super::angle_attributes(
            extensions,
            preferred_luid(options.card),
            options.presentation,
        )
        .ok_or("The bundled ANGLE runtime has no D3D11 display")?;
        // EGL_ANGLE_platform_angle accepts EGL_DEFAULT_DISPLAY and the
        // EGLAttrib list is terminated by EGL_NONE.
        let display = unsafe { api.get_platform_display(0x3202, egl::DEFAULT_DISPLAY, &attrs)? };
        api.initialize(display)?;
        let setup = || -> Result<_> {
            api.bind_api(egl::OPENGL_ES_API)?;
            let config = api
                .choose_first_config(
                    display,
                    &[
                        egl::SURFACE_TYPE,
                        egl::WINDOW_BIT,
                        egl::RENDERABLE_TYPE,
                        egl::OPENGL_ES3_BIT,
                        egl::RED_SIZE,
                        8,
                        egl::GREEN_SIZE,
                        8,
                        egl::BLUE_SIZE,
                        8,
                        egl::NONE,
                    ],
                )?
                .ok_or("No ANGLE GLES 3 window configuration")?;
            let context = api.create_context(
                display,
                config,
                None,
                &[egl::CONTEXT_CLIENT_VERSION, 3, egl::NONE],
            )?;
            Ok((config, context))
        };
        let (config, context) = setup().inspect_err(|_| {
            let _ = api.terminate(display);
        })?;
        Ok(Self {
            api,
            gles,
            display,
            config,
            context,
            painter: None,
            surfaces: HashMap::new(),
            interval: i32::from(options.presentation != Presentation::Immediate),
        })
    }

    fn bind(&mut self, window: &Window) -> Result<egl::Surface> {
        let surface = match self.surfaces.entry(window.id()) {
            std::collections::hash_map::Entry::Occupied(slot) => *slot.get(),
            std::collections::hash_map::Entry::Vacant(slot) => {
                let hwnd = platform::hwnd(window)?;
                // The event loop owns the HWND until forget or Renderer::drop.
                *slot.insert(unsafe {
                    self.api
                        .create_window_surface(self.display, self.config, hwnd, None)?
                })
            }
        };
        self.api.make_current(
            self.display,
            Some(surface),
            Some(surface),
            Some(self.context),
        )?;
        let _ = self.api.swap_interval(self.display, self.interval);
        Ok(surface)
    }

    pub(super) fn start(&mut self, window: &Window) -> Result<Driver> {
        self.bind(window)?;
        // The renderer holds both libraries and the current context until the
        // last draw and deletion of the painter's GL resources.
        let gl = unsafe {
            glow::Context::from_loader_function(|name| {
                self.api
                    .get_proc_address(name)
                    .map(|f| f as *const _)
                    .or_else(|| {
                        self.gles
                            .get::<extern "system" fn()>(name.as_bytes())
                            .ok()
                            .map(|f| *f as *const _)
                    })
                    .unwrap_or(std::ptr::null())
            })
        };
        let driver = unsafe {
            Driver {
                renderer: gl.get_parameter_string(glow::RENDERER),
                vendor: gl.get_parameter_string(glow::VENDOR),
                version: format!("ANGLE · {}", gl.get_parameter_string(glow::VERSION)),
            }
        };
        if !driver.renderer.contains("ANGLE") || !driver.renderer.contains("Direct3D11") {
            return Err("ANGLE did not create a Direct3D 11 renderer".into());
        }
        self.painter = Some(egui_glow::Painter::new(Arc::new(gl), "", None, true)?);
        Ok(driver)
    }

    pub(super) fn paint(
        &mut self,
        window: &Window,
        scale: f32,
        meshes: &[egui::ClippedPrimitive],
        delta: &egui::TexturesDelta,
    ) -> Result<()> {
        let surface = self.bind(window)?;
        let size = window.inner_size().into();
        let painter = self.painter.as_mut().ok_or("No ANGLE painter")?;
        painter.clear(size, [0.0, 0.0, 0.0, 1.0]);
        painter.paint_and_update_textures(size, scale, meshes, delta);
        self.api.swap_buffers(self.display, surface)?;
        Ok(())
    }

    pub(super) fn forget(&mut self, id: WindowId) {
        if let Some(surface) = self.surfaces.remove(&id) {
            let _ = self.api.destroy_surface(self.display, surface);
        }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        if let Some(mut painter) = self.painter.take() {
            painter.destroy();
        }
        let _ = self.api.make_current(self.display, None, None, None);
        for (_, surface) in self.surfaces.drain() {
            let _ = self.api.destroy_surface(self.display, surface);
        }
        let _ = self.api.destroy_context(self.display, self.context);
        let _ = self.api.terminate(self.display);
    }
}
