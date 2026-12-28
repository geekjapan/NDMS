// SPDX-License-Identifier: AGPL-3.0-only

use std::{ffi::c_void, process, sync::Arc, time::Duration};

use ndms_plugins::{EditorInfo, EditorKeyEvent, EditorKeyRouter, PluginError};
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop},
    keyboard::{Key, ModifiersState, NamedKey, PhysicalKey},
    platform::pump_events::EventLoopExtPumpEvents,
    raw_window_handle::{HasWindowHandle, RawWindowHandle},
    window::{Window, WindowId},
};

use crate::backend::PluginBackend;

#[derive(Clone)]
pub(crate) struct Parent {
    window: Arc<Window>,
    number: i64,
    #[cfg(target_os = "linux")]
    redirected: bool,
}

impl Parent {
    fn create(events: &ActiveEventLoop) -> Result<Self, PluginError> {
        let window = events
            .create_window(
                Window::default_attributes()
                    .with_title("NDMS · Plug-in")
                    .with_resizable(false)
                    .with_visible(false),
            )
            .map_err(|e| PluginError::Rejected(e.to_string()))?;
        let handle = window
            .window_handle()
            .map_err(|e| PluginError::Rejected(e.to_string()))?;
        let number = match handle.as_raw() {
            #[cfg(windows)]
            RawWindowHandle::Win32(handle) => handle.hwnd.get() as i64,
            #[cfg(target_os = "linux")]
            RawWindowHandle::Xlib(handle) => handle.window as i64,
            _ => {
                return Err(PluginError::Rejected(
                    "The plug-in needs an HWND or X11 window".into(),
                ));
            }
        };
        if number <= 0 {
            return Err(PluginError::Rejected("Invalid native editor handle".into()));
        }
        Ok(Self {
            window: Arc::new(window),
            number,
            #[cfg(target_os = "linux")]
            redirected: false,
        })
    }

    pub(crate) fn handle(&self) -> *mut c_void {
        self.number as *mut c_void
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn x11_display(&self) -> Result<isize, PluginError> {
        use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};

        let display = self
            .window
            .display_handle()
            .map_err(|e| PluginError::Rejected(e.to_string()))?;
        if let RawDisplayHandle::Xlib(handle) = display.as_raw()
            && let Some(display) = handle.display
        {
            return Ok(display.as_ptr() as isize);
        }
        Err(PluginError::Rejected(
            "The plug-in needs an X11 display".into(),
        ))
    }

    pub(crate) fn resize(&self, width: u32, height: u32) -> bool {
        if !(1..=4096).contains(&width) || !(1..=4096).contains(&height) {
            return false;
        }
        let _ = self
            .window
            .request_inner_size(PhysicalSize::new(width, height));
        true
    }
}

#[derive(Default)]
pub struct Editor {
    // One event loop per worker process, including after closing and reopening a view.
    events: Option<EventLoop<()>>,
    view: View,
    pub(crate) preview: crate::editor_preview::EditorPreview,
}

#[derive(Default)]
struct View {
    opening: bool,
    closed: bool,
    error: Option<PluginError>,
    parent: Option<Parent>,
    modifiers: ModifiersState,
    keys: EditorKeyRouter,
}

impl ApplicationHandler for View {
    fn resumed(&mut self, _: &ActiveEventLoop) {}

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        if std::mem::take(&mut self.opening) {
            match Parent::create(events) {
                Ok(parent) => self.parent = Some(parent),
                Err(error) => self.error = Some(error),
            }
        }
    }

    fn window_event(&mut self, _: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self
            .parent
            .as_ref()
            .is_none_or(|parent| parent.window.id() != id)
        {
            return;
        }
        match event {
            WindowEvent::CloseRequested | WindowEvent::Destroyed => self.closed = true,
            WindowEvent::Focused(false) => {
                self.keys.release_all();
                self.modifiers = ModifiersState::empty();
            }
            WindowEvent::ModifiersChanged(modifiers) => self.modifiers = modifiers.state(),
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } => {
                // Events sent to an embedded child stay with its native controls.
                let PhysicalKey::Code(code) = event.physical_key else {
                    return;
                };
                let token = match event.logical_key {
                    Key::Character(s) if s.len() == 1 => i32::from(s.as_bytes()[0]),
                    Key::Named(NamedKey::Space) => 32,
                    _ => 0,
                };
                self.keys.route(
                    code as u16,
                    token,
                    event.state.is_pressed(),
                    !self.modifiers.is_empty(),
                    false,
                );
            }
            _ => {}
        }
    }
}

impl Editor {
    pub fn open(&mut self, backend: &mut dyn PluginBackend) -> Result<EditorInfo, PluginError> {
        if self.events.is_none() {
            let mut builder = EventLoop::builder();
            #[cfg(target_os = "linux")]
            {
                use winit::platform::x11::EventLoopBuilderExtX11;
                builder.with_x11();
            }
            self.events = Some(
                builder
                    .build()
                    .map_err(|e| PluginError::Rejected(e.to_string()))?,
            );
        }
        if self.view.parent.is_none() {
            self.preview.begin();
            self.view.opening = true;
            self.poll();
            if let Some(error) = self.view.error.take() {
                return Err(error);
            }
            let parent = self
                .view
                .parent
                .as_mut()
                .ok_or(PluginError::Protocol("no editor parent"))?;
            #[cfg(target_os = "linux")]
            if self.preview.is_armed() {
                parent.redirected = crate::editor_preview::x11::redirect(&parent.window).is_some();
            }
            if let Err(error) = backend.attach_editor(parent) {
                self.preview.set_enabled(false);
                self.close(backend);
                return Err(error);
            }
        }
        if let Some(parent) = &self.view.parent {
            parent.window.set_visible(true);
            parent.window.focus_window();
        }
        self.pump(backend);
        self.status()
            .ok_or(PluginError::Protocol("the editor closed during attachment"))
    }

    pub fn status(&self) -> Option<EditorInfo> {
        let parent = self.view.parent.as_ref()?;
        let size = parent.window.inner_size();
        Some(EditorInfo {
            worker_pid: process::id(),
            window_number: parent.number,
            width: size.width,
            height: size.height,
            text_input: false,
        })
    }

    pub fn has_window(&self) -> bool {
        self.view.parent.is_some()
    }

    fn poll(&mut self) {
        if let Some(events) = &mut self.events {
            events.pump_app_events(Some(Duration::ZERO), &mut self.view);
        }
    }

    pub fn pump(&mut self, backend: &mut dyn PluginBackend) {
        self.poll();
        if self.view.closed {
            self.close(backend);
        } else if self.has_window() {
            backend.idle_editor();
        }
    }

    pub fn service(
        &mut self,
        backend: &mut dyn PluginBackend,
        claims: &[i32],
    ) -> (Option<EditorInfo>, Vec<EditorKeyEvent>) {
        self.view.keys.set_claimed(claims);
        self.pump(backend);
        (self.status(), self.view.keys.drain())
    }

    pub fn close(&mut self, backend: &mut dyn PluginBackend) {
        if let Some(parent) = &self.view.parent {
            self.preview.capture(|| {
                #[cfg(windows)]
                return crate::editor_preview::capture(parent.handle());
                #[cfg(target_os = "linux")]
                if parent.redirected {
                    crate::editor_preview::x11::capture(&parent.window)
                } else {
                    None
                }
            });
            // Unmap before the worker goes back to waiting for IPC, also on X11.
            parent.window.set_visible(false);
            backend.detach_editor();
            self.view.keys.release_all();
            self.view.parent = None;
            self.view.closed = false;
            self.view.modifiers = ModifiersState::empty();
            // Drain any destruction posted to this thread before the last pump.
            self.poll();
        }
    }
}
