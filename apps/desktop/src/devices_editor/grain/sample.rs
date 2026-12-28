// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
};

use eframe::egui::Context;
use ndms_media::Audio;
use ndms_project::ProjectDocument;

use crate::song::Waveform;

#[derive(Default)]
pub(super) struct Cache {
    ready: Option<(Source, Result<Waveform, String>)>,
    pending: Option<Pending>,
}

struct Pending {
    source: Source,
    cancelled: Arc<AtomicBool>,
    result: Receiver<Result<Waveform, String>>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

#[derive(Clone)]
enum Source {
    Default(f64),
    File {
        generation: u64,
        bundle: PathBuf,
        reference: PathBuf,
        resident: Option<Weak<Audio>>,
    },
}

impl Source {
    fn matches(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Default(a), Self::Default(b)) => a == b,
            (
                Self::File {
                    generation: a,
                    bundle,
                    reference,
                    resident,
                },
                Self::File {
                    generation: b,
                    bundle: other_bundle,
                    reference: other_reference,
                    resident: other_resident,
                },
            ) => {
                a == b
                    && bundle == other_bundle
                    && reference == other_reference
                    && match (resident, other_resident) {
                        (Some(a), Some(b)) => Weak::ptr_eq(a, b),
                        (None, None) => true,
                        _ => false,
                    }
            }
            _ => false,
        }
    }
}

impl Cache {
    pub(super) fn get(
        &mut self,
        ctx: &Context,
        document: &ProjectDocument,
        generation: u64,
        reference: &str,
        rate: f64,
    ) -> Option<Result<&Waveform, &str>> {
        let resident = document
            .resident_sample(Path::new(reference))
            .map(|(audio, _)| audio);
        let source = if reference.is_empty() {
            Source::Default(rate)
        } else {
            Source::File {
                generation,
                bundle: document.root().to_owned(),
                reference: reference.into(),
                resident: resident.map(Arc::downgrade),
            }
        };
        if let Some(pending) = &self.pending {
            if !pending.source.matches(&source) {
                pending.cancelled.store(true, Ordering::Relaxed);
            }
            let result = match pending.result.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    Some(Err("Waveform preparation stopped.".into()))
                }
            };
            if let Some(result) = result {
                let pending = self.pending.take().expect("completed waveform request");
                if pending.source.matches(&source) && !pending.cancelled.load(Ordering::Relaxed) {
                    self.ready = Some((pending.source.clone(), result));
                }
            }
        }
        if self
            .ready
            .as_ref()
            .is_some_and(|(key, _)| key.matches(&source))
        {
            return self
                .ready
                .as_ref()
                .map(|(_, wave)| wave.as_ref().map_err(String::as_str));
        }
        if self.pending.is_some() {
            return None;
        }
        let (sender, result) = mpsc::channel();
        let wake = ctx.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel_worker = Arc::clone(&cancelled);
        let document = document.clone();
        let reference = reference.to_owned();
        match std::thread::Builder::new()
            .name("ndms-grain-waveform".into())
            .spawn(move || {
                let wave = load(&document, &reference, rate, &cancel_worker);
                let _ = sender.send(wave);
                wake.request_repaint();
            }) {
            Ok(_) => {
                self.pending = Some(Pending {
                    source,
                    cancelled,
                    result,
                });
                None
            }
            Err(error) => {
                self.ready = Some((source, Err(error.to_string())));
                self.ready
                    .as_ref()
                    .map(|(_, wave)| wave.as_ref().map_err(String::as_str))
            }
        }
    }
}

fn load(
    document: &ProjectDocument,
    reference: &str,
    rate: f64,
    cancelled: &AtomicBool,
) -> Result<Waveform, String> {
    if reference.is_empty() {
        return ndms_instruments::Instrument::default_grain_sample(rate)
            .map(Waveform::from_audio)
            .map_err(|error| error.to_string());
    }
    if let Some((audio, _)) = document.resident_sample(Path::new(reference)) {
        return Ok(Waveform::from_frames(audio.sample_rate, &audio.frames));
    }
    let path = document
        .resolve_sample(reference)
        .map_err(|error| error.to_string())?;
    Waveform::from_wav(&path, cancelled)
}
