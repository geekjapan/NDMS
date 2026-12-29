// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS.
// Adapted from MosaicTools.cs, MosaicLibrary.cs and PresetModel.cs at ea4778c2.

use std::collections::BTreeMap;
use std::fmt::Write;

use ndms_instruments::{MOSAIC_SAMPLE_PREFIX, REGISTRATIONS};
use ndms_project::PreparedAudio;
use ndms_session::{
    EditPreview, MosaicSample, PreparedMosaicPresetProgram, ProjectSession, Stamp, TrackId,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{HostAction, HostRequest, HostRequestError, protocol};

const MOSAIC: i32 = 17;
const MAX_PROGRAM_BYTES: usize = 4 * 1024 * 1024;
const MAX_FILES: usize = 4096;
const INVALID: &str = "Invalid Mosaic preset";

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct MosaicPresetRow {
    pub name: String,
    pub kind: MosaicPresetKind,
    pub folder: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MosaicPresetKind {
    Factory,
    Sfz,
    Pack,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Publication {
    pub revision: u64,
    pub rows: Vec<MosaicPresetRow>,
    pub allow_scan: bool,
}

pub(crate) fn valid_rows(rows: &[MosaicPresetRow]) -> bool {
    rows.len() <= 512
        && rows.iter().all(|row| {
            row.kind != MosaicPresetKind::Factory
                && valid_mosaic_label(&row.name)
                && valid_mosaic_label(&row.folder)
        })
}

impl Publication {
    pub(crate) fn query(&self) -> Value {
        let rows: Vec<_> = factory_rows().chain(self.rows.iter().cloned()).collect();
        json!(rows)
    }
}

pub fn valid_mosaic_label(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= 120
        && !value.starts_with('.')
        && !value.contains(|ch: char| ch.is_control() || matches!(ch, '/' | '\\' | ':'))
}

pub fn valid_mosaic_storage_directory(value: &str) -> bool {
    value.strip_prefix(".package-").is_some_and(|suffix| {
        suffix.len() == 12 && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
    })
}

pub fn valid_mosaic_sample_path(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 1024
        && !value.contains(|ch: char| ch.is_control() || matches!(ch, '\\' | ':'))
        && value.split('/').enumerate().all(|(depth, part)| {
            !part.is_empty()
                && part.len() <= 255
                && (!part.starts_with('.')
                    || (depth == 0 && valid_mosaic_storage_directory(part) && value.contains('/')))
        })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct MosaicPresetDocument {
    format_version: u32,
    pub display_name: String,
    #[serde(rename = "Type")]
    device_type: String,
    device_name: String,
    builtin_kind: i32,
    #[serde(default)]
    params: Vec<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    named_params: Option<BTreeMap<String, f32>>,
    #[serde(default)]
    mosaic_program: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mosaic_source: Option<String>,
    #[serde(default)]
    plugin_id: String,
    #[serde(default)]
    state_base64: String,
}

pub struct MosaicPresetPlan {
    pub program: Option<String>,
    pub sample_paths: Vec<String>,
    parameters: BTreeMap<String, f32>,
}

impl MosaicPresetPlan {
    /// Leave out the zones of the samples that could not be read, and count them as an import
    /// does. The rest of the preset still plays, as in Nota (MosaicProgram.cpp 163-233).
    pub fn with_readable<T>(mut self, samples: Vec<Option<T>>) -> (Self, Vec<T>) {
        if samples.iter().all(Option::is_some) {
            return (self, samples.into_iter().flatten().collect());
        }
        let mut left = 0;
        let slots: Vec<_> = samples
            .iter()
            .map(|sample| {
                sample.as_ref()?;
                left += 1;
                Some(left - 1)
            })
            .collect();
        let slot = |file: usize| slots.get(file).copied().flatten();
        if let Some(program) = self.program.take() {
            let mut text = String::new();
            let mut files = 0;
            let mut missing = 0;
            for line in program.lines() {
                if line.starts_with("file ") {
                    if let Some(slot) = slot(files) {
                        writeln!(text, "file {MOSAIC_SAMPLE_PREFIX}{slot}").unwrap();
                    }
                    files += 1;
                } else if let Some(file) = ndms_instruments::mosaic_zone_file(line) {
                    let Some(slot) = slot(file) else {
                        missing += 1;
                        continue;
                    };
                    text.push_str("zone");
                    for field in line.split_ascii_whitespace().skip(1) {
                        if field.starts_with("f=") {
                            write!(text, " f={slot}").unwrap();
                        } else {
                            write!(text, " {field}").unwrap();
                        }
                    }
                    text.push('\n');
                } else {
                    writeln!(text, "{line}").unwrap();
                }
            }
            writeln!(text, "report miss={missing}").unwrap();
            self.program = Some(text);
        }
        let mut kept = samples.iter().map(Option::is_some);
        self.sample_paths.retain(|_| kept.next().unwrap_or(false));
        (self, samples.into_iter().flatten().collect())
    }
}

impl MosaicPresetDocument {
    pub fn from_program(
        name: &str,
        program: &str,
        relative_sample_paths: &[String],
        params: &[(&str, f32)],
    ) -> Result<Self, &'static str> {
        if !valid_mosaic_label(name)
            || program.len() > MAX_PROGRAM_BYTES
            || relative_sample_paths.len() > MAX_FILES
            || relative_sample_paths
                .iter()
                .any(|path| !valid_mosaic_sample_path(path))
        {
            return Err(INVALID);
        }
        let mut canonical = String::new();
        for line in program.lines() {
            let mut fields = line.split_ascii_whitespace();
            if fields.next() == Some("file") {
                let path = fields
                    .next()
                    .and_then(|token| token.strip_prefix(MOSAIC_SAMPLE_PREFIX))
                    .and_then(|token| token.parse::<usize>().ok())
                    .and_then(|index| relative_sample_paths.get(index))
                    .filter(|_| fields.next().is_none())
                    .ok_or(INVALID)?;
                writeln!(canonical, "file samples:{}", mosaic_escape(path)).unwrap();
            } else {
                writeln!(canonical, "{line}").unwrap();
            }
        }
        let preset = Self {
            format_version: 1,
            display_name: name.into(),
            device_type: "builtin-instrument".into(),
            device_name: "Nota Mosaic".into(),
            builtin_kind: MOSAIC,
            params: Vec::new(),
            named_params: Some(
                params
                    .iter()
                    .map(|&(key, value)| (key.into(), value))
                    .collect(),
            ),
            mosaic_program: Some(canonical),
            mosaic_source: None,
            plugin_id: String::new(),
            state_base64: String::new(),
        };
        preset.plan()?;
        Ok(preset)
    }

    pub fn read(bytes: &[u8], fallback_name: &str) -> Result<Self, &'static str> {
        if bytes.len() > MAX_PROGRAM_BYTES {
            return Err(INVALID);
        }
        let mut preset: Self = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
        if preset.display_name.is_empty() {
            preset.display_name = fallback_name.into();
        }
        preset.plan()?;
        Ok(preset)
    }

    pub fn row(&self, folder: &str) -> MosaicPresetRow {
        let sfz = self.mosaic_program.as_ref().is_some_and(|program| {
            program.lines().any(|line| {
                let mut fields = line.split_ascii_whitespace();
                fields.next() == Some("source") && fields.next() == Some("sfz")
            })
        });
        MosaicPresetRow {
            name: self.display_name.clone(),
            folder: folder.into(),
            kind: if sfz {
                MosaicPresetKind::Sfz
            } else {
                MosaicPresetKind::Pack
            },
        }
    }

    pub fn plan(&self) -> Result<MosaicPresetPlan, &'static str> {
        if self.format_version != 1
            || self.builtin_kind != MOSAIC
            || self.device_type != "builtin-instrument"
            || !self.plugin_id.is_empty()
            || !self.state_base64.is_empty()
            || self.mosaic_source.is_some()
            || !valid_mosaic_label(&self.display_name)
        {
            return Err(INVALID);
        }
        let mut plan = MosaicPresetPlan {
            program: None,
            sample_paths: Vec::new(),
            parameters: self.named_params.clone().unwrap_or_default(),
        };
        if plan.parameters.len() > 128
            || plan
                .parameters
                .values()
                .any(|value| !(0.0..=1.0).contains(value))
        {
            return Err(INVALID);
        }
        let Some(program) = self
            .mosaic_program
            .as_deref()
            .filter(|text| !text.is_empty())
        else {
            return Ok(plan);
        };
        if program.len() > MAX_PROGRAM_BYTES {
            return Err(INVALID);
        }
        let mut normalized = String::from("mosaic 1\n");
        writeln!(normalized, "name {}", mosaic_escape(&self.display_name)).unwrap();
        let mut version = false;
        let mut zones = 0;
        for line in program.lines() {
            let mut fields = line.split_ascii_whitespace();
            match fields.next() {
                None | Some("name") => (),
                Some("mosaic")
                    if !version && fields.next() == Some("1") && fields.next().is_none() =>
                {
                    version = true;
                }
                Some("file") => {
                    let path = fields
                        .next()
                        .and_then(mosaic_unescape)
                        .and_then(|token| token.strip_prefix("samples:").map(str::to_owned))
                        .filter(|path| valid_mosaic_sample_path(path))
                        .filter(|_| fields.next().is_none())
                        .ok_or(INVALID)?;
                    writeln!(
                        normalized,
                        "file {MOSAIC_SAMPLE_PREFIX}{}",
                        plan.sample_paths.len()
                    )
                    .unwrap();
                    plan.sample_paths.push(path);
                }
                Some("source") => {
                    let source = fields
                        .next()
                        .filter(|kind| matches!(*kind, "sfz" | "folder" | "files" | "sample"))
                        .ok_or(INVALID)?;
                    writeln!(normalized, "source {source}").unwrap();
                }
                Some("pack") => {
                    let id = fields
                        .next()
                        .and_then(mosaic_unescape)
                        .filter(|id| valid_mosaic_label(id))
                        .ok_or(INVALID)?;
                    let name = fields
                        .next()
                        .and_then(mosaic_unescape)
                        .filter(|name| valid_mosaic_label(name))
                        .ok_or(INVALID)?;
                    writeln!(
                        normalized,
                        "pack {} {}",
                        mosaic_escape(&id),
                        mosaic_escape(&name)
                    )
                    .unwrap();
                }
                Some("group") => {
                    normalized.push_str("group");
                    for field in fields {
                        if let Some(name) = field.strip_prefix("name=")
                            && !mosaic_unescape(name).is_some_and(|name| valid_mosaic_label(&name))
                        {
                            continue;
                        }
                        write!(normalized, " {field}").unwrap();
                    }
                    normalized.push('\n');
                }

                Some("zone") => {
                    zones += 1;
                    writeln!(normalized, "{line}").unwrap();
                }
                // The imported source and report can carry paths from another machine.
                // Nota also skips a record it does not know (MosaicProgram.cpp 64-116).
                Some(_) => (),
            }
            if plan.sample_paths.len() > MAX_FILES
                || zones > ndms_instruments::mosaic_sfz::MAX_REGIONS
            {
                return Err(INVALID);
            }
        }
        if !version || zones == 0 || plan.sample_paths.is_empty() {
            return Err(INVALID);
        }
        plan.program = Some(normalized);
        Ok(plan)
    }
}

pub fn mosaic_escape(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for ch in value.chars() {
        if ch <= ' ' || matches!(ch, '%' | '=') {
            write!(encoded, "%{:02X}", u32::from(ch)).unwrap();
        } else {
            encoded.push(ch);
        }
    }
    encoded
}

pub fn mosaic_unescape(token: &str) -> Option<String> {
    let mut output = Vec::with_capacity(token.len());
    let mut input = token.as_bytes().iter().copied();
    while let Some(byte) = input.next() {
        if byte == b'%' {
            let high = char::from(input.next()?).to_digit(16)?;
            let low = char::from(input.next()?).to_digit(16)?;
            output.push(((high << 4) | low) as u8);
        } else {
            output.push(byte);
        }
    }
    String::from_utf8(output).ok()
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MosaicPresetSelection {
    Factory(usize),
    Library(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub enum MosaicPackAction {
    Scan,
    Load {
        preset: MosaicPresetSelection,
        row: MosaicPresetRow,
        track: Option<TrackId>,
        chain: Option<usize>,
    },
}

pub(crate) fn parse(
    name: &str,
    args: &Value,
    library: &Publication,
) -> Result<Option<MosaicPackAction>, &'static str> {
    if name == "scan_sample_packs" {
        return Ok(Some(MosaicPackAction::Scan));
    }
    let name = args["name"]
        .as_str()
        .filter(|name| valid_mosaic_label(name))
        .ok_or(INVALID)?;
    let folder = args["folder"].as_str();
    if folder.is_some_and(|name| !valid_mosaic_label(name)) {
        return Err(INVALID);
    }
    let track = (args["trackId"].as_i64().unwrap_or(-1) > 0)
        .then(|| crate::tools::track_id(args).map_err(|_| INVALID))
        .transpose()?;
    let chain = args["chain"]
        .as_i64()
        .filter(|chain| *chain >= 0)
        .map(|chain| usize::try_from(chain).map_err(|_| INVALID))
        .transpose()?;
    let hit = factory_rows()
        .enumerate()
        .find(|(_, row)| case_matches(&row.name, name))
        .map(|(index, row)| (MosaicPresetSelection::Factory(index), row))
        .or_else(|| {
            let (index, row) = library.rows.iter().enumerate().find(|(_, row)| {
                case_matches(&row.name, name)
                    && folder.is_none_or(|folder| case_matches(&row.folder, folder))
            })?;
            Some((MosaicPresetSelection::Library(index), row.clone()))
        });
    Ok(hit.map(|(preset, row)| MosaicPackAction::Load {
        preset,
        row,
        track,
        chain,
    }))
}

fn case_matches(a: &str, b: &str) -> bool {
    a == b || a.to_lowercase() == b.to_lowercase()
}

pub(crate) fn factory_rows() -> impl Iterator<Item = MosaicPresetRow> {
    ndms_instruments::factory_mosaic::factory_mosaic_presets()
        .iter()
        .map(|preset| MosaicPresetRow {
            name: preset.name.into(),
            folder: preset.folder.into(),
            kind: MosaicPresetKind::Factory,
        })
}

pub fn prepare_mosaic_factory(
    index: usize,
    cancelled: impl Fn() -> bool,
) -> Result<(MosaicPresetPlan, Vec<PreparedAudio>), &'static str> {
    let preset = ndms_instruments::factory_mosaic::factory_mosaic_presets()
        .get(index)
        .ok_or(INVALID)?;
    let mut plan = MosaicPresetPlan {
        program: None,
        sample_paths: Vec::new(),
        parameters: preset
            .parameters()
            .into_iter()
            .map(|(key, value)| (key.into(), value))
            .collect(),
    };
    let mut samples = Vec::new();
    if let Some(program) = preset.program() {
        plan.program = Some(program.text);
        for sample in program.samples {
            if cancelled() {
                return Err("The request is no longer active");
            }
            let audio = sample.render();
            plan.sample_paths.push(sample.file_name);
            samples.push(PreparedAudio::stage(std::sync::Arc::new(audio), 2).map_err(|_| INVALID)?);
        }
    }
    Ok((plan, samples))
}

pub fn mosaic_pack_folders(
    folder: &str,
    id: &str,
    collection: &str,
    sources: &[crate::MultisampleSource],
) -> Result<Vec<MosaicPresetDocument>, &'static str> {
    let mapped = crate::multisample::mapping::map(sources, None, 12);
    let generated: Vec<_> = mapped
        .instruments
        .iter()
        .filter_map(|instrument| {
            instrument
                .pack_program(sources)
                .map(|(program, paths)| (instrument.name.as_str(), program, paths))
        })
        .collect();
    let count = generated.len();
    generated
        .into_iter()
        .map(|(name, program, paths)| {
            let name = if count == 1 { folder } else { name };
            let program = program.replacen(
                "source folder sample-pack\n",
                &format!(
                    "source folder samples:{}\npack {} {}\n",
                    mosaic_escape(collection),
                    mosaic_escape(id),
                    mosaic_escape(folder)
                ),
                1,
            );
            let paths: Vec<_> = paths
                .iter()
                .map(|path| format!("{collection}/{path}"))
                .collect();
            MosaicPresetDocument::from_program(name, &program, &paths, &[])
        })
        .collect()
}

impl MosaicPresetPlan {
    fn overrides(&self) -> Vec<(&'static str, f32)> {
        REGISTRATIONS
            .iter()
            .find(|r| r.kind == MOSAIC)
            .expect("Mosaic registration")
            .parameters
            .iter()
            .filter(|param| param.id != "view")
            .map(|param| {
                (
                    param.id,
                    self.parameters
                        .get(param.id)
                        .copied()
                        .unwrap_or(param.default),
                )
            })
            .collect()
    }
}

pub struct PreparedMosaicPreset {
    request: HostRequest,
    preview: EditPreview,
    track: TrackId,
}

impl HostRequest {
    pub fn prepare_mosaic_preset_at(
        self,
        session: &ProjectSession,
    ) -> Result<MosaicPresetLoadWork, HostRequestError> {
        let stamp = session.stamp();
        if self.is_cancelled() || stamp != self.stamp {
            self.finish(Err(HostRequestError::Disconnected), stamp);
            return Err(HostRequestError::Disconnected);
        }
        let HostAction::MosaicPack(MosaicPackAction::Load {
            row, track, chain, ..
        }) = self.action()
        else {
            self.finish(Err(HostRequestError::Unavailable), stamp);
            return Err(HostRequestError::Unavailable);
        };
        match session.prepare_mosaic_preset(stamp, *track, *chain, &row.name) {
            Ok(Some(work)) => Ok(MosaicPresetLoadWork {
                request: self,
                work,
            }),
            Ok(None) => {
                self.finish(Ok(crate::HostOutcome::MosaicChainMissing), stamp);
                Err(HostRequestError::Unavailable)
            }
            Err(_) => {
                self.finish(Err(HostRequestError::Failed), stamp);
                Err(HostRequestError::Failed)
            }
        }
    }

    pub fn prepare_mosaic_preset(
        self,
        session: &ProjectSession,
        plan: MosaicPresetPlan,
        samples: Vec<impl Into<MosaicSample>>,
    ) -> Result<PreparedMosaicPreset, HostRequestError> {
        self.prepare_mosaic_preset_at(session)?
            .prepare(plan, samples)
    }

    pub fn commit_mosaic_scan(
        self,
        stamp: Stamp,
        commit: impl FnOnce() -> std::io::Result<(u32, u64, Vec<MosaicPresetRow>)>,
    ) {
        self.commit_mosaic(stamp, |action, host| {
            if !matches!(action, MosaicPackAction::Scan) {
                return Err(HostRequestError::Unavailable);
            }
            let (count, revision, rows) = commit().map_err(|_| HostRequestError::Failed)?;
            if !valid_rows(&rows) {
                return Err(HostRequestError::Failed);
            }
            host.update(|host| {
                let catalog = host
                    .mosaic_presets
                    .as_mut()
                    .expect("active Mosaic publication");
                if catalog.revision == revision && catalog.rows == rows {
                    return false;
                }
                catalog.revision = revision;
                catalog.rows = rows;
                true
            });
            Ok((json!(count), stamp))
        })
        .ok();
    }

    fn commit_mosaic(
        self,
        stamp: Stamp,
        commit: impl FnOnce(
            &MosaicPackAction,
            &mut crate::host_request::HostPublications,
        ) -> Result<(Value, Stamp), HostRequestError>,
    ) -> Result<Stamp, HostRequestError> {
        let mut published = self.publications.lock().expect("MCP catalog lock");
        let mut owner_stamp = self.owner_stamp.lock().expect("MCP stamp lock");
        let result = if self.reply.is_closed()
            || stamp != self.stamp
            || *owner_stamp != Some(stamp)
            || self.version != published.host.version
            || !published.host.enabled(self.tool)
        {
            Err(HostRequestError::Disconnected)
        } else if let HostAction::MosaicPack(action) = &self.action {
            commit(action, &mut published.host)
        } else {
            Err(HostRequestError::Unavailable)
        };
        let new_stamp = result.as_ref().map(|(_, stamp)| *stamp).unwrap_or(stamp);
        if result.is_ok() {
            *owner_stamp = Some(new_stamp);
        }
        let message = result.map(|(value, _)| value);
        let returned = message.as_ref().map(|_| new_stamp).map_err(|&error| error);
        let _ = self.reply.send(protocol::tool_response(
            self.rpc_id,
            message.map_err(|error| error.message().into()),
            Some(new_stamp),
        ));
        returned
    }
}

pub struct MosaicPresetLoadWork {
    request: HostRequest,
    work: PreparedMosaicPresetProgram,
}

impl MosaicPresetLoadWork {
    pub fn is_cancelled(&self) -> bool {
        self.request.is_cancelled()
    }

    pub fn reject(self, error: HostRequestError) {
        let stamp = self.request.stamp;
        self.request.finish(Err(error), stamp);
    }

    pub fn prepare(
        self,
        plan: MosaicPresetPlan,
        samples: Vec<impl Into<MosaicSample>>,
    ) -> Result<PreparedMosaicPreset, HostRequestError> {
        if self.is_cancelled() {
            self.reject(HostRequestError::Disconnected);
            return Err(HostRequestError::Disconnected);
        }
        if plan.sample_paths.len() == samples.len()
            && let Ok((preview, track)) =
                self.work
                    .prepare(plan.program.as_deref(), samples, &plan.overrides())
        {
            return Ok(PreparedMosaicPreset {
                request: self.request,
                preview,
                track,
            });
        }
        let stamp = self.request.stamp;
        self.request.finish(Err(HostRequestError::Failed), stamp);
        Err(HostRequestError::Failed)
    }
}

impl PreparedMosaicPreset {
    pub fn commit(self, session: &mut ProjectSession) -> Result<Stamp, HostRequestError> {
        self.request.commit_mosaic(session.stamp(), |_, _| {
            let stamp = session
                .commit_preview(self.preview)
                .map_err(|_| HostRequestError::Failed)?;
            Ok((json!(self.track), stamp))
        })
    }
}
