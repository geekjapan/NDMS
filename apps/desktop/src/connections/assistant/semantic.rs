// SPDX-License-Identifier: AGPL-3.0-only
// Local manual search follows Nota ManualMeaning.cs at ea4778c2.
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

use crate::settings::loc;
use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    time::Duration,
};

use eframe::egui::Ui;
use ndms_analysis::{Cancellation, runtime_pin, text::TextEmbedder};
use ndms_assistant::{
    ManualHit, manual_passages, manual_query_prefix, search_manual_with_vectors_in_language,
};

use super::{AssistantPanel, Status};
use crate::theme;

struct Query {
    text: String,
    language: &'static str,
}

enum Update {
    Progress(usize, usize),
    Ready,
    Results(Query, Vec<ManualHit>),
    Failed(String),
}

pub(super) struct Worker {
    folder: PathBuf,
    cancel: Arc<Cancellation>,
    queries: mpsc::SyncSender<Query>,
    updates: mpsc::Receiver<Update>,
    progress: Option<(usize, usize)>,
    waiting: bool,
    latest: Option<Query>,
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl Worker {
    fn start(folder: PathBuf, idle: Duration) -> std::io::Result<Self> {
        let (queries, input) = mpsc::sync_channel(1);
        let (output, updates) = mpsc::channel();
        let cancel = Arc::new(Cancellation::default());
        let selected = folder.clone();
        let stop = Arc::clone(&cancel);
        std::thread::Builder::new()
            .name("ndms-manual-search".into())
            .spawn(move || {
                if let Err(reason) = run(folder, input, &output, &stop, idle) {
                    let _ = output.send(Update::Failed(reason));
                }
            })?;
        Ok(Self {
            folder: selected,
            cancel,
            queries,
            updates,
            progress: Some((0, 0)),
            waiting: false,
            latest: None,
        })
    }

    pub(super) fn submit(&mut self, text: &str, language: &'static str) {
        self.latest = Some(Query {
            text: text.into(),
            language,
        });
        self.send_ready();
    }

    fn send_ready(&mut self) {
        if self.progress.is_none()
            && !self.waiting
            && let Some(query) = self.latest.take()
        {
            self.waiting = self.queries.try_send(query).is_ok();
        }
    }
}

fn run(
    folder: PathBuf,
    input: mpsc::Receiver<Query>,
    output: &mpsc::Sender<Update>,
    cancel: &Cancellation,
    idle: Duration,
) -> Result<(), String> {
    let runtime = runtime_pin().ok_or("No supported ONNX Runtime for this platform")?;
    let load = || {
        TextEmbedder::load(&folder.join(runtime.library.name), &folder, cancel)
            .map_err(|e| e.to_string())
    };
    let mut embedder = load()?;
    let passages = manual_passages();
    let mut vectors = Vec::with_capacity(passages.len());
    for batch in passages.chunks(16) {
        let texts: Vec<_> = batch.iter().map(String::as_str).collect();
        vectors.extend(
            embedder
                .embed(&texts, false, cancel)
                .map_err(|e| e.to_string())?,
        );
        if output
            .send(Update::Progress(vectors.len(), passages.len()))
            .is_err()
        {
            return Ok(());
        }
    }
    drop(passages);
    if output.send(Update::Ready).is_err() {
        return Ok(());
    }
    loop {
        let query = match input.recv_timeout(idle) {
            Ok(query) => query,
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Release the model, keeping the computed section vectors for the next query.
                drop(embedder);
                let Ok(query) = input.recv() else { break };
                embedder = load()?;
                query
            }
        };
        let question = embedder
            .embed(&[&query.text], true, cancel)
            .map_err(|e| e.to_string())?;
        let hits = search_manual_with_vectors_in_language(
            &query.text,
            query.language,
            12,
            &ndms_assistant::Cancellation::default(),
            &question[0],
            &vectors,
        )
        .map_err(|e| e.to_string())?;
        if output.send(Update::Results(query, hits)).is_err() {
            break;
        }
    }
    Ok(())
}

impl AssistantPanel {
    pub(crate) fn set_installed_search(&mut self, folder: Option<&std::path::Path>) {
        if self.installed_search.as_deref() != folder {
            if let Some(previous) = &self.installed_search
                && self
                    .semantic
                    .as_ref()
                    .is_some_and(|worker| worker.folder == *previous)
            {
                self.semantic = None;
            }
            self.installed_search = folder.map(std::path::Path::to_owned);
            self.auto_search_paused = false;
        }
    }

    pub(super) fn start_installed_search(&mut self) {
        if self.semantic.is_some() || self.auto_search_paused || runtime_pin().is_none() {
            return;
        }
        if let Some(folder) = self.installed_search.clone() {
            self.start_search_worker(folder);
        }
    }

    fn start_search_worker(&mut self, folder: PathBuf) {
        match Worker::start(folder, Duration::from_secs(600)) {
            Ok(worker) => {
                self.semantic = Some(worker);
                self.status = None;
            }
            Err(_) => {
                self.auto_search_paused = true;
                self.status = Some(Status {
                    error: true,
                    text: "Could not start local search. Word search still works.".into(),
                })
            }
        }
    }

    fn poll_manual_model(&mut self) {
        let Some(worker) = self.semantic.as_mut() else {
            return;
        };
        loop {
            match worker.updates.try_recv() {
                Ok(Update::Progress(count, total)) => worker.progress = Some((count, total)),
                Ok(Update::Ready) => worker.progress = None,
                Ok(Update::Results(query, hits)) => {
                    worker.waiting = false;
                    // Editing the field clears even an empty submitted result, including
                    // when the user retypes the original query without submitting it.
                    if let Some(previous) = &self.search_results
                        && worker.latest.is_none()
                        && query.language == self.manual_language
                        && query.text == manual_query_prefix(&self.search)
                        && !hits.is_empty()
                    {
                        self.history.refine_manual_result(
                            super::manual::turn(&self.search, previous),
                            super::manual::turn(&self.search, &hits),
                        );
                        self.search_results = Some(hits);
                    }
                }
                Ok(Update::Failed(reason)) => {
                    self.auto_search_paused = true;
                    self.semantic = None;
                    self.status = Some(Status {
                        error: true,
                        text: format!("Local model unavailable. Word search still works. {reason}"),
                    });
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.semantic = None;
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        if self.search_results.is_some() {
            worker.send_ready();
        } else {
            worker.latest = None;
        }
    }

    pub(super) fn manual_model_controls(&mut self, ui: &mut Ui) {
        let Some(runtime) = runtime_pin() else { return };
        self.poll_manual_model();
        if let Some(worker) = &self.semantic {
            let busy = worker.progress.is_some() || worker.waiting;
            let label = if let Some((count, total)) = worker.progress {
                if total == 0 {
                    "Verifying local model…".into()
                } else {
                    format!("Indexing manual · {count} / {total}")
                }
            } else if worker.waiting {
                "Searching by meaning…".into()
            } else {
                "Local semantic search enabled".into()
            };
            if busy {
                ui.ctx().request_repaint_after(Duration::from_millis(50));
            }
            ui.horizontal(|ui| {
                ui.label(theme::secondary(label));
                if ui
                    .add(theme::quiet_button(if busy { "Cancel" } else { "Unload" }))
                    .clicked()
                {
                    self.semantic = None;
                    self.auto_search_paused = true;
                }
            });
            return;
        }
        let folder = if let Some(installed) = &self.installed_search
            && ui
                .add(theme::quiet_button(loc("Use installed search model")))
                .clicked()
        {
            Some(installed.clone())
        } else if ui
            .add(theme::quiet_button(loc("Load local search model…")))
            .on_hover_text(format!(
                "Choose a folder with model_quantized.onnx, tokenizer.json and {}. Runs offline.",
                runtime.library.name
            ))
            .clicked()
        {
            crate::chooser::FileDialog::new()
                .set_title("Local multilingual-e5-small model and ONNX Runtime")
                .pick_folder()
        } else {
            None
        };
        if let Some(folder) = folder {
            self.auto_search_paused = false;
            self.start_search_worker(folder);
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::AssistantAction;
    use super::*;
    use std::time::Instant;

    fn settle(panel: &mut AssistantPanel, timeout: Duration) {
        let started = Instant::now();
        while panel
            .semantic
            .as_ref()
            .is_some_and(|job| job.progress.is_some() || job.waiting)
        {
            assert!(
                started.elapsed() < timeout,
                "timeout waiting for local search"
            );
            panel.poll_manual_model();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn missing_model_and_long_question_still_allow_word_search() {
        let empty = tempfile::tempdir().unwrap();
        let mut panel = AssistantPanel {
            semantic: Some(Worker::start(empty.path().into(), Duration::ZERO).unwrap()),
            search: format!("tempo metronome {}", "録音".repeat(120)),
            ..Default::default()
        };
        let full = panel.search.clone();
        settle(&mut panel, Duration::from_secs(5));
        assert!(panel.semantic.is_none());
        let status = panel.status.as_ref().unwrap();
        assert!(status.error && !status.text.contains(empty.path().to_str().unwrap()));
        assert!(!panel.dispatch(AssistantAction::Search, None, false));
        assert_eq!(panel.search, full);
        assert!(!panel.status.as_ref().unwrap().error);
        assert!(panel.search_results.is_some());
    }

    #[test]
    fn stale_semantic_answer_does_not_replace_a_later_search() {
        let mut panel = AssistantPanel {
            search: "tempo".into(),
            ..Default::default()
        };
        panel.dispatch(AssistantAction::Search, None, false);
        let original = panel.search_results.clone().unwrap();
        let (queries, _input) = mpsc::sync_channel(1);
        let (output, updates) = mpsc::channel();
        let cancel = Arc::new(Cancellation::default());
        panel.semantic = Some(Worker {
            folder: PathBuf::new(),
            cancel: Arc::clone(&cancel),
            queries,
            updates,
            progress: None,
            waiting: true,
            latest: None,
        });
        let other = ndms_assistant::search_manual("export", 3, &Default::default()).unwrap();
        assert!(!other.is_empty());
        assert_ne!(original, other);
        output
            .send(Update::Results(
                Query {
                    text: "export".into(),
                    language: "",
                },
                other.clone(),
            ))
            .unwrap();
        panel.poll_manual_model();
        assert_eq!(panel.search_results.as_ref(), Some(&original));
        output
            .send(Update::Results(
                Query {
                    text: "tempo".into(),
                    language: "fr",
                },
                other,
            ))
            .unwrap();
        panel.poll_manual_model();
        assert_eq!(panel.search_results.as_ref(), Some(&original));
        panel.search_results = None;
        output
            .send(Update::Results(
                Query {
                    text: "tempo".into(),
                    language: "",
                },
                original.clone(),
            ))
            .unwrap();
        panel.poll_manual_model();
        assert!(panel.search_results.is_none());
        panel.dispatch(AssistantAction::Search, None, false);
        panel.sync_manual_search(false);
        assert!(!cancel.is_cancelled());
        // Start recording without drawing the panel.
        panel.sync_manual_search(true);
        assert!(cancel.is_cancelled());
        assert!(panel.semantic.is_none());
        assert_eq!(panel.search_results.unwrap(), original);
    }

    #[test]
    #[ignore = "requires approved E5 assets and the pinned ONNX Runtime in NDMS_E5_DIR"]
    fn pinned_model_indexes_the_bundled_manual_and_unloads_on_close() {
        let folder =
            std::env::var_os("NDMS_E5_DIR").expect("supply the pinned local search assets");
        let started = Instant::now();
        let mut panel = AssistantPanel {
            search: "how do I export stems".into(),
            semantic: Some(Worker::start(folder.into(), Duration::from_secs(1)).unwrap()),
            ..Default::default()
        };
        panel.dispatch(AssistantAction::Search, None, false);
        assert!(panel.search_results.is_some());
        assert!(panel.semantic.as_ref().unwrap().latest.is_some());
        settle(&mut panel, Duration::from_secs(600));
        assert!(
            panel.semantic.is_some(),
            "{:?}",
            panel.status.as_ref().map(|s| &s.text)
        );
        assert!(
            panel
                .search_results
                .as_ref()
                .unwrap()
                .iter()
                .take(3)
                .any(|h| h.source.contains("export/export-audio"))
        );
        eprintln!("full manual index and first answer {:?}", started.elapsed());
        let started = Instant::now();
        panel.search = "как включить метроном".into();
        panel.dispatch(AssistantAction::Search, None, false);
        assert!(panel.semantic.as_ref().unwrap().waiting);
        panel.search_results = Some(Vec::new());
        settle(&mut panel, Duration::from_secs(10));
        let hits = panel.search_results.as_ref().unwrap();
        assert!(hits.iter().take(3).any(|h| h.source.contains("/ru/") && h.excerpt.to_lowercase().contains("метроном")));
        eprintln!("second semantic answer {:?}", started.elapsed());
        std::thread::sleep(Duration::from_millis(1100));
        panel.dispatch(AssistantAction::Search, None, false);
        panel.search_results = Some(Vec::new());
        settle(&mut panel, Duration::from_secs(10));
        assert!(
            panel
                .search_results
                .as_ref()
                .unwrap()
                .iter()
                .any(|hit| hit.source.contains("/ru/"))
        );
        let cancel = Arc::clone(&panel.semantic.as_ref().unwrap().cancel);
        panel.close_model();
        assert!(panel.semantic.is_none() && cancel.is_cancelled());
    }

    #[test]
    fn f2024_installed_search_starts_on_demand_and_skips_recording_and_failed_models() {
        if runtime_pin().is_none() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let mut panel = AssistantPanel {
            search: "tempo".into(),
            ..Default::default()
        };
        panel.set_installed_search(Some(dir.path()));
        assert!(panel.semantic.is_none());
        panel.dispatch(AssistantAction::Search, None, true);
        assert!(panel.semantic.is_none());
        panel.dispatch(AssistantAction::Search, None, false);
        assert!(panel.semantic.is_some());
        let start = std::time::Instant::now();
        while panel.semantic.is_some() {
            assert!(start.elapsed() < Duration::from_secs(5));
            panel.poll_manual_model();
            std::thread::yield_now();
        }
        assert!(panel.auto_search_paused);
        panel.dispatch(AssistantAction::Search, None, false);
        assert!(panel.semantic.is_none());
        assert!(!panel.search_results.unwrap().is_empty());
    }
}
