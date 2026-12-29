// SPDX-License-Identifier: AGPL-3.0-only

use crate::{Counters, IoError, OutputProblem, backend_error};
use std::sync::Arc;

pub(super) struct Startup<T> {
    pub(super) counters: Arc<Counters>,
    ready: rtrb::Producer<T>,
}

impl<T> Startup<T> {
    pub(super) fn new(counters: Arc<Counters>) -> (Self, rtrb::Consumer<T>) {
        let (ready, callback) = rtrb::RingBuffer::new(1);
        (Self { counters, ready }, callback)
    }

    pub(super) fn problem(&self) -> Option<OutputProblem> {
        let abandoned = self.ready.is_abandoned();
        self.counters
            .problem()
            .or(abandoned.then_some(OutputProblem::StreamInvalidated))
    }

    pub(super) fn attach(&mut self, renderer: T) -> Result<(), (IoError, Option<T>)> {
        let error = |problem| backend_error("start output", format!("{problem:?}"));
        if let Some(problem) = self.problem() {
            return Err((error(problem), Some(renderer)));
        }
        self.ready
            .push(renderer)
            .map_err(|rtrb::PushError::Full(renderer)| {
                (
                    backend_error("start output", "renderer transfer failed"),
                    Some(renderer),
                )
            })?;
        if let Some(problem) = self.problem() {
            return Err((error(problem), None));
        }
        Ok(())
    }
}

pub(super) fn try_layouts<C: Copy, T, S>(
    layouts: &[C],
    mut renderer: T,
    mut start: impl FnMut(C, Arc<Counters>, T) -> Result<S, (IoError, Option<T>)>,
) -> Result<S, (IoError, Option<T>)> {
    let mut failure = IoError::UnsupportedOutputConfig;
    for &layout in layouts {
        match start(layout, Arc::new(Counters::default()), renderer) {
            Ok(stream) => return Ok(stream),
            Err((error, Some(owned_renderer))) => {
                failure = error;
                renderer = owned_renderer;
            }
            Err((error, None)) => return Err((error, None)),
        }
    }
    Err((failure, Some(renderer)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering::Relaxed;

    #[test]
    fn early_worker_failure_can_retry_without_poisoning_the_selected_stream() {
        let (mut failed, _) = Startup::new(Arc::new(Counters::default()));
        failed.counters.invalidate(OutputProblem::PermissionDenied);
        let (error, renderer) = failed.attach(23).unwrap_err();
        assert!(error.to_string().contains("PermissionDenied"));

        let (mut fallback, mut callback) = Startup::new(Arc::new(Counters::default()));
        fallback.attach(renderer.unwrap()).unwrap();
        assert_eq!(callback.pop().unwrap(), 23);
        assert!(fallback.problem().is_none());
        assert_eq!(fallback.counters.error_count.load(Relaxed), 0);

        fallback
            .counters
            .invalidate(OutputProblem::DeviceUnavailable);
        assert!(matches!(
            fallback.problem(),
            Some(OutputProblem::DeviceUnavailable)
        ));
    }

    #[test]
    fn abandoned_callbacks_are_detected_before_and_after_renderer_transfer() {
        let (mut abandoned, callback) = Startup::new(Arc::new(Counters::default()));
        drop(callback);
        let (_, renderer) = abandoned.attach(89).unwrap_err();
        assert_eq!(renderer, Some(89));

        let (mut selected, callback) = Startup::new(Arc::new(Counters::default()));
        selected.attach(89).unwrap();
        drop(callback);
        assert!(matches!(
            selected.problem(),
            Some(OutputProblem::StreamInvalidated)
        ));
    }
}
