// SPDX-License-Identifier: AGPL-3.0-only

use anyhow::{Context, Result};
use clap::Args;
use ndms_project::ProjectDocument;
use ndms_session::{Command, ProjectSession, TrackKind};
use serde_json::Value;
use std::path::PathBuf;

use crate::inspect;

#[derive(Args, Default)]
pub struct Changes {
    /// Zero-based track index for mixer and name changes
    #[arg(long, default_value_t = 0)]
    track: usize,
    #[arg(long)]
    volume: Option<f64>,
    #[arg(long, allow_hyphen_values = true)]
    pan: Option<f64>,
    #[arg(long)]
    name: Option<String>,
    #[arg(long, action = clap::ArgAction::Set)]
    mute: Option<bool>,
    #[arg(long, action = clap::ArgAction::Set)]
    solo: Option<bool>,
    #[arg(long)]
    bpm: Option<f64>,
}

impl Changes {
    fn apply(self, session: &mut ProjectSession) -> Result<()> {
        let mut batch = Vec::new();
        if let Some(bpm) = self.bpm {
            batch.push(Command::SetTempo { bpm });
        }
        if self.volume.is_some()
            || self.pan.is_some()
            || self.name.is_some()
            || self.mute.is_some()
            || self.solo.is_some()
        {
            let track = session
                .track_id(self.track)
                .with_context(|| format!("no track at index {}", self.track))?;
            if let Some(value) = self.volume {
                batch.push(Command::SetVolume { track, value });
            }
            if let Some(value) = self.pan {
                batch.push(Command::SetPan { track, value });
            }
            if let Some(name) = self.name {
                batch.push(Command::RenameTrack { track, name });
            }
            if let Some(value) = self.mute {
                batch.push(Command::SetMute { track, value });
            }
            if let Some(value) = self.solo {
                batch.push(Command::SetSolo { track, value });
            }
        }
        if !batch.is_empty() {
            session.apply(session.stamp(), &batch)?;
        }
        Ok(())
    }
}

#[derive(Args)]
pub struct Destination {
    /// New .nota bundle. Existing paths are never replaced.
    destination: PathBuf,
    /// Record a version with this note in the new bundle
    #[arg(long)]
    version_note: Option<String>,
    #[command(flatten)]
    changes: Changes,
}

impl Destination {
    pub fn write(self, mut session: ProjectSession) -> Result<Value> {
        self.changes.apply(&mut session)?;
        let document = session.document();
        let saved = if let Some(note) = &self.version_note {
            ndms_history::save_version(document, &self.destination, Some(note))?
        } else {
            ndms_storage::save_as(document, &self.destination)?
        };
        Ok(inspect(&saved, false))
    }
}

pub fn create(wav: Option<PathBuf>) -> Result<ProjectSession> {
    let doc = ProjectDocument::new();
    let Some(path) = wav else {
        return Ok(ProjectSession::new(doc));
    };
    let path = path
        .canonicalize()
        .with_context(|| format!("could not open {}", path.display()))?;
    let parent = path.parent().context("expected a WAV file")?;
    let name = path
        .file_stem()
        .context("expected a WAV file")?
        .to_string_lossy()
        .into_owned();
    let sample = path
        .to_str()
        .context("Nota requires a UTF-8 sample path")?
        .to_owned();
    let doc = doc.with_asset_roots(&[parent.to_path_buf()])?;
    let mut session = ProjectSession::new(doc);
    session.apply(
        session.stamp(),
        &[Command::CreateTrack {
            kind: TrackKind::Audio,
            name,
        }],
    )?;
    let track = session.track_id(0).context("new track missing")?;
    session.apply(
        session.stamp(),
        &[Command::CreateAudioClip {
            track,
            start_beat: 0.,
            sample,
        }],
    )?;
    Ok(session)
}
