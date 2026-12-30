// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota SampleIndex and SampleFilter, Copyright (c) 2026 Nota DAW Team and contributors.

mod sharing;
pub(crate) use sharing::SharedFile;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use eframe::egui::{self, Context, Ui};
use ndms_analysis::{Cancellation, Candidate, Job, Timbre};
use ndms_import::{SampleFacts, SampleKey, SampleKeyMode, SampleKind, SampleSummary};
use ndms_project::ProjectKey;
use serde::{Deserialize, Serialize};

use super::{Entry, Translation, theme};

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
    describe(&fs::symlink_metadata(path).ok()?, || File::open(path))
}

fn signature_of(file: &File) -> Option<Signature> {
    describe(&file.metadata().ok()?, || file.try_clone())
}

#[cfg_attr(not(windows), allow(unused_variables))]
fn describe(
    info: &fs::Metadata,
    open: impl FnOnce() -> std::io::Result<File>,
) -> Option<Signature> {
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
        identity: ndms_project::windows_files::file_identity(&open().ok()?).ok()?,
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

    /// This version of the file cannot be read, so later scans leave it alone.
    fn failed(signature: Signature) -> Self {
        Self {
            signature,
            duration: 0.0,
            bpm: 0.0,
            key: (-1, 0, 0.0),
            tail_ratio: 0.0,
            timbre: [0.0; 16],
        }
    }

    fn unreadable(&self) -> bool {
        self.duration == 0.0
    }

    fn indexed(&self, path: &Path, root: Option<&Path>) -> Option<Indexed> {
        let valid =
            self.duration > 0.0 && self.bpm >= 0.0 && (0.0..=4.0).contains(&self.tail_ratio);
        if !valid {
            return None;
        }
        let stats = SampleSummary {
            duration: self.duration,
            bpm: self.bpm,
            key: self.key,
            tail_ratio: self.tail_ratio,
        };
        Some(Indexed {
            duration: self.duration,
            signature: self.signature,
            facts: SampleFacts::classify_in(path, root, stats),
            timbre: Timbre::from_values(self.timbre).ok()?,
        })
    }
}

type Records = BTreeMap<PathBuf, Record>;

fn load(path: &Path) -> Option<Records> {
    let file = File::open(path).ok()?;
    serde_json::from_reader(BufReader::new(file.take(128 * 1024 * 1024))).ok()
}

fn save(path: &Path, records: &Records) -> std::io::Result<()> {
    let parent = path.parent().expect("index directory");
    fs::create_dir_all(parent)?;
    let temp = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut writer = BufWriter::new(temp.as_file());
        serde_json::to_writer(&mut writer, records)?;
        writer.flush()?;
    }
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

/// A save writes every record, so a large library saves less often (SampleLibraryIndex.cs 40-47).
fn save_interval(records: usize) -> Duration {
    Duration::from_secs_f64((records as f64 / 2000.0).max(5.0))
}

/// How many files the scan reads at the same time (SampleLibraryIndex.cs 249).
fn readers() -> usize {
    std::thread::available_parallelism().map_or(1, |cores| (cores.get() / 2).clamp(1, 4))
}

/// Playback and the window go first (BackgroundIo.cs, SampleLibraryIndex.cs 151). On Linux the
/// disk priority follows this one. macOS keeps the usual priority, as .NET does there.
fn yield_to_playback() {
    #[cfg(target_os = "linux")]
    let _ = rustix::process::setpriority_process(None, 19);
    #[cfg(windows)]
    // SAFETY: the pseudo handle of the calling thread is always valid.
    unsafe {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
}

enum Update {
    File(PathBuf, Option<Indexed>),
    Finished(bool),
}

struct Queue {
    pending: BTreeSet<(usize, String, PathBuf)>,
    requests: mpsc::Receiver<PathBuf>,
}

struct Results {
    records: Records,
    saved: Instant,
}

struct Plan {
    paths: Vec<PathBuf>,
    priority: Vec<PathBuf>,
    requests: mpsc::Receiver<PathBuf>,
    readers: usize,
}

/// Cancelling ends the scan early. What it has read stays in the cache.
fn index(
    plan: Plan,
    roots: &[PathBuf],
    cache: Option<&Path>,
    cancel: &Cancellation,
    send: mpsc::SyncSender<Update>,
) {
    yield_to_playback();
    let mut old = cache.and_then(load).unwrap_or_default();
    let mut records = Records::new();
    let priority = plan.priority;
    let order = |path: PathBuf| {
        let rank = priority
            .iter()
            .position(|root| path.starts_with(root))
            .unwrap_or(priority.len());
        (rank, path.to_string_lossy().to_lowercase(), path)
    };
    let root = |path: &Path| {
        (roots.iter())
            .find(|root| path.starts_with(root))
            .map(PathBuf::as_path)
    };
    let mut pending = BTreeSet::new();
    // Publish cached facts before decoding new files. A cache entry alone grants no access.
    for path in plan.paths {
        if cancel.is_cancelled() {
            return;
        }
        let cached = (old.remove(&path)).filter(|r| Some(r.signature) == signature(&path));
        let known = cached.and_then(|record| {
            let item = record.indexed(&path, root(&path));
            (item.is_some() || record.unreadable()).then_some((record, item))
        });
        if let Some((record, item)) = known {
            records.insert(path.clone(), record);
            if send.send(Update::File(path, item)).is_err() {
                return;
            }
        } else {
            pending.insert(order(path));
        }
    }
    // An unplugged drive keeps its results for its return. A folder without approval does not.
    let away: Vec<_> = roots.iter().filter(|root| !root.is_dir()).collect();
    let forgotten = old.len();
    old.retain(|path, _| away.iter().any(|root| path.starts_with(root)));
    let changed = !pending.is_empty() || old.len() != forgotten;
    records.append(&mut old);

    let readers = plan.readers.min(pending.len());
    let queue = Mutex::new(Queue {
        pending,
        requests: plan.requests,
    });
    let results = Mutex::new(Results {
        records,
        saved: Instant::now(),
    });
    let next = || {
        let mut queue = queue.lock().unwrap_or_else(PoisonError::into_inner);
        let Queue { pending, requests } = &mut *queue;
        // Requests can only reorder this scan, never add files to it.
        let asked = requests
            .try_iter()
            .find_map(|path| pending.take(&order(path)));
        asked.or_else(|| pending.pop_first()).map(|(.., path)| path)
    };
    let read = || {
        yield_to_playback();
        while let Some(path) = next() {
            let current = signature(&path);
            let record = current.and_then(|current| Record::read(&path, current, cancel));
            if cancel.is_cancelled() {
                return;
            }
            let item = (record.as_ref()).and_then(|record| record.indexed(&path, root(&path)));
            let record = record
                .filter(|_| item.is_some())
                .or_else(|| current.map(Record::failed));
            if let Some(record) = record
                && path.to_str().is_some()
                && signature(&path) == Some(record.signature)
            {
                let mut results = results.lock().unwrap_or_else(PoisonError::into_inner);
                results.records.insert(path.clone(), record);
                if results.saved.elapsed() >= save_interval(results.records.len()) {
                    // The last save reports a failure.
                    let _ = cache.map(|cache| save(cache, &results.records));
                    results.saved = Instant::now();
                }
            }
            if send.send(Update::File(path, item)).is_err() {
                return;
            }
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..readers {
            // Without a second thread the scan still ends, one file at a time.
            let _ = std::thread::Builder::new()
                .name("sample-analysis".into())
                .spawn_scoped(scope, read);
        }
        if readers > 0 {
            read();
        }
    });
    let records = results
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner)
        .records;
    let saved = !changed || cache.is_none_or(|path| save(path, &records).is_ok());
    if !cancel.is_cancelled() {
        let _ = send.send(Update::Finished(saved));
    }
}

/// Waits on drop, so that quitting keeps what the scan has read.
#[derive(Default)]
struct Scan(Option<JoinHandle<()>>);

impl Drop for Scan {
    fn drop(&mut self) {
        if let Some(thread) = self.0.take() {
            let _ = thread.join();
        }
    }
}

struct Worker {
    prioritize: mpsc::SyncSender<PathBuf>,
    cancel: Arc<Cancellation>,
    receive: mpsc::Receiver<Update>,
    // The last field: a scan that waits to send must lose its receiver first.
    thread: Scan,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

const INDEX_BATCH: usize = 128;
type Entries = BTreeMap<PathBuf, Indexed>;

struct Ranking {
    path: PathBuf,
    cancel: Arc<Cancellation>,
    receive: mpsc::Receiver<Vec<PathBuf>>,
}

impl Drop for Ranking {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

fn rank(entries: &Entries, path: &Path, cancel: &Cancellation) -> Option<Vec<PathBuf>> {
    let id = path.to_str()?;
    let reference = entries.get(path)?;
    let kind = |kind| match kind {
        SampleKind::Loop => ndms_analysis::SampleKind::Loop,
        SampleKind::OneShot => ndms_analysis::SampleKind::OneShot,
        SampleKind::Unknown => ndms_analysis::SampleKind::Unknown,
    };
    let candidates = entries
        .iter()
        .take_while(|_| !cancel.is_cancelled())
        .filter_map(|(p, item)| {
            Some(Candidate {
                id: p.to_str()?,
                kind: kind(item.facts.kind),
                timbre: item.timbre,
            })
        })
        .collect::<Vec<_>>();
    let mut job = Job {
        cancellation: cancel,
        progress: &mut |_| {},
    };
    let anchor = Candidate {
        id,
        kind: kind(reference.facts.kind),
        timbre: reference.timbre,
    };
    let matches = ndms_analysis::rank_similar(anchor, &candidates, 50, &mut job).ok()?;
    Some(matches.into_iter().map(|m| PathBuf::from(m.id)).collect())
}

#[derive(Default)]
pub(super) struct Index {
    entries: Arc<Entries>,
    ranking: Option<Ranking>,
    worker: Option<Worker>,
    /// The scan before this one. Its last save comes before the next scan reads the cache.
    previous: Scan,
    /// Read one file after another, so that a test sees the order in which files are taken.
    #[cfg(test)]
    in_order: bool,
    refresh: Option<Vec<PathBuf>>,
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

    pub(super) fn prioritize(&mut self, added: impl IntoIterator<Item = PathBuf>) {
        for path in added {
            self.priority.retain(|old| old != &path);
            self.priority.insert(0, path);
        }
    }

    pub(super) fn reset(&mut self, roots: Vec<PathBuf>) {
        if let Some(mut worker) = self.worker.take() {
            self.previous = std::mem::take(&mut worker.thread);
        }
        self.refresh = Some(roots);
        self.entries = Arc::default();
        self.ranking = None;
        self.similar = None;
        self.error = None;
        self.skipped.clear();
        self.sharing.invalidate();
    }

    pub(super) fn pump(&mut self, ctx: &Context, library: &[Entry], state: Option<&Path>) {
        if let Some(pending) = &self.ranking {
            match pending.receive.try_recv() {
                Ok(rows) => {
                    self.similar = Some((pending.path.clone(), rows));
                    self.ranking = None;
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(30))
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.ranking = None;
                    self.error = Some("Similar sound search stopped.");
                }
            }
        }
        if let Some(roots) = self.refresh.take() {
            self.sharing.index_started();
            let paths: Vec<_> = library
                .iter()
                .filter(|e| super::supported(&e.path))
                .map(|e| e.path.clone())
                .collect();
            self.total = paths.len();
            let priority = std::mem::take(&mut self.priority);
            let (prioritize, requests) = mpsc::sync_channel(16);
            let cache = state.map(|root| root.join("sample-index-v1.json"));
            let (send, receive) = mpsc::sync_channel(INDEX_BATCH);
            let cancel = Arc::new(Cancellation::default());
            let token = cancel.clone();
            let previous = std::mem::take(&mut self.previous);
            let readers = readers();
            #[cfg(test)]
            let readers = if self.in_order { 1 } else { readers };
            match std::thread::Builder::new()
                .name("sample-index".into())
                .spawn(move || {
                    drop(previous);
                    let plan = Plan {
                        paths,
                        priority,
                        requests,
                        readers,
                    };
                    index(plan, &roots, cache.as_deref(), &token, send)
                }) {
                Ok(thread) => {
                    self.worker = Some(Worker {
                        cancel,
                        receive,
                        prioritize,
                        thread: Scan(Some(thread)),
                    });
                    ctx.request_repaint();
                    return;
                }
                Err(_) => self.error = Some("Could not start sample analysis."),
            }
        }
        for _ in 0..256 {
            let Some(worker) = &self.worker else { return };
            match worker.receive.try_recv() {
                Ok(Update::File(path, result)) => {
                    self.sharing.completed(&path, result);
                    if let Some(item) = result {
                        let anchor = self.ranking.is_none() && self.similar_anchor() == Some(&path);
                        Arc::make_mut(&mut self.entries).insert(path, item);
                        if anchor && let Some((path, _)) = self.similar.take() {
                            self.find_similar(path);
                        }
                    } else {
                        self.skipped.insert(path);
                    }
                }
                Ok(Update::Finished(saved)) => {
                    self.worker = None;
                    if let Some(path) = self.similar_anchor().map(Path::to_owned) {
                        self.find_similar(path);
                        ctx.request_repaint();
                    }
                    if !saved {
                        self.error = Some("Sample index could not be saved.");
                    }
                    self.sharing.finish();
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
        let tr = &Translation::shared(ui.ctx());
        if let Some(error) = self.error {
            ui.label(theme::secondary(tr.text(error)).color(theme::role("Warning")));
        }
        if let Some(pending) = &self.ranking {
            ui.label(theme::secondary(tr.format(
                "Finding sounds similar to {0}…",
                &[super::navigation::name(&pending.path)],
            )));
        } else if let Some((path, rows)) = &self.similar
            && rows.is_empty()
        {
            if self.analysing() {
                ui.label(theme::secondary(tr.format(
                    "Finding sounds similar to {0}…",
                    &[super::navigation::name(path)],
                )));
            } else {
                ui.label(theme::secondary(tr.text("No similar sounds found.")));
            }
        }
        if self.worker.is_none() && !self.skipped.is_empty() {
            ui.label(theme::secondary(tr.count(
                "{0} samples could not be analysed",
                "{0} sample could not be analysed",
                self.skipped.len(),
            )));
        }
    }

    /// What follows the count while the library is read: AnalysingSuffix in BrowserView.cs:690-695.
    pub(super) fn progress(&self, tr: &Translation) -> Option<String> {
        self.worker.as_ref()?;
        let done = self.entries.len() + self.skipped.len();
        let percent = (done * 100).checked_div(self.total)?.min(100);
        Some(tr.format(" · analysing {0} %", &[&percent.to_string()]))
    }

    /// An index that looked at `skipped` out of `total` files. It works on while the second
    /// value lives.
    #[cfg(test)]
    pub(super) fn stalled(skipped: Vec<PathBuf>, total: usize) -> (Self, Box<dyn std::any::Any>) {
        let (send, receive) = mpsc::sync_channel(1);
        let (prioritize, _) = mpsc::sync_channel(1);
        let index = Self {
            worker: Some(Worker {
                cancel: Default::default(),
                receive,
                prioritize,
                thread: Scan::default(),
            }),
            skipped: skipped.into_iter().collect(),
            total,
            ..Default::default()
        };
        (index, Box::new(send))
    }

    pub(super) fn facts(&self, path: &Path) -> Option<SampleFacts> {
        self.entries.get(path).map(|e| e.facts)
    }

    /// "124 BPM · A minor · loop · 7.7 s", as in SampleInfo.cs:61-70. Empty until analysed.
    pub(super) fn describe(&self, path: &Path) -> String {
        let Some(Indexed {
            duration, facts, ..
        }) = self.entries.get(path)
        else {
            return String::new();
        };
        let mut parts = Vec::new();
        if facts.bpm > 0.0 {
            parts.push(format!("{} BPM", bpm(facts.bpm)));
        }
        if let Some(key) = facts.key {
            let name = key.to_string();
            parts.push(match key.mode {
                SampleKeyMode::Major => format!("{name} major"),
                SampleKeyMode::Minor => format!("{} minor", name.trim_end_matches('m')),
                SampleKeyMode::Note => name,
            });
        }
        match facts.kind {
            SampleKind::Loop => parts.push("loop".into()),
            SampleKind::OneShot => parts.push("one-shot".into()),
            SampleKind::Unknown => {}
        }
        if *duration > 0.0 {
            let decimals = usize::from(*duration < 10.0);
            parts.push(format!("{duration:.decimals$} s"));
        }
        parts.join(" · ")
    }

    pub(super) fn analysing(&self) -> bool {
        self.worker.is_some() || self.refresh.is_some() || self.ranking.is_some()
    }

    pub(super) fn clear_filters(&mut self) {
        self.filter = Filter::default();
        self.ranking = None;
        self.similar = None;
    }

    pub(super) fn reveal(&mut self, file: Option<&Path>) {
        self.ranking = None;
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

    pub(super) fn similar_anchor(&self) -> Option<&Path> {
        self.ranking
            .as_ref()
            .map(|pending| pending.path.as_path())
            .or_else(|| self.similar.as_ref().map(|(path, _)| path.as_path()))
    }

    pub(super) fn similar(&self) -> Option<&[PathBuf]> {
        self.similar.as_ref().map(|(_, paths)| paths.as_slice())
    }

    pub(super) fn find_similar(&mut self, path: PathBuf) {
        self.ranking = None;
        if !self.entries.contains_key(&path) {
            if let Some(worker) = &self.worker {
                let _ = worker.prioritize.try_send(path.clone());
            } else if self.refresh.is_some() {
                self.prioritize([path.clone()]);
            }
            self.similar = Some((path, vec![]));
            return;
        }
        // A small in-memory library fits in a single index update. Larger searches
        // sort on a snapshot and keep the previous result until the new one arrives.
        if self.entries.len() <= INDEX_BATCH {
            if let Some(rows) = rank(&self.entries, &path, &Cancellation::default()) {
                self.similar = Some((path, rows));
            }
            return;
        }
        let entries = self.entries.clone();
        let anchor = path.clone();
        let cancel = Arc::new(Cancellation::default());
        let token = cancel.clone();
        let (send, receive) = mpsc::channel();
        match std::thread::Builder::new()
            .name("sample-similarity".into())
            .spawn(move || {
                if let Some(rows) = rank(&entries, &anchor, &token) {
                    let _ = send.send(rows);
                }
            }) {
            Ok(_) => {
                self.ranking = Some(Ranking {
                    path,
                    cancel,
                    receive,
                })
            }
            Err(_) => self.error = Some("Could not start similar sound search."),
        }
    }

    pub(super) fn similar_control(&mut self, ui: &mut Ui) -> bool {
        let tr = &Translation::shared(ui.ctx());
        if let Some(path) = self.similar_anchor()
            && ui
                .small_button(format!(
                    "{}  ×",
                    tr.format("Similar to {0}", &[super::navigation::name(path)])
                ))
                .clicked()
        {
            self.ranking = None;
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
        let tr = &Translation::shared(ui.ctx());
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
                if ui.selectable_label(on, tr.text(label)).clicked() {
                    filter.kind = (!on).then_some(kind);
                }
            }
            ui.menu_button(filter.caption(tr), |ui| {
                for (label, bound) in [("Min BPM", &mut filter.min), ("Max BPM", &mut filter.max)] {
                    ui.horizontal(|ui| {
                        ui.label(tr.text(label));
                        ui.add(
                            egui::DragValue::new(bound)
                                .range(0.0..=999.0)
                                .speed(0.1)
                                .max_decimals(1),
                        );
                    });
                }
                if let Ok(tempo) = ndms_transport::TempoMap::from_manifest(document.manifest())
                    && ui.button(tr.text("Project tempo ±5%")).clicked()
                {
                    let bpm = tempo.clock_bpm(beat.max(0.));
                    filter.min = (bpm * 0.95).floor();
                    filter.max = (bpm * 1.05).ceil();
                    ui.close();
                }
                if ui.button(tr.text("Any tempo")).clicked() {
                    filter.min = 0.;
                    filter.max = 0.;
                    ui.close();
                }
            });
            ui.menu_button(
                filter
                    .key
                    .map_or_else(|| tr.text("Key").to_owned(), |k| k.to_string()),
                |ui| {
                    if let Some(key) = document.project_key()
                        && ui
                            .button(tr.format("Project key · {0}", &[key.short()]))
                            .clicked()
                    {
                        filter.key = Some(project_key(key));
                        ui.close();
                    }
                    if ui.button(tr.text("Any key")).clicked() {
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

    fn caption(self, tr: &Translation) -> String {
        match (self.min > 0., self.max > 0.) {
            (true, true) if (self.min - self.max).abs() < 0.05 => bpm(self.min).to_string(),
            (true, true) => format!("{}–{}", bpm(self.min), bpm(self.max)),
            (true, false) => format!("≥ {}", bpm(self.min)),
            (false, true) => format!("≤ {}", bpm(self.max)),
            _ => tr.text("BPM").into(),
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
    use ndms_import::SampleFactSource;
    use ndms_media::Audio;
    use ndms_project::ProjectDocument;
    use ndms_session::ProjectSession;

    /// `SampleFilter.cs` 34-44 at ea4778c2.
    #[test]
    fn f1791_equal_tempo_bounds_read_as_one_value() {
        let tr = Translation::default();
        let caption = |min, max| {
            let filter = Filter {
                min,
                max,
                ..Default::default()
            };
            filter.caption(&tr)
        };
        assert_eq!(caption(120., 120.), "120");
        assert_eq!(caption(127.96, 128.), "128");
        assert_eq!(caption(120., 128.), "120–128");
        assert_eq!(caption(120., 0.), "≥ 120");
        assert_eq!(caption(0., 90.), "≤ 90");
        assert_eq!(caption(0., 0.), "BPM");
    }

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
        // Every scan and index worker answers or disconnects, and pump takes either as its end.
        loop {
            assert!(!browser.pump(ctx, &mut session, None, 0.).unwrap());
            if browser.scans.is_empty()
                && browser.index.refresh.is_none()
                && browser.index.worker.is_none()
            {
                break;
            }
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
    fn f1795_a_file_row_tells_what_was_heard_when_the_pointer_rests_on_it() {
        use egui::{Event, Pos2, RawInput, Rect, Shape, vec2};

        fn text_at(shape: &Shape, found: &mut Vec<(String, Pos2)>) {
            match shape {
                Shape::Text(text) => found.push((
                    text.galley.text().to_owned(),
                    text.visual_bounding_rect().center(),
                )),
                Shape::Vec(group) => group.iter().for_each(|shape| text_at(shape, found)),
                _ => {}
            }
        }
        let minor = Some(SampleKey {
            tonic: 9,
            mode: SampleKeyMode::Minor,
        });
        let note = Some(SampleKey {
            tonic: 6,
            mode: SampleKeyMode::Note,
        });
        let samples = [
            (
                "Beat.wav",
                7.74,
                SampleKind::Loop,
                124.,
                minor,
                "124 BPM · A minor · loop · 7.7 s",
            ),
            (
                "Boom.wav",
                12.4,
                SampleKind::OneShot,
                0.,
                note,
                "F# · one-shot · 12 s",
            ),
            (
                "Haze.wav",
                0.5,
                SampleKind::Unknown,
                93.52,
                None,
                "93.5 BPM · 0.5 s",
            ),
        ];
        let session = ProjectSession::new(ProjectDocument::new());
        let ctx = Context::default();
        theme::install_offscreen(&ctx, false);
        ctx.style_mut(|style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        let mut browser = BrowserState::default();
        let mut entries = BTreeMap::new();
        for (name, duration, kind, bpm, key, _) in samples {
            browser.library.push(Entry::new(name.into(), "Kits".into()));
            let facts = SampleFacts {
                kind,
                kind_source: SampleFactSource::Audio,
                bpm,
                bpm_source: SampleFactSource::Audio,
                key,
                key_source: SampleFactSource::Audio,
            };
            entries.insert(
                PathBuf::from(name),
                Indexed {
                    duration,
                    signature: Signature {
                        length: 0,
                        modified: SystemTime::UNIX_EPOCH,
                        #[cfg(any(unix, windows))]
                        identity: (0, 0),
                        #[cfg(unix)]
                        changed: (0, 0),
                    },
                    facts,
                    timbre: Timbre::from_values([0.5; 16]).unwrap(),
                },
            );
        }
        browser.rebuild_files();
        browser.index.entries = entries.into();
        let mut draw = |events| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(520., 600.))),
                events,
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    browser.show_files(ui, &session, None, 0.);
                });
            });
            let mut texts = Vec::new();
            for paint in &output.shapes {
                text_at(&paint.shape, &mut texts);
            }
            texts
        };
        for (name, .., heard) in samples {
            let rows = draw(vec![]);
            let (_, row) = rows.iter().find(|(text, _)| text == name).unwrap();
            for _ in 0..3 {
                draw(vec![Event::PointerMoved(*row)]);
            }
            let shown = draw(vec![]);
            let expected = format!("{name} · {heard}");
            assert!(
                shown.iter().any(|(text, _)| text.starts_with(&expected)),
                "{expected} in {shown:?}"
            );
        }
    }

    #[test]
    fn f1791_large_similar_search_keeps_the_last_request_and_can_be_cleared() {
        let ctx = Context::default();
        let mut entries = BTreeMap::new();
        for kind in ["Hit", "Loop"] {
            let facts = SampleFacts::classify(
                Path::new(&format!("{kind}.wav")),
                4.,
                120.,
                1.,
                (-1, -1, 0.),
            );
            for n in 0..5_000 {
                let path = PathBuf::from(format!("{kind}_{n}.wav"));
                let timbre = Timbre::from_values([n as f32 / 5_000.; 16]).unwrap();
                entries.insert(
                    path,
                    Indexed {
                        duration: 4.,
                        signature: Signature {
                            length: 0,
                            modified: SystemTime::UNIX_EPOCH,
                            #[cfg(any(unix, windows))]
                            identity: (0, 0),
                            #[cfg(unix)]
                            changed: (0, 0),
                        },
                        facts,
                        timbre,
                    },
                );
            }
        }
        let mut index = Index {
            entries: entries.into(),
            ..Default::default()
        };
        let hit = PathBuf::from("Hit_4.wav");
        let loop_path = PathBuf::from("Loop_9.wav");
        index.find_similar(hit.clone());
        index.find_similar(loop_path.clone());
        assert!(index.analysing());
        let limit = Instant::now() + Duration::from_secs(5);
        while index.analysing() {
            index.pump(&ctx, &[], None);
            assert!(Instant::now() < limit);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(index.similar_anchor(), Some(loop_path.as_path()));
        let results = index.similar().unwrap();
        assert_eq!(results.len(), 50);
        assert!(
            results
                .iter()
                .all(|p| p != &loop_path && p.to_str().unwrap().starts_with("Loop_"))
        );
        index.find_similar(hit);
        assert_eq!(index.similar().unwrap().len(), 50);
        index.clear_filters();
        index.pump(&ctx, &[], None);
        assert!(!index.analysing() && !index.filtered());
        assert!(index.similar_anchor().is_none());
    }

    #[test]
    fn f1791_installed_pack_precedes_older_files_during_refresh() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let pack = root.join("Downloaded/Zed");
        fs::create_dir_all(&pack).unwrap();
        let first = pack.join("hit.wav");
        let other = root.join("A.wav");
        write(&first, 4096, 0.05);
        write(&other, 4096, 0.03);
        let ctx = Context::default();
        let mut browser = BrowserState::default();
        browser.preferences.roots.push(root.clone());
        browser.requests.push(super::super::Request::Refresh);
        browser.refresh_sample_packs(&ctx, [pack].into());
        browser.library = vec![
            Entry::new(other, String::new()),
            Entry::new(first.clone(), String::new()),
        ];
        browser.index.in_order = true;
        browser.index.reset(vec![root]);
        browser.index.pump(&ctx, &browser.library, None);
        let worker = browser.index.worker.as_ref().unwrap();
        let Update::File(path, Some(_)) =
            worker.receive.recv_timeout(Duration::from_secs(5)).unwrap()
        else {
            panic!("expected analysed file")
        };
        assert_eq!(path, first);
    }

    #[test]
    fn f1791_registered_folders_bound_one_shots_on_scan_and_cache_reload() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let library = root.join("One Shots/Library");
        let hit = library.join("One Shots/Room/Test_120bpm.wav");
        let inner_loop = library.join("One Shots/Loops/Room/Test_120bpm.wav");
        let named_loop = library.join("One Shots/Room/Loop_120bpm.wav");
        let outside = library.join("Room/Test_120bpm.wav");
        for path in [&hit, &inner_loop, &named_loop, &outside] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            write(path, 192_000, 0.0576);
        }
        let ctx = Context::default();
        for folder in [&library, &library, &library.join("One Shots")] {
            let mut browser = BrowserState::default();
            browser.configure(Some(root.clone()));
            browser.set_pack_roots(&ctx, vec![folder.clone()]);
            finish(&mut browser, &ctx);
            browser.index.filter.kind = Some(SampleKind::OneShot);
            let shots = browser
                .matching_samples()
                .into_iter()
                .map(|e| &e.path)
                .collect::<Vec<_>>();
            if folder == &library {
                assert_eq!(shots, [&hit]);
                assert_eq!(
                    browser.index.facts(&outside).unwrap().kind,
                    SampleKind::Loop
                );
            } else {
                assert!(
                    shots.is_empty(),
                    "a former ancestor is now the library root"
                );
            }
            for path in [&inner_loop, &named_loop] {
                assert_eq!(browser.index.facts(path).unwrap().kind, SampleKind::Loop);
            }
        }
    }

    /// Run one scan to its end. Returns the delivered paths with whether they have facts.
    fn scan(paths: &[PathBuf], roots: &[PathBuf], cache: &Path) -> Vec<(PathBuf, bool)> {
        let (send, receive) = mpsc::sync_channel(64);
        let (_ask, requests) = mpsc::channel();
        let cancel = Cancellation::default();
        let plan = Plan {
            paths: paths.to_vec(),
            priority: vec![],
            requests,
            readers: 2,
        };
        index(plan, roots, Some(cache), &cancel, send);
        let mut results: Vec<_> = (receive.into_iter())
            .filter_map(|update| match update {
                Update::File(path, item) => Some((path, item.is_some())),
                Update::Finished(saved) => {
                    assert!(saved);
                    None
                }
            })
            .collect();
        results.sort();
        results
    }

    #[test]
    fn f1791_a_large_library_saves_less_often() {
        for (records, seconds) in [(0, 5), (10_000, 5), (40_000, 20)] {
            assert_eq!(save_interval(records), Duration::from_secs(seconds));
        }
        assert!((1..=4).contains(&readers()));
    }

    #[test]
    fn f1791_quitting_during_a_scan_keeps_what_it_has_read() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let entries: Vec<_> = (0..24)
            .map(|number| root.join(format!("{number:02}.wav")))
            .inspect(|path| write(path, 48_000, 0.08))
            .map(|path| Entry::new(path, String::new()))
            .collect();
        let ctx = Context::default();
        let mut idx = Index::default();
        idx.reset(vec![root.clone()]);
        let limit = Instant::now() + Duration::from_secs(15);
        while idx.entries.len() < 2 {
            idx.pump(&ctx, &entries, Some(&root));
            assert!(Instant::now() < limit);
        }
        let read: Vec<_> = idx.entries.keys().cloned().collect();
        let unfinished = idx.worker.is_some();
        drop(idx);
        let saved = load(&root.join("sample-index-v1.json")).unwrap_or_default();
        assert!(unfinished, "the scan ended too early for this check");
        assert!(read.iter().all(|path| saved.contains_key(path)));
    }

    #[test]
    fn f1791_an_unplugged_folder_keeps_its_results_and_a_removed_one_does_not() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let cache = root.join("cache.json");
        let [here, drive] = ["Here", "Drive"].map(|name| root.join(name));
        let [near, far] = [here.join("Hit.wav"), drive.join("Hit.wav")];
        for path in [&near, &far] {
            fs::create_dir(path.parent().unwrap()).unwrap();
            write(path, 480, 0.08);
        }
        let roots = [here.clone(), drive.clone()];
        scan(&[near.clone(), far.clone()], &roots, &cache);
        let mut records = load(&cache).unwrap();
        records.get_mut(&far).unwrap().timbre = [0.625; 16];
        fs::write(&cache, serde_json::to_vec(&records).unwrap()).unwrap();

        let away = root.join("Unplugged");
        fs::rename(&drive, &away).unwrap();
        let found = scan(std::slice::from_ref(&near), &roots, &cache);
        assert_eq!(found, [(near.clone(), true)]);
        assert_eq!(load(&cache).unwrap()[&far].timbre, [0.625; 16]);

        // A deleted file of a folder that is there is forgotten.
        fs::rename(&away, &drive).unwrap();
        let found = scan(&[near.clone(), far.clone()], &roots, &cache);
        assert_eq!(found, [(far.clone(), true), (near.clone(), true)]);
        assert_eq!(load(&cache).unwrap()[&far].timbre, [0.625; 16]);
        scan(std::slice::from_ref(&near), &roots, &cache);
        assert!(!load(&cache).unwrap().contains_key(&far));

        // So is everything in a folder whose approval ended.
        scan(&[near.clone(), far.clone()], &roots, &cache);
        fs::rename(&drive, &away).unwrap();
        scan(std::slice::from_ref(&near), &[here], &cache);
        assert!(!load(&cache).unwrap().contains_key(&far));
    }

    #[test]
    fn f1791_an_unreadable_sample_is_tried_once_until_it_changes() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let cache = root.join("cache.json");
        let path = root.join("Broken.wav");
        fs::write(&path, b"RIFF not a sample").unwrap();
        let roots = [root];
        let paths = [path.clone()];
        for _ in 0..2 {
            assert_eq!(scan(&paths, &roots, &cache), [(path.clone(), false)]);
            assert_eq!(load(&cache).unwrap()[&path].duration, 0.0);
        }
        fs::remove_file(&path).unwrap();
        write(&path, 480, 0.08);
        assert_eq!(scan(&paths, &roots, &cache), [(path.clone(), true)]);
    }

    #[test]
    fn f1799_nested_one_shot_keeps_four_seconds_and_pitch_before_indexing() {
        use super::super::AudioDrop;
        use ndms_session::AudioImportTarget;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let source = root.join("One Shots/Room/Test_120bpm_Am.wav");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        write(&source, 192_000, 0.0576);
        let bytes = fs::read(&source).unwrap();
        let ctx = Context::default();
        let mut doc = ProjectDocument::new().manifest().clone();
        doc["transport"]["bpm"] = 100.into();
        doc["transport"]["key"] = "D".into();
        doc["tracks"] = serde_json::json!([{"type":0}]);
        let mut session = ProjectSession::new(ProjectDocument::new().with_manifest(doc).unwrap());
        let track = session.track_id(0).unwrap();
        let before = session.document().manifest().clone();
        let mut browser = BrowserState::default();
        browser.preferences.roots.push(root.clone());
        browser.preferences.match_key = true;
        browser.request_drop(
            AudioDrop::Library(source.clone()),
            session.stamp(),
            AudioImportTarget::Arrangement { track, beat: 0. },
        );
        let limit = Instant::now() + Duration::from_secs(10);
        while !browser.pump(&ctx, &mut session, Some(track), 0.).unwrap() {
            assert!(Instant::now() < limit);
            std::thread::sleep(Duration::from_millis(1));
        }
        let after = session.document().manifest().clone();
        let path = root.join("saved.nota");
        ndms_storage::save_as(session.document(), &path).unwrap();
        let reopened = ProjectDocument::open(&path).unwrap();
        let clip = &reopened.manifest()["tracks"][0]["audioClips"][0];
        assert_ne!(clip["warpEnabled"], 1, "{clip}");
        assert_eq!(clip["pitchSemitones"].as_i64().unwrap_or(0), 0);
        let audio = ndms_engine::Renderer::prepare(&reopened, 48_000)
            .unwrap()
            .render(230_400, 257)
            .unwrap();
        assert!(
            audio.frames[191_000..192_000]
                .iter()
                .any(|f| f[0].abs() > 0.01)
        );
        assert!(audio.frames[192_000..].iter().all(|f| f[0].abs() < 0.00001));
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &before);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &after);
        assert_eq!(fs::read(source).unwrap(), bytes);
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
        save(&cache, &records).unwrap();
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
        idx.reset(vec![root.clone()]);
        idx.pump(&ctx, &entries, Some(&root));
        idx.reset(vec![root.clone()]);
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
        idx.reset(vec![root.clone()]);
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
