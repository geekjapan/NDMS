// SPDX-License-Identifier: AGPL-3.0-only
//! Linux portal requests distinguish an explicit cancel from an unavailable backend.
use crate::settings::loc;
use std::ffi::OsString;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use crate::settings::graphics::native::{self, WindowApp};
use eframe::egui;
use futures_lite::future::block_on;
use serde::{Deserialize, Serialize};

mod builtin;
mod portal;

pub(super) const CHILD: &str = "--ndms-file-dialog";
const LIMIT: u64 = 4 * 1024 * 1024;
static CPU: AtomicBool = AtomicBool::new(false);

pub(super) fn use_cpu() {
    CPU.store(true, Ordering::Relaxed);
}

static UNAVAILABLE: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
enum Mode {
    Open,
    Many,
    Folder,
    Save,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Options {
    title: String,
    #[serde(skip)]
    directory: Option<PathBuf>,
    file_name: String,
    filters: Vec<(String, Vec<String>)>,
    create_directories: bool,
    /// Several folders at once. Mode::Many does the same for files.
    folders: bool,
}

impl Options {
    fn many(&self, mode: Mode) -> bool {
        mode == Mode::Many || mode == Mode::Folder && self.folders
    }
}

pub(crate) struct Picker<const ASYNC: bool>(Options);
pub(crate) type FileDialog = Picker<false>;
pub(crate) type AsyncFileDialog = Picker<true>;

impl<const ASYNC: bool> Picker<ASYNC> {
    pub(crate) fn new() -> Self {
        Self(Options::default())
    }

    pub(crate) fn set_title(mut self, title: impl Into<String>) -> Self {
        self.0.title = title.into();
        self
    }

    pub(crate) fn set_file_name(mut self, file_name: impl Into<String>) -> Self {
        self.0.file_name = file_name.into();
        self
    }

    pub(crate) fn add_filter(
        mut self,
        name: impl Into<String>,
        extensions: &[impl ToString],
    ) -> Self {
        self.0.filters.push((
            name.into(),
            extensions.iter().map(ToString::to_string).collect(),
        ));
        self
    }

    async fn select(self, mode: Mode) -> Option<Vec<PathBuf>> {
        let paths = run_dialog(self.0, mode).await?;
        (!paths.is_empty()).then_some(paths)
    }
}

impl FileDialog {
    pub(crate) fn set_directory(mut self, directory: impl AsRef<Path>) -> Self {
        self.0.directory = Some(directory.as_ref().to_owned());
        self
    }

    pub(crate) fn set_can_create_directories(mut self, create: bool) -> Self {
        self.0.create_directories = create;
        self
    }

    pub(crate) fn pick_file(self) -> Option<PathBuf> {
        block_on(self.select(Mode::Open))?.pop()
    }

    pub(crate) fn pick_files(self) -> Option<Vec<PathBuf>> {
        block_on(self.select(Mode::Many))
    }

    pub(crate) fn pick_folder(self) -> Option<PathBuf> {
        block_on(self.select(Mode::Folder))?.pop()
    }

    pub(crate) fn pick_folders(mut self) -> Option<Vec<PathBuf>> {
        self.0.folders = true;
        block_on(self.select(Mode::Folder))
    }

    pub(crate) fn save_file(self) -> Option<PathBuf> {
        block_on(self.select(Mode::Save))?.pop()
    }
}

pub(crate) struct FileHandle(PathBuf);

impl FileHandle {
    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl AsyncFileDialog {
    pub(crate) async fn pick_file(self) -> Option<FileHandle> {
        self.select(Mode::Open).await?.pop().map(FileHandle)
    }

    pub(crate) async fn pick_files(self) -> Option<Vec<FileHandle>> {
        Some(
            self.select(Mode::Many)
                .await?
                .into_iter()
                .map(FileHandle)
                .collect(),
        )
    }

    pub(crate) async fn pick_folder(self) -> Option<FileHandle> {
        self.select(Mode::Folder).await?.pop().map(FileHandle)
    }

    pub(crate) async fn save_file(self) -> Option<FileHandle> {
        self.select(Mode::Save).await?.pop().map(FileHandle)
    }
}

// A modal call cannot nest a second winit event loop on the main thread.
// Only the helper opens a window. Closing its input also cancels an abandoned request.
async fn run_dialog(mut options: Options, mode: Mode) -> Option<Vec<PathBuf>> {
    let directory = options.directory.take().map(PathBuf::into_os_string);
    let builtin = UNAVAILABLE.load(Ordering::Relaxed)
        || std::env::var("NOTA_FILE_DIALOG").is_ok_and(|v| v.eq_ignore_ascii_case("builtin"));
    let mut request = serde_json::to_vec(&(options, mode, directory, builtin)).ok()?;
    request.push(b'\n');
    if request.len() as u64 > LIMIT {
        return None;
    }
    let mut child = Command::new(std::env::current_exe().ok()?)
        .arg(CHILD)
        .args(CPU.load(Ordering::Relaxed).then_some("--safe-graphics"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut input = child.stdin.take()?;
    let mut output = child.stdout.take()?.take(LIMIT + 1);
    let (send, receive) = async_channel::bounded(1);
    std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let read = output.read_to_end(&mut buffer);
        drop(output);
        if child.wait().is_ok_and(|status| status.success())
            && read.is_ok()
            && buffer.len() as u64 <= LIMIT
        {
            let _ = send.try_send(buffer);
        }
    });
    input.write_all(&request).ok()?;
    let response = receive.recv().await.ok()?;
    let (fallback, paths): (bool, Vec<OsString>) = serde_json::from_slice(&response).ok()?;
    if fallback && !builtin && !UNAVAILABLE.swap(true, Ordering::Relaxed) {
        eprintln!("System file dialog unavailable. Using the built-in chooser for this session.");
    }
    Some(paths.into_iter().map(PathBuf::from).collect())
}

fn request(input: impl Read) -> Option<(Options, Mode, bool)> {
    let mut line = Vec::new();
    std::io::BufReader::new(input.take(LIMIT))
        .read_until(b'\n', &mut line)
        .ok()?;
    if !line.ends_with(b"\n") {
        return None;
    }
    let (mut options, mode, directory, builtin): (Options, Mode, Option<OsString>, bool) =
        serde_json::from_slice(&line).ok()?;
    options.directory = directory.map(PathBuf::from);
    Some((options, mode, builtin))
}

pub(super) fn run_child() -> eframe::Result {
    let Some((options, mode, builtin)) = request(std::io::stdin().lock()) else {
        return Ok(());
    };
    let title = if options.title.is_empty() {
        "Choose a file"
    } else {
        &options.title
    }
    .to_owned();
    let native = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([740.0, 500.0])
            .with_min_inner_size([360.0, 290.0]),
        persistence_path: Some(PathBuf::from("/dev/null")),
        persist_window: false,
        ..Default::default()
    };
    let create = move |ctx: egui::Context| {
        std::thread::spawn(move || {
            let _ = std::io::stdin().read(&mut [0]);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        });
        if builtin {
            Window::Files(Box::new(builtin::Chooser::new(options, mode)))
        } else {
            Window::System {
                options,
                mode,
                task: None,
            }
        }
    };
    if std::env::args_os()
        .nth(2)
        .is_some_and(|value| value == "--safe-graphics")
    {
        native::run(
            native::Method::Cpu,
            native.viewport.with_title(title),
            None,
            |ctx, _, _| Ok(create(ctx.clone())),
        )
    } else {
        eframe::run_native(
            &title,
            native,
            Box::new(move |cc| Ok(Box::new(create(cc.egui_ctx.clone())))),
        )
    }
}

type Request = Pin<Box<dyn Future<Output = Option<Vec<PathBuf>>>>>;

enum Window {
    System {
        options: Options,
        mode: Mode,
        task: Option<Request>,
    },
    Files(Box<builtin::Chooser>),
    Done,
}

impl eframe::App for Window {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.update_window(ctx, None, None);
    }
    fn persist_egui_memory(&self) -> bool {
        false
    }
}

impl WindowApp for Window {
    fn update_window(
        &mut self,
        ctx: &egui::Context,
        _: Option<f32>,
        _: Option<&mut (dyn eframe::Storage + 'static)>,
    ) {
        if matches!(self, Self::Done) {
            return;
        }
        let builtin = matches!(self, Self::Files(_));
        let paths = if ctx.input(|i| i.viewport().close_requested()) {
            Some(Vec::new())
        } else {
            match self {
                Self::System {
                    options,
                    mode,
                    task,
                } => {
                    // Let this modal receive focus before requesting a system dialog. A synchronous
                    // caller cannot process focus events while its own window is blocked.
                    let cancel = egui::CentralPanel::default()
                        .show(ctx, |ui| {
                            ui.vertical_centered(|ui| {
                                ui.add_space(ui.available_height() * 0.35);
                                ui.spinner();
                                ui.label(loc("Opening the system file dialog…"));
                                ui.button(loc("Cancel")).clicked()
                            })
                            .inner
                        })
                        .inner
                        || ctx.input(|i| i.key_pressed(egui::Key::Escape));
                    if cancel {
                        Some(Vec::new())
                    } else if let Some(task) = task {
                        match task.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
                            Poll::Pending => {
                                ctx.request_repaint_after(Duration::from_millis(50));
                                return;
                            }
                            Poll::Ready(Some(paths)) => Some(paths),
                            Poll::Ready(None) => {
                                *self = Self::Files(Box::new(builtin::Chooser::new(
                                    std::mem::take(options),
                                    *mode,
                                )));
                                ctx.request_repaint();
                                return;
                            }
                        }
                    } else {
                        *task = Some(Box::pin(portal::choose(
                            options.clone(),
                            *mode,
                            ctx.clone(),
                        )));
                        ctx.request_repaint_after(Duration::from_millis(50));
                        return;
                    }
                }
                Self::Files(chooser) => chooser.show(ctx),
                Self::Done => return,
            }
        };
        if let Some(paths) = paths {
            let names: Vec<_> = paths.iter().map(|path| path.as_os_str()).collect();
            if let Ok(result) = serde_json::to_vec(&(builtin, names))
                && result.len() as u64 <= LIMIT
            {
                let _ = std::io::stdout().lock().write_all(&result);
            }
            *self = Self::Done;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;

    #[test]
    fn helper_preserves_parent_bytes_and_rejects_missing_or_truncated_frames() {
        let directory = OsString::from_vec(b"/tmp/folder-\xff".to_vec());
        let mut bytes =
            serde_json::to_vec(&(Options::default(), Mode::Save, &directory, true)).unwrap();
        assert!(request(bytes.as_slice()).is_none());
        bytes.push(b'\n');
        let (options, mode, builtin) = request(bytes.as_slice()).unwrap();
        assert_eq!(options.directory, Some(directory.into()));
        assert_eq!(mode, Mode::Save);
        assert!(builtin);
        assert!(request(&b"bad\n"[..]).is_none());
    }
}
