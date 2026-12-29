// SPDX-License-Identifier: AGPL-3.0-only
//! Native egui loop for renderers outside eframe's Glow and wgpu integrations.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    io,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant},
};

use eframe::{
    Storage,
    egui::{
        self, Context, FullOutput, RawInput, ViewportBuilder, ViewportCommand, ViewportId,
        ViewportInfo,
    },
};
use egui_winit::{
    State, accesskit_winit,
    winit::{
        application::ApplicationHandler,
        event::WindowEvent,
        event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
        window::{Window, WindowId},
    },
};

use super::Driver;
use crate::workspace_ui::Canvas;
use storage::Preferences;

#[cfg(windows)]
mod angle;
#[cfg_attr(target_os = "linux", path = "native/linux.rs")]
#[cfg_attr(target_os = "macos", path = "native/macos.rs")]
#[cfg_attr(windows, path = "native/windows.rs")]
mod platform;
mod storage;

const ROOT: ViewportId = ViewportId::ROOT;
const TEXTURE_SIDE: usize = 8192;

pub(crate) trait WindowApp: eframe::App {
    fn update_window(
        &mut self,
        ctx: &Context,
        previous: Option<f32>,
        storage: Option<&mut (dyn Storage + 'static)>,
    );
}

enum Event {
    Repaint(Instant),
    Access(accesskit_winit::Event),
}

impl From<accesskit_winit::Event> for Event {
    fn from(event: accesskit_winit::Event) -> Self {
        Self::Access(event)
    }
}

struct View {
    state: State,
    info: ViewportInfo,
    builder: ViewportBuilder,
    window: Window,
    first_frame: bool,
    #[cfg(target_os = "linux")]
    ime_active: bool,
}

impl View {
    fn new(
        events: &ActiveEventLoop,
        proxy: &EventLoopProxy<Event>,
        ctx: &Context,
        id: ViewportId,
        builder: ViewportBuilder,
    ) -> eframe::Result<Self> {
        let window = egui_winit::create_window(ctx, events, &builder.clone().with_visible(false))?;
        let mut state = State::new(
            ctx.clone(),
            id,
            &window,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(TEXTURE_SIDE),
        );
        state.init_accesskit(events, &window, proxy.clone());
        let mut info = ViewportInfo::default();
        egui_winit::update_viewport_info(&mut info, ctx, &window, true);
        Ok(Self {
            state,
            info,
            builder,
            window,
            first_frame: true,
            #[cfg(target_os = "linux")]
            ime_active: false,
        })
    }

    fn commands(&mut self, ctx: &Context, commands: Vec<ViewportCommand>) {
        let mut actions = Vec::new();
        egui_winit::process_viewport_commands(
            ctx,
            &mut self.info,
            commands,
            &self.window,
            &mut actions,
        );
        for action in actions {
            let event = match action {
                egui_winit::ActionRequested::Cut => egui::Event::Cut,
                egui_winit::ActionRequested::Copy => egui::Event::Copy,
                egui_winit::ActionRequested::Paste => {
                    let Some(text) = self.state.clipboard_text() else {
                        continue;
                    };
                    egui::Event::Paste(text)
                }
                egui_winit::ActionRequested::Screenshot(_) => continue,
            };
            self.state.egui_input_mut().events.push(event);
        }
    }
}

// X11 may deliver a late Disabled together with the first shortcut after a
// text field closes. Only pass that boundary to the app if an IME session
// actually started, or the window still accepts text. Keep real preedit,
// commit and cancellation sequences intact across frames.
#[cfg(target_os = "linux")]
fn x11_ime(events: &mut Vec<egui::Event>, active: &mut bool, allowed: bool) {
    events.retain(|event| match event {
        egui::Event::Ime(egui::ImeEvent::Disabled) => std::mem::take(active) || allowed,
        egui::Event::Ime(_) => {
            *active = true;
            true
        }
        _ => true,
    });
}

#[cfg(target_os = "linux")]
#[test]
fn f2119_x11_ime_shutdown_keeps_the_next_shortcut_and_respects_real_composition() {
    use egui::{Event, ImeEvent, Key, Modifiers};
    let escape = Event::Key {
        key: Key::Escape,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let disabled = Event::Ime(ImeEvent::Disabled);
    let mut active = false;
    let mut composing = false;
    let mut input = vec![disabled.clone(), escape.clone()];
    x11_ime(&mut input, &mut active, false);
    assert!(!crate::filter_ime_events(&mut input, true, &mut composing));
    assert_eq!(input.as_slice(), std::slice::from_ref(&escape));
    let mut preedit = vec![
        Event::Ime(ImeEvent::Enabled),
        Event::Ime(ImeEvent::Preedit("あ".into())),
    ];
    x11_ime(&mut preedit, &mut active, true);
    assert!(crate::filter_ime_events(&mut preedit, true, &mut composing));
    let mut cancel = vec![disabled.clone(), escape.clone()];
    x11_ime(&mut cancel, &mut active, false);
    assert!(crate::filter_ime_events(&mut cancel, true, &mut composing));
    assert!(!cancel.contains(&escape));
    assert!(cancel.contains(&disabled));
    assert!(!composing && !active);
}

#[derive(Default)]
struct Children {
    inputs: BTreeMap<ViewportId, RawInput>,
    frames: Vec<(ViewportId, FullOutput)>,
}

/// Immediate windows borrow the desktop. Collect their frames synchronously,
/// then create or update native windows with the active event loop.
fn collect_children(children: &Rc<RefCell<Children>>) {
    let weak = Rc::downgrade(children);
    Context::set_immediate_viewport_renderer(move |ctx, viewport| {
        let children = weak.upgrade().expect("running desktop");
        let id = viewport.ids.this;
        let mut input = children
            .borrow_mut()
            .inputs
            .remove(&id)
            .unwrap_or_else(|| RawInput {
                viewport_id: id,
                screen_rect: viewport
                    .builder
                    .inner_size
                    .map(|size| egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                focused: false,
                // egui rebuilds the shared font atlas when this changes, which would
                // garble the text the parent has already laid out in this frame.
                max_texture_side: Some(ctx.input(|input| input.max_texture_side)),
                ..Default::default()
            });
        input.viewports.entry(id).or_default().parent = Some(viewport.ids.parent);
        let frame = ctx.run(input, viewport.viewport_ui_cb);
        children.borrow_mut().frames.push((id, frame));
    });
}

#[test]
fn opening_a_child_window_keeps_the_text_of_its_parent() {
    let children = Rc::new(RefCell::new(Children::default()));
    collect_children(&children);
    let ctx = Context::default();
    ctx.set_embed_viewports(false);
    let size = [320, 80];
    let mut canvas = Canvas::new([0, 0], egui::Color32::BLACK);
    let mut draw = |open: bool| {
        let input = RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(size[0] as f32, size[1] as f32),
            )),
            max_texture_side: Some(TEXTURE_SIDE),
            ..Default::default()
        };
        let label = |ctx: &Context, text: &str| {
            egui::CentralPanel::default().show(ctx, |ui| ui.label(text));
        };
        let root = ctx.run(input, |ctx| {
            label(ctx, "120.0 BPM · 4/4 · Bar 1");
            if open {
                ctx.show_viewport_immediate(
                    ViewportId::from_hash_of("child"),
                    ViewportBuilder::default().with_inner_size([300., 60.]),
                    |ctx, _| label(ctx, "Zyxwv 9876"),
                );
            }
        });
        let mut frames = std::mem::take(&mut children.borrow_mut().frames);
        assert_eq!(frames.len(), usize::from(open));
        frames.push((ROOT, root));
        let mut shown = Vec::new();
        for (_, frame) in frames {
            let meshes = ctx.tessellate(frame.shapes, 1.);
            shown = canvas
                .desktop_frame(size, 1., meshes, frame.textures_delta)
                .unwrap()
                .to_vec();
        }
        shown
    };
    let alone = draw(false);
    assert!(alone.iter().any(|&value| value != alone[0]));
    assert!(draw(true) == alone, "the parent's text changed");
    assert!(draw(true) == alone);
}

pub(crate) enum Method {
    Cpu,
    #[cfg(windows)]
    Angle(super::Options),
}

#[cfg(windows)]
pub(super) fn angle_available() -> bool {
    angle::Renderer::open(super::Options::default()).is_ok()
}

#[cfg(any(windows, test))]
fn angle_attributes(
    extensions: &str,
    luid: Option<(u32, u32)>,
    presentation: super::Presentation,
) -> Option<Vec<usize>> {
    use super::Presentation;
    // EGL_ANGLE_platform_angle_d3d and its optional LUID / present extensions.
    const TYPE: usize = 0x3203;
    const D3D11: usize = 0x3208;
    const LUID_HIGH: usize = 0x34A0;
    const LUID_LOW: usize = 0x34A1;
    const PRESENT_PATH: usize = 0x33A4;
    const FAST: usize = 0x33A9;
    const COPY: usize = 0x33AA;
    const NONE: usize = 0x3038;
    let supports = |name| extensions.split_ascii_whitespace().any(|ext| ext == name);
    if !supports("EGL_ANGLE_platform_angle_d3d") {
        return None;
    }
    let mut attrs = vec![TYPE, D3D11];
    if supports("EGL_ANGLE_platform_angle_d3d_luid")
        && let Some((high, low)) = luid
    {
        attrs.extend([LUID_HIGH, high as usize, LUID_LOW, low as usize]);
    }
    if supports("EGL_ANGLE_experimental_present_path") {
        match presentation {
            Presentation::LowLatency => attrs.extend([PRESENT_PATH, FAST]),
            Presentation::Compatibility => attrs.extend([PRESENT_PATH, COPY]),
            _ => {}
        }
    }
    attrs.push(NONE);
    Some(attrs)
}

#[test]
fn f2119_angle_requests_d3d11_and_only_advertised_card_and_presentation_extensions() {
    use super::Presentation::{Compatibility, LowLatency};
    let card = Some((0x1234, 0xABCD));
    let d3d = "EGL_ANGLE_platform_angle_d3d";
    assert_eq!(
        angle_attributes("EGL_ANGLE_platform_angle_d3d_luid", card, LowLatency),
        None
    );
    assert_eq!(
        angle_attributes(d3d, card, LowLatency).unwrap(),
        [0x3203, 0x3208, 0x3038]
    );
    let all =
        format!("{d3d} EGL_ANGLE_platform_angle_d3d_luid EGL_ANGLE_experimental_present_path");
    for (mode, path) in [(LowLatency, 0x33A9), (Compatibility, 0x33AA)] {
        assert_eq!(
            angle_attributes(&all, card, mode).unwrap(),
            [
                0x3203, 0x3208, 0x34A0, 0x1234, 0x34A1, 0xABCD, 0x33A4, path, 0x3038
            ]
        );
    }
}

enum Painter {
    Cpu {
        canvas: Canvas,
        pixels: Vec<u32>,
    },
    #[cfg(windows)]
    Angle(Box<angle::Renderer>),
}

#[cfg(windows)]
fn angle_error(error: Box<dyn std::error::Error>) -> eframe::Error {
    eframe::Error::OpenGL(format!("ANGLE: {error}").into())
}

impl Painter {
    fn new(method: Method) -> eframe::Result<Self> {
        Ok(match method {
            Method::Cpu => Self::Cpu {
                canvas: Canvas::new([0, 0], egui::Color32::BLACK),
                pixels: Vec::new(),
            },
            #[cfg(windows)]
            Method::Angle(options) => Self::Angle(Box::new(
                angle::Renderer::open(options).map_err(angle_error)?,
            )),
        })
    }

    fn start(&mut self, _window: &Window) -> eframe::Result<Driver> {
        match self {
            Self::Cpu { .. } => Ok(Driver {
                renderer: "CPU".into(),
                vendor: "NDMS".into(),
                version: "Software rasterizer".into(),
            }),
            #[cfg(windows)]
            Self::Angle(renderer) => renderer.start(_window).map_err(angle_error),
        }
    }

    fn paint(&mut self, ctx: &Context, window: &Window, frame: FullOutput) -> eframe::Result {
        let size = window.inner_size();
        let scale = frame.pixels_per_point;
        let meshes = ctx.tessellate(frame.shapes, scale);
        let (canvas, pixels) = match self {
            Self::Cpu { canvas, pixels } => (canvas, pixels),
            #[cfg(windows)]
            Self::Angle(renderer) => {
                return renderer
                    .paint(window, scale, &meshes, &frame.textures_delta)
                    .map_err(angle_error);
            }
        };
        let rgb = canvas
            .desktop_frame(
                [size.width as usize, size.height as usize],
                scale,
                meshes,
                frame.textures_delta,
            )
            .map_err(|err| {
                eframe::Error::AppCreation(format!("CPU rendering failed: {err:?}").into())
            })?;
        if !rgb.is_empty() {
            pixels.clear();
            pixels.extend(
                rgb.chunks_exact(3)
                    .map(|p| u32::from_be_bytes([255, p[0], p[1], p[2]])),
            );
            assert_eq!(pixels.len(), size.width as usize * size.height as usize);
            platform::present(window, pixels, size.into())
                .map_err(|e| eframe::Error::AppCreation(e.into()))?;
        }
        Ok(())
    }
}

type Create<'a, A> = Box<dyn FnOnce(&Context, Option<&dyn Storage>, Driver) -> io::Result<A> + 'a>;

struct Runner<'a, A> {
    ctx: Context,
    proxy: EventLoopProxy<Event>,
    create: Option<Create<'a, A>>,
    app: Option<A>,
    root: ViewportBuilder,
    // EGL surfaces must be released before their windows.
    painter: Painter,
    views: BTreeMap<ViewportId, View>,
    children: Rc<RefCell<Children>>,
    storage: Option<Preferences>,
    start: Instant,
    saved: Instant,
    previous: Option<f32>,
    repaint: Option<Instant>,
    result: eframe::Result,
}

pub(crate) fn run<A: WindowApp>(
    method: Method,
    root: ViewportBuilder,
    preferences: Option<PathBuf>,
    create: impl FnOnce(&Context, Option<&dyn Storage>, Driver) -> io::Result<A>,
) -> eframe::Result {
    let painter = Painter::new(method)?;
    let mut builder = EventLoop::<Event>::with_user_event();
    #[cfg(target_os = "linux")]
    {
        use egui_winit::winit::platform::x11::EventLoopBuilderExtX11 as _;
        builder.with_x11();
    }
    let events = builder.build()?;
    let ctx = Context::default();
    let proxy = events.create_proxy();
    ctx.set_request_repaint_callback(move |request| {
        if let Some(when) = Instant::now().checked_add(request.delay) {
            let _ = proxy.send_event(Event::Repaint(when));
        }
    });
    ctx.set_embed_viewports(false);
    let children = Rc::new(RefCell::new(Children::default()));
    collect_children(&children);
    let mut runner = Runner {
        ctx,
        proxy: events.create_proxy(),
        create: Some(Box::new(create)),
        app: None,
        root,
        views: BTreeMap::new(),
        children,
        painter,
        storage: preferences.and_then(Preferences::open),
        start: Instant::now(),
        saved: Instant::now(),
        previous: None,
        repaint: None,
        result: Ok(()),
    };
    events.run_app(&mut runner)?;
    runner.result
}

impl<A: WindowApp> Runner<'_, A> {
    fn start(&mut self, events: &ActiveEventLoop) -> eframe::Result {
        let Some(create) = self.create.take() else {
            return Ok(());
        };
        let view = View::new(events, &self.proxy, &self.ctx, ROOT, self.root.clone())?;
        let driver = self.painter.start(&view.window)?;
        self.app = Some(
            create(
                &self.ctx,
                self.storage.as_ref().map(|s| s as &dyn Storage),
                driver,
            )
            .map_err(|err| eframe::Error::AppCreation(err.into()))?,
        );
        self.views.insert(ROOT, view);
        self.draw(events)
    }

    fn save(&mut self) {
        if let (Some(storage), Some(app)) = (&mut self.storage, &mut self.app) {
            app.save(storage);
            storage.flush();
        }
        self.saved = Instant::now();
    }

    fn draw(&mut self, events: &ActiveEventLoop) -> eframe::Result {
        let start = Instant::now();
        let ctx = &self.ctx;
        let mut infos = egui::ViewportIdMap::default();
        for (&id, view) in &mut self.views {
            egui_winit::update_viewport_info(&mut view.info, ctx, &view.window, false);
            infos.insert(id, view.info.clone());
            view.info.events.clear();
        }
        let mut inputs = BTreeMap::new();
        for (&id, view) in &mut self.views {
            let mut input = view.state.take_egui_input(&view.window);
            #[cfg(target_os = "linux")]
            x11_ime(
                &mut input.events,
                &mut view.ime_active,
                view.state.allow_ime(),
            );
            input.viewports = infos.clone();
            input.time = Some(self.start.elapsed().as_secs_f64());
            inputs.insert(id, input);
        }
        let mut input = inputs.remove(&ROOT).unwrap();
        let closing = input.viewport().close_requested();
        self.children.borrow_mut().inputs = inputs;
        let app = self.app.as_mut().unwrap();
        app.raw_input_hook(ctx, &mut input);
        let root = ctx.run(input, |ctx| {
            app.update_window(
                ctx,
                self.previous,
                self.storage.as_mut().map(|s| s as &mut dyn Storage),
            );
        });
        if closing
            && !root.viewport_output[&ROOT]
                .commands
                .contains(&ViewportCommand::CancelClose)
        {
            events.exit();
            return Ok(());
        }
        let mut frames = std::mem::take(&mut self.children.borrow_mut().frames);
        self.views.retain(|id, _view| {
            let keep = root.viewport_output.contains_key(id);
            #[cfg(windows)]
            if !keep && let Painter::Angle(renderer) = &mut self.painter {
                renderer.forget(_view.window.id());
            }
            keep
        });
        for (&id, output) in &root.viewport_output {
            if id == ROOT {
                continue;
            }
            if let Some(view) = self.views.get_mut(&id) {
                let (changes, _) = view.builder.patch(output.builder.clone());
                view.commands(ctx, changes);
            } else {
                let mut view = View::new(events, &self.proxy, ctx, id, output.builder.clone())?;
                view.info.parent = Some(output.parent);
                self.views.insert(id, view);
                ctx.request_repaint();
            }
        }
        frames.push((ROOT, root));
        for (id, mut frame) in frames {
            for (target, out) in std::mem::take(&mut frame.viewport_output) {
                if !out.commands.is_empty()
                    && let Some(view) = self.views.get_mut(&target)
                {
                    view.commands(ctx, out.commands);
                    if view.info.close_requested() {
                        ctx.request_repaint();
                    }
                }
            }
            if let Some(view) = self.views.get_mut(&id) {
                view.state.handle_platform_output(
                    &view.window,
                    std::mem::take(&mut frame.platform_output),
                );
                self.painter.paint(ctx, &view.window, frame)?;
                if std::mem::take(&mut view.first_frame) {
                    view.window.set_visible(true);
                }
            }
        }
        self.previous = Some(start.elapsed().as_secs_f32());
        if self.saved.elapsed() >= Duration::from_secs(30) {
            self.save();
        }
        Ok(())
    }
}

impl<A: WindowApp> ApplicationHandler<Event> for Runner<'_, A> {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if let Err(e) = self.start(events) {
            self.result = Err(e);
            events.exit();
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, window: WindowId, event: WindowEvent) {
        let Some((&id, view)) = self.views.iter_mut().find(|(_, v)| v.window.id() == window) else {
            return;
        };
        if event == WindowEvent::RedrawRequested && id == ROOT {
            if let Err(e) = self.draw(events) {
                self.result = Err(e);
                events.exit();
            }
        } else {
            if event == WindowEvent::CloseRequested {
                view.info.events.push(egui::ViewportEvent::Close);
            }
            if view.state.on_window_event(&view.window, &event).repaint
                || event == WindowEvent::RedrawRequested
            {
                self.views[&ROOT].window.request_redraw();
            }
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, event: Event) {
        match event {
            Event::Repaint(when) => {
                self.repaint = Some(self.repaint.map_or(when, |old| old.min(when)))
            }
            Event::Access(event) => {
                let Some(view) = self
                    .views
                    .values_mut()
                    .find(|v| v.window.id() == event.window_id)
                else {
                    return;
                };
                match event.window_event {
                    accesskit_winit::WindowEvent::InitialTreeRequested => {
                        self.ctx.enable_accesskit()
                    }
                    accesskit_winit::WindowEvent::ActionRequested(action) => {
                        view.state.on_accesskit_action_request(action)
                    }
                    accesskit_winit::WindowEvent::AccessibilityDeactivated => {
                        self.ctx.disable_accesskit()
                    }
                }
                self.ctx.request_repaint();
            }
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        if let Some(when) = self.repaint
            && when <= Instant::now()
            && let Some(root) = self.views.get(&ROOT)
        {
            root.window.request_redraw();
            self.repaint = None;
        }
        events.set_control_flow(
            self.repaint
                .map_or(ControlFlow::Wait, ControlFlow::WaitUntil),
        );
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.save();
        if let Some(app) = &mut self.app {
            app.on_exit(None);
        }
    }
}
