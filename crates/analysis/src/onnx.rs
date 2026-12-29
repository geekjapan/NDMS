// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    path::Path,
    sync::{Arc, Mutex, Weak},
};

use ort::{
    session::{
        Session, SessionInputValue, builder::GraphOptimizationLevel, run_options::RunOptions,
    },
    value::TensorRef,
};

use crate::{
    AnalysisError, Cancellation, Input, Job, Model, Tensor, TensorRunner, assets, element_count,
    runtime_pin,
};

/// ONNX Runtime initialized from the exact library pinned for the running platform.
pub struct OnnxRuntime {
    _verified: (),
}

static INITIALIZED: Mutex<bool> = Mutex::new(false);

impl OnnxRuntime {
    pub fn load_pinned(path: &Path, job: &mut Job<'_>) -> Result<Self, AnalysisError> {
        let pin = runtime_pin().ok_or(AnalysisError::Runtime)?.library;
        if *INITIALIZED.lock().map_err(|_| AnalysisError::Runtime)? {
            assets::checked_bytes(path, pin, false, job)?;
            return Ok(Self { _verified: () });
        }

        #[cfg(windows)]
        let (path, _guard) = {
            use std::{fs::OpenOptions, os::windows::fs::OpenOptionsExt};
            let path = path
                .canonicalize()
                .map_err(|_| AnalysisError::Asset(crate::AssetStatus::Missing))?;
            // Block concurrent writes and rename while checking and loading the approved library.
            let guard = OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(&path)
                .map_err(|_| AnalysisError::Asset(crate::AssetStatus::Unreadable))?;
            assets::checked_bytes(&path, pin, false, job)?;
            (path, guard)
        };

        #[cfg(not(windows))]
        let (path, _guard) = {
            // The loader gets the authenticated bytes even if the source path changes.
            let bytes = assets::checked_bytes(path, pin, true, job)?;
            let directory = tempfile::tempdir().map_err(|_| AnalysisError::Runtime)?;
            let path = directory.path().join(pin.name);
            std::fs::write(&path, bytes).map_err(|_| AnalysisError::Runtime)?;
            (path, directory)
        };

        job.cancellation.check()?;
        let mut initialized = INITIALIZED.lock().map_err(|_| AnalysisError::Runtime)?;
        if *initialized {
            return Ok(Self { _verified: () });
        }
        let configuration = ort::init_from(path).map_err(|_| AnalysisError::Runtime)?;
        if !configuration
            .with_name("NDMS Audio Analysis")
            .with_telemetry(false)
            .with_logger(Arc::new(|_, _, _, _, _| {}))
            .commit()
        {
            return Err(AnalysisError::RuntimeConflict);
        }
        *initialized = true;
        job.cancellation.check()?;
        Ok(Self { _verified: () })
    }

    /// Verifies and opens the selected pinned ONNX graph from local bytes. A thread count of
    /// zero leaves CPU thread selection to ONNX Runtime.
    pub fn open_pinned(
        &self,
        model: Model,
        path: &Path,
        threads: usize,
        job: &mut Job<'_>,
    ) -> Result<OnnxSession, AnalysisError> {
        let bytes = assets::checked_bytes(path, model.pin(), true, job)?;
        self.open_bytes(&bytes, threads, job.cancellation)
    }

    pub(crate) fn open_bytes(
        &self,
        bytes: &[u8],
        threads: usize,
        cancellation: &Cancellation,
    ) -> Result<OnnxSession, AnalysisError> {
        Ok(OnnxSession {
            session: self.session_from_bytes(bytes, threads, cancellation)?,
        })
    }

    pub(crate) fn session_from_bytes(
        &self,
        bytes: &[u8],
        threads: usize,
        cancellation: &Cancellation,
    ) -> Result<Session, AnalysisError> {
        cancellation.check()?;
        let backend = |_| AnalysisError::Backend("session creation");
        let mut builder = Session::builder()
            .map_err(backend)?
            .with_inter_threads(1)
            .map_err(backend)?
            .with_optimization_level(GraphOptimizationLevel::Level3)
            .map_err(backend)?;
        if threads > 0 {
            builder = builder.with_intra_threads(threads).map_err(backend)?;
        }
        let session = builder.commit_from_memory(bytes).map_err(backend)?;
        cancellation.check()?;
        Ok(session)
    }
}

pub struct OnnxSession {
    session: Session,
}

#[derive(Default)]
pub(crate) struct ActiveRuns(Mutex<Vec<Weak<RunOptions>>>);

impl ActiveRuns {
    fn register(&self, run: &Arc<RunOptions>) -> Result<(), AnalysisError> {
        let mut list = self
            .0
            .lock()
            .map_err(|_| AnalysisError::Backend("registering cancellation"))?;
        list.retain(|options| options.strong_count() > 0);
        list.push(Arc::downgrade(run));
        Ok(())
    }

    pub fn terminate(&self) {
        if let Ok(list) = self.0.lock() {
            for options in list.iter().filter_map(Weak::upgrade) {
                let _ = options.terminate();
            }
        }
    }
}

pub(crate) fn run_options(cancellation: &Cancellation) -> Result<Arc<RunOptions>, AnalysisError> {
    let options =
        Arc::new(RunOptions::new().map_err(|_| AnalysisError::Backend("run configuration"))?);
    cancellation.runs.register(&options)?;
    cancellation.check()?;
    Ok(options)
}

impl TensorRunner for OnnxSession {
    fn first_input_name(&self) -> Option<&str> {
        self.session.inputs().first().map(|input| input.name())
    }

    fn run(
        &mut self,
        inputs: &[Input<'_>],
        requested_outputs: &[&str],
        cancellation: &Cancellation,
    ) -> Result<Vec<Tensor>, AnalysisError> {
        cancellation.check()?;
        let mut values = Vec::with_capacity(inputs.len());
        for input in inputs {
            if element_count(input.shape) != Some(input.data.len()) {
                return Err(AnalysisError::Tensor("unexpected input dimensions"));
            }
            let view = TensorRef::from_array_view((input.shape, input.data))
                .map_err(|_| AnalysisError::Backend("input creation"))?;
            values.push((input.name, SessionInputValue::from(view)));
        }
        let options = run_options(cancellation)?;
        let outputs = self.session.run_with_options(values, &options);
        cancellation.check()?;
        let outputs = outputs.map_err(|_| AnalysisError::Backend("inference"))?;
        let mut tensors = Vec::with_capacity(requested_outputs.len());
        for requested in requested_outputs {
            let value = outputs
                .get(requested)
                .ok_or(AnalysisError::Tensor("missing requested output"))?;
            let (shape, samples) = value
                .try_extract_tensor::<f32>()
                .map_err(|_| AnalysisError::Tensor("expected f32 tensor"))?;
            let shape = shape
                .iter()
                .map(|&axis| {
                    usize::try_from(axis).map_err(|_| AnalysisError::Tensor("invalid output axis"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let mut data = Vec::new();
            data.try_reserve_exact(samples.len())
                .map_err(|_| AnalysisError::TooLarge)?;
            for batch in samples.chunks(65_536) {
                cancellation.check()?;
                data.extend_from_slice(batch);
            }
            tensors.push(Tensor { shape, data });
        }
        Ok(tensors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupt_library_is_rejected_before_loading() {
        let root = tempfile::tempdir().unwrap();
        let file = root
            .path()
            .join(runtime_pin().map_or("unknown", |p| p.library.name));
        std::fs::write(&file, b"broken library").unwrap();
        let cancellation = Cancellation::default();
        let mut job = Job {
            cancellation: &cancellation,
            progress: &mut |_| {},
        };
        let result = OnnxRuntime::load_pinned(&file, &mut job);
        if runtime_pin().is_some() {
            assert!(matches!(
                result,
                Err(AnalysisError::Asset(
                    crate::AssetStatus::LengthMismatch { .. }
                ))
            ));
        } else {
            assert!(matches!(result, Err(AnalysisError::Runtime)));
        }
    }

    #[test]
    #[ignore = "requires the pinned local ONNX Runtime 1.23.2 library"]
    fn local_runtime_executes_generated_model() {
        let path =
            std::env::var_os("NDMS_ONNX_RUNTIME").expect("set the approved local runtime path");
        let cancellation = Cancellation::default();
        let mut job = Job {
            cancellation: &cancellation,
            progress: &mut |_| {},
        };
        let runtime = OnnxRuntime::load_pinned(Path::new(&path), &mut job).unwrap();
        let mut model = runtime
            .open_bytes(
                include_bytes!("../tests/fixtures/identity.onnx"),
                1,
                &cancellation,
            )
            .unwrap();
        let input = [0.0, 0.125, 0.5, -0.25];
        assert_eq!(model.first_input_name(), Some("audio"));
        let mut outputs = model
            .run(
                &[Input {
                    name: "audio",
                    shape: &[2, 2],
                    data: &input,
                }],
                &["copy"],
                &cancellation,
            )
            .unwrap();
        let copy = outputs.pop().unwrap();
        assert_eq!(copy.shape, [2, 2]);
        assert_eq!(copy.data, input);
    }
}
