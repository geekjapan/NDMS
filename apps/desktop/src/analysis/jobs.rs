// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

use ndms_analysis::{
    AnalysisError, AssetStatus, Cancellation, Candidate, Job, Model, Note, OnnxRuntime,
    OnnxSession, Pin, Progress, SampleKind, Stage, Timbre, availability, lilt, rank_similar,
    runtime_pin, timbre, transcribe,
};
use ndms_import::Preview;
use ndms_media::{Audio, WavReader};
use ndms_project::StreamedAudio;

pub(super) const AUDIO_EXTENSIONS: &[&str] = &["wav", "flac", "mp3"];
pub(super) const MAX_CANDIDATES: usize = 32;
pub(super) const MAX_SECONDS: u64 = 30;
const MAX_SOURCE_BYTES: u64 = 64 * 1024 * 1024;
const READ_BLOCK: usize = 32_768;
const MAX_RETAINED_AUDIO: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Operation {
    #[default]
    Transcription,
    Separation,
    Similarity,
}

impl Operation {
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Transcription => "Transcription",
            Self::Separation => "Stem separation",
            Self::Similarity => "Sample similarity",
        }
    }

    pub(super) fn model(self) -> Option<Model> {
        match self {
            Self::Transcription => Some(Model::BasicPitch),
            Self::Separation => Some(Model::HtDemucs),
            Self::Similarity => None,
        }
    }
}

pub(super) struct Assets {
    pub(super) folder: PathBuf,
    pub(super) runtime: Option<AssetStatus>,
    pub(super) pitch: AssetStatus,
    pub(super) demucs: AssetStatus,
    pub(super) lilt: Option<[AssetStatus; 2]>,
}

impl Assets {
    pub(super) fn ready(&self, model: Model) -> bool {
        self.runtime == Some(AssetStatus::Verified)
            && match model {
                Model::BasicPitch => self.pitch,
                Model::HtDemucs => self.demucs,
            } == AssetStatus::Verified
    }
}

pub(super) enum Output {
    Midi(Vec<Note>),
    Stems(Box<[StreamedAudio; 4]>),
    Matches {
        rows: Vec<Similar>,
        skipped: usize,
        profiles: Arc<[SampleProfile]>,
    },
}

pub(super) struct SampleProfile {
    pub(super) name: String,
    pub(super) duration_sec: f64,
    pub(super) timbre: Timbre,
    pub(super) audio: Option<Arc<super::sharing::SampleCandidate>>,
}

pub(super) struct Similar {
    pub(super) name: String,
    pub(super) distance: f64,
}

pub(super) fn checked_assets(folder: PathBuf, job: &mut Job<'_>) -> Result<Assets, AnalysisError> {
    let folder = folder
        .canonicalize()
        .map_err(|_| AnalysisError::Asset(AssetStatus::Unreadable))?;
    job.cancellation.check()?;
    if !folder.is_dir() {
        return Err(AnalysisError::Asset(AssetStatus::NotAFile));
    }
    Ok(Assets {
        runtime: runtime_pin()
            .map(|pin| verify(&folder, pin.library, job))
            .transpose()?,
        pitch: verify(&folder, Model::BasicPitch.pin(), job)?,
        demucs: verify(&folder, Model::HtDemucs.pin(), job)?,
        lilt: lilt::decoder_pins()
            .map(|[vibrato, expression]| {
                Ok([
                    verify(&folder, vibrato, job)?,
                    verify(&folder, expression, job)?,
                ])
            })
            .transpose()?,
        folder,
    })
}

fn verify(folder: &Path, pin: Pin<'_>, job: &mut Job<'_>) -> Result<AssetStatus, AnalysisError> {
    job.cancellation.check()?;
    let path = folder.join(pin.name);
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() => availability(Some(&path), pin, job),
        Ok(_) => Ok(AssetStatus::NotAFile),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(AssetStatus::Missing),
        Err(_) => Ok(AssetStatus::Unreadable),
    }
}

fn pinned_file(folder: &Path, pin: Pin<'_>) -> Result<PathBuf, AnalysisError> {
    let path = folder.join(pin.name);
    match fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() => Ok(path),
        Ok(_) => Err(AnalysisError::Asset(AssetStatus::NotAFile)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(AnalysisError::Asset(AssetStatus::Missing))
        }
        Err(_) => Err(AnalysisError::Asset(AssetStatus::Unreadable)),
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct LiltModels {
    pub(super) folder: PathBuf,
    pub(super) pair: lilt::DecoderPair,
}

impl LiltModels {
    pub(crate) fn open(&self, job: &mut Job<'_>) -> Result<[OnnxSession; 2], AnalysisError> {
        open_lilt(&self.folder, Some(&self.pair), job)
    }
}

pub(super) fn open_lilt(
    folder: &Path,
    pair: Option<&lilt::DecoderPair>,
    job: &mut Job<'_>,
) -> Result<[OnnxSession; 2], AnalysisError> {
    job.cancellation.check()?;
    let runtime = runtime_pin().ok_or(AnalysisError::Runtime)?.library;
    let pair = pair.ok_or(AnalysisError::Asset(AssetStatus::InvalidPin))?;
    let [vibrato, expression] = pair.pins();
    let runtime = pinned_file(folder, runtime)?;
    let vibrato = pinned_file(folder, vibrato)?;
    let expression = pinned_file(folder, expression)?;
    pair.open(&runtime, [&vibrato, &expression], job)
}

#[cfg(test)]
pub(super) fn run(
    operation: Operation,
    source: &Path,
    candidates: &[PathBuf],
    folder: Option<&Path>,
    job: &mut Job<'_>,
) -> Result<Output, AnalysisError> {
    run_with_samples(operation, source, candidates, folder, false, job)
}

pub(super) fn run_with_samples(
    operation: Operation,
    source: &Path,
    candidates: &[PathBuf],
    folder: Option<&Path>,
    retain_audio: bool,
    job: &mut Job<'_>,
) -> Result<Output, AnalysisError> {
    if operation == Operation::Separation {
        let folder = folder.ok_or(AnalysisError::Asset(AssetStatus::Missing))?;
        return separate_file(source, folder, job)
            .map(Box::new)
            .map(Output::Stems);
    }
    let (source, audio, _) = read_audio(source, job)?;
    if operation == Operation::Similarity {
        return find_similar(&source, &audio, candidates, retain_audio, job);
    }
    let folder = folder.ok_or(AnalysisError::Asset(AssetStatus::Missing))?;
    run_pitch(&audio, folder, job).map(Output::Midi)
}

fn separate_file(
    source: &Path,
    folder: &Path,
    job: &mut Job<'_>,
) -> Result<[StreamedAudio; 4], AnalysisError> {
    job.cancellation.check()?;
    let path = audio_path(source, false)?;
    let scratch =
        tempfile::tempdir().map_err(|_| AnalysisError::Audio("cannot stage the selected audio"))?;
    let staged = ndms_import::stage_import_with_progress(&path, scratch.path(), |info, decoded| {
        let rate = u64::from(info.sample_rate);
        if !(8_000..=192_000).contains(&rate) {
            return Err(ndms_import::ImportError::Unsupported(
                "sample rate must be between 8 kHz and 192 kHz",
            ));
        }
        let limit = super::clip_stems::MAX_STEM_SECONDS * rate;
        if decoded > limit || info.frames.is_some_and(|frames| frames > limit) {
            return Err(ndms_import::ImportError::TooLarge);
        }
        (job.progress)(Progress {
            stage: Stage::PrepareAudio,
            completed: decoded,
            total: info.frames.unwrap_or_default(),
        });
        if job.cancellation.is_cancelled() {
            return Err(std::io::Error::from(std::io::ErrorKind::Interrupted).into());
        }
        Ok(())
    });
    job.cancellation.check()?;
    let staged = staged.map_err(|err| match err {
        ndms_import::ImportError::TooLarge => {
            AnalysisError::Audio("choose audio up to 10 minutes long")
        }
        ndms_import::ImportError::Unsupported(reason) => AnalysisError::Audio(reason),
        _ => AnalysisError::Audio("cannot decode the selected WAV, FLAC or MP3 audio"),
    })?;
    let file = fs::File::open(staged.wav_path)
        .map_err(|_| AnalysisError::Audio("cannot open staged audio"))?;
    let mut reader =
        WavReader::open(file).map_err(|_| AnalysisError::Audio("invalid staged audio"))?;
    let frames = reader.len();
    if frames < (reader.sample_rate() as usize).div_ceil(10) {
        return Err(AnalysisError::Audio("the file is too short to separate"));
    }
    super::clip_stems::separate_region(&mut reader, 0..frames, folder, job)
}

pub(super) fn run_pitch(
    audio: &Audio,
    folder: &Path,
    job: &mut Job<'_>,
) -> Result<Vec<Note>, AnalysisError> {
    #[cfg(test)]
    if folder == Path::new(super::mcp::tests::SCRIPT_FIXTURE) {
        job.cancellation.check()?;
        return Ok(super::mcp::tests::synthetic_notes(audio));
    }
    let mut session = open_model(Model::BasicPitch, folder, job)?;
    transcribe(audio, &mut session, job)
}

pub(super) fn open_model(
    model: Model,
    folder: &Path,
    job: &mut Job<'_>,
) -> Result<OnnxSession, AnalysisError> {
    let runtime = runtime_pin().ok_or(AnalysisError::Runtime)?.library;
    let runtime = OnnxRuntime::load_pinned(&pinned_file(folder, runtime)?, job)?;
    runtime.open_pinned(model, &pinned_file(folder, model.pin())?, 1, job)
}

fn audio_path(path: &Path, resident: bool) -> Result<PathBuf, AnalysisError> {
    if !path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            AUDIO_EXTENSIONS
                .iter()
                .any(|allowed| extension.eq_ignore_ascii_case(allowed))
        })
    {
        return Err(AnalysisError::Audio("choose a WAV, FLAC or MP3 file"));
    }
    let path = path
        .canonicalize()
        .map_err(|_| AnalysisError::Audio("the selected file cannot be read"))?;
    let metadata = path
        .metadata()
        .map_err(|_| AnalysisError::Audio("the selected file cannot be read"))?;
    if !metadata.is_file() {
        return Err(AnalysisError::Audio("choose a regular audio file"));
    }
    if resident && metadata.len() > MAX_SOURCE_BYTES {
        return Err(AnalysisError::Audio("the selected file exceeds 64 MiB"));
    }
    Ok(path)
}

fn read_audio(path: &Path, job: &mut Job<'_>) -> Result<(PathBuf, Audio, u16), AnalysisError> {
    job.cancellation.check()?;
    let path = audio_path(path, true)?;
    let reader = Preview::open_import(&path)
        .map_err(|_| AnalysisError::Audio("cannot read the selected WAV, FLAC or MP3 audio"))?;
    let (audio, channels) = read_preview(reader, job)?;
    Ok((path, audio, channels))
}

fn read_preview(mut reader: Preview, job: &mut Job<'_>) -> Result<(Audio, u16), AnalysisError> {
    let metadata = reader.metadata();
    if !(8000..=192_000).contains(&metadata.sample_rate) {
        return Err(AnalysisError::Audio(
            "sample rate must be between 8 kHz and 192 kHz",
        ));
    }
    let limit = MAX_SECONDS * u64::from(metadata.sample_rate);
    if metadata.frames.is_some_and(|count| count > limit) {
        return Err(AnalysisError::Audio(
            "choose an audio file up to 30 seconds long",
        ));
    }
    let requested = metadata.frames.unwrap_or(limit + 1);
    let mut frames = Vec::new();
    (job.progress)(Progress {
        stage: Stage::PrepareAudio,
        completed: 0,
        total: requested,
    });
    while (frames.len() as u64) < requested {
        job.cancellation.check()?;
        let next = (requested - frames.len() as u64).min(READ_BLOCK as u64) as usize;
        let block = reader
            .read_frames(frames.len() as u64, next)
            .map_err(|_| AnalysisError::Audio("cannot decode the selected audio"))?;
        let read = block.len();
        frames
            .try_reserve(read)
            .map_err(|_| AnalysisError::TooLarge)?;
        frames.extend(block);
        (job.progress)(Progress {
            stage: Stage::PrepareAudio,
            completed: frames.len() as u64,
            total: requested,
        });
        if read < next {
            break;
        }
    }
    job.cancellation.check()?;
    if frames.is_empty() {
        return Err(AnalysisError::Audio("the selected audio has no samples"));
    }
    if frames.len() as u64 > limit {
        return Err(AnalysisError::Audio(
            "choose an audio file up to 30 seconds long",
        ));
    }
    Ok((
        Audio {
            sample_rate: metadata.sample_rate,
            frames,
        },
        metadata.channels.min(2),
    ))
}

struct CandidateAudio {
    audio: Audio,
    channels: u16,
    right_input: Option<Audio>,
    duration_sec: f64,
}

fn read_candidate(path: &Path, job: &mut Job<'_>) -> Result<CandidateAudio, AnalysisError> {
    let path = audio_path(path, true)?;
    // A Chamber keeps more than the two channels that everything else plays.
    if let Ok(reader) = Preview::open_import(&path)
        && reader.metadata().source_channels <= 2
    {
        let (audio, channels) = read_preview(reader, job)?;
        return Ok(CandidateAudio {
            duration_sec: audio.frames.len() as f64 / f64::from(audio.sample_rate),
            audio,
            channels,
            right_input: None,
        });
    }
    let invalid = AnalysisError::Audio("cannot read the selected WAV, FLAC or MP3 audio");
    let file = fs::File::open(&path).map_err(|_| invalid)?;
    if file
        .metadata()
        .map_err(|_| AnalysisError::Audio("cannot read the selected audio"))?
        .len()
        > MAX_SOURCE_BYTES
    {
        return Err(AnalysisError::Audio("the selected file exceeds 64 MiB"));
    }
    let decoded = ndms_import::decode_chamber_ir(file, 2 * MAX_SECONDS as usize * 192_000, || {
        job.cancellation.is_cancelled()
    });
    job.cancellation.check()?;
    let decoded = decoded.map_err(|_| AnalysisError::Audio("cannot decode the selected audio"))?;
    let metadata = decoded.metadata;
    let rate = metadata.sample_rate;
    let frames = metadata
        .frames
        .filter(|&frames| frames <= MAX_SECONDS * u64::from(rate))
        .filter(|_| metadata.channels > 2 && (8_000..=192_000).contains(&rate))
        .ok_or(AnalysisError::Audio(
            "expected multichannel audio up to 30 seconds at 8–192 kHz",
        ))?;
    Ok(CandidateAudio {
        audio: decoded.audio,
        channels: metadata.channels,
        right_input: decoded.right_input,
        duration_sec: frames as f64 / f64::from(rate),
    })
}

pub(super) fn selected_samples(
    paths: &[PathBuf],
    job: &mut Job<'_>,
) -> Result<Arc<[SampleProfile]>, AnalysisError> {
    if paths.is_empty() || paths.len() > ndms_mcp::McpServer::MAX_SAMPLE_REFERENCES {
        return Err(AnalysisError::Controls(
            "select samples within the file limit",
        ));
    }
    let mut remaining = ndms_project::PreparedAudio::MAX_VERIFIED_FRAMES;
    let mut unique = BTreeSet::new();
    let mut profiles = Vec::with_capacity(paths.len());
    for path in paths {
        job.cancellation.check()?;
        let selected = path
            .canonicalize()
            .map_err(|_| AnalysisError::Audio("cannot read the selected sample"))?;
        if !selected.is_file() || !unique.insert(selected.clone()) {
            return Err(AnalysisError::Audio("choose distinct, regular audio files"));
        }
        let result =
            ndms_import::decode_preview(&selected, remaining, || job.cancellation.is_cancelled());
        job.cancellation.check()?;
        let decoded = result.map_err(|error| match error {
            ndms_import::ImportError::TooLarge => {
                AnalysisError::Audio("the selected samples exceed the total frame limit")
            }
            _ => AnalysisError::Audio("cannot decode the selected sample"),
        })?;
        // A candidate can go to a Chamber, which would miss the other channels.
        if decoded.metadata.source_channels > 2 {
            return Err(AnalysisError::Audio("choose a mono or stereo sample"));
        }
        let audio = decoded.audio;
        if audio.frames.is_empty() || !(8000..=192000).contains(&audio.sample_rate) {
            return Err(AnalysisError::Audio(
                "choose a nonempty sample at 8–192 kHz",
            ));
        }
        remaining -= audio.frames.len();
        profiles.push(SampleProfile {
            name: file_label(path),
            duration_sec: audio.frames.len() as f64 / f64::from(audio.sample_rate),
            timbre: timbre(&audio, job)?,
            audio: Some(sample_candidate(
                path,
                audio,
                decoded.metadata.channels,
                None,
            )),
        });
    }
    job.cancellation.check()?;
    Ok(profiles.into())
}

fn sample_candidate(
    path: &Path,
    audio: Audio,
    channels: u16,
    right_input: Option<Audio>,
) -> Arc<super::sharing::SampleCandidate> {
    Arc::new(super::sharing::SampleCandidate {
        audio: Arc::new(audio),
        right_input: right_input.map(Arc::new),
        channels,
        name: file_label(path),
        detected_root: path
            .file_name()
            .and_then(|file| file.to_str())
            .and_then(ndms_instruments::detect_root),
    })
}

fn find_similar(
    source: &Path,
    audio: &Audio,
    chosen: &[PathBuf],
    retain_audio: bool,
    job: &mut Job<'_>,
) -> Result<Output, AnalysisError> {
    if chosen.is_empty() || chosen.len() > MAX_CANDIDATES {
        return Err(AnalysisError::Controls(
            "choose between 1 and 32 candidate samples",
        ));
    }
    let anchor = Candidate {
        id: "source",
        kind: SampleKind::Unknown,
        timbre: timbre(audio, job)?,
    };
    let mut paths = BTreeSet::from([source.to_path_buf()]);
    let mut identifiers = Vec::new();
    let mut profiles = Vec::new();
    let mut retained = 0;
    let mut skipped = 0;
    for path in chosen {
        job.cancellation.check()?;
        if let Ok(resolved) = path.canonicalize()
            && paths.insert(resolved)
        {
            let profile = read_candidate(path, job).and_then(|candidate| {
                let CandidateAudio {
                    audio,
                    channels,
                    right_input,
                    duration_sec,
                } = candidate;
                let timbre = timbre(&audio, job)?;
                let name = file_label(path);
                let bytes = audio
                    .frames
                    .capacity()
                    .saturating_add(
                        right_input
                            .as_ref()
                            .map_or(0, |audio| audio.frames.capacity()),
                    )
                    .saturating_mul(size_of::<[f32; 2]>());
                let audio = (retain_audio && retained + bytes <= MAX_RETAINED_AUDIO).then(|| {
                    retained += bytes;
                    sample_candidate(path, audio, channels, right_input)
                });
                Ok(SampleProfile {
                    name,
                    duration_sec,
                    timbre,
                    audio,
                })
            });
            match profile {
                Ok(profile) => {
                    identifiers.push(profiles.len().to_string());
                    profiles.push(profile);
                }
                Err(AnalysisError::Cancelled) => return Err(AnalysisError::Cancelled),
                Err(_) => skipped += 1,
            }
        } else {
            skipped += 1;
        }
    }
    if profiles.is_empty() {
        return Err(AnalysisError::Controls(
            "choose at least one distinct, readable candidate",
        ));
    }
    let candidates: Vec<_> = identifiers
        .iter()
        .zip(&profiles)
        .map(|(id, profile)| Candidate {
            id,
            kind: SampleKind::Unknown,
            timbre: profile.timbre,
        })
        .collect();
    let rows = rank_similar(anchor, &candidates, MAX_CANDIDATES, job)?
        .into_iter()
        .map(|item| Similar {
            name: profiles[item.id.parse::<usize>().expect("internal sample index")]
                .name
                .clone(),
            distance: item.distance,
        })
        .collect();
    Ok(Output::Matches {
        rows,
        skipped,
        profiles: profiles.into(),
    })
}

pub(super) fn file_label(path: &Path) -> String {
    path.file_name().map_or_else(
        || "Selected item".into(),
        |name| name.to_string_lossy().into_owned(),
    )
}

pub(super) fn save(
    output: &Output,
    destination: &Path,
    cancel: &Cancellation,
) -> Result<(), String> {
    cancel.check().map_err(|error| error.to_string())?;
    let result = match output {
        Output::Midi(notes) => ndms_analysis::save_transcription(notes, destination, cancel),
        Output::Stems(stems) => ndms_analysis::save_streamed_stems(stems, destination, cancel),
        Output::Matches { .. } => {
            return Err("Similarity results do not contain editable tracks.".into());
        }
    };
    match result {
        Ok(_) => Ok(()),
        Err(ndms_analysis::OutputError::Analysis(AnalysisError::Cancelled)) => {
            Err(AnalysisError::Cancelled.to_string())
        }
        Err(ndms_analysis::OutputError::Save(ndms_storage::SaveError::Committed { .. })) => {
            Err("The new project was written, but final verification failed. Check the destination before retrying.".into())
        }
        Err(_) => Err(
            "Could not save the project. Choose an unused .nota path in a writable folder.".into(),
        ),
    }
}

#[cfg(test)]
#[test]
fn chamber_quad_candidate_keeps_four_channels_for_the_owner_grant() {
    let temp = tempfile::tempdir().unwrap();
    let anchor = temp.path().join("anchor.wav");
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.125; 2]; 64],
    }
    .write_wav(&anchor)
    .unwrap();
    let candidate = temp.path().join("candidate.flac");
    fs::write(
        &candidate,
        include_bytes!("../../../../crates/import/tests/fixtures/chamber-quad.flac"),
    )
    .unwrap();
    let Output::Matches {
        profiles, skipped, ..
    } = run_with_samples(
        Operation::Similarity,
        &anchor,
        &[candidate],
        None,
        true,
        &mut Job {
            cancellation: &Cancellation::default(),
            progress: &mut |_| {},
        },
    )
    .unwrap()
    else {
        panic!("expected a retained audio candidate");
    };
    assert_eq!(skipped, 0);
    assert_eq!(profiles.len(), 1);
    let asset = profiles[0].audio.as_ref().unwrap().prepare().unwrap();
    asset.verify().unwrap();
    assert_eq!(asset.audio().frames[0], [0.25, -0.5]);
    assert_eq!(
        asset.chamber_right_input().unwrap().frames[0],
        [0.75, -0.25]
    );
}

#[cfg(test)]
#[test]
fn chamber_multichannel_candidates_keep_the_file_limits_and_the_decoded_cut() {
    let temp = tempfile::tempdir().unwrap();
    let anchor = temp.path().join("anchor.wav");
    Audio {
        sample_rate: 48_000,
        frames: vec![[0.125; 2]; 64],
    }
    .write_wav(&anchor)
    .unwrap();
    let candidate = temp.path().join("candidate.wav");
    let run = |channels: u16, frames: usize| {
        // Only the last channel sounds, 100 frames in.
        let mut samples = vec![0.0_f32; frames * usize::from(channels)];
        samples[101 * usize::from(channels) - 1] = 0.5;
        fs::write(
            &candidate,
            crate::card_actions::float_wav(channels, 8_000, &samples),
        )
        .unwrap();
        run_with_samples(
            Operation::Similarity,
            &anchor,
            std::slice::from_ref(&candidate),
            None,
            true,
            &mut Job {
                cancellation: &Cancellation::default(),
                progress: &mut |_| {},
            },
        )
    };
    for (channels, quad) in [(3, false), (5, true), (6, true)] {
        let Ok(Output::Matches {
            profiles, skipped, ..
        }) = run(channels, 200_000)
        else {
            panic!("expected a retained {channels}-channel candidate");
        };
        assert_eq!((skipped, profiles.len()), (0, 1));
        assert_eq!(profiles[0].duration_sec, 25.0);
        let asset = profiles[0].audio.as_ref().unwrap().prepare().unwrap();
        assert_eq!(asset.source_channels(), channels);
        assert_eq!(asset.chamber_right_input().is_some(), quad);
        assert_eq!(asset.audio().frames.len(), 160_000);
        // Thirty seconds of the file, not of the cut response, is the limit.
        assert!(run(channels, 240_001).is_err());
    }
}
