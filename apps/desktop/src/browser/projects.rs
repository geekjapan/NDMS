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
use crate::{files, settings::Translation, theme, workspace_ui::time_ruler::time_text};

mod actions;
mod trash;
use actions::ProjectRevision;
pub(crate) use actions::{ProjectAction, ProjectTarget};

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
        if let Some(root) = &self.folder {
            for directory in [root.clone(), trash::folder(root)] {
                if let Ok(entries) = immediate_children(&directory) {
                    paths.extend(
                        entries
                            .take_while(|_| !cancelled.load(Ordering::Relaxed))
                            .filter(|path| bundle_name(path)),
                    );
                }
            }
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
    preview: bool,
    pub(super) query: String,
    sources: Sources,
    interactive: bool,
    show_trash: bool,
    confirm_system_trash: Option<ProjectTarget>,
    open: Option<PathBuf>,
    action: Option<ProjectAction>,
    refresh_at: Option<Instant>,
    worker: Option<Job>,
    rows: Arc<Cache>,
    /// The folder in Documents, once made, for as long as the user has chosen none.
    default_folder: Option<PathBuf>,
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

fn open_projects_folder(path: &Path) -> Result<PathBuf, String> {
    let folder = path
        .canonicalize()
        .map_err(|error| format!("Could not open projects folder: {error}"))?;
    if folder.parent().is_none() || !folder.is_dir() || folder.to_str().is_none() {
        return Err("Choose a projects directory with a Unicode path.".into());
    }
    Ok(folder)
}

impl BrowserState {
    pub(crate) fn set_known_projects<'a>(
        &mut self,
        known: impl Iterator<Item = &'a Path>,
        interactive: bool,
    ) {
        let known: Vec<_> = known.map(Path::to_path_buf).collect();
        if known
            .iter()
            .any(|path| !self.projects.sources.known.contains(path))
        {
            self.projects.refresh();
        }
        self.projects.sources.known = known;
        self.projects.interactive = interactive;
    }

    pub(crate) fn take_project_open(&mut self) -> Option<PathBuf> {
        self.projects.open.take()
    }

    pub(crate) fn project_location_changed(&mut self, path: &Path) {
        Arc::make_mut(&mut self.projects.rows).remove(path);
        self.refresh_projects();
    }

    pub(crate) fn refresh_projects(&mut self) {
        self.projects.refresh();
    }

    pub(crate) fn can_open_project(&self, path: &Path, known: bool) -> bool {
        bundle_name(path)
            && (known
                || self
                    .projects_folder()
                    .is_some_and(|folder| path.parent() == Some(folder)))
            && manifest_file(path).is_ok()
    }

    pub(super) fn projects_folder(&self) -> Option<&Path> {
        self.preferences
            .projects_folder
            .as_deref()
            .or(self.projects.default_folder.as_deref())
    }

    pub(super) fn projects_location(&self) -> Option<&Path> {
        self.projects_folder()
            .or_else(|| self.library_locations().projects.as_deref())
    }

    pub(super) fn set_projects_folder(&mut self, path: &Path) -> Result<(), String> {
        self.preferences.projects_folder = Some(open_projects_folder(path)?);
        self.projects.refresh();
        self.dirty = true;
        Ok(())
    }

    pub(super) fn use_default_projects_folder(&mut self) -> Result<(), String> {
        let Some(folder) = self.library_locations().projects.clone() else {
            return Ok(());
        };
        super::user_dirs::create_default_folder(&folder)?;
        self.projects.default_folder = Some(open_projects_folder(&folder)?);
        self.projects.refresh();
        Ok(())
    }

    pub(super) fn show_projects(&mut self, ui: &mut Ui, current: &Path) {
        let tr = &Translation::shared(ui.ctx());
        let (count_rect, search) = results::search(
            ui,
            egui::TextEdit::singleline(&mut self.projects.query).id_salt("project-search"),
            "Search projects",
            |ui| {
                self.dirty |= super::devices::view_menu(
                    ui,
                    &mut self.preferences.devices,
                    &mut self.devices.tag_editor,
                    |_| {},
                );
            },
        );
        let sort = self.preferences.projects_sort;
        results::controls(ui, "project-browser-controls", |ui| {
            ui.add_enabled_ui(self.projects.interactive, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui.small_button(tr.text("Projects folder…")).clicked() {
                        self.requests.push(Request::ChooseProjectsFolder);
                    }
                    if self.projects_folder().is_none()
                        && let Some(path) = self.projects_location()
                        && ui
                            .small_button(tr.text("Use default folder"))
                            .on_hover_text(tr.format(
                                "Use {0} and create it if needed.",
                                &[&path.display().to_string()],
                            ))
                            .clicked()
                    {
                        self.requests.push(Request::UseDefaultProjectsFolder);
                    }
                    if self.preferences.projects_folder.is_some()
                        && ui.small_button(tr.text("Clear")).clicked()
                    {
                        self.preferences.projects_folder = None;
                        self.dirty = true;
                        self.requests.push(Request::UseDefaultProjectsFolder);
                    }
                });
            });
            if let Some(path) = self.projects_location() {
                let text = if self.preferences.projects_folder.is_some() {
                    path.display().to_string()
                } else {
                    tr.format("Default · {0}", &[&path.display().to_string()])
                };
                ui.add(egui::Label::new(theme::secondary(&text)).truncate())
                    .on_hover_text(text);
            }
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(
                    &mut self.preferences.projects_sort,
                    SortOrder::Date,
                    tr.text("Date"),
                );
                ui.selectable_value(
                    &mut self.preferences.projects_sort,
                    SortOrder::Name,
                    tr.text("Name"),
                );
                let show = self.projects.show_trash;
                if ui
                    .selectable_label(show, tr.text("Project Trash"))
                    .clicked()
                {
                    self.projects.show_trash = !show;
                }
            });
        });
        self.dirty |= sort != self.preferences.projects_sort;

        let folder = self.projects_folder().map(Path::to_path_buf);
        let state = &mut self.projects;
        let known = &mut state.sources.known;
        if !current.as_os_str().is_empty() && !known.iter().any(|path| path == current) {
            known.push(current.to_path_buf());
        }
        if state.sources.folder != folder {
            state.sources.folder = folder;
            state.refresh();
        }
        state.poll(ui.ctx(), self.state_root.as_deref());

        let query = normalize(&state.query);
        let query = query.trim();
        let mut rows: Vec<_> = state
            .rows
            .iter()
            .filter(|(path, entry)| {
                let original = entry.trashed.then(|| trash::original_path(path)).flatten();
                state.sources.contains(original.as_deref().unwrap_or(path))
                    && entry.trashed == state.show_trash
            })
            .filter_map(|(path, entry)| {
                let title = files::title(path);
                let name = normalize(&title);
                let detail = entry.detail(tr);
                if !query.is_empty() {
                    let metadata = normalize(&detail);
                    if !query
                        .split_whitespace()
                        .all(|term| name.contains(term) || metadata.contains(term))
                    {
                        return None;
                    }
                }
                Some((name, path, entry.stamp.modified, title, detail, entry))
            })
            .collect();
        rows.sort_by(
            |(a, a_path, a_date, _, _, _), (b, b_path, b_date, _, _, _)| {
                let date = match self.preferences.projects_sort {
                    SortOrder::Date => b_date.cmp(a_date),
                    SortOrder::Name => std::cmp::Ordering::Equal,
                };
                date.then_with(|| a.cmp(b)).then_with(|| a_path.cmp(b_path))
            },
        );

        results::count(ui, count_rect, rows.len(), "Matching projects");
        let reading = state.worker.is_some();
        let busy = reading.then_some("Reading projects…");
        results::status(ui, rows.len(), ("{0} projects", "{0} project"), busy);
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
                } else if state.show_trash {
                    (
                        "Project Trash is empty",
                        "Projects moved to NDMS Trash can be restored here.",
                    )
                } else {
                    (
                        "No projects yet",
                        "Choose a Projects folder and save a project there to see it here.",
                    )
                };
                results::empty(ui, viewport.height(), message);
            }
            for (_, path, _, title, detail, entry) in rows {
                let is_open = path == current;
                let restorable = state.show_trash;
                let response = ui
                    .push_id(path, |ui| {
                        ui.add_enabled_ui(state.interactive && !is_open && !restorable, |ui| {
                            ui.horizontal(|ui| {
                                if is_open {
                                    ui.label(theme::secondary("●").color(theme::role("Accent")))
                                        .on_hover_text(tr.text("Current project"));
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
                        tr.format("Current project · {0}", &[&detail])
                    } else {
                        detail.clone()
                    });
                });
                let details = ui
                    .add(
                        egui::Label::new(theme::secondary(&detail))
                            .truncate()
                            .sense(egui::Sense::click()),
                    )
                    .on_hover_text(detail);
                if entry.recovery_issue && ui.small_button(tr.text("Copy recovery path")).clicked()
                {
                    ui.ctx().copy_text(path.display().to_string());
                }
                if state.interactive
                    && let Some(revision) = entry.revision
                {
                    let show_menu = |ui: &mut Ui| {
                        super::results::menu_header(ui, &title, "Project");
                        let target = || ProjectTarget {
                            path: path.clone(),
                            revision,
                            trashed: entry.trashed,
                        };
                        if !restorable
                            && ui
                                .add_enabled(!is_open, egui::Button::new(tr.text("Open")))
                                .clicked()
                        {
                            state.action = Some(ProjectAction::Open(target()));
                            ui.close();
                        }
                        let reveal = results::show_in(tr);
                        if ui.button(reveal).clicked() {
                            state.action = Some(ProjectAction::Reveal(target()));
                            ui.close();
                        }
                        ui.separator();
                        let label = if restorable {
                            tr.text("Restore to original location")
                        } else {
                            tr.text("Move to Project Trash…")
                        };
                        if ui
                            .add_enabled(
                                !is_open
                                    && revision.owned()
                                    && (restorable && !entry.recovery_issue
                                        || (!restorable
                                            && path.parent() == state.sources.folder.as_deref()
                                            && entry.summary.is_some())),
                                egui::Button::new(label),
                            )
                            .clicked()
                        {
                            let action = if restorable {
                                ProjectAction::Restore(target())
                            } else {
                                ProjectAction::Trash(target())
                            };
                            state.action = Some(action);
                            ui.close();
                        }
                        if restorable
                            && super::system_trash::SUPPORTED
                            && ui
                                .add_enabled(
                                    !is_open
                                        && revision.owned()
                                        && !entry.recovery_issue
                                        && !self.system_trash.busy(),
                                    egui::Button::new(tr.text("Move to System Trash…")),
                                )
                                .clicked()
                        {
                            state.confirm_system_trash = Some(target());
                            ui.close();
                        }
                    };
                    let row = if is_open || restorable {
                        let menu_area = ui.interact(
                            response.rect,
                            response.id.with("current-project-menu"),
                            egui::Sense::click(),
                        );
                        menu_area.widget_info(|| {
                            egui::WidgetInfo::labeled(
                                egui::WidgetType::Button,
                                true,
                                tr.text("Project actions"),
                            )
                        });
                        menu_area.union(details)
                    } else {
                        response.union(details)
                    };
                    let mut menu = egui::Popup::context_menu(&row)
                        .id(row.id.with(revision))
                        .anchor(&row);
                    if row.has_focus()
                        && ui.input_mut(|input| {
                            input.consume_key(egui::Modifiers::SHIFT, egui::Key::F10)
                        })
                    {
                        menu = menu.open_memory(egui::SetOpenCommand::Bool(true));
                    }
                    menu.show(show_menu);
                }
                if response.clicked() {
                    state.open = Some(path.clone());
                }
            }
        });

        if let Some(target) = state.confirm_system_trash.take()
            && state.interactive
            && state.show_trash
            && target
                .original_path()
                .is_some_and(|original| self.project_trash_root_contains(&original))
            && !target.is_at(current)
        {
            let dialog = egui::Modal::new("project-system-trash".into()).show(ui.ctx(), |ui| {
                ui.set_max_width(420.0);
                ui.heading(tr.text("Move project to System Trash?"));
                ui.label(target.path.display().to_string());
                ui.label(tr.text("Restore from System Trash first, then from Project Trash. Emptying System Trash can permanently delete this project."));
                ui.horizontal(|ui| {
                    (ui.button(tr.text("Cancel")).clicked(), ui.button(tr.text("Move to System Trash")).clicked())
                }).inner
            });
            if dialog.inner.1 {
                self.notice = self.system_trash.start_project(target).err().map(Err);
            } else if !dialog.inner.0 && !dialog.should_close() {
                self.projects.confirm_system_trash = Some(target);
            }
        }
    }
}

impl Projects {
    pub(super) fn theme_preview(&self) -> Self {
        Self {
            preview: true,
            query: self.query.clone(),
            sources: self.sources.clone(),
            show_trash: self.show_trash,
            rows: self.rows.clone(),
            default_folder: self.default_folder.clone(),
            ..Default::default()
        }
    }

    pub(super) fn refresh(&mut self) {
        self.refresh_at = None;
        if let Some(job) = &self.worker {
            job.cancelled.store(true, Ordering::Relaxed);
        }
    }

    fn poll(&mut self, ctx: &Context, state_root: Option<&Path>) {
        if self.preview {
            return;
        }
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

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Deserialize, Serialize)]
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
    #[serde(default)]
    revision: Option<ProjectRevision>,
    #[serde(default)]
    trashed: bool,
    #[serde(default)]
    recovery_issue: bool,
}

impl Entry {
    fn detail(&self, tr: &Translation) -> String {
        if self.recovery_issue {
            return tr
                .text("Working copy needs review. Recover the bundle manually.")
                .to_owned();
        }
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
            if summary.length_beats > 0.0 {
                let seconds = summary.length_beats * 60.0 / summary.bpm;
                parts.push(time_text(seconds.round_ties_even(), 0));
            }
            parts.push(tr.count("{0} tracks", "{0} track", summary.tracks));
        } else {
            parts.push(tr.text("Project metadata unavailable").into());
        }
        parts.join(" · ")
    }
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
struct Summary {
    bpm: f64,
    key: Option<ProjectKey>,
    // End of the last arrangement clip at the project's own tempo, as Nota counts it.
    length_beats: f64,
    tracks: usize,
}

fn read_projects(sources: &Sources, previous: &Cache, cancelled: &AtomicBool) -> Cache {
    sources
        .candidates(cancelled)
        .into_iter()
        .take_while(|_| !cancelled.load(Ordering::Relaxed))
        .filter_map(|path| {
            let original = trash::original_path(&path)
                .filter(|original| original.parent() == sources.folder.as_deref());
            let (manifest, bundle) = match manifest_file(&path) {
                Ok((manifest, bundle)) => (Some(manifest), bundle),
                Err(_) if original.is_some() => (None, open_directory(&path).ok()?),
                Err(_) => return None,
            };
            let stamp =
                Stamp::from_metadata(manifest.as_ref().unwrap_or(&bundle).metadata().ok()?)?;
            let revision = manifest
                .as_ref()
                .and_then(|manifest| ProjectRevision::read(&bundle, manifest));
            let recovery = original
                .as_ref()
                .and_then(|_| trash::recovery(&path, &bundle, revision));
            let trashed = recovery.is_some();
            if (!trashed && manifest.is_none())
                || !sources.contains(if trashed { original.as_deref()? } else { &path })
            {
                return None;
            }
            let recovery_issue = recovery == Some(trash::Recovery::ReviewRequired);
            let cached = previous.get(&path).filter(|entry| {
                entry.stamp == stamp
                    && entry.revision == revision
                    && entry.trashed == trashed
                    && entry.recovery_issue
                        == (recovery_issue || trashed && entry.summary.is_none())
                    && entry.samples.iter().all(|(relative, previous)| {
                        let stamp = bundle_file(&bundle, relative)
                            .ok()
                            .and_then(|file| Stamp::from_metadata(file.metadata().ok()?));
                        stamp == *previous
                    })
            });
            let entry = cached.cloned().unwrap_or_else(|| {
                let mut samples = BTreeMap::new();
                let summary = manifest.and_then(|manifest| {
                    read_summary(manifest, stamp, &bundle, &mut samples, cancelled)
                });
                Entry {
                    stamp,
                    recovery_issue: recovery_issue || trashed && summary.is_none(),
                    summary,
                    samples,
                    revision,
                    trashed,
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
    let tempo = TempoMap::constant(bpm).ok()?;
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
    end.is_finite().then_some(Summary {
        bpm,
        key,
        length_beats: end,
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
fn open_directory(path: &Path) -> io::Result<File> {
    let mut handles = ndms_project::windows_files::lock_directory(path, false)?;
    Ok(handles.pop().expect("opened directory handle"))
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
