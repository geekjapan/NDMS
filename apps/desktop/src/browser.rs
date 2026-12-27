// SPDX-License-Identifier: AGPL-3.0-only

mod audition;
mod library;
mod presets;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use eframe::egui::{self, Context, Rect, Sense, Stroke, Ui, pos2, vec2};
use ndms_import::{ImportJob, StagedImport};
use ndms_session::{ProjectSession, Stamp, TrackId};

use crate::theme;
use audition::Audition;
use library::{Entry, Preferences, normalize, scan, supported};
use presets::PresetState;

const AUDIO_EXTENSIONS: &[&str] = &["wav", "flac", "mp3"];

pub(crate) struct BrowserAudio(pub PathBuf);

#[derive(Clone, Copy)]
struct Destination {
    stamp: Stamp,
    track: TrackId,
    beat: f64,
}

enum Intent {
    Insert(Destination),
    Waveform,
    Audition,
}

enum Request {
    ChooseFile,
    Relink,
    ChooseFolder,
    Refresh,
    StopAudition,
    RemoveFolder(PathBuf),
    Prepare {
        source: PathBuf,
        from_library: bool,
        intent: Intent,
    },
}

struct Pending {
    job: ImportJob,
    source: PathBuf,
    root: PathBuf,
    destination: Option<Destination>,
}

type ScanResult = Result<(Vec<Entry>, usize), String>;
type RelinkJob =
    std::thread::JoinHandle<Result<(ndms_session::EditPreview, usize), ndms_session::SessionError>>;

#[derive(Default, PartialEq)]
enum Tab {
    #[default]
    Samples,
    Presets,
    Settings,
}

#[derive(Default)]
pub(crate) struct BrowserState {
    tab: Tab,
    audition: Option<Audition>,
    state_root: Option<PathBuf>,
    ephemeral: Option<tempfile::TempDir>,
    preferences: Preferences,
    pack_roots: Vec<PathBuf>,
    settings_error: Option<String>,
    dirty: bool,
    library: Vec<Entry>,
    scans: Vec<(PathBuf, mpsc::Receiver<ScanResult>)>,
    query: String,
    selected: Option<PathBuf>,
    tag_input: String,
    requests: Vec<Request>,
    pending: Option<Pending>,
    relink: Option<RelinkJob>,
    preview: Option<(PathBuf, StagedImport)>,
    notice: Option<Result<String, String>>,
    presets: PresetState,
}

impl BrowserState {
    pub(crate) fn synthetic_preview() -> Self {
        Self {
            library: [
                ("Air.wav", "Foley · mono"),
                ("Glass.wav", "Texture · stereo"),
                ("Kick.wav", "Drums · mono"),
                ("Shaker.wav", "Percussion · stereo"),
            ]
            .into_iter()
            .map(|(name, detail)| Entry::new(name.into(), detail.into()))
            .collect(),
            ..Self::default()
        }
    }

    pub(crate) fn configure(&mut self, state_root: Option<PathBuf>) {
        self.state_root = state_root.map(|root| root.join("browser"));
        if let Some(path) = self.settings_path() {
            match Preferences::load(&path) {
                Ok(settings) => {
                    self.preferences = settings;
                    if !self.preferences.roots.is_empty() {
                        self.requests.push(Request::Refresh);
                    }
                }
                Err(error) => self.settings_error = Some(error),
            }
        }
    }

    pub(crate) fn mcp_preset_store_available(&self) -> bool {
        self.settings_error.is_none() && self.state_root.is_some()
    }

    pub(crate) fn mcp_user_presets(&self) -> Vec<ndms_mcp::UserPreset> {
        self.preferences
            .presets
            .iter()
            .filter_map(presets::Preset::mcp_publication)
            .take(ndms_mcp::USER_PRESET_LIMIT)
            .collect()
    }

    pub(crate) fn mcp_save_preset(
        &mut self,
        session: &ProjectSession,
        save: &ndms_mcp::PresetSave,
    ) -> Result<bool, ndms_mcp::HostRequestError> {
        use ndms_mcp::HostRequestError;
        let path = self
            .settings_path()
            .filter(|_| self.mcp_preset_store_available())
            .ok_or(HostRequestError::Unavailable)?;
        let name = library::normalize(&save.display_name);
        if self
            .preferences
            .presets
            .iter()
            .any(|preset| library::normalize(preset.name()) == name)
        {
            return Err(HostRequestError::Denied);
        }
        let Some(preset) = presets::Preset::mcp_capture(session, save) else {
            return Ok(false);
        };
        if self.mcp_user_presets().len() == ndms_mcp::USER_PRESET_LIMIT {
            return Err(HostRequestError::PresetLibraryFull);
        }
        self.preferences.presets.push(preset);
        if self.preferences.save(&path).is_err() {
            self.preferences.presets.pop();
            return Err(HostRequestError::Failed);
        }
        self.dirty = false;
        Ok(true)
    }

    pub(crate) fn request_import(&mut self) {
        self.requests.push(Request::ChooseFile);
    }

    pub(crate) fn set_pack_roots(&mut self, ctx: &Context, mut roots: Vec<PathBuf>) {
        roots.sort();
        roots.dedup();
        if self.pack_roots == roots {
            return;
        }
        self.pack_roots = roots;
        self.prune_folders();
        if !self
            .requests
            .iter()
            .any(|request| matches!(request, Request::Refresh))
        {
            for root in self.pack_roots.clone() {
                self.scan_folder(ctx, root);
            }
        }
    }

    fn roots(&self) -> impl Iterator<Item = &PathBuf> {
        self.preferences.roots.iter().chain(&self.pack_roots)
    }

    fn prune_folders(&mut self) {
        let roots = self.roots().cloned().collect::<Vec<_>>();
        self.scans.retain(|(path, _)| roots.contains(path));
        let approved = |path: &Path| roots.iter().any(|root| path.starts_with(root));
        self.library.retain(|entry| approved(&entry.path));
        if self.selected.as_deref().is_some_and(|path| !approved(path)) {
            self.selected = None;
            self.preview = None;
            self.stop_audition();
        }
    }

    pub(crate) fn request_insert(
        &mut self,
        source: PathBuf,
        expected: Stamp,
        track: TrackId,
        start_beat: f64,
    ) {
        self.requests.push(Request::Prepare {
            source,
            from_library: true,
            intent: Intent::Insert(Destination {
                stamp: expected,
                track,
                beat: start_beat,
            }),
        });
    }

    pub(crate) fn cancel_or_reset(&mut self) {
        self.requests.retain(|request| {
            !matches!(
                request,
                Request::ChooseFile | Request::Relink | Request::Prepare { .. }
            )
        });
        self.pending = None;
        self.relink = None;
        self.audition = None;
        self.preview = None;
        self.notice = None;
        self.presets.reset();
    }

    pub(crate) fn stop_audition(&mut self) {
        self.audition = None;
        self.presets.audition = None;
        self.requests.retain(|request| {
            !matches!(
                request,
                Request::Prepare {
                    intent: Intent::Audition,
                    ..
                }
            )
        });
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        selected_track: Option<TrackId>,
        start_beat: f64,
    ) {
        let scope = theme::panel(theme::PANEL, 10, 9).show(ui, |ui| {
            if ui.available_height().is_finite() {
                ui.set_min_height(ui.available_height());
            }
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Samples, "Samples");
                ui.selectable_value(&mut self.tab, Tab::Presets, "Presets");
                ui.selectable_value(&mut self.tab, Tab::Settings, "Settings");
                if self.audition.is_some() && ui.add(theme::quiet_button("Stop preview")).clicked()
                {
                    self.requests.push(Request::StopAudition);
                }
            });
            ui.separator();
            if let Some(error) = &self.settings_error {
                ui.label(theme::secondary(error).color(theme::WARNING));
            }
            if let Some(notice) = &self.notice {
                match notice {
                    Ok(status) => ui.label(theme::secondary(status).color(theme::MUTED)),
                    Err(error) => ui.label(theme::secondary(error).color(theme::DANGER)),
                };
            }
            match self.tab {
                Tab::Samples => self.show_samples(ui, session, selected_track, start_beat),
                Tab::Presets => {
                    self.dirty |= self.presets.show(
                        ui,
                        session,
                        selected_track,
                        &mut self.preferences.presets,
                    );
                }
                Tab::Settings => self.show_settings(ui),
            }
        });
        if self.tab == Tab::Samples
            && ui.input(|input| {
                input
                    .pointer
                    .hover_pos()
                    .is_some_and(|p| scope.response.rect.contains(p))
            })
        {
            let paths = ui.input(|input| {
                input
                    .raw
                    .dropped_files
                    .iter()
                    .filter_map(|file| file.path.clone())
                    .collect::<Vec<_>>()
            });
            if paths.len() == 1 {
                let destination = self.destination(session, selected_track, start_beat);
                if let Some(destination) = destination {
                    self.requests.push(Request::Prepare {
                        source: paths[0].clone(),
                        from_library: false,
                        intent: Intent::Insert(destination),
                    });
                }
            } else if !paths.is_empty() {
                self.notice = Some(Err("Drop one WAV, FLAC or MP3 file at a time.".into()));
            }
        }
    }

    fn show_samples(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        selected_track: Option<TrackId>,
        start_beat: f64,
    ) {
        ui.horizontal_wrapped(|ui| {
            if ui.add(theme::quiet_button("Import audio…")).clicked() {
                self.request_import();
            }
            if ui.add(theme::quiet_button("Add folder…")).clicked() {
                self.requests.push(Request::ChooseFolder);
            }
            if !session.document().warnings().is_empty()
                && ui
                    .add_enabled(self.relink.is_none(), theme::quiet_button("Relink WAV…"))
                    .on_hover_text(
                        "Restore missing samples matching the audio content of a selected WAV.",
                    )
                    .clicked()
            {
                self.requests.push(Request::Relink);
            }
        });
        crate::theme::text_edit(
            ui,
            egui::TextEdit::singleline(&mut self.query)
                .hint_text("Search files and tags")
                .desired_width(f32::INFINITY)
                .id_salt("sample-browser-query"),
        );
        if ui
            .checkbox(&mut self.preferences.favorites_only, "Favorites only")
            .changed()
        {
            self.dirty = true;
        }

        let entries = self.matching_samples();
        ui.label(theme::secondary(if self.scans.is_empty() {
            format!("{} audio files", entries.len())
        } else {
            format!("Scanning folders…  {} audio files", entries.len())
        }));
        let height =
            (ui.available_height() - if self.selected.is_some() { 172.0 } else { 12.0 }).max(70.0);
        if entries.is_empty() {
            ui.label(theme::secondary(if self.roots().next().is_none() {
                "Add a local folder to browse audio."
            } else {
                "No matching audio files."
            }));
        }
        let mut select = None;
        let mut insert = None;
        egui::ScrollArea::vertical()
            .id_salt("sample-browser-results")
            .max_height(height)
            .show_rows(ui, 28.0, entries.len(), |ui, rows| {
                for entry in &entries[rows] {
                    ui.push_id(&entry.path, |ui| {
                        let response = ui.add_sized(
                            [ui.available_width(), 28.0],
                            egui::Button::new(&entry.name)
                                .selected(self.selected.as_ref() == Some(&entry.path))
                                .sense(Sense::click_and_drag())
                                .truncate(),
                        );
                        response.dnd_set_drag_payload(BrowserAudio(entry.path.clone()));
                        if response.clicked() {
                            select = Some(entry.path.clone());
                        }
                        if response.double_clicked() {
                            insert = Some(entry.path.clone());
                        }
                        response.on_hover_text(format!(
                            "{}\n{}",
                            entry.detail,
                            entry.path.display()
                        ));
                    });
                }
            });

        if let Some(path) = select {
            self.selected = Some(path);
            self.tag_input.clear();
        }
        if let Some(path) = insert
            && let Some(destination) = self.destination(session, selected_track, start_beat)
        {
            self.request_insert(path, destination.stamp, destination.track, destination.beat);
        }

        if let Some(path) = self.selected.clone() {
            ui.separator();
            egui::ScrollArea::vertical()
                .id_salt("sample-browser-details")
                .max_height(166.0)
                .show(ui, |ui| {
                    self.show_sample_details(ui, session, selected_track, start_beat, path)
                });
        }
    }

    fn matching_samples(&self) -> Vec<&Entry> {
        let query = normalize(&self.query);
        let terms = query.split_whitespace().collect::<Vec<_>>();
        let matches = |entry: &&Entry| {
            entry.matches(
                &terms,
                self.preferences
                    .tags
                    .get(&entry.path)
                    .map_or(&[], Vec::as_slice),
            )
        };
        if self.preferences.favorites_only {
            self.preferences
                .favorites
                .iter()
                .filter_map(|path| {
                    let index = self
                        .library
                        .binary_search_by(|entry| entry.path.cmp(path))
                        .ok()?;
                    self.library.get(index)
                })
                .filter(matches)
                .collect()
        } else {
            self.library.iter().filter(matches).collect()
        }
    }

    fn show_sample_details(
        &mut self,
        ui: &mut Ui,
        session: &ProjectSession,
        selected_track: Option<TrackId>,
        start_beat: f64,
        path: PathBuf,
    ) {
        ui.add(
            egui::Label::new(theme::strong(
                path.file_name().unwrap_or_default().to_string_lossy(),
                13.0,
            ))
            .truncate(),
        )
        .on_hover_text(path.display().to_string());
        ui.horizontal_wrapped(|ui| {
            if ui.add(theme::primary_button("Add to track")).clicked()
                && let Some(destination) = self.destination(session, selected_track, start_beat)
            {
                self.request_insert(
                    path.clone(),
                    destination.stamp,
                    destination.track,
                    destination.beat,
                );
            }
            if ui
                .add_enabled(
                    self.preferences.show_waveform != Some(false),
                    theme::quiet_button("Waveform"),
                )
                .clicked()
            {
                self.requests.push(Request::Prepare {
                    source: path.clone(),
                    from_library: true,
                    intent: Intent::Waveform,
                });
            }
            if ui
                .add(theme::quiet_button("Audition"))
                .on_hover_text("Play up to six seconds through the system default output")
                .clicked()
            {
                self.requests.push(Request::Prepare {
                    source: path.clone(),
                    from_library: true,
                    intent: Intent::Audition,
                });
            }
            let position = self
                .preferences
                .favorites
                .iter()
                .position(|favorite| favorite == &path);
            if ui
                .add_enabled(
                    path.to_str().is_some(),
                    theme::quiet_button(if position.is_some() {
                        "Unfavorite"
                    } else {
                        "Favorite"
                    }),
                )
                .clicked()
            {
                if let Some(position) = position {
                    self.preferences.favorites.remove(position);
                } else {
                    self.preferences.favorites.push(path.clone());
                }
                self.dirty = true;
            }
        });
        if path.to_str().is_some() {
            ui.horizontal_wrapped(|ui| {
                if let Some(tags) = self.preferences.tags.get_mut(&path) {
                    tags.retain(|tag| {
                        let remove = ui
                            .small_button(format!("{tag} ×"))
                            .on_hover_text("Remove tag")
                            .clicked();
                        self.dirty |= remove;
                        !remove
                    });
                    if tags.is_empty() {
                        self.preferences.tags.remove(&path);
                    }
                }
                let response = crate::theme::text_edit(
                    ui,
                    egui::TextEdit::singleline(&mut self.tag_input)
                        .hint_text("Tag")
                        .desired_width(70.0)
                        .char_limit(48),
                );
                let enter =
                    response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if ui.small_button("Add tag").clicked() || enter {
                    let tag = self.tag_input.trim();
                    if !tag.is_empty() {
                        let tags = self.preferences.tags.entry(path.clone()).or_default();
                        let query = normalize(tag);
                        if !tags.iter().any(|saved| normalize(saved) == query) {
                            tags.push(tag.to_owned());
                            self.dirty = true;
                        }
                    }
                    self.tag_input.clear();
                }
            });
        }
        if self.preferences.show_waveform != Some(false)
            && let Some((source, preview)) =
                self.preview.as_ref().filter(|(source, _)| source == &path)
        {
            show_waveform(ui, preview);
            let tempo = preview
                .tempo_bpm
                .map(|bpm| format!("   ·   {bpm:.1} BPM"))
                .unwrap_or_default();
            ui.label(theme::secondary(format!(
                "{:.2} s   ·   {} Hz   ·   {} ch{tempo}",
                preview.waveform.frame_count as f64 / f64::from(preview.source.sample_rate),
                preview.source.sample_rate,
                preview.source.channels,
            )))
            .on_hover_text(source.display().to_string());
        }
    }

    fn show_settings(&mut self, ui: &mut Ui) {
        ui.label(theme::strong("Sample folders", 15.0));
        ui.horizontal_wrapped(|ui| {
            if ui.add(theme::quiet_button("Add folder…")).clicked() {
                self.requests.push(Request::ChooseFolder);
            }
            if ui
                .add_enabled(self.roots().next().is_some(), theme::quiet_button("Rescan"))
                .clicked()
            {
                self.requests.push(Request::Refresh);
            }
        });
        egui::ScrollArea::vertical()
            .id_salt("sample-browser-folders")
            .max_height(180.0)
            .show(ui, |ui| {
                for root in &self.preferences.roots {
                    ui.push_id(root, |ui| {
                        ui.horizontal(|ui| {
                            if ui.small_button("Remove").clicked() {
                                self.requests.push(Request::RemoveFolder(root.clone()));
                            }
                            ui.add(egui::Label::new(root.display().to_string()).truncate())
                                .on_hover_text(root.display().to_string());
                        });
                    });
                }
                for root in &self.pack_roots {
                    ui.label(theme::secondary(format!(
                        "Installed pack · {}",
                        root.file_name().unwrap_or_default().to_string_lossy()
                    )));
                }
            });
        ui.separator();
        let mut waveform = self.preferences.show_waveform != Some(false);
        if ui
            .checkbox(&mut waveform, "Show waveform previews")
            .changed()
        {
            self.preferences.show_waveform = Some(waveform);
            self.dirty = true;
        }
        ui.label(theme::secondary("Formats  WAV, FLAC, MP3"));
        if !self.preferences.recent.is_empty() {
            ui.separator();
            ui.label(theme::strong("Recent imports", 15.0));
            egui::ScrollArea::vertical()
                .id_salt("browser-recent-imports")
                .show(ui, |ui| {
                    for path in &self.preferences.recent {
                        ui.add(
                            egui::Label::new(
                                path.file_name().unwrap_or_default().to_string_lossy(),
                            )
                            .truncate(),
                        )
                        .on_hover_text(path.display().to_string());
                    }
                });
        }
    }

    fn destination(
        &mut self,
        session: &ProjectSession,
        track: Option<TrackId>,
        beat: f64,
    ) -> Option<Destination> {
        let Some(track) = track.filter(|track| audio_track(session, *track)) else {
            self.notice = Some(Err("Select an audio track to import a sample.".into()));
            return None;
        };
        Some(Destination {
            stamp: session.stamp(),
            track,
            beat,
        })
    }

    fn settings_path(&self) -> Option<PathBuf> {
        self.state_root
            .as_ref()
            .map(|root| root.join("settings.json"))
    }

    fn staging_root(&mut self) -> Result<PathBuf, String> {
        if let Some(root) = &self.state_root {
            let staging = root.join("audio-cache");
            fs::create_dir_all(&staging).map_err(|error| error.to_string())?;
            Ok(staging)
        } else {
            if self.ephemeral.is_none() {
                self.ephemeral = Some(tempfile::tempdir().map_err(|error| error.to_string())?);
            }
            Ok(self
                .ephemeral
                .as_ref()
                .expect("staging directory")
                .path()
                .to_owned())
        }
    }

    pub(crate) fn pump(
        &mut self,
        ctx: &Context,
        session: &mut ProjectSession,
        selected_track: Option<TrackId>,
        start_beat: f64,
    ) -> Result<bool, String> {
        self.pump_with_audition(ctx, session, selected_track, start_beat, Audition::pump)
    }

    fn pump_with_audition(
        &mut self,
        ctx: &Context,
        session: &mut ProjectSession,
        selected_track: Option<TrackId>,
        start_beat: f64,
        pump_audition: impl FnOnce(&mut Audition, &Context) -> Result<bool, String>,
    ) -> Result<bool, String> {
        let (mut changed, preset_saved) =
            self.presets.pump(session, &mut self.preferences.presets)?;
        self.dirty |= preset_saved;
        if let Some(patch) = self.presets.audition.take() {
            self.audition = Some(Audition::preset(ctx, patch)?);
            self.notice = Some(Ok("Preset audition".into()));
        }
        for request in std::mem::take(&mut self.requests) {
            let result = match request {
                Request::ChooseFile => {
                    if let Some(destination) = self.destination(session, selected_track, start_beat)
                    {
                        let picked = rfd::FileDialog::new()
                            .set_title("Import audio")
                            .add_filter("WAV, FLAC and MP3", AUDIO_EXTENSIONS)
                            .pick_file();
                        picked.map_or(Ok(()), |source| {
                            self.prepare(ctx, session, source, false, Intent::Insert(destination))
                        })
                    } else {
                        Err("Select an audio track to import a sample.".to_owned())
                    }
                }
                Request::Relink => {
                    let picked = rfd::FileDialog::new()
                        .set_title("Relink missing sample")
                        .add_filter("WAV", &["wav"])
                        .pick_file();
                    picked.map_or(Ok(()), |path| self.start_relink(session, path))
                }
                Request::ChooseFolder => {
                    let folder = rfd::FileDialog::new()
                        .set_title("Add a sample folder")
                        .pick_folder();
                    folder.map_or(Ok(()), |folder| self.approve_folder(ctx, &folder))
                }
                Request::StopAudition => {
                    self.stop_audition();
                    self.notice = None;
                    Ok(())
                }
                Request::Refresh => {
                    for root in self.roots().cloned().collect::<Vec<_>>() {
                        self.scan_folder(ctx, root);
                    }
                    Ok(())
                }
                Request::RemoveFolder(root) => {
                    self.preferences.roots.retain(|path| path != &root);
                    self.prune_folders();
                    self.dirty = true;
                    Ok(())
                }
                Request::Prepare {
                    source,
                    from_library,
                    intent,
                } => self.prepare(ctx, session, source, from_library, intent),
            };
            if let Err(error) = result {
                self.notice = Some(Err(error.clone()));
                return Err(error);
            }
        }

        let mut scans = Vec::new();
        for (root, receiver) in std::mem::take(&mut self.scans) {
            match receiver.try_recv() {
                Ok(Ok((mut files, unreadable))) => {
                    self.library.retain(|entry| !entry.path.starts_with(&root));
                    self.library.append(&mut files);
                    self.library.sort_by(|a, b| a.path.cmp(&b.path));
                    self.library.dedup_by(|a, b| a.path == b.path);
                    if unreadable > 0 {
                        self.notice = Some(Err(format!(
                            "Could not read {unreadable} entries in {}",
                            root.display()
                        )));
                    }
                }
                Ok(Err(error)) => self.notice = Some(Err(error)),
                Err(mpsc::TryRecvError::Empty) => scans.push((root, receiver)),
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.notice = Some(Err("Sample folder scan stopped.".into()))
                }
            }
        }
        self.scans = scans;

        if self
            .pending
            .as_ref()
            .is_some_and(|pending| pending.job.is_finished())
        {
            let pending = self.pending.take().expect("finished import");
            let result = pending
                .job
                .join()
                .map_err(|error| format!("Audio import failed: {error}"))
                .and_then(|staged| {
                    let status = if let Some(target) = pending.destination {
                        let name = pending
                            .source
                            .file_stem()
                            .unwrap_or_default()
                            .to_string_lossy();
                        session
                            .import_audio_named(
                                target.stamp,
                                target.track,
                                target.beat,
                                &pending.root,
                                &staged.wav_path,
                                &name,
                            )
                            .map_err(|error| format!("Could not insert audio: {error}"))?;
                        changed = true;
                        if pending.source.to_str().is_some() {
                            self.preferences
                                .recent
                                .retain(|path| *path != pending.source);
                            self.preferences.recent.insert(0, pending.source.clone());
                            self.preferences.recent.truncate(20);
                            self.dirty = true;
                        }
                        format!("Added {name}")
                    } else {
                        "Waveform ready.".to_owned()
                    };
                    self.notice = Some(Ok(status));
                    self.preview = Some((pending.source, staged));
                    Ok(())
                });
            if let Err(error) = result {
                self.notice = Some(Err(error.clone()));
                return Err(error);
            }
        }
        if let Some(audition) = &mut self.audition {
            match pump_audition(audition, ctx) {
                Ok(true) => (),
                Ok(false) => {
                    self.audition = None;
                    self.notice = None;
                }
                Err(error) => {
                    self.audition = None;
                    self.notice = Some(Err(error.clone()));
                    if !changed {
                        return Err(error);
                    }
                }
            }
        }
        if self.relink.as_ref().is_some_and(|job| job.is_finished()) {
            let result = self
                .relink
                .take()
                .expect("completed relink")
                .join()
                .map_err(|_| "Sample relink stopped.".to_owned())
                .and_then(|outcome| outcome.map_err(|e| e.to_string()))
                .and_then(|(preview, count)| {
                    session.commit_preview(preview).map_err(|e| e.to_string())?;
                    changed = true;
                    Ok(format!("Restored {count} sample reference(s)."))
                });
            self.notice = Some(result.clone());
            if let Err(error) = result
                && !changed
            {
                return Err(error);
            }
        }
        if self.pending.is_some() || self.relink.is_some() {
            ctx.request_repaint_after(Duration::from_millis(25));
        }
        if self.dirty {
            self.dirty = false;
            if self.settings_error.is_none()
                && let Some(path) = self.settings_path()
                && let Err(error) = self.preferences.save(&path)
            {
                self.notice = Some(Err(error.clone()));
                if !changed {
                    return Err(error);
                }
            }
        }
        Ok(changed)
    }

    fn start_relink(&mut self, session: &ProjectSession, path: PathBuf) -> Result<(), String> {
        if self.relink.is_some() {
            return Err("Already checking a replacement WAV.".into());
        }
        let relink = session.prepare_sample_relink();
        let worker = std::thread::Builder::new()
            .name("ndms-relink".into())
            .spawn(move || relink(fs::File::open(path)?))
            .map_err(|error| error.to_string())?;
        self.relink = Some(worker);
        self.notice = Some(Ok("Checking WAV content…".into()));
        Ok(())
    }

    fn approve_folder(&mut self, ctx: &Context, root: &Path) -> Result<(), String> {
        let root =
            fs::canonicalize(root).map_err(|error| format!("Could not open folder: {error}"))?;
        if !root.is_dir() || root.to_str().is_none() {
            return Err("Choose an audio directory with a Unicode path.".into());
        }
        if !self.preferences.roots.contains(&root) {
            self.preferences.roots.push(root.clone());
            self.dirty = true;
        }
        self.scan_folder(ctx, root);
        Ok(())
    }

    fn scan_folder(&mut self, ctx: &Context, root: PathBuf) {
        self.scans.retain(|(pending, _)| pending != &root);
        let (send, receive) = mpsc::channel();
        let path = root.clone();
        let ctx = ctx.clone();
        self.scans.push((root, receive));
        std::thread::spawn(move || {
            let result =
                scan(&path).map_err(|error| format!("Could not scan {}: {error}", path.display()));
            if send.send(result).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    fn prepare(
        &mut self,
        ctx: &Context,
        session: &ProjectSession,
        source: PathBuf,
        from_library: bool,
        intent: Intent,
    ) -> Result<(), String> {
        if !supported(&source) {
            return Err("Choose a WAV, FLAC or MP3 file.".into());
        }
        let destination = if let Intent::Insert(target) = intent {
            if target.stamp != session.stamp() {
                return Err(
                    "The project changed before import. Choose the destination again.".into(),
                );
            }
            if !audio_track(session, target.track) || !target.beat.is_finite() || target.beat < 0.0
            {
                return Err("Choose an audio track and a valid position.".into());
            }
            Some(target)
        } else {
            None
        };
        if from_library {
            let canonical = fs::canonicalize(&source)
                .map_err(|error| format!("Could not read the selected sample: {error}"))?;
            if canonical != source || !self.roots().any(|root| source.starts_with(root)) {
                return Err("The sample is outside its approved folder.".into());
            }
        }
        if matches!(intent, Intent::Audition) {
            self.audition = Some(
                Audition::start(ctx, source)
                    .map_err(|error| format!("Could not prepare sample audition: {error}"))?,
            );
            self.notice = Some(Ok("Sample audition · up to 6 seconds".into()));
            return Ok(());
        }
        if self.pending.is_some() {
            return Err("An audio file is already being prepared.".into());
        }
        let root = self.staging_root()?;
        let job = ImportJob::start(&source, &root)
            .map_err(|error| format!("Could not prepare audio: {error}"))?;
        self.notice = Some(Ok(format!(
            "Preparing {}…",
            source.file_name().unwrap_or_default().to_string_lossy(),
        )));
        self.pending = Some(Pending {
            job,
            source,
            root,
            destination,
        });
        Ok(())
    }
}

fn audio_track(session: &ProjectSession, track: TrackId) -> bool {
    session.track_index(track).is_some_and(|index| {
        session.document().manifest()["tracks"][index]["type"]
            .as_i64()
            .unwrap_or(0)
            == 0
    })
}

fn show_waveform(ui: &mut Ui, preview: &StagedImport) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 42.0), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, theme::WELL);
    let plot = rect.shrink2(vec2(4.0, 3.0));
    let limit = plot.width().max(1.0) as usize;
    if let Some(level) = preview
        .waveform
        .levels
        .iter()
        .find(|level| level.peaks.len() <= limit)
    {
        for channel in 0..usize::from(preview.source.channels.min(2)) {
            let channel_rect = if preview.source.channels == 1 {
                plot
            } else {
                let height = plot.height() / 2.0;
                Rect::from_min_size(
                    pos2(plot.left(), plot.top() + channel as f32 * height),
                    vec2(plot.width(), height),
                )
            };
            let middle = channel_rect.center().y;
            let amplitude = channel_rect.height() / 2.0;
            let color = if channel == 0 {
                theme::AMBER
            } else {
                theme::SOLO
            };
            painter.hline(
                channel_rect.x_range(),
                middle,
                Stroke::new(0.5, theme::LINE),
            );
            for (index, peak) in level.peaks.iter().enumerate() {
                let x = channel_rect.left()
                    + channel_rect.width() * (index as f32 + 0.5) / level.peaks.len() as f32;
                let top = middle - peak.max[channel].clamp(-1.0, 1.0) * amplitude;
                let bottom = middle - peak.min[channel].clamp(-1.0, 1.0) * amplitude;
                painter.line_segment(
                    [pos2(x, top), pos2(x, bottom.max(top + 0.5))],
                    Stroke::new(1.0, color),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_media::Audio;
    use ndms_project::ProjectDocument;
    use ndms_session::{Command, TrackKind};
    use std::time::Instant;

    #[test]
    fn mcp_preset_store_saves_supported_devices_without_replacing_names() {
        let temp = tempfile::tempdir().unwrap();
        let mut browser = BrowserState::default();
        browser.configure(Some(temp.path().to_owned()));
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Synthetic".into(),
                }],
            )
            .unwrap();
        let track = session.track_id(0).unwrap();
        let stamp = session.stamp();
        let request = ndms_mcp::PresetSave {
            track,
            kind: ndms_session::DeviceKind::Audio,
            index: 0,
            display_name: "Synthetic preset".into(),
        };
        assert_eq!(browser.mcp_save_preset(&session, &request), Ok(false));
        assert!(!browser.settings_path().unwrap().exists());
        session
            .apply(
                stamp,
                &[Command::InsertDevice {
                    track,
                    kind: request.kind,
                    builtin_kind: 4,
                    index: 0,
                }],
            )
            .unwrap();
        assert_eq!(browser.mcp_save_preset(&session, &request), Ok(true));
        let before = std::fs::read(browser.settings_path().unwrap()).unwrap();
        let mut reread = BrowserState::default();
        reread.configure(Some(temp.path().to_owned()));
        assert_eq!(reread.mcp_user_presets(), browser.mcp_user_presets());
        assert_eq!(reread.mcp_user_presets().len(), 1);
        let duplicate = ndms_mcp::PresetSave {
            display_name: "SYNTHETIC PRESET".into(),
            ..request
        };
        assert_eq!(
            reread.mcp_save_preset(&session, &duplicate),
            Err(ndms_mcp::HostRequestError::Denied)
        );
        assert_eq!(
            std::fs::read(browser.settings_path().unwrap()).unwrap(),
            before
        );
    }

    #[test]
    fn mcp_preset_store_only_saves_into_publishable_capacity() {
        let temp = tempfile::tempdir().unwrap();
        let mut browser = BrowserState::default();
        browser.configure(Some(temp.path().to_owned()));
        let mut session = ProjectSession::new(ProjectDocument::new());
        session
            .apply(
                session.stamp(),
                &[Command::CreateInstrumentTrack { kind: 9 }],
            )
            .unwrap();
        let mut request = ndms_mcp::PresetSave {
            track: session.track_id(0).unwrap(),
            kind: ndms_session::DeviceKind::Instrument,
            index: 0,
            display_name: "./Local only".into(),
        };
        browser.preferences.presets.push(
            serde_json::from_value(serde_json::json!({
                "name": request.display_name, "family": "Instrument", "kind": 9, "params": [],
            }))
            .unwrap(),
        );
        for index in 1..ndms_mcp::USER_PRESET_LIMIT {
            request.display_name = format!("Synthetic {index}");
            browser
                .preferences
                .presets
                .push(presets::Preset::mcp_capture(&session, &request).unwrap());
        }
        request.display_name = "Last publishable preset".into();
        assert_eq!(browser.mcp_save_preset(&session, &request), Ok(true));
        let published = browser.mcp_user_presets();
        assert_eq!(published.len(), ndms_mcp::USER_PRESET_LIMIT);
        assert_eq!(
            published.last(),
            presets::Preset::mcp_capture(&session, &request)
                .unwrap()
                .mcp_publication()
                .as_ref()
        );
        let path = browser.settings_path().unwrap();
        let saved = std::fs::read(&path).unwrap();
        request.display_name = "Over capacity".into();
        assert_eq!(
            browser.mcp_save_preset(&session, &request),
            Err(ndms_mcp::HostRequestError::PresetLibraryFull)
        );
        assert_eq!(
            browser.preferences.presets.len(),
            ndms_mcp::USER_PRESET_LIMIT + 1
        );
        assert_eq!(std::fs::read(path).unwrap(), saved);
    }

    #[test]
    fn installed_packs_are_scanned_and_withdrawn_without_becoming_user_folders() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let source = root.join("素材.wav");
        Audio {
            sample_rate: 48_000,
            frames: vec![[0.25; 2]],
        }
        .write_wav(&source)
        .unwrap();
        let ctx = Context::default();
        let mut session = ProjectSession::new(ProjectDocument::new());
        let mut browser = BrowserState::default();
        browser.set_pack_roots(&ctx, vec![root.clone(), root.clone()]);
        assert_eq!(browser.scans.len(), 1);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !browser.scans.is_empty() {
            browser.pump(&ctx, &mut session, None, 0.0).unwrap();
            assert!(Instant::now() < deadline, "sample pack scan timed out");
            std::thread::yield_now();
        }
        assert_eq!(browser.library[0].path, source);
        assert!(browser.preferences.roots.is_empty());
        browser.selected = Some(source.clone());
        browser.set_pack_roots(&ctx, vec![]);
        assert!(browser.library.is_empty());
        assert!(browser.selected.is_none());
        assert!(
            browser
                .prepare(&ctx, &session, source, true, Intent::Waveform)
                .is_err()
        );
        browser.approve_folder(&ctx, &root).unwrap();
        browser.set_pack_roots(&ctx, vec![root.clone()]);
        browser.set_pack_roots(&ctx, vec![]);
        assert_eq!(browser.preferences.roots, [root]);
    }

    #[test]
    fn drawer_tabs_stay_within_their_minimum_window_layout() {
        let ctx = Context::default();
        let mut fonts = egui::FontDefinitions::default();
        fonts.families.insert(
            egui::FontFamily::Name("display".into()),
            fonts.families[&egui::FontFamily::Proportional].clone(),
        );
        ctx.set_fonts(fonts);
        let mut browser = BrowserState::default();
        let session = ProjectSession::new(ProjectDocument::new());
        let path = PathBuf::from("samples/long japanese sound filename 素材.wav");
        browser
            .library
            .push(Entry::new(path.clone(), "Samples".into()));
        browser.selected = Some(path.clone());
        browser.preferences.tags.insert(
            path,
            ["acoustic", "recorded outside", "one shot", "rain", "field"]
                .map(str::to_owned)
                .to_vec(),
        );
        for tab in [Tab::Samples, Tab::Presets, Tab::Settings] {
            browser.tab = tab;
            let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(280.0, 450.0));
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let available = ui.available_rect_before_wrap();
                        browser.show(ui, &session, None, 0.0);
                        assert!(available.expand(1.0).contains_rect(ui.min_rect()));
                    });
                },
            );
        }
    }

    #[test]
    #[ignore = "run explicitly in release mode to measure the P23 100 ms filter budget"]
    fn unicode_filter_p95_with_10_000_indexed_samples() {
        let mut browser = BrowserState::default();
        for i in 0..10_000 {
            let path = PathBuf::from(format!("素材/カフェ Cafe\u{301} {i:05}.wav"));
            browser.preferences.tags.insert(
                path.clone(),
                vec![format!("Group-{}", i % 10), "打楽器".into()],
            );
            browser.library.push(Entry::new(path, "素材".into()));
        }
        let queries = [
            ("ＣＡＦÉ", 10_000),
            ("カフェ ＧＲＯＵＰ－３", 1_000),
            ("素材 GROUP-7", 1_000),
            ("カフェ not-indexed", 0),
            (" ", 10_000),
        ];
        for _ in 0..3 {
            for (query, expected) in queries {
                browser.query = query.into();
                assert_eq!(browser.matching_samples().len(), expected);
            }
        }
        let mut samples = Vec::with_capacity(100);
        for (query, expected) in queries.into_iter().cycle().take(100) {
            browser.query = query.into();
            let start = Instant::now();
            let matches = std::hint::black_box(&browser).matching_samples();
            samples.push(start.elapsed());
            assert_eq!(matches.len(), expected, "{query}");
        }
        samples.sort_unstable();
        let p95 = samples[95 - 1];
        eprintln!(
            "10,000 indexed samples, 100 filters: p95={p95:?}, range={:?}–{:?}",
            samples[0], samples[99]
        );
        assert!(p95 <= Duration::from_millis(100));
    }

    #[test]
    fn restarted_browser_restores_matching_favorites_in_saved_order() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap().join("素材");
        fs::create_dir(&root).unwrap();
        let a = root.join("カフェ Cafe\u{301} A.wav");
        let b = root.join("カフェ Café B.wav");
        let untagged = root.join("カフェ Café C.wav");
        for path in [&a, &b, &untagged] {
            fs::write(path, []).unwrap();
        }

        let ctx = Context::default();
        let mut session = ProjectSession::new(ProjectDocument::new());
        let state = temp.path().join("ndms");
        let mut browser = BrowserState::default();
        browser.configure(Some(state.clone()));
        browser.approve_folder(&ctx, &root).unwrap();
        browser.preferences.favorites = vec![b.clone(), untagged, a.clone()];
        browser.preferences.favorites_only = true;
        browser
            .preferences
            .tags
            .insert(a.clone(), vec!["Drums".into()]);
        browser
            .preferences
            .tags
            .insert(b.clone(), vec!["ＤＲＵＭＳ".into()]);
        browser.pump(&ctx, &mut session, None, 0.0).unwrap();

        let mut reopened = BrowserState::default();
        reopened.configure(Some(state));
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            reopened.pump(&ctx, &mut session, None, 0.0).unwrap();
            if reopened.scans.is_empty() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out scanning saved folders"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        reopened.query = "カフェ CAFÉ drums".into();
        let paths: Vec<_> = reopened
            .matching_samples()
            .into_iter()
            .map(|entry| &entry.path)
            .collect();
        assert_eq!(paths, [&b, &a]);
    }

    #[test]
    fn relink_applies_only_to_the_session_that_requested_it() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("found.wav");
        let audio = Audio {
            sample_rate: 48_000,
            frames: vec![[0.5; 2]; 1234],
        };
        audio.write_wav(&path).unwrap();
        let info = ndms_project::PreparedAudioInfo::from_pcm(&audio, 2).unwrap();
        let reference = ndms_project::sample_reference(&info.digest);
        let mut manifest = ProjectDocument::new().manifest().clone();
        manifest["tracks"] = serde_json::json!([{"type":0,"audioClips":[{"sample":reference}]}]);
        let doc = ProjectDocument::new().with_manifest(manifest).unwrap();
        let mut session = ProjectSession::new(doc.clone());
        let ctx = Context::default();
        let mut browser = BrowserState::default();
        let finish = |browser: &mut BrowserState, session: &mut ProjectSession| {
            let start = Instant::now();
            while browser.relink.is_some() {
                assert!(start.elapsed() < Duration::from_secs(5));
                if browser.pump(&ctx, session, None, 0.)? {
                    return Ok::<_, String>(true);
                }
                std::thread::yield_now();
            }
            Ok(false)
        };
        browser.start_relink(&session, path.clone()).unwrap();
        assert!(finish(&mut browser, &mut session).unwrap());
        assert!(session.document().warnings().is_empty());
        session.undo(session.stamp()).unwrap();
        assert!(!session.document().warnings().is_empty());
        browser.start_relink(&session, path).unwrap();
        let mut replacement = ProjectSession::new(doc);
        assert!(finish(&mut browser, &mut replacement).is_err());
        assert!(!replacement.can_undo());
    }

    fn desktop_frame(
        ctx: &Context,
        desktop: &mut crate::Desktop,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1100.0, 650.0))),
                events,
                ..Default::default()
            },
            |ctx| {
                let mut actions = Vec::new();
                desktop.draw(ctx, &mut actions);
                for action in actions {
                    desktop.dispatch(action, ctx);
                }
            },
        )
    }

    fn label_position(output: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
        output.shapes.iter().find_map(|paint| match &paint.shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                Some(text.visual_bounding_rect().center())
            }
            _ => None,
        })
    }

    fn pointer_button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn click_label(ctx: &Context, desktop: &mut crate::Desktop, label: &str) {
        let output = desktop_frame(ctx, desktop, vec![]);
        let pos = label_position(&output, label).unwrap_or_else(|| panic!("Missing {label:?}"));
        desktop_frame(
            ctx,
            desktop,
            vec![egui::Event::PointerMoved(pos), pointer_button(pos, true)],
        );
        desktop_frame(ctx, desktop, vec![pointer_button(pos, false)]);
    }

    #[test]
    fn a_local_drop_uses_the_arrangement_lane_and_beat_under_the_pointer() {
        let temp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap().join("library");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("Other.wav"), []).unwrap();
        let source = root.join("パルス.wav");
        let audio = Audio {
            sample_rate: 48_000,
            frames: vec![[0.25, -0.25], [-0.125, 0.125], [0.0625, -0.0625]],
        };
        audio.write_wav(&source).unwrap();
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        let mut desktop = crate::Desktop::empty(None, Vec::new());
        desktop.browser_visible = true;
        desktop.show_mixer = false;
        desktop.show_inspector = false;
        desktop.browser.configure(Some(temp.path().join("ndms")));
        desktop.browser.approve_folder(&ctx, &root).unwrap();

        let mut workspace = crate::Workspace::new(ProjectDocument::new(), &ctx, false);
        workspace
            .session
            .apply(
                workspace.session.stamp(),
                &[
                    Command::CreateTrack {
                        kind: TrackKind::Audio,
                        name: "Selected lane".into(),
                    },
                    Command::CreateTrack {
                        kind: TrackKind::Audio,
                        name: "Drop lane".into(),
                    },
                ],
            )
            .unwrap();
        workspace.refresh();
        let selected = workspace.session.track_id(0).unwrap();
        let track = workspace.session.track_id(1).unwrap();
        workspace.arrangement.select(selected);
        let expected = workspace.session.stamp();
        desktop.workspace = Some(workspace);

        let deadline = Instant::now() + Duration::from_secs(5);
        while !desktop.browser.scans.is_empty() {
            desktop.poll_panels(&ctx);
            assert!(Instant::now() < deadline, "timed out scanning samples");
            std::thread::sleep(Duration::from_millis(1));
        }

        click_label(&ctx, &mut desktop, "Search files and tags");
        let output = desktop_frame(&ctx, &mut desktop, vec![egui::Event::Text("ﾊﾟﾙｽ".into())]);
        assert!(label_position(&output, "Other.wav").is_none());
        let row = label_position(&output, "パルス.wav").expect("Unicode search result");
        let lane = label_position(&output, "Drop lane").expect("destination lane");
        // The playhead is at beat zero and the default zoom is 28 points per beat.
        let origin = output
            .shapes
            .iter()
            .find_map(|paint| match &paint.shape {
                egui::Shape::LineSegment { points, stroke }
                    if stroke.color == theme::AMBER
                        && points[0].x == points[1].x
                        && (points[0].y..=points[1].y).contains(&lane.y) =>
                {
                    Some(points[0].x)
                }
                _ => None,
            })
            .expect("arrangement playhead");
        let drop = pos2(origin + 4.0 * 28.0, lane.y);
        desktop_frame(
            &ctx,
            &mut desktop,
            vec![egui::Event::PointerMoved(row), pointer_button(row, true)],
        );
        desktop_frame(
            &ctx,
            &mut desktop,
            vec![egui::Event::PointerMoved(row + vec2(20.0, 0.0))],
        );
        desktop_frame(&ctx, &mut desktop, vec![egui::Event::PointerMoved(drop)]);
        desktop_frame(&ctx, &mut desktop, vec![pointer_button(drop, false)]);

        let deadline = Instant::now() + Duration::from_secs(5);
        while desktop.workspace.as_ref().unwrap().session.stamp() == expected {
            desktop.poll_panels(&ctx);
            assert!(desktop.modal.is_none(), "arrangement drop failed");
            assert!(
                Instant::now() < deadline,
                "timed out importing the dropped sample"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let workspace = desktop.workspace.as_mut().unwrap();
        let session = &mut workspace.session;
        let current = session.stamp();
        assert_eq!(current.revision, expected.revision + 1);
        let path = temp.path().join("arrangement.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        assert!(
            reopened.manifest()["tracks"][0]["audioClips"]
                .as_array()
                .is_none_or(Vec::is_empty)
        );
        let clips = reopened.manifest()["tracks"][1]["audioClips"]
            .as_array()
            .unwrap();
        assert_eq!(clips.len(), 1);
        let clip = &clips[0];
        assert_eq!(clip["startBeat"], 4.0);
        assert_eq!(clip["name"], "パルス");
        let sample = reopened
            .resolve_sample(clip["sample"].as_str().unwrap())
            .unwrap();
        let saved = Audio::read(&sample).unwrap();
        assert_eq!(saved.sample_rate, audio.sample_rate);
        assert_eq!(saved.frames, audio.frames);

        desktop.browser.request_insert(source, expected, track, 7.0);
        assert!(
            desktop
                .browser
                .pump(&ctx, session, Some(selected), 0.0)
                .unwrap_err()
                .contains("changed before import")
        );
        assert_eq!(session.stamp(), current);
        let mut restarted = BrowserState::default();
        restarted.configure(Some(temp.path().join("ndms")));
        assert_eq!(
            restarted.preferences.recent,
            desktop.browser.preferences.recent
        );
        assert_eq!(restarted.preferences.recent.len(), 1);
        assert_eq!(
            restarted.preferences.recent[0].file_name().unwrap(),
            "パルス.wav"
        );
        session.undo(current).unwrap();
        assert!(
            session.document().manifest()["tracks"][1]["audioClips"]
                .as_array()
                .is_none_or(Vec::is_empty)
        );
    }

    #[test]
    fn preset_audition_leaves_the_open_song_and_its_undo_and_redo_unchanged() {
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        let temp = tempfile::tempdir().unwrap();
        let mut source = ProjectSession::new(ProjectDocument::new());
        source
            .apply(
                source.stamp(),
                &[Command::CreateTrack {
                    kind: TrackKind::Audio,
                    name: "Song track".into(),
                }],
            )
            .unwrap();
        let path = temp.path().join("song.nota");
        ndms_storage::save_as(source.document(), &path).unwrap();
        let document = ProjectDocument::open(&path).unwrap();
        let initial = document.manifest().clone();
        let mut workspace = crate::Workspace::new(document, &ctx, false);
        let session = &mut workspace.session;
        let track = session.track_id(0).unwrap();
        session
            .apply(session.stamp(), &[Command::SetVolume { track, value: 0.3 }])
            .unwrap();
        session
            .apply(session.stamp(), &[Command::SetVolume { track, value: 0.8 }])
            .unwrap();
        let next = session.document().manifest().clone();
        session.undo(session.stamp()).unwrap();
        session.mark_saved();
        let expected = session.document().manifest().clone();
        let stamp = session.stamp();
        workspace.refresh();
        let mut desktop = crate::Desktop::empty(None, Vec::new());
        desktop.workspace = Some(workspace);
        desktop.browser_visible = true;
        desktop.show_mixer = false;
        desktop.show_inspector = false;
        let instrument = ndms_instruments::parameter_values(0, None).unwrap();
        let effect: Vec<_> = ndms_effects::builtin_parameters(4)
            .unwrap()
            .iter()
            .map(|parameter| parameter.default)
            .collect();
        desktop.browser.preferences.presets = serde_json::from_value(serde_json::json!([
            {"name": "Preview synth", "family": "Instrument", "kind": 0, "params": instrument},
            {"name": "Preview utility", "family": "Audio", "kind": 4, "params": effect},
        ]))
        .unwrap();

        click_label(&ctx, &mut desktop, "Presets");
        for label in [
            "Preview synth  ·  Instrument",
            "Preview utility  ·  Audio effect",
        ] {
            click_label(&ctx, &mut desktop, label);
            click_label(&ctx, &mut desktop, "Audition preset");
            let session = &mut desktop.workspace.as_mut().unwrap().session;
            let mut block = None;
            let deadline = Instant::now() + Duration::from_secs(5);
            while block.is_none() {
                let changed = desktop
                    .browser
                    .pump_with_audition(&ctx, session, Some(track), 0.0, |audition, _| {
                        block = audition.render_prepared()?;
                        Ok(block.is_none())
                    })
                    .unwrap();
                assert!(!changed);
                assert_eq!(session.stamp(), stamp);
                assert_eq!(*session.document().manifest(), expected);
                assert!(!session.is_dirty());
                assert!(session.can_undo() && session.can_redo());
                assert!(
                    Instant::now() < deadline,
                    "preset \"{label}\" did not reach the synthetic endpoint"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            let pcm = block.unwrap();
            assert!(pcm.frames.iter().flatten().all(|sample| sample.is_finite()));
            assert!(
                pcm.frames
                    .iter()
                    .flatten()
                    .any(|sample| sample.abs() > 0.001)
            );
        }
        let session = &mut desktop.workspace.as_mut().unwrap().session;
        session.undo(session.stamp()).unwrap();
        assert_eq!(*session.document().manifest(), initial);
        assert!(!session.can_undo());
        session.redo(session.stamp()).unwrap();
        assert_eq!(*session.document().manifest(), expected);
        session.redo(session.stamp()).unwrap();
        assert_eq!(*session.document().manifest(), next);
        assert!(!session.can_redo());
        assert_eq!(*ProjectDocument::open(&path).unwrap().manifest(), initial);
    }
}
