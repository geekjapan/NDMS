// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.
// Tool contract adapted from MosaicTools.cs at ea4778c2d0b1048340542d955fdaec28642636e7.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read};
use std::sync::Arc;

use ndms_instruments::mosaic_sfz::convert_sfz;
use ndms_instruments::soundfont::{
    Sf2Preset, Sf2PresetSelector, label_mosaic_import, prepare_mosaic_soundfont,
};
use ndms_media::{Audio, WavReader};
use ndms_project::PreparedAudio;
use ndms_session::{
    EditPreview, PreparedFactoryMosaicPreset, PreparedMosaicProgram, ProjectSession, Stamp, TrackId,
};
use serde_json::{Value, json};

use crate::{HostAction, HostRequest, HostRequestError, protocol};

const MAX_SFZ_TEXT_BYTES: usize = 4 * 1024 * 1024;
const MAX_SFZ_FRAMES: usize = 16 * 1024 * 1024;
const MAX_SFZ_WAV_BYTES: u64 = 128 * 1024 * 1024;
const INPUT_FAILED: &str = "Could not read an approved Mosaic input";
const NO_ZONES: &str = "The selection produced no playable Mosaic zones";

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum MosaicImportFormat {
    Sf2,
    Sfz,
}

impl MosaicImportFormat {
    pub(crate) fn tool(name: &str) -> Option<Self> {
        match name {
            "import_sf2" => Some(Self::Sf2),
            "import_sfz" => Some(Self::Sfz),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Sf2 => "SF2",
            Self::Sfz => "SFZ",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MosaicImportGrant {
    pub format: MosaicImportFormat,
    pub reference: String,
}

impl MosaicImportGrant {
    pub(crate) fn valid(&self) -> bool {
        self.reference
            .strip_prefix("ndms-mosaic:")
            .is_some_and(|token| {
                (1..=64).contains(&token.len())
                    && token
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MosaicImportRequest {
    pub reference: String,
    pub track: Option<TrackId>,
    pub options: MosaicImportOptions,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MosaicImportOptions {
    Sf2(String),
    Sfz(String),
}

impl MosaicImportOptions {
    pub fn format(&self) -> MosaicImportFormat {
        match self {
            Self::Sf2(_) => MosaicImportFormat::Sf2,
            Self::Sfz(_) => MosaicImportFormat::Sfz,
        }
    }
}

pub(crate) fn parse(
    args: &Value,
    grant: &MosaicImportGrant,
) -> Result<MosaicImportRequest, String> {
    if args["path"].as_str() != Some(grant.reference.as_str()) {
        return Err(
            "Use the Mosaic import reference explicitly granted by the project owner".into(),
        );
    }
    let track = if args["trackId"].is_null() || args["trackId"].as_i64().is_some_and(|id| id <= 0) {
        None
    } else {
        Some(crate::tools::track_id(args)?)
    };
    let option = match grant.format {
        MosaicImportFormat::Sf2 => &args["preset"],
        MosaicImportFormat::Sfz => &args["controllers"],
    };
    let option = if option.is_null() {
        ""
    } else {
        option.as_str().ok_or("Import selection must be a string")?
    };
    validate_selection(option)?;
    Ok(MosaicImportRequest {
        reference: grant.reference.clone(),
        track,
        options: match grant.format {
            MosaicImportFormat::Sf2 => MosaicImportOptions::Sf2(option.into()),
            MosaicImportFormat::Sfz => MosaicImportOptions::Sfz(option.into()),
        },
    })
}

fn validate_selection(option: &str) -> Result<(), &'static str> {
    if option.len() > 4096 || option.chars().any(char::is_control) {
        return Err("Import selection exceeds its text limits");
    }
    Ok(())
}

impl MosaicImportRequest {
    pub fn destination(&self, session: &ProjectSession) -> Result<Option<TrackId>, &'static str> {
        match self.track {
            Some(track) if session.is_mosaic_track(track) => Ok(Some(track)),
            Some(_) if self.options.format() == MosaicImportFormat::Sf2 => {
                Err("The target track must contain a native Mosaic instrument")
            }
            _ => Ok(None),
        }
    }
}

pub struct MosaicImportWork {
    request: HostRequest,
    target: PreparedMosaicProgram,
}

pub struct PreparedMosaicImport {
    request: HostRequest,
    edit: MosaicImportEdit,
}

pub struct MosaicImportEdit {
    preview: EditPreview,
    track: TrackId,
    report: Value,
}

impl MosaicImportEdit {
    pub fn summary(&self) -> &str {
        self.report["summary"]
            .as_str()
            .expect("Mosaic import summary")
    }

    pub fn commit(self, session: &mut ProjectSession) -> Result<Stamp, HostRequestError> {
        session
            .commit_preview(self.preview)
            .map_err(|_| HostRequestError::Failed)
    }
}

impl HostRequest {
    pub fn prepare_mosaic_import(
        self,
        session: &ProjectSession,
    ) -> Result<MosaicImportWork, HostRequestError> {
        let stamp = session.stamp();
        if stamp != self.stamp || self.is_cancelled() {
            self.finish(Err(HostRequestError::Disconnected), stamp);
            return Err(HostRequestError::Disconnected);
        }
        let HostAction::MosaicImport(action) = &self.action else {
            self.finish(Err(HostRequestError::Unavailable), stamp);
            return Err(HostRequestError::Unavailable);
        };
        match action.destination(session).and_then(|track| {
            session
                .prepare_mosaic_program(stamp, track)
                .map_err(|_| "Could not prepare the Mosaic track")
        }) {
            Ok(target) => Ok(MosaicImportWork {
                request: self,
                target,
            }),
            Err(message) => {
                let _ = self.reply.send(protocol::tool_response(
                    self.rpc_id,
                    Err(message.into()),
                    Some(stamp),
                ));
                Err(HostRequestError::Failed)
            }
        }
    }
}

impl MosaicImportWork {
    pub fn is_cancelled(&self) -> bool {
        self.request.is_cancelled()
    }

    pub fn prepare(
        self,
        source: File,
        open_dependency: impl FnMut(&str) -> io::Result<Option<File>>,
        cancelled: impl Fn() -> bool,
    ) -> Result<PreparedMosaicImport, HostRequestError> {
        let request = self.request;
        let HostAction::MosaicImport(action) = &request.action else {
            unreachable!("only Mosaic imports can be prepared");
        };
        match prepare(
            self.target,
            &action.options,
            source,
            open_dependency,
            ImportAudience::Mcp,
            || cancelled() || request.is_cancelled(),
        ) {
            Ok(edit) => Ok(PreparedMosaicImport { request, edit }),
            Err(message) => {
                let _ = request.reply.send(protocol::tool_response(
                    request.rpc_id,
                    Err(message.into()),
                    Some(request.stamp),
                ));
                Err(HostRequestError::Failed)
            }
        }
    }

    pub fn reject(self, error: HostRequestError) {
        let stamp = self.request.stamp;
        self.request.finish(Err(error), stamp);
    }
}

impl PreparedMosaicImport {
    pub fn reject(self, error: HostRequestError) {
        let stamp = self.request.stamp;
        self.request.finish(Err(error), stamp);
    }

    pub fn commit(self, session: &mut ProjectSession) -> Result<Stamp, HostRequestError> {
        let request = self.request;
        let stamp = session.stamp();
        let publications = request.publications.lock().expect("MCP catalog lock");
        let mut owner_stamp = request.owner_stamp.lock().expect("MCP stamp lock");
        let valid = stamp == request.stamp
            && !request.reply.is_closed()
            && publications.host.version == request.version
            && publications.host.enabled(request.tool)
            && *owner_stamp == Some(stamp);
        let result = if valid {
            session
                .commit_preview(self.edit.preview)
                .map_err(|_| HostRequestError::Failed)
        } else {
            Err(HostRequestError::Disconnected)
        };
        let response = result
            .map(|_| {
                let mut report = self.edit.report;
                report["trackId"] = json!(self.edit.track);
                report
            })
            .map_err(|error| error.message().into());
        let new_stamp = session.stamp();
        *owner_stamp = Some(new_stamp);
        let _ = request.reply.send(protocol::tool_response(
            request.rpc_id,
            response,
            Some(new_stamp),
        ));
        result
    }
}

pub fn prepare_local_mosaic_import(
    target: PreparedMosaicProgram,
    options: &MosaicImportOptions,
    source: File,
    open_dependency: impl FnMut(&str) -> io::Result<Option<File>>,
    cancelled: impl Fn() -> bool,
) -> Result<MosaicImportEdit, &'static str> {
    prepare(
        target,
        options,
        source,
        open_dependency,
        ImportAudience::Desktop,
        cancelled,
    )
}

#[derive(Clone, Copy)]
enum ImportAudience {
    Mcp,
    Desktop,
    Script,
}

fn prepare(
    target: PreparedMosaicProgram,
    options: &MosaicImportOptions,
    source: File,
    open_dependency: impl FnMut(&str) -> io::Result<Option<File>>,
    audience: ImportAudience,
    cancelled: impl Fn() -> bool,
) -> Result<MosaicImportEdit, &'static str> {
    let StagedMosaicImport {
        program,
        samples,
        parameters,
        report,
    } = stage(options, source, open_dependency, audience, &cancelled)?;
    let (preview, track) = target
        .prepare("Mosaic", &program, samples, &parameters)
        .map_err(|_| "Could not install the prepared Mosaic program")?;
    Ok(MosaicImportEdit {
        preview,
        track,
        report,
    })
}

/// Prepare an import from approved handles for a later script command batch.
pub fn prepare_script_mosaic_import(
    options: &MosaicImportOptions,
    source: File,
    open_dependency: impl FnMut(&str) -> io::Result<Option<File>>,
    cancelled: impl Fn() -> bool,
) -> Result<(PreparedFactoryMosaicPreset, Value), &'static str> {
    prepare_preset(
        options,
        source,
        open_dependency,
        ImportAudience::Script,
        cancelled,
    )
}

/// Stage a user-selected program for a later card or rack edit. Keep the
/// desktop parameter mapping and defer all project changes until confirmation.
pub fn prepare_desktop_mosaic_preset(
    options: &MosaicImportOptions,
    source: File,
    open_dependency: impl FnMut(&str) -> io::Result<Option<File>>,
    cancelled: impl Fn() -> bool,
) -> Result<(PreparedFactoryMosaicPreset, Value), &'static str> {
    prepare_preset(
        options,
        source,
        open_dependency,
        ImportAudience::Desktop,
        cancelled,
    )
}

fn prepare_preset(
    options: &MosaicImportOptions,
    source: File,
    open_dependency: impl FnMut(&str) -> io::Result<Option<File>>,
    audience: ImportAudience,
    cancelled: impl Fn() -> bool,
) -> Result<(PreparedFactoryMosaicPreset, Value), &'static str> {
    match options {
        MosaicImportOptions::Sf2(selection) | MosaicImportOptions::Sfz(selection) => {
            validate_selection(selection)?;
        }
    }
    let StagedMosaicImport {
        program,
        samples,
        parameters,
        report,
    } = stage(options, source, open_dependency, audience, &cancelled)?;
    let preset = PreparedFactoryMosaicPreset::from_import(program, samples, parameters)
        .map_err(|_| "Could not install the prepared Mosaic program")?;
    check_cancelled(&cancelled)?;
    Ok((preset, report))
}

struct StagedMosaicImport {
    program: String,
    samples: Vec<PreparedAudio>,
    parameters: Vec<(&'static str, f32)>,
    report: Value,
}

fn stage(
    options: &MosaicImportOptions,
    source: File,
    open_dependency: impl FnMut(&str) -> io::Result<Option<File>>,
    audience: ImportAudience,
    cancelled: &impl Fn() -> bool,
) -> Result<StagedMosaicImport, &'static str> {
    check_cancelled(cancelled)?;
    let script = matches!(audience, ImportAudience::Script);
    let (program, samples, parameters, report) = match options {
        MosaicImportOptions::Sf2(preset) => {
            if !source.metadata().is_ok_and(|m| m.is_file()) {
                return Err(INPUT_FAILED);
            }
            let import = prepare_mosaic_soundfont(source, "SoundFont", preset_selector(preset)?)
                .map_err(|error| match error {
                    ndms_instruments::soundfont::Sf2ImportError::PresetNotFound => {
                        "The requested SF2 preset does not exist"
                    }
                    _ => "Could not decode the approved SF2 within its import limits",
                })?;
            let r = &import.report;
            let sample_count = import.samples.len();
            let ignored = ignored(r.ignored.iter().map(|(&k, &v)| (k, v)));
            let label: fn(&Sf2Preset) -> String =
                if script { preset_address } else { preset_label };
            let mut program = import.program;
            if !script {
                label_mosaic_import(&mut program, None, &label(&import.preset));
            }
            (
                program,
                import
                    .samples
                    .into_iter()
                    .map(|sample| (sample, 1))
                    .collect(),
                import.parameter_overrides,
                report_with_summary(
                    json!({
                        "preset": label(&import.preset),
                        "imported": r.imported,
                        "skipped": r.missing,
                        "groups": r.groups,
                        "samples": sample_count,
                        "presets": import.presets.iter().map(label).collect::<Vec<_>>(),
                    }),
                    r.imported,
                    &ignored,
                    script,
                ),
            )
        }
        MosaicImportOptions::Sfz(controllers) => {
            prepare_sfz(source, controllers, open_dependency, script, cancelled).map(
                |(program, samples, parameters, report)| {
                    (
                        program,
                        samples,
                        if matches!(audience, ImportAudience::Desktop) {
                            parameters
                        } else {
                            Vec::new()
                        },
                        report,
                    )
                },
            )?
        }
    };
    if samples.is_empty() || report["imported"].as_u64() == Some(0) {
        return Err(NO_ZONES);
    }
    let samples = samples
        .into_iter()
        .map(|(audio, channels)| {
            check_cancelled(cancelled)?;
            PreparedAudio::stage(Arc::new(audio), channels)
                .map_err(|_| "Could not stage Mosaic sample audio")
        })
        .collect::<Result<Vec<_>, _>>()?;
    check_cancelled(cancelled)?;
    Ok(StagedMosaicImport {
        program,
        samples,
        parameters,
        report,
    })
}

type ConvertedSfz = (String, Vec<(Audio, u16)>, Vec<(&'static str, f32)>, Value);

fn prepare_sfz(
    source: File,
    controllers: &str,
    mut open_dependency: impl FnMut(&str) -> io::Result<Option<File>>,
    script: bool,
    cancelled: &impl Fn() -> bool,
) -> Result<ConvertedSfz, &'static str> {
    let text = read_text(source, MAX_SFZ_TEXT_BYTES)?;
    let mut bytes_left = MAX_SFZ_TEXT_BYTES - text.len();
    let mut error = None;
    let import = convert_sfz(
        "Instrument.sfz",
        &text,
        &controller_values(controllers),
        |name| {
            if error.is_some() {
                return None;
            }
            match check_cancelled(cancelled).and_then(|_| {
                let Some(file) = open_dependency(name).map_err(|_| INPUT_FAILED)? else {
                    return Ok(None);
                };
                let body = read_text(file, bytes_left)?;
                bytes_left -= body.len();
                Ok(Some(body))
            }) {
                Ok(body) => body,
                Err(message) => {
                    error = Some(message);
                    None
                }
            }
        },
        |name| Some(name.to_owned()),
    );
    if let Some(message) = error {
        return Err(message);
    }
    let import = import.map_err(|_| "Could not parse the approved SFZ within its import limits")?;
    if import.summary.missing_includes > 0 {
        return Err("Select every SFZ include referenced by the instrument");
    }
    let mut frames_left = MAX_SFZ_FRAMES;
    let mut wav_bytes_left = MAX_SFZ_WAV_BYTES;
    let mut samples = Vec::with_capacity(import.sample_paths.len());
    for path in import.sample_paths {
        check_cancelled(cancelled)?;
        if !path
            .rsplit_once('.')
            .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("wav"))
        {
            return Err("This SFZ import requires WAV samples");
        }
        let file = open_dependency(&path)
            .map_err(|_| INPUT_FAILED)?
            .ok_or("Select every WAV sample used by the SFZ articulation")?;
        let metadata = file.metadata().map_err(|_| INPUT_FAILED)?;
        if !metadata.is_file() {
            return Err(INPUT_FAILED);
        }
        wav_bytes_left = wav_bytes_left
            .checked_sub(metadata.len())
            .ok_or("The SFZ articulation exceeds the input WAV byte limit")?;
        let mut wav = WavReader::open(file).map_err(|_| "Could not decode an approved SFZ WAV")?;
        frames_left = frames_left
            .checked_sub(wav.len())
            .ok_or("The SFZ articulation exceeds the decoded frame limit")?;
        if wav.is_empty() {
            return Err("An SFZ sample has no audio frames");
        }
        let mut frames = vec![[0.; 2]; wav.len()];
        if wav.read_frames(0, &mut frames).map_err(|_| INPUT_FAILED)? != frames.len() {
            return Err(INPUT_FAILED);
        }
        samples.push((
            Audio {
                sample_rate: wav.sample_rate(),
                frames,
            },
            wav.channels(),
        ));
    }
    let r = &import.summary;
    let ignored = ignored(r.ignored.iter().map(|(k, &v)| (k.as_str(), v)));
    let controllers: Vec<_> = r
        .cc_state
        .iter()
        .map(|(cc, value)| {
            let mut text = format!("cc{cc}={value}");
            if !script
                && let Some(label) = r.cc_labels.get(cc).and_then(|label| metadata_label(label))
            {
                text.push(' ');
                text.push_str(label);
            }
            text
        })
        .collect();
    let mut report = json!({
        "regions": r.regions,
        "imported": r.imported,
        "groups": r.groups,
        "includes": r.includes,
        "missing": r.missing,
        "controllers": controllers,
    });
    if script {
        report["samples"] = json!(samples.len());
    }
    Ok((
        import.program,
        samples,
        import.parameter_overrides,
        report_with_summary(report, r.imported, &ignored, script),
    ))
}

fn check_cancelled(cancelled: &impl Fn() -> bool) -> Result<(), &'static str> {
    if cancelled() {
        Err("The import is no longer active")
    } else {
        Ok(())
    }
}

fn read_bytes(file: File, limit: usize) -> Result<Vec<u8>, &'static str> {
    let metadata = file.metadata().map_err(|_| INPUT_FAILED)?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(INPUT_FAILED);
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| INPUT_FAILED)?;
    if bytes.len() > limit {
        return Err(INPUT_FAILED);
    }
    Ok(bytes)
}

fn read_text(file: File, limit: usize) -> Result<String, &'static str> {
    let bytes = read_bytes(file, limit)?;
    let mut text = String::from_utf8(bytes).map_err(|_| "SFZ source must use UTF-8 text")?;
    if text.starts_with('\u{feff}') {
        text.drain(..3);
    }
    Ok(text)
}

fn preset_selector(preset: &str) -> Result<Sf2PresetSelector<'_>, &'static str> {
    if preset.is_empty() {
        return Ok(Sf2PresetSelector::Default);
    }
    if let Some((bank, program)) = preset.split_once(':')
        && let (Ok(bank), Ok(program)) = (bank.trim().parse::<i32>(), program.trim().parse::<i32>())
    {
        return Ok(Sf2PresetSelector::BankProgram {
            bank: bank.try_into().map_err(|_| "Invalid SF2 preset bank")?,
            program: program
                .try_into()
                .map_err(|_| "Invalid SF2 preset program")?,
        });
    }
    Ok(Sf2PresetSelector::Name(preset))
}

fn controller_values(text: &str) -> BTreeMap<u8, u8> {
    text.split(',')
        .filter_map(|part| {
            let (key, value) = part.split_once('=')?;
            let key: u8 = key.trim().trim_start_matches(['c', 'C']).parse().ok()?;
            let value: u8 = value.trim().parse().ok()?;
            (key <= 127 && value <= 127).then_some((key, value))
        })
        .collect()
}

fn metadata_label(label: &str) -> Option<&str> {
    (!label.is_empty()
        && label.len() <= 128
        && !label.contains(['/', '\\', ':'])
        && !label.chars().any(char::is_control))
    .then_some(label)
}

fn preset_label(preset: &Sf2Preset) -> String {
    if metadata_label(&preset.name).is_some() {
        preset.label()
    } else {
        preset_address(preset)
    }
}

fn preset_address(preset: &Sf2Preset) -> String {
    format!("{:03}:{:03}", preset.bank, preset.program)
}

fn ignored<'a>(items: impl Iterator<Item = (&'a str, usize)>) -> Vec<(&'a str, usize)> {
    let mut ignored = items.collect::<Vec<_>>();
    ignored.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    ignored
}

fn ignored_rows(ignored: &[(&str, usize)]) -> Vec<String> {
    ignored
        .iter()
        .map(|(key, count)| format!("{key} ({count})"))
        .collect()
}

fn report_with_summary(
    mut report: Value,
    imported: usize,
    ignored: &[(&str, usize)],
    script: bool,
) -> Value {
    if script {
        report["summary"] = json!(summary(imported, &[]));
        report["ignoredFamilies"] = json!(ignored.len());
    } else {
        report["summary"] = json!(summary(imported, ignored));
        report["ignored"] = json!(ignored_rows(ignored));
    }
    report
}

fn summary(imported: usize, ignored: &[(&str, usize)]) -> String {
    let mut text = format!(
        "Imported {imported} zone{}",
        if imported == 1 { "" } else { "s" }
    );
    if !ignored.is_empty() {
        let families: Vec<_> = ignored.iter().take(4).map(|(key, _)| *key).collect();
        text.push_str("; ignored: ");
        text.push_str(&families.join(", "));
    }
    text
}
