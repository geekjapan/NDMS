// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota SampleIndex and SampleFilter, Copyright (c) 2026 Nota DAW Team and contributors.

mod sharing;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, SystemTime};

use eframe::egui::{self, Context, Ui};
use ndms_analysis::{Cancellation, Candidate, Job, Timbre};
use ndms_import::{SampleFacts, SampleKey, SampleKeyMode, SampleKind, SampleSummary};
use ndms_project::ProjectKey;
use serde::{Deserialize, Serialize};

use super::{Entry, theme};

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
pub(super) struct Signature {
    length: u64,
    modified: SystemTime,
    #[cfg(any(unix, windows))]
    #[serde(default)]
    identity: (u64, u64),
    #[cfg(unix)]
    #[serde(default)]
    changed: (i64, i64),
}

pub(super) fn signature(path: &Path) -> Option<Signature> {
    if fs::canonicalize(path).ok()? != path {
        return None;
    }
    let info = fs::symlink_metadata(path).ok()?;
    if !info.is_file() {
        return None;
    }
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    Some(Signature {
        length: info.len(),
        modified: info.modified().ok()?,
        #[cfg(unix)]
        identity: (info.dev(), info.ino()),
        #[cfg(windows)]
        identity: ndms_project::windows_files::file_identity(&File::open(path).ok()?).ok()?,
        #[cfg(unix)]
        changed: (info.ctime(), info.ctime_nsec()),
    })
}

#[derive(Deserialize, Serialize)]
struct Record {
    signature: Signature,
    duration: f64,
    bpm: f64,
    key: (i32, i32, f32),
    tail_ratio: f32,
    timbre: [f32; 16],
}

#[derive(Clone, Copy)]
struct Indexed {
    duration: f64,
    signature: Signature,
    facts: SampleFacts,
    timbre: Timbre,
}

impl Record {
    fn read(path: &Path, before: Signature, cancel: &Cancellation) -> Option<Self> {
        let (stats, audio) = ndms_import::inspect_sample(path, || cancel.is_cancelled()).ok()?;
        let mut job = Job {
            cancellation: cancel,
            progress: &mut |_| {},
        };
        let timbre = ndms_analysis::timbre(&audio, &mut job).ok()?;
        (signature(path)? == before).then_some(Self {
            signature: before,
            duration: stats.duration,
            bpm: stats.bpm,
            key: stats.key,
            tail_ratio: stats.tail_ratio,
            timbre: *timbre.values(),
        })
    }

    fn indexed(&self, path: &Path) -> Option<Indexed> {
        let stats = SampleSummary {
            duration: self.duration,
            bpm: self.bpm,
            key: self.key,
            tail_ratio: self.tail_ratio,
        };
        Some(Indexed {
            duration: self.duration,
            signature: self.signature,
            facts: stats.classify(path),
            timbre: Timbre::from_values(self.timbre).ok()?,
        })
    }
}

type Records = BTreeMap<PathBuf, Record>;

fn load(path: &Path) -> Option<Records> {
    let file = File::open(path).ok()?;
    serde_json::from_reader(BufReader::new(file.take(128 * 1024 * 1024))).ok()
}

fn save(path: &Path, records: &Records, cancel: &Cancellation) -> std::io::Result<()> {
    let parent = path.parent().expect("index directory");
    fs::create_dir_all(parent)?;
    let temp = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut writer = BufWriter::new(temp.as_file());
        serde_json::to_writer(&mut writer, records)?;
        writer.flush()?;
    }
    if !cancel.is_cancelled() {
        temp.persist(path).map_err(|error| error.error)?;
    }
    Ok(())
}

enum Update {
    File(PathBuf, Option<Indexed>),
    Finished(bool),
}

fn index(
    paths: Vec<PathBuf>,
    priority: Vec<PathBuf>,
    requests: mpsc::Receiver<PathBuf>,
    cache: Option<&Path>,
    cancel: &Cancellation,
    send: mpsc::SyncSender<Update>,
) {
    let mut old = cache.and_then(load).unwrap_or_default();
    let mut records = Records::new();
    let mut changed = old.len() != paths.len();
    let order = |path: PathBuf| {
        let rank = priority
            .iter()
            .position(|root| path.starts_with(root))
            .unwrap_or(priority.len());
        (rank, path.to_string_lossy().to_lowercase(), path)
    };
    let mut pending = BTreeSet::new();
    // Publish cached facts before decoding new files. A cache entry alone grants no access.
    for path in paths {
        if cancel.is_cancelled() {
            return;
        }
        let cached = old.remove(&path).filter(|r| {
            r.duration > 0.
                && r.bpm >= 0.
                && (0.0..=4.0).contains(&r.tail_ratio)
                && Some(r.signature) == signature(&path)
        });
        if let Some(record) = cached
            && let Some(item) = record.indexed(&path)
        {
            records.insert(path.clone(), record);
            if send.send(Update::File(path, Some(item))).is_err() {
                return;
            }
        } else {
            changed = true;
            pending.insert(order(path));
        }
    }
    drop(old);
    while !pending.is_empty() {
        if cancel.is_cancelled() {
            return;
        }
        // Requests can only reorder this scan, never add files to it.
        let next = requests
            .try_iter()
            .find_map(|path| pending.take(&order(path)));
        let (_, _, path) = next
            .or_else(|| pending.pop_first())
            .expect("pending sample");
        let result = signature(&path).and_then(|current| {
            let record = Record::read(&path, current, cancel)?;
            let result = record.indexed(&path)?;
            if path.to_str().is_some() {
                records.insert(path.clone(), record);
            }
            Some(result)
        });
        if send.send(Update::File(path, result)).is_err() {
            return;
        }
    }
    let saved = !changed || cache.is_none_or(|path| save(path, &records, cancel).is_ok());
    let _ = send.send(Update::Finished(saved));
}

struct Worker {
    prioritize: mpsc::SyncSender<PathBuf>,
    cancel: Arc<Cancellation>,
    receive: mpsc::Receiver<Update>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[derive(Default)]
pub(super) struct Index {
    entries: BTreeMap<PathBuf, Indexed>,
    worker: Option<Worker>,
    refresh: bool,
    priority: Vec<PathBuf>,
    skipped: BTreeSet<PathBuf>,
    sharing: sharing::Sharing,
    total: usize,
    error: Option<&'static str>,
    filter: Filter,
    similar: Option<(PathBuf, Vec<PathBuf>)>,
}

impl Index {
    pub(super) fn theme_preview(&self) -> Self {
        Self {
            entries: self.entries.clone(),
            filter: self.filter,
            similar: self.similar.clone(),
            skipped: self.skipped.clone(),
            error: self.error,
            ..Self::default()
        }
    }

    pub(super) fn prioritize(&mut self, added: Vec<PathBuf>) {
        for path in added {
            self.priority.retain(|old| old != &path);
            self.priority.insert(0, path);
        }
    }

    pub(super) fn reset(&mut self) {
        self.worker = None;
        self.refresh = true;
        self.entries.clear();
        self.similar = None;
        self.error = None;
        self.skipped.clear();
        self.sharing.invalidate();
    }

    pub(super) fn pump(&mut self, ctx: &Context, library: &[Entry], state: Option<&Path>) {
        if std::mem::take(&mut self.refresh) {
            let paths: Vec<_> = library
                .iter()
                .filter(|e| super::supported(&e.path))
                .map(|e| e.path.clone())
                .collect();
            self.total = paths.len();
            let priority = std::mem::take(&mut self.priority);
            let (prioritize, requests) = mpsc::sync_channel(16);
            let cache = state.map(|root| root.join("sample-index-v1.json"));
            let (send, receive) = mpsc::sync_channel(128);
            let cancel = Arc::new(Cancellation::default());
            let token = cancel.clone();
            match std::thread::Builder::new()
                .name("sample-index".into())
                .spawn(move || index(paths, priority, requests, cache.as_deref(), &token, send))
            {
                Ok(_) => {
                    self.worker = Some(Worker {
                        cancel,
                        receive,
                        prioritize,
                    })
                }
                Err(_) => self.error = Some("Could not start sample analysis."),
            }
        }
        let Some(worker) = &self.worker else { return };
        for _ in 0..256 {
            match worker.receive.try_recv() {
                Ok(Update::File(path, result)) => {
                    self.sharing.completed(&path, result);
                    if let Some(item) = result {
                        self.entries.insert(path, item);
                    } else {
                        self.skipped.insert(path);
                    }
                }
                Ok(Update::Finished(saved)) => {
                    if let Some((path, _)) = self.similar.take() {
                        self.find_similar(path);
                    }
                    if !saved {
                        self.error = Some("Sample index could not be saved.");
                    }
                    self.sharing.finish();
                    self.worker = None;
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.sharing.finish();
                    self.worker = None;
                    self.error = Some("Sample analysis stopped.");
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        ctx.request_repaint_after(Duration::from_millis(30));
    }

    pub(super) fn status(&self, ui: &mut Ui) {
        if let Some(error) = self.error {
            ui.label(theme::secondary(error).color(theme::WARNING));
        }
        if self.worker.is_some() {
            ui.label(theme::secondary(format!(
                "Analysing samples… {}/{}",
                self.entries.len() + self.skipped.len(),
                self.total
            )));
        } else if !self.skipped.is_empty() {
            ui.label(theme::secondary(format!(
                "{} samples could not be analysed",
                self.skipped.len()
            )));
        }
    }

    pub(super) fn facts(&self, path: &Path) -> Option<SampleFacts> {
        self.entries.get(path).map(|e| e.facts)
    }

    pub(super) fn analysing(&self) -> bool {
        self.worker.is_some()
    }

    pub(super) fn clear_filters(&mut self) {
        self.filter = Filter::default();
        self.similar = None;
    }

    pub(super) fn reveal(&mut self, file: Option<&Path>) {
        self.similar = None;
        if file.is_some_and(|file| !self.accepts(file)) {
            self.filter = Filter::default();
        }
    }

    pub(super) fn filtered(&self) -> bool {
        self.filter != Filter::default() || self.similar.is_some()
    }

    pub(super) fn accepts(&self, path: &Path) -> bool {
        self.filter == Filter::default()
            || self
                .facts(path)
                .is_some_and(|facts| self.filter.matches(facts))
    }

    pub(super) fn similar(&self) -> Option<&[PathBuf]> {
        self.similar.as_ref().map(|(_, paths)| paths.as_slice())
    }

    pub(super) fn find_similar(&mut self, path: PathBuf) {
        let Some(reference) = self.entries.get(&path) else {
            return;
        };
        let Some(id) = path.to_str() else { return };
        let kind = match reference.facts.kind {
            SampleKind::Loop => ndms_analysis::SampleKind::Loop,
            SampleKind::OneShot => ndms_analysis::SampleKind::OneShot,
            SampleKind::Unknown => ndms_analysis::SampleKind::Unknown,
        };
        let candidates = self
            .entries
            .iter()
            .filter(|(_, item)| item.facts.kind == reference.facts.kind)
            .filter_map(|(p, item)| {
                Some(Candidate {
                    id: p.to_str()?,
                    kind,
                    timbre: item.timbre,
                })
            })
            .collect::<Vec<_>>();
        let mut job = Job {
            cancellation: &Cancellation::default(),
            progress: &mut |_| {},
        };
        let anchor = Candidate {
            id,
            kind,
            timbre: reference.timbre,
        };
        if let Ok(matches) = ndms_analysis::rank_similar(anchor, &candidates, 50, &mut job) {
            self.similar = Some((
                path,
                matches.into_iter().map(|m| PathBuf::from(m.id)).collect(),
            ));
        }
    }

    pub(super) fn similar_control(&mut self, ui: &mut Ui) -> bool {
        if let Some((path, _)) = &self.similar
            && ui
                .small_button(format!("Similar to {}  ×", super::navigation::name(path)))
                .clicked()
        {
            self.similar = None;
            return true;
        }
        false
    }

    pub(super) fn controls(
        &mut self,
        ui: &mut Ui,
        document: &ndms_project::ProjectDocument,
        beat: f64,
    ) -> bool {
        let before = self.filter;
        let filter = &mut self.filter;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 2.;
            ui.spacing_mut().button_padding.x = 3.;
            for (kind, label) in [
                (SampleKind::Loop, "Loops"),
                (SampleKind::OneShot, "One-shots"),
            ] {
                let on = filter.kind == Some(kind);
                if ui.selectable_label(on, label).clicked() {
                    filter.kind = (!on).then_some(kind);
                }
            }
            ui.menu_button(filter.caption(), |ui| {
                for (label, bound) in [("Min BPM", &mut filter.min), ("Max BPM", &mut filter.max)] {
                    ui.horizontal(|ui| {
                        ui.label(label);
                        ui.add(
                            egui::DragValue::new(bound)
                                .range(0.0..=999.0)
                                .speed(0.1)
                                .max_decimals(1),
                        );
                    });
                }
                if let Ok(tempo) = ndms_transport::TempoMap::from_manifest(document.manifest())
                    && ui.button("Project tempo ±5%").clicked()
                {
                    let bpm = tempo.bpm_at(beat.max(0.));
                    filter.min = bpm * 0.95;
                    filter.max = bpm * 1.05;
                    ui.close();
                }
                if ui.button("Any tempo").clicked() {
                    filter.min = 0.;
                    filter.max = 0.;
                    ui.close();
                }
            });
            ui.menu_button(
                filter
                    .key
                    .map_or_else(|| "Key".to_string(), |k| k.to_string()),
                |ui| {
                    if let Some(key) = document.project_key()
                        && ui
                            .button(format!("Project key · {}", key.short()))
                            .clicked()
                    {
                        filter.key = Some(project_key(key));
                        ui.close();
                    }
                    if ui.button("Any key").clicked() {
                        filter.key = None;
                        ui.close();
                    }
                    egui::Grid::new("sample-keys")
                        .num_columns(6)
                        .show(ui, |ui| {
                            for mode in [SampleKeyMode::Major, SampleKeyMode::Minor] {
                                for tonic in 0..12 {
                                    let key = SampleKey { tonic, mode };
                                    if ui
                                        .selectable_value(
                                            &mut filter.key,
                                            Some(key),
                                            key.to_string(),
                                        )
                                        .clicked()
                                    {
                                        ui.close();
                                    }
                                    if tonic % 6 == 5 {
                                        ui.end_row();
                                    }
                                }
                            }
                        });
                },
            );
        });
        before != self.filter
    }
}

fn project_key(key: ProjectKey) -> SampleKey {
    SampleKey {
        tonic: key.tonic(),
        mode: if key.is_minor() {
            SampleKeyMode::Minor
        } else {
            SampleKeyMode::Major
        },
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Filter {
    kind: Option<SampleKind>,
    min: f64,
    max: f64,
    key: Option<SampleKey>,
}

fn bpm(value: f64) -> f64 {
    (value * 10.).round_ties_even() / 10.
}

impl Filter {
    fn matches(self, facts: SampleFacts) -> bool {
        if self.kind.is_some_and(|kind| kind != facts.kind) {
            return false;
        }
        if self.min > 0. || self.max > 0. {
            let tempo = bpm(facts.bpm);
            if tempo <= 0. || tempo < self.min - 0.05 || self.max > 0. && tempo > self.max + 0.05 {
                return false;
            }
        }
        self.key.is_none_or(|target| {
            facts.key.is_some_and(|source| {
                if source.mode == SampleKeyMode::Note {
                    return target.tonic == source.tonic;
                }
                let major = |k: SampleKey| {
                    if k.mode == SampleKeyMode::Minor {
                        (k.tonic + 3) % 12
                    } else {
                        k.tonic
                    }
                };
                major(target) == major(source)
            })
        })
    }

    fn caption(self) -> String {
        match (self.min > 0., self.max > 0.) {
            (true, true) => format!("{}–{}", bpm(self.min), bpm(self.max)),
            (true, false) => format!("≥ {}", bpm(self.min)),
            (false, true) => format!("≤ {}", bpm(self.max)),
            _ => "BPM".into(),
        }
    }
}

pub(super) fn caption(facts: SampleFacts) -> String {
    match (facts.bpm > 0., facts.key) {
        (true, Some(k)) => format!("{} · {k}", bpm(facts.bpm)),
        (true, None) => bpm(facts.bpm).to_string(),
        (false, Some(k)) => k.to_string(),
        _ => String::new(),
    }
}
#[cfg(test)]
mod tests {
    use super::super::BrowserState;
    use super::*;
    use ndms_media::Audio;
    use ndms_project::ProjectDocument;
    use ndms_session::ProjectSession;
    use std::time::Instant;

    pub(super) fn write(path: &Path, samples: usize, phase: f32) {
        Audio {
            sample_rate: 48_000,
            frames: (0..samples)
                .map(|i| [(i as f32 * phase).sin() * 0.1; 2])
                .collect(),
        }
        .write_wav(path)
        .unwrap();
    }

    pub(super) fn finish(browser: &mut BrowserState, ctx: &Context) {
        let mut session = ProjectSession::new(ProjectDocument::new());
        let limit = Instant::now() + Duration::from_secs(15);
        loop {
            assert!(!browser.pump(ctx, &mut session, None, 0.).unwrap());
            if browser.scans.is_empty() && !browser.index.refresh && browser.index.worker.is_none()
            {
                break;
            }
            assert!(Instant::now() < limit, "index timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(browser.index.error, None);
    }

    #[test]
    fn f1781_path_shortcut_reveals_the_indexed_file_with_similar_and_filters_active() {
        use super::super::{files_focus, navigation::Mode};
        use egui::{Event, Key, Modifiers, Pos2, RawInput, Rect, Shape, vec2};

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let folder = root.join("素材 Pack");
        let target = folder.join("素材 Beat.mid");
        let anchor = root.join("Loop_120_Am.wav");
        let session = ProjectSession::new(ProjectDocument::new());
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        let mut browser = BrowserState::default();
        browser.preferences.sample_player.auto = false;
        browser.preferences.roots.push(root.clone());
        browser.library = vec![
            Entry::new(anchor.clone(), String::new()),
            Entry::new(target.clone(), String::new()),
        ];
        browser
            .scanned_directories
            .insert(root.clone(), vec![folder.clone()]);
        browser.rebuild_files();
        browser.files.change_mode(Mode::Browse, Some(root.clone()));
        browser.index.similar = Some((anchor.clone(), vec![]));
        browser.index.filter.kind = Some(SampleKind::Loop);
        browser.query = "exclude the phrase".into();
        browser.selected = Some(anchor.clone());
        browser.files.cursor = Some(anchor.clone());
        browser.files.focus_list = true;
        let draw = |browser: &mut BrowserState, events, modifiers| {
            ctx.run(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(520., 600.))),
                    events,
                    modifiers,
                    ..Default::default()
                },
                |ctx| {
                    browser.handle_shortcuts(ctx, &crate::settings::Preferences::default());
                    egui::CentralPanel::default().show(ctx, |ui| {
                        browser.show_files(ui, &session, None, 0.);
                    });
                },
            )
        };
        let key = |key, modifiers| Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        let frame = draw(&mut browser, vec![], Modifiers::NONE);
        assert!(
            frame.shapes.iter().any(|paint| matches!(
                &paint.shape,
                Shape::Text(text) if text.galley.text().contains("Similar to Loop_120_Am.wav")
            )),
            "Browse needs a way to close the similarity results"
        );
        assert!(browser.files_have_focus(&ctx));
        draw(
            &mut browser,
            vec![key(Key::L, Modifiers::COMMAND)],
            Modifiers::COMMAND,
        );
        assert!(browser.files.edit_path.is_some());
        draw(
            &mut browser,
            vec![Event::Paste(
                root.join("not indexed.mid").display().to_string(),
            )],
            Modifiers::NONE,
        );
        draw(
            &mut browser,
            vec![key(Key::Enter, Modifiers::NONE)],
            Modifiers::NONE,
        );
        assert!(browser.files.edit_path.is_some());
        assert_eq!(browser.files.location.as_ref(), Some(&root));
        assert_eq!(browser.selected.as_ref(), Some(&anchor));
        assert!(browser.files.back.is_empty());
        assert_eq!(browser.query, "exclude the phrase");
        assert_eq!(browser.index.similar(), Some(&[][..]));
        assert_eq!(browser.index.filter.kind, Some(SampleKind::Loop));
        assert!(!ctx.memory(|memory| memory.has_focus(files_focus())));

        draw(
            &mut browser,
            vec![key(Key::A, Modifiers::COMMAND)],
            Modifiers::COMMAND,
        );
        draw(
            &mut browser,
            vec![Event::Paste(folder.display().to_string())],
            Modifiers::NONE,
        );
        draw(
            &mut browser,
            vec![key(Key::Enter, Modifiers::NONE)],
            Modifiers::NONE,
        );
        assert!(browser.files.edit_path.is_none());
        assert_eq!(browser.files.location.as_ref(), Some(&folder));
        assert_eq!(browser.query, "exclude the phrase");
        assert!(browser.index.similar().is_none());
        assert_eq!(browser.index.filter.kind, Some(SampleKind::Loop));
        assert!(browser.files_have_focus(&ctx));

        draw(
            &mut browser,
            vec![key(Key::L, Modifiers::COMMAND)],
            Modifiers::COMMAND,
        );
        draw(
            &mut browser,
            vec![Event::Paste(target.display().to_string())],
            Modifiers::NONE,
        );
        let output = draw(
            &mut browser,
            vec![key(Key::Enter, Modifiers::NONE)],
            Modifiers::NONE,
        );
        assert!(
            output.shapes.iter().any(|paint| matches!(
                &paint.shape,
                Shape::Text(text) if text.galley.text() == "素材 Beat.mid"
            )),
            "path commit must reveal the requested row"
        );
        assert_eq!(browser.selected.as_ref(), Some(&target));
        assert_eq!(browser.files.cursor.as_ref(), Some(&target));
        assert_eq!(browser.files.location.as_ref(), Some(&folder));
        assert_eq!(browser.files.back.back(), Some(&Some(root)));
        assert!(browser.files.edit_path.is_none());
        assert!(browser.query.is_empty());
        assert!(!browser.index.filtered());
        assert!(browser.files_have_focus(&ctx));

        browser.index.similar = Some((anchor.clone(), vec![]));
        draw(
            &mut browser,
            vec![key(Key::ArrowUp, Modifiers::COMMAND)],
            Modifiers::COMMAND,
        );
        assert_eq!(browser.files.location.as_deref(), anchor.parent());
        assert!(browser.index.similar().is_none());
    }

    #[test]
    fn smart_sample_search_uses_name_relative_keys_same_kind_and_persistent_results() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let pack = root.join("Pack");
        fs::create_dir(&pack).unwrap();
        let anchor = pack.join("Loop_120_Am.wav");
        let next = pack.join("Loop_120_C.wav");
        let hit = pack.join("Hit_C.wav");
        write(&anchor, 96_000, 0.08);
        write(&next, 96_000, 0.08);
        write(&hit, 480, 0.08);
        let ctx = Context::default();
        let mut b = BrowserState::default();
        b.configure(Some(root.clone()));
        b.set_pack_roots(&ctx, vec![pack.clone()]);
        finish(&mut b, &ctx);
        assert_eq!(b.index.entries.len(), 3);
        let cache = root.join("browser/sample-index-v1.json");
        let mut records = load(&cache).unwrap();
        assert_eq!(records.len(), 3);
        assert_eq!(caption(b.index.facts(&anchor).unwrap()), "120 · Am");
        b.index.filter = Filter {
            kind: Some(SampleKind::Loop),
            min: 119.95,
            max: 120.,
            key: Some(project_key(ProjectKey::parse("C").unwrap())),
        };
        assert_eq!(b.matching_samples().len(), 2);
        b.index.filter.key = Some(project_key(ProjectKey::parse("Cm").unwrap()));
        assert!(b.matching_samples().is_empty());
        b.index.filter = Filter::default();
        b.index.find_similar(anchor.clone());
        assert_eq!(b.index.similar().unwrap(), std::slice::from_ref(&next));
        assert_eq!(b.matching_samples()[0].path, next);
        b.index.filter.kind = Some(SampleKind::Loop);
        b.index.reveal(Some(&next));
        assert!(b.index.similar().is_none());
        assert_eq!(b.index.filter.kind, Some(SampleKind::Loop));
        // A distinctive cached fingerprint must survive a restart without re-analysis.
        records.get_mut(&anchor).unwrap().timbre = [0.625; 16];
        save(&cache, &records, &Cancellation::default()).unwrap();
        let mut other = BrowserState::default();
        other.configure(Some(root));
        other.set_pack_roots(&ctx, vec![pack]);
        finish(&mut other, &ctx);
        assert_eq!(other.index.entries[&anchor].timbre.values(), &[0.625; 16]);
        let replacement = anchor.with_extension("new");
        write(&replacement, 48_000, 0.12);
        fs::rename(replacement, &anchor).unwrap();
        other.requests.push(super::super::Request::Refresh);
        finish(&mut other, &ctx);
        assert_eq!(load(&cache).unwrap()[&anchor].duration, 1.);
        assert_ne!(other.index.entries[&anchor].timbre.values(), &[0.625; 16]);
        other.set_pack_roots(&ctx, vec![]);
        finish(&mut other, &ctx);
        assert!(other.index.entries.is_empty() && load(&cache).unwrap().is_empty());
    }

    #[test]
    fn f2267_replacing_a_sample_with_matching_length_and_time_expires_its_cached_timbre() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let file = root.join("Hit.wav");
        let replacement = root.join("new.wav");
        write(&file, 4_800, 0.03);
        let before = fs::metadata(&file).unwrap();
        let ctx = Context::default();
        let mut browser = BrowserState::default();
        browser.configure(Some(root.join("state")));
        browser.approve_folder(&ctx, &root).unwrap();
        finish(&mut browser, &ctx);
        let old = browser.index.entries[&file].timbre;
        write(&replacement, 4_800, 0.25);
        File::options()
            .write(true)
            .open(&replacement)
            .unwrap()
            .set_modified(before.modified().unwrap())
            .unwrap();
        fs::rename(replacement, &file).unwrap();
        let after = fs::metadata(&file).unwrap();
        assert_eq!(before.len(), after.len());
        assert_eq!(before.modified().unwrap(), after.modified().unwrap());
        browser.requests.push(super::super::Request::Refresh);
        finish(&mut browser, &ctx);
        assert_ne!(browser.index.entries[&file].timbre, old);
    }

    #[test]
    fn index_ignores_corrupt_cache_and_revoked_results_and_never_reads_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let file = root.join("oneshot_C.wav");
        write(&file, 4_800, 0.03);
        let cache = root.join("sample-index-v1.json");
        fs::write(&cache, b"partial").unwrap();
        let missing = root.join("missing.wav");
        let entries = vec![
            Entry::new(file.clone(), String::new()),
            Entry::new(missing, String::new()),
        ];
        #[cfg(unix)]
        let entries = {
            let mut entries = entries;
            let link = root.join("redirect.wav");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            entries.push(Entry::new(link, String::new()));
            entries
        };
        let mut idx = Index::default();
        let ctx = Context::default();
        idx.reset();
        idx.pump(&ctx, &entries, Some(&root));
        idx.reset();
        idx.pump(&ctx, &entries, Some(&root));
        let limit = Instant::now() + Duration::from_secs(5);
        while idx.worker.is_some() {
            idx.pump(&ctx, &entries, Some(&root));
            assert!(Instant::now() < limit);
            std::thread::yield_now();
        }
        assert_eq!(idx.skipped.len(), entries.len() - 1);
        assert_eq!(idx.entries.keys().collect::<Vec<_>>(), vec![&file]);
        assert_eq!(load(&cache).unwrap().len(), 1);
        idx.reset();
        assert!(idx.facts(&file).is_none());
    }

    #[test]
    fn filter_bounds_match_displayed_tenths_and_notes_do_not_match_relative_keys() {
        let mut facts =
            SampleFacts::classify(Path::new("Loop_128_Am.wav"), 1.875, 0., 0.5, (-1, -1, 0.));
        facts.bpm = 127.96;
        let filter = Filter {
            min: 120.,
            max: 128.,
            key: Some(project_key(ProjectKey::parse("C").unwrap())),
            ..Default::default()
        };
        assert_eq!(caption(facts), "128 · Am");
        assert!(filter.matches(facts));
        facts.bpm = 128.06;
        assert!(!filter.matches(facts));
        facts.bpm = 120.;
        facts.key.as_mut().unwrap().mode = SampleKeyMode::Note;
        assert!(!filter.matches(facts));
        facts.key.as_mut().unwrap().tonic = 0;
        assert!(filter.matches(facts));
    }
}

#[cfg(test)]
mod mcp_tests;
