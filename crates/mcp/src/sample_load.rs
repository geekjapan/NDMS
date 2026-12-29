// SPDX-License-Identifier: AGPL-3.0-only

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Weak},
};

use ndms_media::Audio;
use ndms_project::PreparedAudio;
use ndms_session::{
    DeviceId, DeviceKind, EditPreview, PreparedSampleAssignment, PreparedSampleInfo,
    PreparedSampleTarget, ProjectSession, SampleInstrumentKind, Stamp, TrackId,
};
use serde_json::{Value, json};

use crate::{HostAction, HostRequest, HostRequestError, protocol, tools};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SampleDestination {
    Chamber {
        track: TrackId,
        index: usize,
    },
    SessionAudioSlot {
        track: TrackId,
        scene: usize,
    },
    NewTrack(SampleInstrumentKind),
    Instrument {
        track: TrackId,
        kind: SampleInstrumentKind,
    },
    MosaicZone {
        track: TrackId,
        changes: ndms_session::MosaicZoneEdit,
    },
    RhythmVoice {
        track: TrackId,
        voice: u8,
    },
    RackChain {
        track: TrackId,
        chain: usize,
    },
}

pub(crate) struct Loadable {
    pub reference: String,
    pub name: String,
    pub stored_name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SampleLoadRequest {
    pub reference: String,
    pub display_name: String,
    pub(crate) stored_name: String,
    pub destination: SampleDestination,
    pub root: u8,
    pub detect_root: bool,
}

pub(crate) fn load_tool(name: &str) -> bool {
    matches!(
        name,
        "load_device_file"
            | "add_sampler_track"
            | "add_session_audio_file"
            | "load_sampler_sample"
            | "add_grain_track"
            | "load_grain_sample"
            | "load_chain_sample"
            | "load_rhythm_voice_sample"
            | "set_mosaic_zone"
    )
}

pub(crate) fn parse(
    name: &str,
    args: &Value,
    approved: impl FnOnce(&str) -> Option<Loadable>,
) -> Result<SampleLoadRequest, String> {
    let source = if name == "set_mosaic_zone" {
        "sampleFile"
    } else {
        "path"
    };
    let reference = args[source]
        .as_str()
        .ok_or("Specify an approved sample reference")?;
    let sample = approved(reference).ok_or("Unknown approved sample reference")?;
    let kind = if matches!(name, "add_grain_track" | "load_grain_sample") {
        SampleInstrumentKind::Grain
    } else {
        SampleInstrumentKind::Sampler
    };
    let destination = match name {
        "load_device_file" => SampleDestination::Chamber {
            track: tools::track_id(args)?,
            index: tools::index(args, "deviceIndex")?,
        },
        "add_session_audio_file" => SampleDestination::SessionAudioSlot {
            track: tools::track_id(args)?,
            scene: tools::index(args, "scene")?,
        },
        "add_sampler_track" | "add_grain_track" => SampleDestination::NewTrack(kind),
        "load_sampler_sample" | "load_grain_sample" => SampleDestination::Instrument {
            track: tools::track_id(args)?,
            kind,
        },
        "set_mosaic_zone" => {
            if tools::integer(args, "zone")? >= 0 || args["remove"] == true {
                return Err("sampleFile is only used when adding a Mosaic zone".into());
            }
            SampleDestination::MosaicZone {
                track: tools::track_id(args)?,
                changes: tools::kit_tools::mosaic_zone(args)?,
            }
        }
        "load_rhythm_voice_sample" => SampleDestination::RhythmVoice {
            track: tools::track_id(args)?,
            voice: args["voice"]
                .as_i64()
                .ok_or("Specify a Rhythm voice")?
                .clamp(0, 7) as u8,
        },
        "load_chain_sample" => SampleDestination::RackChain {
            track: tools::track_id(args)?,
            chain: tools::index(args, "chain")?,
        },
        _ => return Err("Unknown sample assignment operation".into()),
    };
    let root = if args["rootNote"].is_null() {
        60
    } else {
        args["rootNote"]
            .as_u64()
            .and_then(|note| u8::try_from(note).ok())
            .filter(|note| *note <= 127)
            .ok_or("rootNote must be a MIDI note (0..127)")?
    };
    let (root, detect_root) = match destination {
        SampleDestination::MosaicZone { changes, .. } => {
            (changes.root.unwrap_or(60), changes.root.is_none())
        }
        _ => (root, args["detectRoot"].as_bool().unwrap_or(false)),
    };
    Ok(SampleLoadRequest {
        reference: sample.reference,
        display_name: sample.name,
        stored_name: sample.stored_name,
        destination,
        root,
        detect_root,
    })
}

impl SampleLoadRequest {
    fn target(&self, session: &ProjectSession, beat: f64) -> Result<PreparedSampleTarget, String> {
        Ok(match self.destination {
            SampleDestination::Chamber { track, index } => PreparedSampleTarget::Chamber {
                device: if track == TrackId::MASTER {
                    session.master_audio_device_id(index)
                } else {
                    session.device_id(track, DeviceKind::Audio, index)
                }
                .ok_or("Unknown Chamber device")?,
            },
            SampleDestination::SessionAudioSlot { track, scene } => {
                PreparedSampleTarget::SessionAudioSlot { track, scene, beat }
            }
            SampleDestination::NewTrack(kind) => {
                let name = match kind {
                    SampleInstrumentKind::Sampler => "Sampler",
                    SampleInstrumentKind::Grain => "Grain",
                };
                PreparedSampleTarget::NewTrack {
                    kind,
                    name: name.to_owned(),
                }
            }
            SampleDestination::Instrument { track, kind } => {
                PreparedSampleTarget::Instrument { track, kind }
            }
            SampleDestination::MosaicZone { track, changes } => {
                PreparedSampleTarget::MosaicZone { track, changes }
            }
            SampleDestination::RhythmVoice { track, voice } => {
                PreparedSampleTarget::RhythmVoice { track, voice }
            }
            SampleDestination::RackChain { track, chain } => PreparedSampleTarget::RackChain {
                rack: session
                    .device_id(track, DeviceKind::Instrument, 0)
                    .ok_or("Unknown instrument rack")?,
                chain,
            },
        })
    }
}

/// Sealed work for the exact request whose sample the owner approved.
pub struct SampleLoadWork {
    work: PreparedSampleAssignment,
    detected_root: Option<u8>,
    request: HostRequest,
}

/// A prepared edit that still needs the original request and project authorization to commit.
pub struct PreparedSampleLoad {
    preview: EditPreview,
    track: TrackId,
    request: HostRequest,
    backing: SampleBacking,
    summary: Option<String>,
}

#[derive(Clone)]
struct SampleBacking {
    path: PathBuf,
    detected_root: Option<u8>,
    audio: Weak<Audio>,
}

impl SampleBacking {
    fn from_asset(asset: &PreparedAudio, detected_root: Option<u8>) -> Self {
        Self {
            detected_root,
            path: asset.path().to_path_buf(),
            audio: Arc::downgrade(asset.audio()),
        }
    }

    fn matches(&self, document: &ndms_project::ProjectDocument, path: &Path) -> bool {
        self.path == path
            && document
                .prepared_audio(path)
                .zip(self.audio.upgrade())
                .is_some_and(|(asset, approved)| Arc::ptr_eq(asset.audio(), &approved))
    }
}

#[derive(Clone)]
pub(crate) struct SampleMetadataGrant {
    pub(crate) catalog_reference: Option<String>,
    kind: SampleInstrumentKind,
    instrument: DeviceId,
    backing: SampleBacking,
    /// The audio as it was when the owner shared it, for a sample of an opened song.
    read: Option<PreparedAudio>,
}

impl SampleMetadataGrant {
    fn matches(&self, document: &ndms_project::ProjectDocument, path: &Path) -> bool {
        if self.read.is_some() {
            self.backing.path == path && document.prepared_audio(path).is_none()
        } else {
            self.backing.matches(document, path)
        }
    }
}

/// Read the sample that an opened song keeps in its folder.
pub(crate) fn read_sample(
    document: &ndms_project::ProjectDocument,
    reference: &Path,
) -> Result<PreparedAudio, &'static str> {
    read_song_sample(document, reference).ok_or(SAMPLE_UNREADABLE)
}

fn read_song_sample(
    document: &ndms_project::ProjectDocument,
    reference: &Path,
) -> Option<PreparedAudio> {
    let (audio, channels) = if let Some((audio, channels)) = document.resident_sample(reference) {
        (Arc::clone(audio), channels)
    } else {
        let file = std::fs::File::open(document.resolve_sample(reference.to_str()?).ok()?).ok()?;
        let limit = PreparedAudio::MAX_VERIFIED_FRAMES as u64 * 2 * 4;
        let (audio, channels) = Audio::read_wav_file_with_decoded_limit(&file, Some(limit)).ok()?;
        (Arc::new(audio), channels)
    };
    PreparedAudio::stage(audio, channels).ok()
}

/// The root in the name that a sample was brought in with (ProjectService.cs:955-957).
fn named_root(sampler: &Value) -> Option<u8> {
    let name = [&sampler["ndmsPreparedSample"]["name"], &sampler["name"]]
        .into_iter()
        .filter_map(Value::as_str)
        .find(|name| !name.is_empty());
    // A saved name has no ending, but it may contain a dot.
    match name {
        Some(name) => ndms_instruments::detect_root(&format!("{name}.wav")),
        None => ndms_instruments::detect_root(sampler["sample"].as_str()?),
    }
}

const SAMPLE_UNREADABLE: &str = "The song's sample file could not be read";
const METADATA_DENIED: &str = "Sample instrument metadata is not approved for this target";

impl HostRequest {
    pub fn prepare_sample_load(
        self,
        session: &ProjectSession,
        detected_root: Option<u8>,
    ) -> Result<SampleLoadWork, HostRequestError> {
        self.prepare_sample_load_at(session, detected_root, 0.0)
    }

    pub fn prepare_sample_load_at(
        self,
        session: &ProjectSession,
        detected_root: Option<u8>,
        beat: f64,
    ) -> Result<SampleLoadWork, HostRequestError> {
        let stamp = session.stamp();
        let HostAction::SampleLoad(action) = &self.action else {
            self.finish(Err(HostRequestError::Unavailable), stamp);
            return Err(HostRequestError::Unavailable);
        };
        if stamp != self.stamp || self.is_cancelled() {
            self.finish(Err(HostRequestError::Disconnected), stamp);
            return Err(HostRequestError::Disconnected);
        }
        let target = action.target(session, beat);
        let detected_root = detected_root.filter(|&note| note < 128);
        let root = match action.destination {
            // Mosaic starts with a one-key zone at the detected pitch, then applies root and key edits.
            SampleDestination::MosaicZone { .. } => detected_root.unwrap_or(60),
            _ => detected_root
                .filter(|_| action.detect_root)
                .unwrap_or(action.root),
        };
        let work = target.and_then(|target| {
            session
                .prepare_sample_assignment(stamp, target, root, &action.stored_name)
                .map_err(tools::session_error)
        });
        match work {
            Ok(work) => Ok(SampleLoadWork {
                work,
                detected_root,
                request: self,
            }),
            Err(error) => {
                let _ = self.reply.send(protocol::tool_response(
                    self.rpc_id,
                    Err(error),
                    Some(stamp),
                ));
                Err(HostRequestError::Failed)
            }
        }
    }

    /// Synchronous convenience for an owner without a UI loop.
    pub fn commit_sample_load(
        self,
        session: &mut ProjectSession,
        prepared: PreparedAudio,
        detected_root: Option<u8>,
    ) -> Result<Stamp, HostRequestError> {
        self.prepare_sample_load(session, detected_root)?
            .prepare(prepared)?
            .commit(session)
    }
}

impl SampleLoadWork {
    pub fn is_cancelled(&self) -> bool {
        self.request.is_cancelled()
    }

    pub fn reject(self, error: HostRequestError) {
        let stamp = self.request.stamp;
        self.request.finish(Err(error), stamp);
    }

    /// Build the isolated edit on the host worker using its private audio capability.
    pub fn prepare(self, asset: PreparedAudio) -> Result<PreparedSampleLoad, HostRequestError> {
        if self.is_cancelled() {
            self.reject(HostRequestError::Disconnected);
            return Err(HostRequestError::Disconnected);
        }
        let request = self.request;
        let backing = SampleBacking::from_asset(&asset, self.detected_root);
        let work = self.work.prepare(asset).and_then(|(preview, track)| {
            let summary = if matches!(request.action(), HostAction::SampleLoad(action)
                if matches!(action.destination, SampleDestination::MosaicZone { .. }))
            {
                Some(preview.mosaic_program_summary(track)?)
            } else {
                None
            };
            Ok((preview, track, summary))
        });
        match work {
            Ok((preview, track, summary)) => Ok(PreparedSampleLoad {
                preview,
                track,
                request,
                backing,
                summary,
            }),
            Err(error) => {
                let _ = request.reply.send(protocol::tool_response(
                    request.rpc_id,
                    Err(tools::session_error(error)),
                    Some(request.stamp),
                ));
                Err(HostRequestError::Failed)
            }
        }
    }
}

impl PreparedSampleLoad {
    pub fn reject(self, error: HostRequestError) {
        let stamp = self.request.stamp;
        self.request.finish(Err(error), stamp);
    }

    pub fn commit(self, session: &mut ProjectSession) -> Result<Stamp, HostRequestError> {
        let request = self.request;
        let HostAction::SampleLoad(action) = &request.action else {
            unreachable!("only sample load requests can be prepared");
        };
        let stamp = session.stamp();
        let mut published = request.publications.lock().expect("MCP catalog lock");
        let mut owner_stamp = request.owner_stamp.lock().expect("MCP stamp lock");
        if stamp != request.stamp
            || request.reply.is_closed()
            || published.host.version != request.version
            || published.host.sample_generation != Some(stamp.generation)
            || !published.host.enabled(request.tool)
            || *owner_stamp != Some(stamp)
        {
            let _ = request.reply.send(protocol::tool_response(
                request.rpc_id,
                Err("The request is no longer active".into()),
                Some(stamp),
            ));
            return Err(HostRequestError::Disconnected);
        }
        let metadata_kind = match action.destination {
            SampleDestination::NewTrack(kind) | SampleDestination::Instrument { kind, .. } => {
                Some(kind)
            }
            _ => None,
        };
        if let Some(kind) = metadata_kind
            && (!self
                .backing
                .matches(self.preview.document(), &self.backing.path)
                || self
                    .preview
                    .sample_instrument_info(self.track, kind)
                    .ok()
                    .flatten()
                    .is_none())
        {
            let _ = request.reply.send(protocol::tool_response(
                request.rpc_id,
                Err("The prepared sample did not produce a valid receipt".into()),
                Some(stamp),
            ));
            return Err(HostRequestError::Failed);
        }
        if let SampleDestination::SessionAudioSlot { track, scene } = action.destination {
            let document = self.preview.document();
            let matched = session
                .track_index(track)
                .and_then(|index| document.manifest()["tracks"][index]["sessionSlots"].as_array())
                .and_then(|slots| {
                    slots.iter().find(|row| {
                        row["scene"]
                            .as_u64()
                            .or_else(|| row["scene"].is_null().then_some(0))
                            == Some(scene as u64)
                    })
                })
                .and_then(|row| row["audio"]["sample"].as_str())
                .is_some_and(|path| self.backing.matches(document, Path::new(path)));
            if !matched
                || self.backing.audio.upgrade().is_none()
                || document
                    .prepared_audio(&self.backing.path)
                    .is_none_or(|asset| asset.check_backing().is_err())
            {
                let _ = request.reply.send(protocol::tool_response(
                    request.rpc_id,
                    Err("The prepared Session audio did not produce a valid receipt".into()),
                    Some(stamp),
                ));
                return Err(HostRequestError::Failed);
            }
        }
        if let SampleDestination::RhythmVoice { track, voice } = action.destination {
            let document = self.preview.document();
            let matched = session
                .track_index(track)
                .and_then(|index| {
                    document.manifest()["tracks"][index]["instrument"]["voiceSamples"].as_array()
                })
                .and_then(|rows| {
                    ndms_instruments::rhythm_voice_row(rows, voice.into()).map(|row| &rows[row])
                })
                .and_then(|row| row["sample"].as_str())
                .is_some_and(|path| self.backing.matches(document, Path::new(path)));
            if !matched
                || document
                    .prepared_audio(&self.backing.path)
                    .is_none_or(|asset| asset.check_backing().is_err())
            {
                let _ = request.reply.send(protocol::tool_response(
                    request.rpc_id,
                    Err("The prepared Rhythm sample did not produce a valid receipt".into()),
                    Some(stamp),
                ));
                return Err(HostRequestError::Failed);
            }
        }
        if let SampleDestination::MosaicZone { track, .. } = action.destination {
            let document = self.preview.document();
            let matched = session
                .track_index(track)
                .and_then(|index| {
                    document.manifest()["tracks"][index]["instrument"]["mosaicSamples"].as_array()
                })
                .and_then(|table| table.last())
                .and_then(|row| row["sample"].as_str())
                .is_some_and(|path| self.backing.matches(document, Path::new(path)));
            if !matched
                || document
                    .prepared_audio(&self.backing.path)
                    .is_none_or(|asset| asset.check_backing().is_err())
            {
                let _ = request.reply.send(protocol::tool_response(
                    request.rpc_id,
                    Err("The prepared Mosaic sample did not produce a valid receipt".into()),
                    Some(stamp),
                ));
                return Err(HostRequestError::Failed);
            }
        }
        let committed = session
            .commit_preview(self.preview)
            .map_err(tools::session_error);
        let outcome = committed
            .as_ref()
            .map(|_| match action.destination {
                SampleDestination::NewTrack(_) => json!(self.track),
                SampleDestination::MosaicZone { .. } => {
                    json!(self.summary.expect("Mosaic preview summary"))
                }
                _ => json!(true),
            })
            .map_err(Clone::clone);
        if committed.is_ok()
            && let Some(kind) = metadata_kind
            && let Some(instrument) = session.device_id(self.track, DeviceKind::Instrument, 0)
        {
            let grants = Arc::make_mut(&mut published.host.sample_receipts)
                .entry(self.track)
                .or_default();
            grants.retain(|grant| {
                grant.backing.audio.strong_count() > 0
                    && (grant.instrument != instrument || grant.backing.path != self.backing.path)
            });
            grants.push(SampleMetadataGrant {
                catalog_reference: Some(action.reference.clone()),
                kind,
                instrument,
                backing: self.backing,
                read: None,
            });
        }
        let new_stamp = session.stamp();
        let _ = request.reply.send(protocol::tool_response(
            request.rpc_id,
            outcome,
            Some(new_stamp),
        ));
        *owner_stamp = Some(new_stamp);
        committed.map_err(|_| HostRequestError::Failed)
    }
}

pub(crate) fn info(
    name: &str,
    args: &Value,
    session: &ProjectSession,
    published: &crate::host_request::HostPublications,
) -> Result<Value, String> {
    let track = tools::track_id(args).map_err(|_| METADATA_DENIED.to_owned())?;
    let kind = if name == "get_sampler_info" {
        SampleInstrumentKind::Sampler
    } else {
        SampleInstrumentKind::Grain
    };
    let (shared, sample) = approved_sample(session, published, track, kind)
        .ok_or_else(|| METADATA_DENIED.to_owned())?;
    Ok(
        json!({"hasSample":true,"sampleId":sample.sample_id,"rootNote":sample.root,
        "loop":sample.loop_enabled,"channels":sample.channels,"frames":sample.frames,
        "sampleRate":sample.sample_rate,"name":if name == "get_sampler_info" {shared.name} else {String::new()}}),
    )
}

#[derive(Clone)]
pub(crate) struct SharedSample<'a> {
    pub(crate) asset: &'a PreparedAudio,
    pub(crate) detected_root: Option<u8>,
    /// The catalog name that the owner shared. Empty for a sample shared without one.
    pub(crate) name: String,
}

struct SampleTarget<'a> {
    kind: SampleInstrumentKind,
    instrument: DeviceId,
    sampler: &'a Value,
    asset: Option<&'a PreparedAudio>,
    grant: Option<&'a SampleMetadataGrant>,
}

fn sample_target<'a>(
    session: &'a ProjectSession,
    published: &'a crate::host_request::HostPublications,
    track: TrackId,
) -> Option<SampleTarget<'a>> {
    if !published.sample_info || published.sample_generation != Some(session.stamp().generation) {
        return None;
    }
    let instrument = session.device_id(track, DeviceKind::Instrument, 0)?;
    let node = &session.document().manifest()["tracks"][session.track_index(track)?]["instrument"];
    let kind = match node["kind"].as_i64()? {
        1 => SampleInstrumentKind::Sampler,
        10 => SampleInstrumentKind::Grain,
        _ => return None,
    };
    let sampler = &node["sampler"];
    let reference = sampler["sample"].as_str().filter(|path| !path.is_empty())?;
    let reference = Path::new(reference);
    let grant = published.sample_receipts.get(&track).and_then(|grants| {
        grants.iter().find(|grant| {
            grant.kind == kind
                && grant.instrument == instrument
                && grant.matches(session.document(), reference)
        })
    });
    let prepared = session.document().prepared_audio(reference);
    let asset = prepared.or_else(|| grant?.read.as_ref());
    Some(SampleTarget {
        kind,
        instrument,
        sampler,
        asset,
        grant,
    })
}

impl crate::host_request::HostPublications {
    pub(crate) fn prepared_sample_sharing(
        &self,
        session: &ProjectSession,
        track: TrackId,
    ) -> Option<(SampleInstrumentKind, bool)> {
        let target = sample_target(session, self, track)?;
        if target
            .grant
            .is_some_and(|grant| grant.catalog_reference.is_some())
        {
            return None;
        }
        Some((target.kind, target.grant.is_some()))
    }

    /// The current sample of a track when only its file in the song holds the audio.
    pub(crate) fn unread_sample(
        &self,
        session: &ProjectSession,
        track: TrackId,
    ) -> Option<PathBuf> {
        let target = sample_target(session, self, track)?;
        (target.grant.is_none() && target.asset.is_none())
            .then(|| target.sampler["sample"].as_str().unwrap_or_default().into())
    }

    /// `read` is the audio of `unread_sample`.
    pub(crate) fn share_prepared_sample(
        &mut self,
        session: &ProjectSession,
        track: TrackId,
        shared: bool,
        read: Option<PreparedAudio>,
    ) -> Result<(), &'static str> {
        let target = sample_target(session, self, track).ok_or(METADATA_DENIED)?;
        if target
            .grant
            .is_some_and(|grant| grant.catalog_reference.is_some())
        {
            return Err(METADATA_DENIED);
        }
        if shared == target.grant.is_some() {
            return Ok(());
        }
        let grant = if shared {
            let reference = Path::new(target.sampler["sample"].as_str().unwrap_or_default());
            let read = read.filter(|_| target.asset.is_none());
            let asset = target.asset.or(read.as_ref()).ok_or(METADATA_DENIED)?;
            asset.check_backing().map_err(|_| METADATA_DENIED)?;
            sample_info(session, track, target.kind, read.as_ref()).ok_or(METADATA_DENIED)?;
            Some(SampleMetadataGrant {
                catalog_reference: None,
                kind: target.kind,
                instrument: target.instrument,
                backing: SampleBacking {
                    detected_root: named_root(target.sampler),
                    path: reference.to_path_buf(),
                    audio: Arc::downgrade(asset.audio()),
                },
                read,
            })
        } else {
            None
        };
        self.update(|host| {
            let receipts = Arc::make_mut(&mut host.sample_receipts);
            let grants = receipts.entry(track).or_default();
            grants.retain(|grant| grant.catalog_reference.is_some());
            grants.extend(grant);
            if grants.is_empty() {
                receipts.remove(&track);
            }
            true
        });
        Ok(())
    }
}

fn sample_info(
    session: &ProjectSession,
    track: TrackId,
    kind: SampleInstrumentKind,
    read: Option<&PreparedAudio>,
) -> Option<PreparedSampleInfo> {
    match read {
        Some(audio) => session.read_sample_info(track, kind, audio),
        None => session.sample_instrument_info(track, kind),
    }
    .ok()?
}

pub(crate) fn approved_sample<'a>(
    session: &'a ProjectSession,
    published: &'a crate::host_request::HostPublications,
    track: TrackId,
    kind: SampleInstrumentKind,
) -> Option<(SharedSample<'a>, PreparedSampleInfo)> {
    let target = sample_target(session, published, track)?;
    let grant = target.grant.filter(|grant| grant.kind == kind)?;
    let asset = target.asset?;
    asset.check_backing().ok()?;
    let mut sample = sample_info(session, track, kind, grant.read.as_ref())?;
    let name = if let Some(reference) = &grant.catalog_reference {
        published.loaded_sample_name(reference, &sample.name)?
    } else {
        sample.name.clear();
        String::new()
    };
    Some((
        SharedSample {
            asset,
            detected_root: grant.backing.detected_root,
            name,
        },
        sample,
    ))
}

#[cfg(test)]
#[test]
fn master_chamber_host_request_requires_current_approval_and_backing() {
    use std::sync::Mutex;

    use ndms_project::ProjectDocument;

    use crate::{host_request::HostPublications, local_catalog::LocalCatalogs};

    let document = ProjectDocument::new();
    let mut manifest = document.manifest().clone();
    manifest["master"] = json!({"devices": [{"builtinKind": 20}, {"builtinKind": 4}]});
    let mut session = ProjectSession::new(document.with_manifest(manifest.clone()).unwrap());
    let stamp = session.stamp();
    let tool = "load_device_file";
    let reference = "ndms-sample:fixture";
    let approved: std::collections::BTreeMap<String, String> =
        [(reference.into(), "Sample 1".into())].into();
    let args = |index, path| json!({"trackId":0,"deviceIndex":index,"path":path});
    let lookup = |path: &str| {
        let name = approved.get(path)?.clone();
        Some(Loadable {
            reference: path.to_owned(),
            stored_name: name.clone(),
            name,
        })
    };
    assert!(parse(tool, &args(0, "/synthetic-private.wav"), lookup).is_err());
    assert!(parse(tool, &args(0, reference), |_| None).is_err());
    let asset = || {
        PreparedAudio::stage(
            Arc::new(Audio {
                frames: vec![[0.5; 2]; 96],
                sample_rate: 48_000,
            }),
            1,
        )
        .unwrap()
    };
    let catalogs = Arc::new(Mutex::new(LocalCatalogs {
        host: HostPublications {
            sample_generation: Some(stamp.generation),
            sample_loads: approved.clone(),
            ..Default::default()
        },
        ..Default::default()
    }));
    let request = |index| {
        let (reply, result) = tokio::sync::oneshot::channel();
        let version = catalogs.lock().unwrap().host.version;
        (
            HostRequest {
                analysis: Default::default(),
                rpc_id: json!(1),
                tool,
                action: HostAction::SampleLoad(
                    parse(tool, &args(index, reference), lookup).unwrap(),
                ),
                stamp,
                version,
                publications: catalogs.clone(),
                owner_stamp: Arc::new(Mutex::new(Some(stamp))),
                progress: Default::default(),
                reply,
            },
            result,
        )
    };

    let (wrong_device, mut result) = request(1);
    assert!(
        wrong_device
            .commit_sample_load(&mut session, asset(), None)
            .is_err()
    );
    assert_eq!(result.try_recv().unwrap()["result"]["isError"], true);

    let (revoked, mut result) = request(0);
    let staged = revoked
        .prepare_sample_load(&session, None)
        .unwrap()
        .prepare(asset())
        .unwrap();
    catalogs.lock().unwrap().host.version += 1;
    assert_eq!(
        staged.commit(&mut session),
        Err(HostRequestError::Disconnected)
    );
    assert_eq!(result.try_recv().unwrap()["result"]["isError"], true);

    let (invalid_backing, mut result) = request(0);
    let audio = asset();
    let path = audio.path().to_path_buf();
    let staged = invalid_backing
        .prepare_sample_load(&session, None)
        .unwrap()
        .prepare(audio)
        .unwrap();
    std::fs::remove_file(path).unwrap();
    assert_eq!(staged.commit(&mut session), Err(HostRequestError::Failed));
    assert_eq!(result.try_recv().unwrap()["result"]["isError"], true);
    assert_eq!(session.stamp(), stamp);
    assert_eq!(session.document().manifest(), &manifest);
    assert_eq!(session.document().staged_plugin_states().count(), 0);
    assert!(!session.can_undo());

    let (approved, mut result) = request(0);
    let committed = approved
        .commit_sample_load(&mut session, asset(), None)
        .unwrap();
    assert_eq!(result.try_recv().unwrap()["result"]["isError"], false);
    assert_eq!(committed.revision, stamp.revision + 1);
    assert_eq!(
        session.document().manifest()["master"]["devices"][0]["params"][6],
        1.0
    );
    assert_eq!(session.document().staged_plugin_states().count(), 1);
    session.undo(committed).unwrap();
    assert_eq!(session.document().manifest(), &manifest);
    assert_eq!(session.document().staged_plugin_states().count(), 0);
    assert!(!session.can_undo());
}
