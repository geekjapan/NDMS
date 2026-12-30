// SPDX-License-Identifier: AGPL-3.0-only
// Adapted from Nota SampleLibraryIndex. Copyright (c) 2026 Nota DAW Team and contributors.

use super::*;
use std::hash::{BuildHasher, RandomState};
use std::sync::RwLock;
use tokio::sync::watch;

/// The desktop owns this grant. Dropping it invalidates even an in-flight read.
/// This view contains metadata only. Loading a sample needs a separate grant and the owner's review.
pub struct SampleFolderIndex {
    rows: Arc<RwLock<Rows>>,
    progress: watch::Sender<()>,
    ids: RandomState,
}

impl Default for SampleFolderIndex {
    fn default() -> Self {
        Self {
            rows: Arc::default(),
            progress: watch::channel(()).0,
            ids: RandomState::new(),
        }
    }
}

#[derive(Default)]
struct Rows {
    by_id: BTreeMap<String, Arc<Row>>,
    ordered: BTreeMap<(String, String), Arc<Row>>,
    pending: BTreeMap<String, Box<dyn Fn() + Send + Sync>>,
    /// Each file's own folder, and every file below each folder. All keys are hashed paths.
    parents: BTreeMap<String, String>,
    members: BTreeMap<String, BTreeSet<String>>,
}

struct Row {
    sample: ApprovedSample,
    pitch_only: bool,
    current: Box<dyn Fn() -> bool + Send + Sync>,
}

pub(super) struct View {
    rows: Arc<RwLock<Rows>>,
    progress: watch::Receiver<()>,
    ids: RandomState,
}

impl SampleFolderIndex {
    /// A fresh grant has a fresh namespace. The index never keeps the absolute path.
    pub fn id_for(&self, path: &str) -> String {
        path_id(&self.ids, path)
    }

    pub fn catalog(&self) -> ApprovedSampleCatalog {
        ApprovedSampleCatalog {
            samples: BTreeMap::new(),
            still_analysing: 0,
            folders: Some(View {
                rows: self.rows.clone(),
                progress: self.progress.subscribe(),
                ids: self.ids.clone(),
            }),
        }
    }

    /// Only the path within the shared folder participates in text matching.
    pub fn insert(
        &mut self,
        sample: ApprovedSample,
        relative: &str,
        pitch_only: bool,
        current: impl Fn() -> bool + Send + Sync + 'static,
    ) -> io::Result<()> {
        let mut rows = self.rows.write().expect("sample index");
        if !sample.valid() || rows.by_id.contains_key(&sample.id) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid or duplicate indexed sample",
            ));
        }
        let id = sample.id.clone();
        let row = Arc::new(Row {
            sample,
            pitch_only,
            current: Box::new(current),
        });
        let ready = rows.pending.remove(&id).is_some();
        rows.by_id.insert(id.clone(), row.clone());
        rows.ordered.insert((relative.to_lowercase(), id), row);
        if ready {
            self.progress.send_replace(());
        }
        Ok(())
    }

    /// Record the folders that hold a shared or queued file, starting with its own.
    pub fn place<'a>(&mut self, path: &str, folders: impl IntoIterator<Item = &'a str>) {
        let id = self.id_for(path);
        let mut rows = self.rows.write().expect("sample index");
        for folder in folders {
            let folder = path_id(&self.ids, folder);
            rows.parents
                .entry(id.clone())
                .or_insert_with(|| folder.clone());
            rows.members.entry(folder).or_default().insert(id.clone());
        }
    }

    /// Only files from the owner's scan may be moved to the front of the queue.
    pub fn queue(&mut self, path: &str, prioritize: impl Fn() + Send + Sync + 'static) {
        let id = self.id_for(path);
        self.rows
            .write()
            .expect("sample index")
            .pending
            .insert(id, Box::new(prioritize));
    }

    pub fn skip(&mut self, path: &str) {
        let id = self.id_for(path);
        if self
            .rows
            .write()
            .expect("sample index")
            .pending
            .remove(&id)
            .is_some()
        {
            self.progress.send_replace(());
        }
    }

    pub fn finish(&mut self) {
        self.rows.write().expect("sample index").pending.clear();
        self.progress.send_replace(());
    }
}

fn path_id(ids: &RandomState, path: &str) -> String {
    format!("{:016x}", ids.hash_one(path))
}

impl std::fmt::Debug for View {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SampleFolderView").finish_non_exhaustive()
    }
}

impl View {
    fn reference(&self, path: &str) -> String {
        // Client paths are only lookup keys. They never reach the filesystem.
        path.strip_prefix(SAMPLE_PREFIX)
            .map_or_else(|| path_id(&self.ids, path), str::to_owned)
    }

    /// The reference and the file name of an indexed sample. With `current`, the file on disk must
    /// still be the indexed one.
    pub(super) fn sample(&self, path: &str, current: bool) -> Option<(String, String)> {
        self.progress.has_changed().ok()?;
        let id = self.reference(path);
        let row = self
            .rows
            .read()
            .expect("sample index")
            .by_id
            .get(&id)
            .cloned()?;
        (!current || (row.current)())
            .then(|| (format!("{SAMPLE_PREFIX}{id}"), row.sample.name.clone()))
    }

    /// Every sample below a shared folder, in path order. The folder is named by its path or by
    /// a sample that lies in it.
    pub(super) fn folder(&self, path: &str) -> Result<Vec<String>, String> {
        self.progress
            .has_changed()
            .map_err(|_| "Sample folder sharing was revoked")?;
        let id = self.reference(path);
        let rows = self.rows.read().expect("sample index");
        let members = rows
            .members
            .get(rows.parents.get(&id).unwrap_or(&id))
            .ok_or("Unknown shared folder")?;
        let pending = members
            .iter()
            .filter(|id| rows.pending.contains_key(*id))
            .count();
        if pending > 0 {
            return Err(format!(
                "The shared folder is still being analysed ({pending} files left)"
            ));
        }
        Ok(rows
            .ordered
            .keys()
            .filter(|(_, id)| members.contains(id))
            .map(|(_, id)| format!("{SAMPLE_PREFIX}{id}"))
            .collect())
    }

    pub(super) async fn wait_for(&self, path: &str) {
        let id = self.reference(path);
        let mut progress = self.progress.clone();
        {
            let rows = self.rows.read().expect("sample index");
            let Some(prioritize) = rows.pending.get(&id) else {
                return;
            };
            prioritize();
        }
        while self
            .rows
            .read()
            .expect("sample index")
            .pending
            .contains_key(&id)
        {
            if progress.changed().await.is_err() {
                break;
            }
        }
    }

    pub(super) fn query(&self, name: &str, args: &Value) -> Result<Value, String> {
        let check = || {
            self.progress
                .has_changed()
                .map(|_| ())
                .map_err(|_| "Sample folder sharing was revoked")
        };
        check()?;
        let value = match name {
            "search_samples" => self.search(args)?,
            "get_sample_info" | "find_similar_samples" => {
                let id = self.reference(
                    args["path"]
                        .as_str()
                        .ok_or("Unknown approved sample reference")?,
                );
                let row = self
                    .rows
                    .read()
                    .expect("sample index")
                    .by_id
                    .get(&id)
                    .cloned()
                    .ok_or("Unknown approved sample reference")?;
                if !(row.current)() {
                    return Err("Unknown approved sample reference".into());
                }
                if name == "get_sample_info" {
                    sample_value(&row.sample)
                } else {
                    let matches = self.similar(&row.sample, count(args, "count", 20, 200))?;
                    if !(row.current)() {
                        return Err("Unknown approved sample reference".into());
                    }
                    matches
                }
            }
            _ => return Err("Unknown sample metadata operation".into()),
        };
        check()?;
        Ok(value)
    }

    fn search(&self, args: &Value) -> Result<Value, String> {
        let filter = Filter::parse(args)?;
        let limit = count(args, "limit", 50, 500);
        // Drop the read lock before checking files. Indexing can continue during a query.
        let (matches, pending) = {
            let rows = self.rows.read().expect("sample index");
            let matches = rows
                .ordered
                .iter()
                .filter(|((text, _), row)| {
                    filter.matches_text(text) && filter.matches(&row.sample, row.pitch_only)
                })
                .map(|(_, row)| row.clone())
                .collect::<Vec<_>>();
            (matches, rows.pending.len())
        };
        let samples: Vec<_> = matches
            .iter()
            .filter(|row| (row.current)())
            .take(limit)
            .map(|row| sample_value(&row.sample))
            .collect();
        Ok(json!({"samples":samples, "stillAnalysing":pending}))
    }

    fn similar(&self, sample: &ApprovedSample, count: usize) -> Result<Value, String> {
        let rows = {
            let index = self.rows.read().expect("sample index");
            index.by_id.values().cloned().collect::<Vec<_>>()
        };
        let candidates = rows
            .iter()
            .filter_map(|row| as_candidate(&row.sample))
            .collect::<Vec<_>>();
        let hits = rank(sample, &candidates, candidates.len())?;
        let mut matches = Vec::new();
        for hit in hits {
            let Ok(i) = rows.binary_search_by_key(&hit.id, |r| r.sample.id.as_str()) else {
                continue;
            };
            let row = &rows[i];
            if (row.current)() {
                matches.push(sample_value(&row.sample));
                if matches.len() == count {
                    break;
                }
            }
        }
        Ok(Value::Array(matches))
    }
}

fn count(args: &Value, key: &str, default: i64, max: i64) -> usize {
    args[key].as_i64().unwrap_or(default).clamp(1, max) as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{McpServer, Toolsets};
    use std::sync::mpsc;

    fn sample(i: usize) -> ApprovedSample {
        ApprovedSample {
            id: format!("ref-{i}"),
            name: "Hit.wav".into(),
            kind: SampleKind::OneShot,
            bpm: 0.,
            key: Some("E".into()),
            duration_sec: 0.125,
            bpm_source: TempoSource::None,
            timbre: Some(Timbre::from_values([0.; 16]).unwrap()),
        }
    }

    #[test]
    fn f2267_searches_past_snapshot_limits_without_granting_scripts_or_audio() {
        let mut index = SampleFolderIndex::default();
        for i in (0..10_000).rev() {
            index
                .insert(sample(i), &format!("Pack {i:05}/Hit.wav"), true, || true)
                .unwrap();
        }
        assert!(index.insert(sample(0), "duplicate", true, || true).is_err());
        for i in 0..9 {
            index.queue(&format!("pending-{i}"), || {});
        }
        let catalog = index.catalog();
        let query = |args| catalog.query_metadata("search_samples", args).unwrap();
        let results = query(json!({"limit":2}));
        assert_eq!(results["stillAnalysing"], 9);
        assert_eq!(results["samples"][0]["path"], "ndms-sample:ref-0");
        assert_eq!(results["samples"][1]["path"], "ndms-sample:ref-1");
        assert_eq!(
            query(json!({"limit":502}))["samples"]
                .as_array()
                .unwrap()
                .len(),
            500
        );
        let last = query(json!({"text":"hit PACK 09999","kind":"hit","key":"Em","limit":0}));
        assert_eq!(last["samples"][0]["path"], "ndms-sample:ref-9999");
        assert_eq!(last["samples"][0]["bpmSource"], "none");
        assert!(!last.to_string().contains("Pack"));
        assert_eq!(query(json!({"key":"C#m"}))["samples"], json!([]));
        let mut server =
            McpServer::start_with_toolsets(0, Toolsets::parse("library,instruments").unwrap())
                .unwrap();
        server.set_sample_catalog(Some(catalog)).unwrap();
        assert!(server.script_sample_publication().is_none());
        let session = ndms_session::ProjectSession::new(ndms_project::ProjectDocument::new());
        assert!(
            server
                .set_sample_load_publication(session.stamp(), false, &["ndms-sample:ref-0".into()])
                .is_err()
        );
    }

    #[test]
    fn f2267_revocation_discards_an_in_flight_folder_result() {
        let (started, wait) = mpsc::channel();
        let (release, blocked) = mpsc::channel();
        let blocked = std::sync::Mutex::new(blocked);
        let mut index = SampleFolderIndex::default();
        index
            .insert(sample(7), "Folder/Hit.wav", true, move || {
                started.send(()).unwrap();
                blocked
                    .lock()
                    .unwrap()
                    .recv_timeout(std::time::Duration::from_secs(5))
                    .unwrap();
                true
            })
            .unwrap();
        let catalog = index.catalog();
        let query = std::thread::spawn(move || catalog.query_metadata("search_samples", json!({})));
        wait.recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        drop(index);
        release.send(()).unwrap();
        assert!(query.join().unwrap().is_err());
    }
}
