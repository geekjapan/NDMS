// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use ndms_media::Audio;
use ndms_session::{
    EditPreview, PreparedFactoryMosaicPreset, PreparedMosaicProgram, ProjectSession, Stamp, TrackId,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{HostAction, HostRequest, HostRequestError, protocol, tools};

pub(crate) mod mapping;
mod sheet;

pub use sheet::{
    MultisampleOptions, MultisampleSheet, NoteOrigin, SheetFile, SheetInstrument,
    multisample_note_name, multisample_pitch, multisample_pitches_wanted, multisample_title,
};

#[derive(Clone, Debug, PartialEq)]
pub struct MultisampleRequest {
    pub references: Vec<String>,
    pub dry_run: bool,
    pub save_presets: bool,
    pub track: Option<TrackId>,
    instrument: Option<String>,
    octave: Option<i16>,
    edge: i16,
}

#[derive(Clone)]
pub struct MultisampleSource {
    pub reference: String,
    pub name: String,
    pub audio: Arc<Audio>,
    pub channels: u16,
}

pub struct GeneratedMultisamplePreset {
    pub name: String,
    pub program: String,
    pub samples: Vec<MultisampleSource>,
}

pub struct MultisampleWork {
    request: HostRequest,
    target: Option<PreparedMosaicProgram>,
}

pub struct PreparedMultisample {
    request: HostRequest,
    result: Value,
    preview: Option<EditPreview>,
    presets: Vec<GeneratedMultisamplePreset>,
}

pub(crate) fn parse(
    args: &Value,
    approved: &BTreeMap<String, String>,
    allow_save: bool,
) -> Result<MultisampleRequest, String> {
    if args["folder"] != "published-samples" || approved.is_empty() {
        return Err(
            "Use the published-samples collection explicitly shared by the project owner".into(),
        );
    }
    let mut request = parse_options(args, allow_save)?;
    request.references = approved.keys().cloned().collect();
    Ok(request)
}

fn parse_options(args: &Value, allow_save: bool) -> Result<MultisampleRequest, String> {
    let dry_run = args["dryRun"].as_bool().unwrap_or(true);
    let save_presets = !dry_run && args["savePresets"] == true;
    if save_presets && !allow_save {
        if cfg!(windows) {
            return Err("Saving Mosaic presets from multisamples is unsupported on Windows".into());
        }
        return Err("Mosaic preset saving requires the owner to share the selected Samples and Mosaic Packs folders".into());
    }
    let instrument = args["instrument"]
        .as_str()
        .map(|value| {
            if value.is_empty()
                || value.len() > 255
                || value.contains(['/', '\\'])
                || value.chars().any(char::is_control)
            {
                Err("Invalid Mosaic instrument name")
            } else {
                Ok(value.to_owned())
            }
        })
        .transpose()?;
    let track =
        if args["trackId"].is_null() || args["trackId"].as_i64().is_some_and(|value| value <= 0) {
            None
        } else {
            Some(tools::track_id(args)?)
        };
    let octave = args["octave"]
        .as_str()
        .map(|value| match value.trim().to_ascii_uppercase().as_str() {
            "C3" => Ok(12),
            "C4" => Ok(0),
            _ => Err("Specify C3 or C4 for octave"),
        })
        .transpose()?;
    let edge = args["edgeStretch"].as_i64().unwrap_or(12).clamp(0, 48) as i16;
    Ok(MultisampleRequest {
        references: Vec::new(),
        dry_run,
        save_presets,
        track,
        instrument,
        octave,
        edge,
    })
}

impl MultisampleRequest {
    fn instrument<'a, 'b>(
        &self,
        proposal: &'a mapping::Proposal<'b>,
    ) -> Result<&'a mapping::Instrument<'b>, &'static str> {
        if let Some(name) = &self.instrument {
            proposal
                .instruments
                .iter()
                .find(|entry| entry.name.eq_ignore_ascii_case(name))
        } else {
            proposal.instruments.first()
        }
        .ok_or("The selected multisample instrument was not found")
    }

    fn presets(
        &self,
        proposal: &mapping::Proposal<'_>,
        sources: &[MultisampleSource],
    ) -> Vec<GeneratedMultisamplePreset> {
        if !self.save_presets {
            return Vec::new();
        }
        proposal
            .instruments
            .iter()
            .filter_map(|instrument| {
                let (program, samples) = instrument.program("published-samples");
                (!samples.is_empty()).then(|| GeneratedMultisamplePreset {
                    name: instrument.name.clone(),
                    program,
                    samples: samples
                        .into_iter()
                        .map(|index| sources[index].clone())
                        .collect(),
                })
            })
            .collect()
    }
}

impl mapping::Proposal<'_> {
    fn report(&self, track: Value) -> Value {
        json!({
            "octaveVerdict": self.octave_verdict,
            "octaveShift": self.octave_shift,
            "instruments": self.instruments.iter().map(mapping::Instrument::report).collect::<Vec<_>>(),
            "trackId": track,
            "presets": [],
        })
    }
}

/// Samples a script may map from one reviewed collection.
pub const MAX_SCRIPT_MULTISAMPLE_SOURCES: usize = 32;
/// Files one Mosaic program can hold.
pub const MAX_MULTISAMPLE_SOURCES: usize = 4096;

/// Names and pitch estimates are sufficient to stage the same mapping in the sandbox.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptMultisampleCatalog {
    entries: Vec<(String, Option<f64>)>,
    preset_collection: Option<String>,
}

impl ScriptMultisampleCatalog {
    pub fn capture(
        sources: &[MultisampleSource],
        preset_collection: Option<String>,
        cancelled: impl Fn() -> bool,
    ) -> Result<Self, &'static str> {
        if sources.is_empty() || sources.len() > MAX_MULTISAMPLE_SOURCES {
            return Err("Select a bounded collection of published samples");
        }
        if sources
            .iter()
            .any(|source| !valid_source_name(&source.name))
        {
            return Err("The reviewed sample collection has invalid names");
        }
        let entries = sources
            .iter()
            .map(|source| source.name.clone())
            .zip(mapping::pitch_estimates(sources, cancelled)?)
            .collect();
        if preset_collection
            .as_ref()
            .is_some_and(|label| !crate::valid_mosaic_label(label))
        {
            return Err("Invalid multisample preset collection");
        }
        Ok(Self {
            entries,
            preset_collection,
        })
    }

    fn options(&self, mut args: Value) -> Result<MultisampleRequest, String> {
        if self.entries.is_empty()
            || self.entries.len() > MAX_MULTISAMPLE_SOURCES
            || self
                .entries
                .iter()
                .any(|(name, _)| !valid_source_name(name))
            || self
                .preset_collection
                .as_ref()
                .is_some_and(|label| !crate::valid_mosaic_label(label))
        {
            return Err("Invalid reviewed multisample catalog".into());
        }
        tools::catalog(&crate::Toolsets::default())
            .find(|tool| tool.name == "create_multisample")
            .ok_or("Unknown multisample operation")?
            .bind(&mut args)?;
        if args["folder"] != "published-samples" {
            return Err("Use the published-samples collection selected for this run".into());
        }
        parse_options(&args, cfg!(unix) && self.preset_collection.is_some())
    }

    fn map(&self, action: &MultisampleRequest) -> mapping::Proposal<'_> {
        mapping::map_estimates(
            self.entries.iter().map(|(name, _)| name.as_str()),
            |index| self.entries[index].1,
            action.octave,
            action.edge,
        )
    }

    fn report(&self, action: &MultisampleRequest, proposal: &mapping::Proposal<'_>) -> Value {
        let mut report = proposal.report(json!(-1));
        if action.save_presets
            && let Some(collection) = &self.preset_collection
        {
            report["presets"] = json!(
                proposal
                    .instruments
                    .iter()
                    .filter(|instrument| instrument.has_samples())
                    .enumerate()
                    .map(|(index, instrument)| generated_preset_reference(
                        collection,
                        index,
                        &instrument.name
                    ))
                    .collect::<Vec<_>>()
            );
        }
        report
    }

    /// Return the public mapping report and, on apply, a path-free Mosaic program.
    pub fn project(&self, args: Value) -> Result<(Value, Option<String>), String> {
        let action = self.options(args)?;
        let proposal = self.map(&action);
        let program = if action.dry_run {
            None
        } else {
            let (program, samples) = action.instrument(&proposal)?.program("published-samples");
            if samples.is_empty() {
                return Err("The selected instrument has no mapped samples".into());
            }
            Some(program)
        };
        Ok((self.report(&action, &proposal), program))
    }

    /// Prepare the source audio in the owner for installation in one project edit batch.
    pub fn prepare(
        &self,
        args: Value,
        sources: &[MultisampleSource],
        cancelled: impl Fn() -> bool,
    ) -> Result<
        (
            PreparedFactoryMosaicPreset,
            Value,
            Vec<GeneratedMultisamplePreset>,
        ),
        String,
    > {
        let action = self.options(args)?;
        if action.dry_run
            || !self
                .entries
                .iter()
                .map(|(name, _)| name)
                .eq(sources.iter().map(|source| &source.name))
        {
            return Err("The reviewed collection or apply request changed".into());
        }
        let proposal = self.map(&action);
        let (program, assets) = action.instrument(&proposal)?.build(sources, cancelled)?;
        let prepared = PreparedFactoryMosaicPreset::from_import(program, assets, Vec::new())
            .map_err(tools::session_error)?;
        Ok((
            prepared,
            self.report(&action, &proposal),
            action.presets(&proposal, sources),
        ))
    }
}

/// Relative shelf reference reported by the mapper and used by its staged writer.
pub fn generated_preset_reference(collection: &str, index: usize, name: &str) -> String {
    let number = index + 1;
    let stem = format!("{number:02}-{name}");
    let stem = if crate::valid_mosaic_label(name) && crate::valid_mosaic_label(&stem) {
        stem
    } else {
        format!("{number:02}-Instrument {number}")
    };
    format!("{collection}/{stem}.notapreset")
}

fn valid_source_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.contains(['/', '\\'])
        && !name.chars().any(char::is_control)
}

impl HostRequest {
    /// Capture the publication and project revision after the owner reviews the source names.
    pub fn prepare_multisample(
        self,
        session: &ProjectSession,
    ) -> Result<MultisampleWork, HostRequestError> {
        let HostAction::Multisample(action) = self.action() else {
            self.finish(Err(HostRequestError::Unavailable), session.stamp());
            return Err(HostRequestError::Unavailable);
        };
        if self.expected_stamp() != session.stamp() || self.is_cancelled() {
            self.finish(Err(HostRequestError::Disconnected), session.stamp());
            return Err(HostRequestError::Disconnected);
        }
        let target = if action.dry_run {
            None
        } else {
            match session.prepare_mosaic_program(self.stamp, action.track) {
                Ok(target) => Some(target),
                Err(_) => {
                    self.finish(Err(HostRequestError::Failed), session.stamp());
                    return Err(HostRequestError::Failed);
                }
            }
        };
        Ok(MultisampleWork {
            request: self,
            target,
        })
    }
}

impl MultisampleWork {
    pub fn prepare(
        self,
        sources: Vec<MultisampleSource>,
    ) -> Result<PreparedMultisample, HostRequestError> {
        let request = self.request;
        let HostAction::Multisample(action) = request.action() else {
            unreachable!()
        };
        let prepared = (|| {
            if request.is_cancelled() {
                return Err(HostRequestError::Disconnected.message().into());
            }
            let expected: BTreeSet<_> = action.references.iter().map(String::as_str).collect();
            let given: BTreeSet<_> = sources
                .iter()
                .map(|source| source.reference.as_str())
                .collect();
            if expected != given
                || sources.len() != expected.len()
                || sources
                    .iter()
                    .any(|source| !valid_source_name(&source.name))
            {
                return Err(
                    "The reviewed sample collection is incomplete or has invalid names".into(),
                );
            }
            let proposal = mapping::map(&sources, action.octave, action.edge);
            let (preview, track) = if let Some(target) = self.target {
                let instrument = action.instrument(&proposal)?;
                let (program, assets) = instrument.build(&sources, || request.is_cancelled())?;
                let (preview, track) = target
                    .prepare(&instrument.name, &program, assets, &[])
                    .map_err(tools::session_error)?;
                (Some(preview), json!(track))
            } else {
                (None, json!(-1))
            };
            let presets = action.presets(&proposal, &sources);
            Ok((proposal.report(track), preview, presets))
        })();
        match prepared {
            Ok((result, preview, presets)) => Ok(PreparedMultisample {
                request,
                result,
                preview,
                presets,
            }),
            Err(error) => {
                let is_cancelled = request.is_cancelled();
                let stamp = request.stamp;
                let _ = request.reply.send(protocol::tool_response(
                    request.rpc_id,
                    Err(error),
                    Some(stamp),
                ));
                Err(if is_cancelled {
                    HostRequestError::Disconnected
                } else {
                    HostRequestError::Failed
                })
            }
        }
    }
}

impl PreparedMultisample {
    pub fn reject(self, error: HostRequestError) {
        let stamp = self.request.stamp;
        self.request.finish(Err(error), stamp);
    }

    pub fn is_cancelled(&self) -> bool {
        self.request.is_cancelled()
    }

    pub fn generated_presets(&self) -> &[GeneratedMultisamplePreset] {
        &self.presets
    }

    pub fn commit(self, session: &mut ProjectSession) -> Result<Stamp, HostRequestError> {
        self.commit_inner::<fn()>(session, || Err(HostRequestError::Unavailable))
    }

    /// Publish the reviewed files only while the request and project revision are live.
    /// The returned finalizer must own rollback until it is called after the project commit.
    pub fn commit_with_presets<F: FnOnce()>(
        self,
        session: &mut ProjectSession,
        publish: impl FnOnce() -> Result<(Vec<String>, F), HostRequestError>,
    ) -> Result<Stamp, HostRequestError> {
        self.commit_inner(session, publish)
    }

    fn commit_inner<F: FnOnce()>(
        self,
        session: &mut ProjectSession,
        publish: impl FnOnce() -> Result<(Vec<String>, F), HostRequestError>,
    ) -> Result<Stamp, HostRequestError> {
        let request = self.request;
        let published = request.publications.lock().expect("MCP catalog lock");
        let mut owner_stamp = request.owner_stamp.lock().expect("MCP stamp lock");
        let current = session.stamp();
        let mut result = self.result;
        let outcome = (|| {
            if current != request.stamp
                || *owner_stamp != Some(current)
                || published.host.version != request.version
                || published.host.sample_generation != Some(current.generation)
                || !published.host.enabled(request.tool)
                || request.reply.is_closed()
            {
                return Err(HostRequestError::Disconnected);
            }
            let save =
                matches!(&request.action, HostAction::Multisample(action) if action.save_presets);
            let files = if save {
                if !published
                    .host
                    .mosaic_presets
                    .as_ref()
                    .is_some_and(|publication| publication.allow_scan)
                    || self.presets.is_empty()
                {
                    return Err(HostRequestError::Unavailable);
                }
                let (receipts, complete) = publish()?;
                if receipts.len() != self.presets.len()
                    || receipts.iter().any(|path| {
                        !crate::valid_mosaic_sample_path(path) || !path.ends_with(".notapreset")
                    })
                {
                    return Err(HostRequestError::Failed);
                }
                Some((receipts, complete))
            } else {
                None
            };
            if request.reply.is_closed() {
                return Err(HostRequestError::Disconnected);
            }
            let stamp = if let Some(preview) = self.preview {
                session
                    .commit_preview(preview)
                    .map_err(|_| HostRequestError::Failed)?
            } else {
                current
            };
            if let Some((receipts, complete)) = files {
                complete();
                result["presets"] = json!(receipts);
            }
            Ok(stamp)
        })();
        *owner_stamp = Some(session.stamp());
        let reply = outcome
            .map(|_| result)
            .map_err(|error| error.message().to_owned());
        let _ = request.reply.send(protocol::tool_response(
            request.rpc_id,
            reply,
            Some(session.stamp()),
        ));
        outcome
    }
}
