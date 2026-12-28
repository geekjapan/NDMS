// SPDX-License-Identifier: AGPL-3.0-only
// Based on Nota's BrowserView.Projects.cs and ProjectSummaryReader.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, Metadata};
use std::io::{self, BufReader, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Context, Ui};
use ndms_media::WavReader;
use ndms_project::{ProjectDocument, ProjectKey};
use ndms_session::SessionMedia;
use ndms_transport::TempoMap;
use serde::{Deserialize, Serialize};

use super::{BrowserState, Request, library::normalize, results};
use crate::{files, theme, workspace_ui::time_ruler::time_text};

const REFRESH_INTERVAL: Duration = Duration::from_secs(5);
const MAX_MANIFEST_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Copy, Default, Eq, PartialEq, Deserialize, Serialize)]
pub(super) enum SortOrder {
    #[default]
    Date,
    Name,
}

#[derive(Default, Clone, Eq, PartialEq)]
struct Sources {
    known: Vec<PathBuf>,
    folder: Option<PathBuf>,
}

impl Sources {
    fn contains(&self, path: &Path) -> bool {
        self.known.iter().any(|known| known == path)
            || self
                .folder
                .as_deref()
                .is_some_and(|folder| path.parent() == Some(folder))
    }

    fn candidates(&self, cancelled: &AtomicBool) -> BTreeSet<PathBuf> {
        let mut paths: BTreeSet<_> = self
            .known
            .iter()
            .filter(|path| bundle_name(path))
            .cloned()
            .collect();
        if let Some(root) = &self.folder
            && let Ok(entries) = immediate_children(root)
        {
            paths.extend(
                entries
                    .take_while(|_| !cancelled.load(Ordering::Relaxed))
                    .filter(|path| bundle_name(path)),
            );
        }
        paths
    }
}

fn bundle_name(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("nota"))
}

#[derive(Default)]
pub(super) struct Projects {
    query: String,
    sources: Sources,
    interactive: bool,
    open: Option<PathBuf>,
    refresh_at: Option<Instant>,
    worker: Option<Job>,
    rows: Arc<Cache>,
}

type Cache = BTreeMap<PathBuf, Entry>;

struct Job {
    sources: Sources,
    result: mpsc::Receiver<Cache>,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl BrowserState {
    pub(crate) fn set_known_projects<'a>(
        &mut self,
        known: impl Iterator<Item = &'a Path>,
        interactive: bool,
    ) {
        self.projects.sources.known = known.map(Path::to_path_buf).collect();
        self.projects.interactive = interactive;
    }

    pub(crate) fn take_project_open(&mut self) -> Option<PathBuf> {
        self.projects.open.take()
    }

    pub(crate) fn refresh_projects(&mut self) {
        self.projects.refresh();
    }

    pub(crate) fn can_open_project(&self, path: &Path, known: bool) -> bool {
        bundle_name(path)
            && (known
                || self
                    .preferences
                    .projects_folder
                    .as_deref()
                    .is_some_and(|folder| path.parent() == Some(folder)))
            && manifest_file(path).is_ok()
    }

    pub(super) fn projects_location(&self) -> Option<&Path> {
        self.preferences
            .projects_folder
            .as_deref()
            .or_else(|| self.library_locations().projects.as_deref())
    }

    pub(super) fn set_projects_folder(&mut self, path: &Path) -> Result<(), String> {
        let folder = path
            .canonicalize()
            .map_err(|error| format!("Could not open projects folder: {error}"))?;
        if folder.parent().is_none() || !folder.is_dir() {
            return Err("Choose a projects directory.".into());
        }
        self.preferences.projects_folder = Some(folder);
        self.projects.refresh();
        self.dirty = true;
        Ok(())
    }

    pub(super) fn show_projects(&mut self, ui: &mut Ui, current: &Path) {
        let (count_rect, search) = results::search(
            ui,
            egui::TextEdit::singleline(&mut self.projects.query).id_salt("project-search"),
            "Search projects",
            0.0,
        );
        let sort = self.preferences.projects_sort;
        results::controls(ui, "project-browser-controls", |ui| {
            ui.add_enabled_ui(self.projects.interactive, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui.small_button("Projects folder…").clicked() {
                        self.requests.push(Request::ChooseProjectsFolder);
                    }
                    if self.preferences.projects_folder.is_some()
                        && ui.small_button("Clear").clicked()
                    {
                        self.preferences.projects_folder = None;
                        self.dirty = true;
                    }
                });
            });
            if let Some(path) = self.projects_location() {
                let text = if self.preferences.projects_folder.is_some() {
                    path.display().to_string()
                } else {
                    format!("Default · {}", path.display())
                };
                ui.add(egui::Label::new(theme::secondary(&text)).truncate())
                    .on_hover_text(text);
            }
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.preferences.projects_sort, SortOrder::Date, "Date");
                ui.selectable_value(&mut self.preferences.projects_sort, SortOrder::Name, "Name");
            });
        });
        self.dirty |= sort != self.preferences.projects_sort;

        let state = &mut self.projects;
        let known = &mut state.sources.known;
        if !current.as_os_str().is_empty() && !known.iter().any(|path| path == current) {
            known.push(current.to_path_buf());
        }
        if state.sources.folder != self.preferences.projects_folder {
            state
                .sources
                .folder
                .clone_from(&self.preferences.projects_folder);
            state.refresh();
        }
        state.poll(ui.ctx(), self.state_root.as_deref());

        let query = normalize(&state.query);
        let query = query.trim();
        let mut rows: Vec<_> = state
            .rows
            .iter()
            .filter(|(path, _)| state.sources.contains(path))
            .filter_map(|(path, entry)| {
                let title = files::title(path);
                let name = normalize(&title);
                let detail = entry.detail();
                (query.is_empty() || name.contains(query) || normalize(&detail).contains(query))
                    .then_some((name, path, entry.stamp.modified, title, detail))
            })
            .collect();
        rows.sort_by(|(a, a_path, a_date, _, _), (b, b_path, b_date, _, _)| {
            let date = match self.preferences.projects_sort {
                SortOrder::Date => b_date.cmp(a_date),
                SortOrder::Name => std::cmp::Ordering::Equal,
            };
            date.then_with(|| a.cmp(b)).then_with(|| a_path.cmp(b_path))
        });

        results::count(ui, count_rect, rows.len(), "Matching projects");
        let reading = state.worker.is_some();
        let prefix = if reading { "Reading projects…  " } else { "" };
        results::status(ui, rows.len(), "project", "projects", prefix);
        let mut list = egui::ScrollArea::vertical()
            .id_salt("browser-projects")
            .min_scrolled_height(0.0)
            .max_height(results::height(ui));
        if rows.is_empty() || search.changed() {
            list = list.vertical_scroll_offset(0.0);
        }
        list.show_viewport(ui, |ui, viewport| {
            if rows.is_empty() {
                let message = if reading {
                    (
                        "Reading projects…",
                        "Projects appear here as their summaries are read.",
                    )
                } else if !query.is_empty() {
                    results::NO_MATCHES
                } else {
                    (
                        "No projects yet",
                        "Choose a Projects folder and save a project there to see it here.",
                    )
                };
                results::empty(ui, viewport.height(), message);
            }
            for (_, path, _, title, detail) in rows {
                let is_open = path == current;
                let response = ui
                    .push_id(path, |ui| {
                        ui.add_enabled_ui(state.interactive && !is_open, |ui| {
                            ui.horizontal(|ui| {
                                if is_open {
                                    ui.label(theme::secondary("●").color(theme::AMBER))
                                        .on_hover_text("Current project");
                                }
                                ui.add(egui::Button::new(&title).frame(false).truncate())
                                    .on_hover_text(path.to_string_lossy())
                            })
                            .inner
                        })
                        .inner
                    })
                    .inner;
                ui.ctx().accesskit_node_builder(response.id, |node| {
                    node.set_description(if is_open {
                        format!("Current project · {detail}")
                    } else {
                        detail.clone()
                    });
                });
                ui.add(egui::Label::new(theme::secondary(&detail)).truncate())
                    .on_hover_text(detail);
                if response.clicked() {
                    state.open = Some(path.clone());
                }
            }
        });
    }
}

impl Projects {
    pub(super) fn refresh(&mut self) {
        self.refresh_at = None;
        if let Some(job) = &self.worker {
            job.cancelled.store(true, Ordering::Relaxed);
        }
    }

    fn poll(&mut self, ctx: &Context, state_root: Option<&Path>) {
        if let Some(job) = &self.worker {
            match job.result.try_recv() {
                Ok(rows) => {
                    if job.sources == self.sources && !job.cancelled.load(Ordering::Relaxed) {
                        self.rows = Arc::new(rows);
                    } else {
                        self.refresh();
                    }
                    self.worker = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => self.worker = None,
                Err(mpsc::TryRecvError::Empty) => return,
            }
        }
        let now = Instant::now();
        if let Some(at) = self.refresh_at.filter(|at| *at > now) {
            ctx.request_repaint_after(at - now);
            return;
        }

        let sources = self.sources.clone();
        let cached = state_root.map(|root| root.join("project-summaries.json"));
        let mut previous = self.rows.clone();
        let cancelled = Arc::<AtomicBool>::default();
        let stop = cancelled.clone();
        let (tx, rx) = mpsc::channel();
        let work = sources.clone();
        let repaint = ctx.clone();
        let started = std::thread::Builder::new()
            .name("ndms-project-browser".into())
            .spawn(move || {
                if previous.is_empty()
                    && let Some(cache) = cached.as_deref().and_then(load_cache)
                {
                    previous = Arc::new(cache);
                }
                let rows = read_projects(&work, &previous, &stop);
                if !stop.load(Ordering::Relaxed) {
                    if let Some(path) = cached
                        && rows != *previous
                    {
                        let _ = save_cache(&path, &rows);
                    }
                    let _ = tx.send(rows);
                }
                drop(tx);
                repaint.request_repaint();
            });
        if started.is_ok() {
            self.worker = Some(Job {
                sources,
                result: rx,
                cancelled,
            });
        }
        self.refresh_at = Some(now + REFRESH_INTERVAL);
        ctx.request_repaint_after(REFRESH_INTERVAL);
    }
}

fn load_cache(path: &Path) -> Option<Cache> {
    let file = File::open(path).ok()?;
    if file.metadata().ok()?.len() > MAX_MANIFEST_BYTES {
        return None;
    }
    serde_json::from_reader(BufReader::new(file.take(MAX_MANIFEST_BYTES))).ok()
}

fn save_cache(path: &Path, cache: &Cache) -> io::Result<()> {
    let folder = path.parent().expect("project cache has a parent");
    fs::create_dir_all(folder)?;
    let mut temp = tempfile::NamedTempFile::new_in(folder)?;
    serde_json::to_writer(temp.as_file_mut(), cache)?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[derive(Clone, Copy, Eq, PartialEq, Deserialize, Serialize)]
struct Stamp {
    modified: SystemTime,
    size: u64,
}

impl Stamp {
    fn from_metadata(metadata: Metadata) -> Option<Self> {
        Some(Self {
            modified: metadata.modified().ok()?,
            size: metadata.len(),
        })
    }
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
struct Entry {
    stamp: Stamp,
    summary: Option<Summary>,
    samples: BTreeMap<PathBuf, Option<Stamp>>,
}

impl Entry {
    fn detail(&self) -> String {
        let mut parts = Vec::new();
        if let Some(date) = ndms_history::format_project_modified_date(self.stamp.modified) {
            parts.push(date);
        }
        if let Some(summary) = &self.summary {
            let bpm = format!("{:.2}", summary.bpm);
            let bpm = bpm.trim_end_matches('0').trim_end_matches('.');
            parts.push(format!("{bpm} BPM"));
            if let Some(key) = summary.key {
                parts.push(key.short().into());
            }
            parts.push(time_text(summary.seconds, 0));
            parts.push(if summary.tracks == 1 {
                "1 track".into()
            } else {
                format!("{} tracks", summary.tracks)
            });
        } else {
            parts.push("Project metadata unavailable".into());
        }
        parts.join(" · ")
    }
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
struct Summary {
    bpm: f64,
    key: Option<ProjectKey>,
    seconds: f64,
    tracks: usize,
}

fn read_projects(sources: &Sources, previous: &Cache, cancelled: &AtomicBool) -> Cache {
    sources
        .candidates(cancelled)
        .into_iter()
        .take_while(|_| !cancelled.load(Ordering::Relaxed))
        .filter_map(|path| {
            let (manifest, bundle) = manifest_file(&path).ok()?;
            let stamp = Stamp::from_metadata(manifest.metadata().ok()?)?;
            let cached = previous.get(&path).filter(|entry| {
                entry.stamp == stamp
                    && entry.samples.iter().all(|(relative, previous)| {
                        let stamp = bundle_file(&bundle, relative)
                            .ok()
                            .and_then(|file| Stamp::from_metadata(file.metadata().ok()?));
                        stamp == *previous
                    })
            });
            let entry = cached.cloned().unwrap_or_else(|| {
                let mut samples = BTreeMap::new();
                let summary = read_summary(manifest, stamp, &bundle, &mut samples, cancelled);
                Entry {
                    stamp,
                    summary,
                    samples,
                }
            });
            Some((path, entry))
        })
        .collect()
}

fn read_summary(
    manifest: File,
    stamp: Stamp,
    bundle: &File,
    samples: &mut BTreeMap<PathBuf, Option<Stamp>>,
    cancelled: &AtomicBool,
) -> Option<Summary> {
    if stamp.size > MAX_MANIFEST_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    manifest
        .take(MAX_MANIFEST_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 != stamp.size {
        return None;
    }
    let manifest = ProjectDocument::inspect_manifest(&bytes).ok()?;
    let transport = &manifest["transport"];
    let bpm = transport["bpm"].as_f64().unwrap_or(120.0);
    if !bpm.is_finite() || bpm <= 0.0 {
        return None;
    }
    let key = transport["key"].as_str().and_then(ProjectKey::parse);
    let tempo = TempoMap::from_manifest(&manifest).ok()?;
    let mut geometry = BTreeMap::new();
    let mut end = 0.0_f64;
    let mut tracks = 0;
    for track in manifest["tracks"].as_array().into_iter().flatten() {
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        if !track.is_object() {
            continue;
        }
        tracks += usize::from(track["type"].as_i64() != Some(2));
        for clip in track["midiClips"].as_array().into_iter().flatten() {
            let start = clip["startBeat"].as_f64().unwrap_or(0.0);
            let length = clip["lengthBeats"].as_f64().unwrap_or(0.0);
            end = end.max(start + length);
        }
        for clip in track["audioClips"].as_array().into_iter().flatten() {
            if cancelled.load(Ordering::Relaxed) {
                return None;
            }
            let source = clip["sample"]
                .as_str()
                .map(Path::new)
                .filter(|path| relative_file(path))
                .and_then(|path| {
                    *geometry.entry(path).or_insert_with(|| {
                        let file = bundle_file(bundle, path).ok();
                        let stamp = file
                            .as_ref()
                            .and_then(|file| Stamp::from_metadata(file.metadata().ok()?));
                        samples.insert(path.to_path_buf(), stamp);
                        let wave = WavReader::open(file?).ok()?;
                        Some((wave.len() as u64, wave.sample_rate()))
                    })
                });
            if let Ok(Some(span)) = SessionMedia::arrangement_audio_extent(clip, &tempo, source) {
                end = end.max(span.end);
            } else if source.is_none()
                && let Some(frames) = clip["lengthFrames"].as_u64().filter(|frames| *frames > 0)
            {
                let start = clip["startBeat"].as_f64().unwrap_or(0.0);
                let pitch = clip["pitchSemitones"].as_f64().unwrap_or(0.0);
                let duration = frames as f64 / 48_000.0 / 2_f64.powf(pitch / 12.0);
                end = end.max(tempo.beat_at_seconds(tempo.seconds_at(start) + duration));
            }
        }
    }
    let seconds = tempo.seconds_at(end);
    seconds.is_finite().then_some(Summary {
        bpm,
        key,
        seconds,
        tracks,
    })
}

fn relative_file(path: &Path) -> bool {
    path.file_name().is_some()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

#[cfg(unix)]
fn open_directory(path: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, open, openat};
    let mut parts = path.components();
    if parts.next() != Some(Component::RootDir) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut bundle = File::from(open("/", flags, Mode::empty())?);
    for part in parts {
        let Component::Normal(name) = part else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        bundle = openat(&bundle, name, flags, Mode::empty())?.into();
    }
    Ok(bundle)
}

#[cfg(unix)]
fn immediate_children(root: &Path) -> io::Result<impl Iterator<Item = PathBuf>> {
    use std::os::unix::ffi::OsStrExt;
    let dir = rustix::fs::Dir::read_from(&open_directory(root)?)?;
    Ok(dir
        .flatten()
        .map(|entry| root.join(std::ffi::OsStr::from_bytes(entry.file_name().to_bytes()))))
}

#[cfg(windows)]
fn immediate_children(root: &Path) -> io::Result<impl Iterator<Item = PathBuf>> {
    if root.canonicalize()? != root {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(fs::read_dir(root)?.flatten().map(|entry| entry.path()))
}

#[cfg(unix)]
fn manifest_file(path: &Path) -> io::Result<(File, File)> {
    let bundle = open_directory(path)?;
    let manifest = bundle_file(&bundle, Path::new("project.json"))?;
    Ok((manifest, bundle))
}

#[cfg(unix)]
fn bundle_file(bundle: &File, path: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, openat};
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let mut directory = None;
    let mut parts = path.components().peekable();
    while let Some(Component::Normal(name)) = parts.next() {
        let parent = directory.as_ref().unwrap_or(bundle);
        if parts.peek().is_none() {
            use std::os::unix::fs::MetadataExt;
            let file = File::from(openat(parent, name, flags, Mode::empty())?);
            let metadata = file.metadata()?;
            if metadata.is_file() && metadata.nlink() == 1 {
                return Ok(file);
            }
            break;
        }
        directory = Some(openat(parent, name, flags | OFlags::DIRECTORY, Mode::empty())?.into());
    }
    Err(io::ErrorKind::InvalidInput.into())
}

#[cfg(windows)]
fn manifest_file(path: &Path) -> io::Result<(File, File)> {
    ndms_project::windows_files::open_source(&path.join("project.json"))
}

#[cfg(windows)]
fn bundle_file(bundle: &File, path: &Path) -> io::Result<File> {
    ndms_project::windows_files::open_dependency(bundle, path)
}

#[cfg(test)]
mod tests;
