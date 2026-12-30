// SPDX-License-Identifier: AGPL-3.0-only
// Mute/Solo semantics adapted from Track.Mixer.cs, Copyright (c) 2026 Nota DAW Team and contributors.

use ndms_project::{PreparedAudio, ProjectDocument};
use serde_json::{Map, Value, json};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::iter::Peekable;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use crate::command::note_moves;
use crate::curves::overrides::ManualTarget;
use crate::identity::{ClipIdentity, ClipPosition, Identities, TrackIdentity, items};
use crate::rack_grouping::Scope;
use crate::{
    ClipId, ClipKind, Command, DeviceKind, ExpressionDimension, NoteId, PreparedSampleTarget,
    SessionError, TrackId, TrackKind, routing,
};

mod consolidate;
mod lilt;
mod note_split;
mod note_transform;
mod pitch_expression;
mod takes;

// A candidate shares stable IDs with its base until an edit changes the layout.
pub(crate) struct CandidateIds {
    shared: Arc<Identities>,
}

impl Deref for CandidateIds {
    type Target = Identities;

    fn deref(&self) -> &Identities {
        &self.shared
    }
}

impl DerefMut for CandidateIds {
    fn deref_mut(&mut self) -> &mut Identities {
        Arc::make_mut(&mut self.shared)
    }
}

pub(crate) struct Candidate<'a> {
    pub(crate) document: Cow<'a, ProjectDocument>,
    pub(crate) generation: u64,
    pub(crate) manifest: Value,
    pub(crate) ids: CandidateIds,
    pub(crate) original_ids: &'a Identities,
    session_clip: Option<ClipPosition>,
    sidecar_track_ids: Option<Vec<TrackId>>,
    pub(crate) prepared_samples: Vec<PreparedAudio>,
    pub(crate) state_prune_candidates: BTreeSet<String>,
    pub(crate) sample_prune_candidates: BTreeSet<String>,
    pub(crate) validate_audio_routes: bool,
    pub(crate) validate_midi_routes: bool,
    pub(crate) grouping_budget: Option<ndms_racks::RackReadBudget>,
    pub(crate) automation_overrides: Option<&'a HashSet<ManualTarget>>,
    pub(crate) automation_resumes: HashSet<ManualTarget>,
    pub(crate) kept_device_automation: bool,
    pub(crate) device_transfer: Option<crate::DeviceTransferResult>,
}

impl<'a> Candidate<'a> {
    pub fn new(document: &'a ProjectDocument, ids: &'a Arc<Identities>, generation: u64) -> Self {
        Self {
            document: Cow::Borrowed(document),
            generation,
            manifest: document.manifest().clone(),
            ids: CandidateIds {
                shared: ids.clone(),
            },
            original_ids: ids,
            session_clip: None,
            sidecar_track_ids: None,
            prepared_samples: Vec::new(),
            state_prune_candidates: BTreeSet::new(),
            sample_prune_candidates: BTreeSet::new(),
            validate_audio_routes: false,
            validate_midi_routes: false,
            grouping_budget: None,
            automation_overrides: None,
            automation_resumes: HashSet::new(),
            kept_device_automation: false,
            device_transfer: None,
        }
    }

    pub(crate) fn stage_tracked_state(&mut self, bytes: &[u8]) -> Result<String, SessionError> {
        self.stage_tracked_state_within(bytes, ndms_project::MAX_STATE_BYTES)
    }

    pub(crate) fn stage_rack_state(
        &mut self,
        rack: &ndms_racks::RackState,
    ) -> Result<String, SessionError> {
        self.stage_tracked_state_within(&rack.encode()?, ndms_project::MAX_RACK_STATE_BYTES)
    }

    pub(crate) fn stage_tracked_state_within(
        &mut self,
        bytes: &[u8],
        maximum: usize,
    ) -> Result<String, SessionError> {
        let (document, reference, introduced) = self
            .document
            .with_retained_plugin_state_within(bytes, maximum)?;
        if introduced {
            self.state_prune_candidates.insert(reference.clone());
        }
        self.document = Cow::Owned(document);
        Ok(reference)
    }

    pub fn finish(
        mut self,
    ) -> Result<(Cow<'a, ProjectDocument>, Value, Arc<Identities>), SessionError> {
        crate::device::auto_shift::sync(&mut self);
        crate::live_freeze::validate(&self.manifest)?;
        if self.validate_audio_routes {
            routing::validate_audio(&self.manifest)?;
        }
        if self.validate_midi_routes {
            routing::validate_midi(&self.manifest)?;
        }
        if self.document.has_pattern_rows_sidecar()
            || !self.document.midi_map_rows().is_empty()
            || self.document.controller_overrides().is_some()
        {
            self.sync_track_sidecars()?;
        }
        crate::rack_edit::hosted::prune(&mut self);
        crate::rack_edit::children::prune(&mut self);
        if !self.state_prune_candidates.is_empty() {
            self.document
                .to_mut()
                .prune_staged_plugin_states(&self.manifest, self.state_prune_candidates);
        }
        if !self.sample_prune_candidates.is_empty() {
            self.document
                .to_mut()
                .prune_prepared_audio(&self.manifest, self.sample_prune_candidates);
        }
        Ok((self.document, self.manifest, self.ids.shared))
    }

    /// Whether any controller assignment has to follow the devices and chains it addresses.
    pub(crate) fn has_controller_rows(&self) -> bool {
        !self.document.midi_map_rows().is_empty() || self.document.controller_overrides().is_some()
    }

    pub(crate) fn sync_track_sidecars(&mut self) -> Result<(), SessionError> {
        let before = self.sidecar_track_ids.as_deref();
        let old_count = before.map_or(self.original_ids.0.len(), <[TrackId]>::len);
        let old_id =
            |index: usize| before.map_or_else(|| self.original_ids.0[index].id, |ids| ids[index]);
        if old_count == self.ids.0.len()
            && self
                .ids
                .0
                .iter()
                .enumerate()
                .all(|(index, track)| track.id == old_id(index))
        {
            return Ok(());
        }
        let new_indices: HashMap<_, _> = self
            .ids
            .0
            .iter()
            .enumerate()
            .map(|(index, track)| (track.id, index))
            .collect();
        let positions: Vec<_> = (0..old_count)
            .map(|index| new_indices.get(&old_id(index)).copied())
            .collect();
        self.document
            .to_mut()
            .remap_pattern_rows(&positions, self.ids.0.len())?;
        crate::controller_overrides::remap_tracks(self.document.to_mut(), &positions)?;
        crate::launch_mapping::remap_tracks(self.document.to_mut(), &positions, self.ids.0.len())?;
        self.sidecar_track_ids = Some(self.ids.0.iter().map(|track| track.id).collect());
        Ok(())
    }

    pub fn apply_all(&mut self, mut commands: &[Command]) -> Result<(), SessionError> {
        if commands.len() > 1
            && commands
                .iter()
                .any(|command| matches!(command, Command::SetHostedPluginPreview { .. }))
            && !matches!(commands,
                [Command::SetHostedPluginState { device, .. }, Command::SetHostedPluginPreview { device: owner, .. }]
                if device == owner)
        {
            return Err(SessionError::InvalidEdit(
                "plugin preview must be saved alone or with the same plug-in state",
            ));
        }
        self.grouping_budget.get_or_insert_with(Default::default);
        let moves_edges = commands.iter().any(|command| {
            use Command::*;
            matches!(
                command,
                MoveClip { .. }
                    | MoveClipBlock { .. }
                    | SetArrangementClipPlacement { .. }
                    | SetAudioClipTrim { .. }
                    | SetAudioClipWarp { .. }
                    | SetAudioClipWarpWindow { .. }
            )
        });
        while let Some((command, remaining)) = commands.split_first() {
            if command.is_note_move() && remaining.first().is_some_and(Command::is_note_move) {
                let count = commands
                    .iter()
                    .position(|command| !command.is_note_move())
                    .unwrap_or(commands.len());
                self.move_notes(&commands[..count])?;
                commands = &commands[count..];
            } else {
                self.apply(command)?;
                commands = remaining;
            }
        }
        if moves_edges {
            takes::leave_joins(self);
        }
        Ok(())
    }

    fn move_notes(&mut self, commands: &[Command]) -> Result<(), SessionError> {
        let mut moves = note_moves(commands).flatten().peekable();
        while let Some(&(note, start)) = moves.peek() {
            let (position, index) = self.note_position(note)?;
            if source_id(self.clip(position)).is_ok_and(|group| group.is_none()) {
                self.move_note_run(position, index, &mut moves)?;
            } else {
                self.move_note_at(position, index, start)?;
                moves.next();
            }
        }
        Ok(())
    }

    /// Change the flat tempo. Audio that keeps its own time moves to the same second.
    pub(crate) fn set_base_tempo(&mut self, bpm: f64) -> Result<(), SessionError> {
        crate::curves::mapping::place_for_bpm(&mut self.document, &mut self.manifest, bpm)?;
        set_number(&mut self.manifest["transport"], "bpm", bpm, 120.)?;
        self.automation_resumes.remove(&ManualTarget::Tempo);
        Ok(())
    }

    fn move_note_run(
        &mut self,
        position: ClipPosition,
        first_index: usize,
        moves: &mut Peekable<impl Iterator<Item = (NoteId, f64)>>,
    ) -> Result<(), SessionError> {
        let note_ids = &self.ids.clip(position).notes;
        let clip = clip_mut(&mut self.manifest, position)?;
        let notes = list(clip, "notes")?;
        let mut index = first_index;
        while let Some(&(note, start)) = moves.peek() {
            if note_ids.get(index + 1) == Some(&note) {
                index += 1;
            } else if note_ids.get(index) != Some(&note) {
                let Ok(found) = note_ids.binary_search(&note) else {
                    break;
                };
                index = found;
            }
            let target = notes
                .get_mut(index)
                .ok_or(SessionError::MalformedField("notes"))?;
            validate_note_move(target, start)?;
            set_number(target, "start", start, 0.)?;
            moves.next();
        }
        Ok(())
    }

    fn apply(&mut self, command: &Command) -> Result<(), SessionError> {
        use Command::*;
        match command {
            EditSessionClip {
                track,
                scene,
                clip,
                edits,
            } => {
                self.edit_session_clip(*track, *scene, *clip, edits)?;
            }
            EditPatternRows { track, edit } => {
                let index = self.track_index(*track)?;
                if self.tracks()[index]["type"].as_u64() != Some(1) {
                    return Err(SessionError::InvalidEdit("expected an instrument track"));
                }
                self.sync_track_sidecars()?;
                self.document.to_mut().edit_pattern_rows(index, edit)?;
                if self.sidecar_track_ids.is_none() {
                    self.sidecar_track_ids =
                        Some(self.ids.0.iter().map(|track| track.id).collect());
                }
            }
            LoadFactoryMosaicPreset {
                track,
                chain,
                preset,
            } => {
                preset.install(self, *track, *chain)?;
            }
            EditMosaic { track, edit } => {
                crate::mosaic_authoring::apply(self, *track, edit)?;
            }
            EditTwin { track, edit } => crate::twin::apply(self, *track, edit)?,
            SetVolume { track, value } => {
                validate_number(*value, 0., 1.5, "volume must be between 0 and 1.5")?;
                set_number(self.track_mut(*track)?, "volume", *value, 1.)?;
            }
            SetPan { track, value } => {
                validate_number(*value, -1., 1., "pan must be between -1 and 1")?;
                set_number(self.track_mut(*track)?, "pan", *value, 0.)?;
            }
            SetArmed { track, value } => {
                let node = self.track_mut(*track)?;
                // A group has the key too (Nota MixerView.cs:1195). It never records.
                if *value && !matches!(node["type"].as_u64().unwrap_or(0), 0 | 1 | 3) {
                    return Err(SessionError::InvalidEdit("a return track cannot arm"));
                }
                set_bool(node, "armed", *value)?;
            }
            SetInputMonitor { track, value } => {
                let node = self.track_mut(*track)?;
                if *value && node["type"].as_u64().unwrap_or(0) != 0 {
                    return Err(SessionError::InvalidEdit(
                        "audio monitoring requires an audio track",
                    ));
                }
                set_bool(node, "monitor", *value)?;
            }
            SetMute { track, value } => set_mute(self.track_mut(*track)?, *value)?,
            SetSolo { track, value } => set_solo(self.track_mut(*track)?, *value)?,
            SetTempo { bpm } => {
                validate_number(*bpm, 20., 999., "tempo must be between 20 and 999 BPM")?;
                self.set_base_tempo(*bpm)?;
            }
            MapTempoBoundary {
                beat,
                seconds,
                sample_rate,
            } => {
                crate::curves::mapping::apply(self, *beat, *seconds, *sample_rate)?;
            }
            SetProjectKey { key } => {
                let transport = object(&mut self.manifest["transport"], "transport")?;
                if let Some(key) = key {
                    transport.insert("key".into(), json!(key.short()));
                } else {
                    transport.remove("key");
                }
            }
            SetTimeSignature { .. }
            | SetMeterMarker { .. }
            | DeleteMeterMarker { .. }
            | SetLoop { .. }
            | SetAutomationLock { .. }
            | SetMetronome { .. }
            | SetClickPattern { .. }
            | SetMasterVolume { .. }
            | SetMasterPan { .. }
            | SetPanLaw { .. }
            | SetSections { .. }
            | SetGridAccents { .. }
            | SetTrackColor { .. }
            | SetPianoFold { .. }
            | SetGroupLink { .. } => crate::properties::apply(self, command)?,
            UpdateSectionMarker { index, section } => {
                crate::section_edit::update_marker(self, *index, section)?;
            }
            DeleteSectionMarker { index } => crate::section_edit::delete_marker(self, *index)?,
            DuplicateEmptySection { .. }
            | MoveSectionWithContent { .. }
            | DuplicateSectionWithContent { .. }
            | DeleteSectionWithContent { .. } => crate::section_edit::apply(self, command)?,
            InsertArrangementTime {
                at_beat,
                length_beats,
                duplicate,
            } => crate::section_edit::insert_time(self, *at_beat, *length_beats, *duplicate)?,
            SetTrackArticulationMap { track, map } => {
                crate::articulation::set_map(self.track_mut(*track)?, map.as_ref())?;
            }
            SetTrackMidiOffset {
                track,
                milliseconds,
            } => {
                crate::articulation::set_offset(self.track_mut(*track)?, *milliseconds)?;
            }
            RenameTrack { track, name } => {
                validate_name(name)?;
                if *track == TrackId::MASTER {
                    self.manifest["master"]["name"] = json!(name);
                } else {
                    object(self.track_mut(*track)?, "track")?.insert("name".into(), json!(name));
                }
            }
            ResetTrackName { track } => {
                let row = object(self.track_mut(*track)?, "track")?;
                if row
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| !name.trim().is_empty())
                {
                    row.insert("name".into(), json!(""));
                }
            }
            CreateTrack { kind, name } => self.create_track(*kind, name)?,
            CreateReservedTrack {
                reservation,
                kind,
                name,
            } => self.create_track_with_id(*kind, name, Some(reservation.id()))?,
            CreateReservedEmptyInstrumentTrack { reservation } => {
                let id = reservation.id();
                let name = TrackKind::DEFAULT_INSTRUMENT_NAME;
                self.create_track_with_id(TrackKind::Instrument, name, Some(id))?;
                let track = self.track_index(id)?;
                self.tracks_mut()?[track]["instrument"] = json!({ "kind": -2 });
                self.ids.0[track].instrument = None;
            }
            CreateReservedInstrumentTrack { reservation, kind } => {
                if !DeviceKind::supports_builtin_instrument(*kind) {
                    return Err(SessionError::InvalidEdit("instrument kind is unavailable"));
                }
                crate::track_authoring::instrument(self, *kind, Some(reservation.id()))?;
            }
            CreateReservedFactoryKitTrack {
                reservation,
                rhythm,
                kit,
            } => {
                kit.create_reserved_track(self, *reservation, *rhythm)?;
            }
            LoadFactoryKit { track, kit } => {
                kit.replace_track(self, *track)?;
            }
            CreateReservedSampleTrack {
                reservation,
                sample,
            } => {
                let track = reservation.id();
                crate::track_authoring::instrument(self, sample.kind_code(), Some(track))?;
                sample.install(self, track)?;
            }
            LoadInstrumentSample { track, sample } => sample.install(self, *track)?,
            LoadChamberSample {
                track,
                index,
                sample,
            } => {
                let device = if *track == TrackId::MASTER {
                    self.ids.master_audio_device_id(*index)
                } else {
                    let track = self.track_index(*track)?;
                    self.ids.0[track]
                        .devices(DeviceKind::Audio)
                        .get(*index)
                        .copied()
                }
                .ok_or(SessionError::InvalidEdit("unknown Chamber device"))?;
                sample.install(self, PreparedSampleTarget::Chamber { device })?;
            }
            LoadChainSample {
                track,
                chain,
                sample,
            } => {
                let index = self.track_index(*track)?;
                let rack = self.ids.0[index]
                    .instrument
                    .ok_or(SessionError::InvalidEdit(
                        "prepared chain sample requires an instrument or drum rack",
                    ))?;
                sample.install(
                    self,
                    PreparedSampleTarget::RackChain {
                        rack,
                        chain: *chain,
                    },
                )?;
            }
            LoadRhythmVoiceSample {
                track,
                voice,
                sample,
            } => sample.install(
                self,
                PreparedSampleTarget::RhythmVoice {
                    track: *track,
                    voice: *voice,
                },
            )?,
            AddMosaicZone {
                track,
                changes,
                sample,
            } => sample.install(
                self,
                PreparedSampleTarget::MosaicZone {
                    track: *track,
                    changes: *changes,
                },
            )?,
            AddPreparedSessionAudio {
                track,
                scene,
                sample,
            } => sample.install(self, *track, *scene)?,
            CreateInstrumentTrack { kind } => {
                crate::track_authoring::instrument(self, *kind, None)?
            }
            GroupTracks { tracks } => crate::track_authoring::group(self, tracks)?,
            GroupReservedTracks {
                reservation,
                tracks,
            } => {
                crate::track_authoring::group_with_id(self, tracks, Some(reservation.id()))?;
            }
            PlaceReservedTrack { reservation, index } => {
                self.insert_track_at(reservation.id(), *index)?
            }
            MoveTrack { track, index } => self.move_track(*track, *index)?,
            DeleteTrack { track } => self.delete_track(*track)?,
            SamplerSlicesToDrumRack {
                track,
                sample,
                start_beat,
            } => crate::prepared_sample::slice_to_drum_rack(self, *track, sample, *start_beat)?,
            CreateMidiClip {
                track,
                start_beat,
                length_beats,
            } => {
                validate_span(*start_beat, *length_beats)?;
                let track = self.track_index(*track)?;
                self.insert_clip(track, ClipKind::Midi, json!({
                    "startBeat": start_beat, "lengthBeats": length_beats, "active": true, "notes": []
                }))?;
            }
            CreateNamedMidiClip {
                track,
                start_beat,
                length_beats,
                name,
            } => {
                validate_span(*start_beat, *length_beats)?;
                validate_name(name)?;
                let track = self.track_index(*track)?;
                self.insert_clip(
                    track,
                    ClipKind::Midi,
                    json!({
                        "startBeat": start_beat, "lengthBeats": length_beats, "active": true,
                        "name": name, "notes": []
                    }),
                )?;
            }
            CreateAudioClip {
                track,
                start_beat,
                sample,
            } => {
                validate_position(*start_beat)?;
                let track = self.track_index(*track)?;
                self.document.resolve_sample(sample)?;
                self.insert_clip(track, ClipKind::Audio, json!({
                    "sample": sample, "startBeat": start_beat, "active": true, "lengthFrames": 0,
                    "sourceOffsetFrames": 0, "gain": 1
                }))?;
            }
            ConsolidateClips {
                tracks,
                start_beat,
                end_beat,
                sample_rate,
            } => {
                if !start_beat.is_finite() || !end_beat.is_finite() {
                    return Err(SessionError::InvalidEdit(
                        "consolidation bounds must be finite",
                    ));
                }
                let start = start_beat.max(0.);
                validate_span(start, *end_beat - start)?;
                if *end_beat - start <= 1e-9 || *end_beat > 100_000_000. {
                    return Err(SessionError::InvalidEdit("invalid consolidation range"));
                }
                let selected = tracks
                    .iter()
                    .map(|&id| Ok((self.track_index(id)?, id)))
                    .collect::<Result<std::collections::BTreeMap<_, _>, SessionError>>()?;
                let mut midi = Vec::new();
                let mut audio = None;
                for (index, id) in selected {
                    match self.tracks()[index]["type"].as_u64().unwrap_or(0) {
                        0 => {
                            if audio.is_none() {
                                audio = Some(crate::consolidate_audio::AudioConsolidation::new(
                                    self.audio_clock()?,
                                    start,
                                    *end_beat,
                                    *sample_rate,
                                )?);
                            }
                            audio.as_mut().unwrap().apply(self, index)?;
                        }
                        1 => midi.push(id),
                        _ => {}
                    }
                }
                if !midi.is_empty() {
                    consolidate::apply(self, &midi, start, *end_beat)?;
                }
            }
            ConsolidateMidiClips {
                tracks,
                start_beat,
                end_beat,
            } => {
                consolidate::apply(self, tracks, *start_beat, *end_beat)?;
            }
            MoveClip {
                clip,
                track,
                start_beat,
            } => {
                self.move_clip(*clip, *track, *start_beat)?;
            }
            DeleteClip { clip } => {
                let position = self.clip_position(*clip)?;
                self.remove_clip(position)?;
            }
            CarveClipRange {
                tracks,
                bounds,
                cut,
                manual_tempo,
            } => {
                crate::clipboard::carve_range(self, tracks, *bounds, *cut, *manual_tempo)?;
            }
            PasteClipRange {
                clips,
                manual_tempo,
            } => {
                crate::clipboard::paste_range(self, clips, *manual_tempo)?;
            }
            CreateSessionMidiClip { .. }
            | ReplaceSessionNotes { .. }
            | ClearSessionSlot { .. }
            | CopySessionSlot { .. }
            | SetSessionSlotLength { .. }
            | ArrangementClipToSession { .. }
            | ArrangementClipToSessionAt { .. }
            | SessionSlotToArrangement { .. }
            | PasteClipsToSession { .. }
            | PasteClipBlock { .. }
            | PasteSessionSlots { .. } => crate::session_slots::apply(self, command)?,
            SetSessionLaunchQuant { .. }
            | SetSessionFollowEnabled { .. }
            | SetSessionRecordLength { .. }
            | InsertSessionScene { .. }
            | DeleteSessionScene { .. }
            | DuplicateSessionScene { .. }
            | CaptureSessionScene { .. }
            | MoveSessionScene { .. }
            | SetSessionScene { .. }
            | SetSessionSlot { .. }
            | SetSessionSlotTakeLength { .. }
            | SetSessionSlotLandingRule { .. }
            | SetSessionSlotStopButton { .. } => crate::session_scenes::apply(self, command)?,
            SetControllerOverride { target, change } => {
                self.sync_track_sidecars()?;
                crate::controller_overrides::edit(self, *target, change)?;
            }
            SetSongMidiMapping {
                target,
                mapping,
                name,
            } => {
                self.sync_track_sidecars()?;
                crate::song_midi::edit(self, *target, *mapping, name)?;
            }
            SetSessionLaunchMapping { target, mapping } => {
                self.sync_track_sidecars()?;
                crate::launch_mapping::edit(self, *target, *mapping)?;
            }
            MakeClipUnique { clip } => {
                let position = self.clip_position(*clip)?;
                if source_id(self.clip(position))?.is_some() {
                    object(self.clip_mut(position)?, "clip")?.remove("clipSourceId");
                }
            }
            PasteClip {
                track,
                start_beat,
                clip,
            } => crate::clipboard::paste(self, *track, *start_beat, clip)?,
            MoveClipBlock {
                clips,
                manual_tempo,
            } => {
                crate::clipboard::place_block(
                    self,
                    clips,
                    crate::clipboard::BlockAction::Move,
                    *manual_tempo,
                )?;
            }
            MoveClipsToNewTracks {
                clips,
                manual_tempo,
            } => {
                let moves = crate::track_authoring::new_track_drop(self, clips)?;
                crate::clipboard::place_block(
                    self,
                    &moves,
                    crate::clipboard::BlockAction::Move,
                    *manual_tempo,
                )?;
            }
            DuplicateClipBlock {
                clips,
                linked,
                manual_tempo,
            } => {
                crate::clipboard::place_block(
                    self,
                    clips,
                    crate::clipboard::BlockAction::Copy { linked: *linked },
                    *manual_tempo,
                )?;
            }
            DuplicateClip {
                clip,
                track,
                start_beat,
                linked,
            } => {
                self.duplicate_clip(*clip, *track, *start_beat, *linked)?;
            }
            CreateNote {
                clip,
                pitch,
                start,
                length,
                velocity,
            }
            | CreateMutedNote {
                clip,
                pitch,
                start,
                length,
                velocity,
            } => {
                let mut note = authored_note(*pitch, *start, *length, *velocity)?;
                if matches!(command, CreateMutedNote { .. }) {
                    note["muted"] = Value::Bool(true);
                }
                let position = self.clip_position(*clip)?;
                self.edit_notes(position, NoteEdit::Append(&[note]))?;
            }
            AppendMidiNotes {
                track,
                index,
                notes,
            }
            | ReplaceMidiNotes {
                track,
                index,
                notes,
            } => {
                let replace = matches!(command, ReplaceMidiNotes { .. });
                let track = self.track_index(*track)?;
                let position = ClipPosition {
                    track,
                    kind: ClipKind::Midi,
                    index: *index,
                    session: false,
                };
                if self.ids.0[track]
                    .clips(ClipKind::Midi)
                    .get(*index)
                    .is_none()
                {
                    return Err(SessionError::InvalidEdit("unknown MIDI clip index"));
                }
                if !notes.is_empty()
                    || (replace && !items(&self.clip(position)["notes"]).is_empty())
                {
                    let notes = notes
                        .iter()
                        .map(|note| {
                            let mut value =
                                source_note(note.pitch, note.start, note.length, note.velocity)?;
                            if note.articulation != 0 {
                                value["articulation"] = json!(note.articulation);
                            }
                            Ok(value)
                        })
                        .collect::<Result<Vec<_>, SessionError>>()?;
                    let edit = if replace {
                        NoteEdit::Replace(&notes)
                    } else {
                        NoteEdit::Append(&notes)
                    };
                    self.edit_notes(position, edit)?;
                }
            }
            SetArrangementClipPlacement {
                track,
                index,
                start_beat,
                length_beats,
            } => {
                let clip = self.arrangement_clip(*track, *index)?;
                crate::clip_edit::trim_arrangement(self, clip, *start_beat, *length_beats)?;
            }
            MoveArrangementClip {
                track,
                index,
                start_beat,
            } => {
                let clip = self.arrangement_clip(*track, *index)?;
                let start = if *start_beat < 0. { 0. } else { *start_beat };
                crate::clipboard::move_on_track(self, clip, *track, start)?;
                self.raise_clip(clip)?;
            }
            TransformMidiNotes {
                clip,
                changes,
                additions,
            } => note_transform::apply(self, *clip, changes, additions)?,
            PasteNotes {
                clip,
                notes,
                duplicate,
            } => note_transform::paste(self, *clip, notes, *duplicate)?,
            MoveNote { note, start } => {
                let (position, index) = self.note_position(*note)?;
                self.move_note_at(position, index, *start)?;
            }
            MoveNotes { .. } => self.move_notes(std::slice::from_ref(command))?,
            DuplicateNote { note, start } => {
                let (position, index) = self.note_position(*note)?;
                validate_span(*start, note_length(&self.clip(position)["notes"][index])?)?;
                self.edit_notes(
                    position,
                    NoteEdit::Duplicate {
                        index,
                        start: *start,
                        seconds_per_beat: pitch_expression::seconds_per_beat(&self.manifest),
                    },
                )?;
            }
            TransferMidiNote {
                note,
                clip,
                start,
                copy,
            } => {
                self.transfer_midi_note(*note, *clip, *start, *copy)?;
            }
            DeleteNote { note } => {
                let (position, index) = self.note_position(*note)?;
                self.edit_notes(position, NoteEdit::Delete { index })?;
            }
            SetNoteMute { note, muted } => {
                let (position, index) = self.note_position(*note)?;
                self.edit_notes(
                    position,
                    NoteEdit::Field {
                        index,
                        key: "muted",
                        value: json!(muted),
                    },
                )?;
            }
            SplitNote { note, beat } => {
                let (position, index) = self.note_position(*note)?;
                self.edit_notes(position, NoteEdit::Split { index, beat: *beat })?;
            }
            SetNotePitch { note, pitch } => {
                if *pitch > 127 {
                    return Err(SessionError::InvalidEdit(
                        "MIDI pitch must be between 0 and 127",
                    ));
                }
                let (position, index) = self.note_position(*note)?;
                self.edit_notes(
                    position,
                    NoteEdit::Field {
                        index,
                        key: "pitch",
                        value: json!(pitch),
                    },
                )?;
            }
            WheelNoteVelocity { values, .. } => {
                for &(note, velocity) in values {
                    self.apply(&SetNoteVelocity { note, velocity })?;
                }
            }
            SetNoteVelocity { note, velocity } => {
                validate_number(*velocity, 0., 1., "note velocity must be between 0 and 1")?;
                let (position, index) = self.note_position(*note)?;
                self.edit_notes(
                    position,
                    NoteEdit::Field {
                        index,
                        key: "velocity",
                        value: json!(velocity),
                    },
                )?;
            }
            SetNoteLength { note, length } => {
                let (position, index) = self.note_position(*note)?;
                let current = &self.clip(position)["notes"][index];
                validate_span(current["start"].as_f64().unwrap_or(0.), *length)?;
                self.edit_notes(
                    position,
                    NoteEdit::Resize {
                        index,
                        length: *length,
                        seconds_per_beat: pitch_expression::seconds_per_beat(&self.manifest),
                    },
                )?;
            }
            SetNoteArticulation { note, articulation } => {
                let (position, index) = self.note_position(*note)?;
                let track = &self.manifest["tracks"][position.track];
                if let Some(id) = articulation {
                    validate_articulation(track, *id)?;
                }
                self.edit_notes(
                    position,
                    NoteEdit::Field {
                        index,
                        key: "articulation",
                        value: json!(articulation),
                    },
                )?;
            }
            SelectAudioTake { track, take_id } => {
                crate::clip_edit::select_take(self, *track, *take_id)?
            }
            CompAudioTake {
                track,
                take_id,
                beats,
            } => takes::comp(self, *track, *take_id, *beats)?,
            DeleteAudioTake { track, take_id } => takes::delete(self, *track, *take_id)?,
            FlattenAudioTakes { track } => takes::flatten(self, *track)?,
            SetClipGain { .. }
            | SetClipReversed { .. }
            | SetClipPitch { .. }
            | SetClipActive { .. }
            | SetClipLoop { .. }
            | ResizeMidiClip { .. }
            | StretchMidiClip { .. }
            | TrimMidiClipStart { .. }
            | MakeMidiLoopOccurrenceUnique { .. }
            | MakeAudioLoopOccurrenceUnique { .. }
            | SetClipName { .. }
            | SetAudioClipTrim { .. }
            | SplitMidiClipAtBeat { .. }
            | SplitAudioClip { .. }
            | SplitAudioClipInEditor { .. }
            | SplitAudioClipAtBeat { .. }
            | SetClipEnvelope { .. }
            | SetAudioClipAdsr { .. }
            | SetAudioClipWarpWindow { .. }
            | SetAudioClipWarpMode { .. }
            | SetAudioClipWarp { .. } => crate::clip_edit::apply(self, command)?,
            EditMidiOutputRole { edit } => {
                crate::midi_output_role::apply(&mut self.manifest, edit)?
            }
            SetExternalMidi { track, destination } => {
                let index = self.track_index(*track)?;
                crate::midi_output_role::assign(&mut self.manifest, index, destination)?;
            }
            SetTrackOutput { .. }
            | SetTrackGroup { .. }
            | SetTrackMidiSources { .. }
            | SetTrackMidiInput { .. }
            | SetTrackRecordInput { .. }
            | SetSend { .. }
            | SetSendConnection { .. }
            | SetSendPre { .. }
            | SetCue { .. }
            | SetCueVolume { .. } => routing::apply(self, command)?,
            SetCvDepth {
                owner,
                index,
                expected,
                depth,
            } => crate::studio::set_cv_depth(self, *owner, *index, *expected, *depth)?,
            EditCv { edit } => crate::studio::apply_cv_edit(self, *edit)?,
            EditBuiltinDevice { .. }
            | ReplaceBuiltinInstrument { .. }
            | InsertDevice { .. }
            | AppendMasterBuiltinEffect { .. }
            | PlaceMasterEffect { .. }
            | MoveDevice { .. }
            | MoveMasterDeviceCard { .. }
            | MoveDeviceToTrack { .. }
            | TransferDeviceCard { .. }
            | TransferApprovedDevice { .. }
            | PasteDeviceClipboard { .. }
            | RemoveDevice { .. }
            | ApplyDevicePreset { .. }
            | ApplyRackPreset { .. }
            | ApplyCustomPreset { .. }
            | SetBuiltinDeviceParameters { .. }
            | SetDeviceParameter { .. }
            | EditAuroraWavetable { .. }
            | SetEqBandLabel { .. }
            | SetEqBandText { .. }
            | SetDeviceBypass { .. }
            | SetDeviceFolded { .. }
            | SetTrackSidechain { .. }
            | SetDeviceSidechain { .. }
            | SetHostedSidechainLevels { .. }
            | SetInstrumentSidechain { .. }
            | EditRhythm { .. }
            | SetSampleRoot { .. }
            | SetSamplerSample { .. }
            | SetSamplerProgram { .. } => crate::device::apply(self, command)?,
            InsertCustomDevice { .. }
            | SetCustomDeviceSource { .. }
            | SetCustomDeviceParameter { .. }
            | SetCustomDeviceSamples { .. }
            | SetCustomDeviceSample { .. }
            | PutScript { .. }
            | RemoveScript { .. } => crate::program_authoring::apply(self, command)?,
            ReplaceAutomationPoints {
                target,
                index,
                points,
            } => crate::curves::replace_automation(self, *target, *index, points)?,
            ReplaceLanePoints {
                track,
                index,
                expected,
                points,
            } => crate::curves::replace_lane_points(self, *track, *index, *expected, points)?,
            SetAutomationPoint {
                target,
                beat,
                point,
            } => crate::curves::automation(self, *target, *beat, None, point.map(|p| (*beat, p)))?,
            EditAutomationPointAt {
                target,
                beat,
                occurrence,
                point,
            } => crate::curves::automation(self, *target, *beat, Some(*occurrence), *point)?,
            ClearMasterVolumeAutomation => {
                if !self.manifest["masterVolumeAutomation"].is_null() {
                    list(&mut self.manifest, "masterVolumeAutomation")?.clear();
                }
            }
            AddAutomationLane { target } => crate::curves::add_automation(self, *target)?,
            EditBuiltinAutomation {
                track,
                expected,
                action,
            } => crate::curves::builtin::apply(self, *track, *expected, action)?,
            ReenableBuiltinAutomation { track, index } => {
                let track = track.map(|track| self.track_index(track)).transpose()?;
                self.reenable_builtin_automation(track, *index);
            }
            RemoveAutomationLane { track, index } => {
                crate::curves::remove_automation(self, *track, *index)?
            }
            ReplaceMidiControllerCurve {
                track,
                index,
                controller,
                points,
            } => self.replace_midi_controller(*track, *index, *controller, points)?,
            ReplaceClipControllerCurve {
                clip,
                controller,
                points,
            } => crate::curves::replace_controller(self, *clip, *controller, points)?,
            SetControllerPoint {
                clip,
                controller,
                beat,
                value,
            } => crate::curves::controller(self, *clip, *controller, *beat, *value)?,
            MoveRackChain { .. }
            | DuplicateRackChain { .. }
            | MoveRackChild { .. }
            | DuplicateRackChild { .. }
            | SetRackDeviceParameter { .. } => crate::rack_edit::apply(self, command)?,
            EditRack { rack, edit } => crate::rack_transactions::apply(self, *rack, None, edit)?,
            EditTrackRack { track, edit } => {
                crate::rack_edit::apply_track_rack(self, *track, edit)?;
            }
            GroupDeviceCards {
                track,
                midi,
                instrument,
                effects,
            } => {
                self.group_devices(
                    Some(*track),
                    *midi,
                    *instrument,
                    *effects,
                    Scope::DeviceCards,
                )?;
            }
            UngroupDeviceCard { rack } => {
                self.ungroup_device_card(*rack)?;
            }
            GroupDevices {
                track,
                midi,
                instrument,
                effects,
                approved,
            } => {
                let permits = Scope::listed(approved);
                let scope = Scope::of(approved, &permits);
                self.group_devices(*track, *midi, *instrument, *effects, scope)?;
            }
            UngroupRack {
                track,
                family,
                index,
                approved,
            } => {
                let permits = Scope::listed(approved);
                let scope = Scope::of(approved, &permits);
                self.ungroup_rack(*track, *family, *index, scope)?;
            }
            EditInsertRack {
                track,
                kind,
                index,
                expected,
                edit,
            } => {
                crate::rack_edit::apply_insert_rack(self, *track, *kind, *index, *expected, edit)?;
            }
            EditNestedDrumRack {
                rack,
                outer_chain,
                edit,
            } => {
                crate::rack_transactions::apply(self, *rack, Some(*outer_chain), edit)?;
            }
            CreateHostedInstrumentTrack { name, plugin_id }
            | CreateReservedHostedInstrumentTrack {
                name, plugin_id, ..
            } => {
                let track = match command {
                    CreateReservedHostedInstrumentTrack { reservation, .. } => {
                        Some(reservation.id())
                    }
                    _ => None,
                };
                self.create_track_with_id(crate::TrackKind::Instrument, name, track)?;
                let track = self.ids.0.last().expect("new instrument track identity").id;
                crate::hosted::insert_instrument(self, track, *plugin_id, Some(name))?;
            }
            InsertHostedInstrument { track, plugin_id } => {
                crate::hosted::insert_instrument(self, *track, *plugin_id, None)?;
            }
            InsertHostedPlugin {
                track,
                index,
                plugin_id,
            } => crate::hosted::insert(self, *track, *index, *plugin_id, None)?,
            InsertNamedHostedPlugin {
                track,
                index,
                plugin_id,
                name,
            } => match index {
                Some(index) => crate::hosted::insert(self, *track, *index, *plugin_id, Some(name))?,
                None => crate::hosted::insert_instrument(self, *track, *plugin_id, Some(name))?,
            },
            AppendMasterHostedEffect { plugin_id, name } => {
                crate::hosted::append_master(self, *plugin_id, name)?;
            }
            ReplaceNamedHostedInstrument {
                track,
                plugin_id,
                name,
            } => {
                let index = self.track_index(*track)?;
                if let Some(device) = self.ids.0[index].instrument {
                    crate::device::apply(self, &RemoveDevice { device })?;
                }
                crate::hosted::insert_instrument(self, *track, *plugin_id, Some(name))?;
            }
            EditTrackBounce { track, edit } => crate::live_freeze::apply(self, *track, *edit)?,
            SetTrackFreeze { track, state } => {
                let index = self.track_index(*track)?;
                let row = &self.tracks()[index];
                if let Some(state) = state {
                    if !matches!(row["type"].as_i64().unwrap_or(0), 0 | 1)
                        || row["instrument"]["builtinKind"].as_i64() == Some(19)
                        || row["instrument"]["kind"].as_i64() == Some(19)
                        || !row["frozenState"].is_null()
                    {
                        return Err(SessionError::InvalidEdit("track cannot be frozen"));
                    }
                    let reference = self.stage_tracked_state(state.bytes())?;
                    self.track_mut(*track)?["frozenState"] = Value::String(reference);
                } else {
                    let reference = row["frozenState"]
                        .as_str()
                        .ok_or(SessionError::InvalidEdit("track is not frozen"))?
                        .to_owned();
                    self.state_prune_candidates.insert(reference);
                    self.track_mut(*track)?
                        .as_object_mut()
                        .ok_or(SessionError::MalformedField("track"))?
                        .remove("frozenState");
                }
            }
            ApplyHostedPreset {
                track,
                index,
                existing,
                plugin_id,
                plugin_name,
                preset_name,
                bytes,
            } => {
                if existing.is_none() {
                    match index {
                        Some(index) if *track == TrackId::MASTER => {
                            crate::hosted::append_master(self, *plugin_id, plugin_name)?;
                            crate::device::apply(self, &PlaceMasterEffect { index: *index })?;
                        }
                        Some(index) => crate::hosted::insert(
                            self,
                            *track,
                            *index,
                            *plugin_id,
                            Some(plugin_name),
                        )?,
                        None => crate::hosted::insert_instrument(
                            self,
                            *track,
                            *plugin_id,
                            Some(plugin_name),
                        )?,
                    }
                }
                crate::hosted::apply_preset(
                    self,
                    *track,
                    *index,
                    *existing,
                    *plugin_id,
                    preset_name,
                    bytes,
                )?;
            }
            SetHostedPluginState {
                device,
                expected_state,
                bytes,
            } => {
                crate::hosted::set_state(self, *device, Some(expected_state.as_deref()), bytes)?;
            }
            RecordHostedParameter { .. } => {
                return Err(SessionError::InvalidEdit(
                    "a recorded plug-in move needs an automation lane",
                ));
            }
            SetHostedPluginPreview {
                device,
                plugin,
                bytes,
            } => crate::hosted::set_preview(self, *device, *plugin, bytes)?,
            GenerateNoteVibrato {
                clip,
                notes,
                depth_cents,
                rate_hz,
                phase,
                delay_ms,
                fade_ms,
                replace_bend,
            } => pitch_expression::generate(
                self,
                *clip,
                notes,
                pitch_expression::ManualVibrato {
                    rate: *rate_hz,
                    depth: *depth_cents,
                    phase: *phase,
                    delay: *delay_ms / 1000.0,
                    fade: *fade_ms / 1000.0,
                },
                *replace_bend,
            )?,
            GenerateNoteVibratoController {
                clip,
                notes,
                controller,
                depth_percent,
                delay_ms,
                fade_ms,
            } => pitch_expression::generate_controller(
                self,
                *clip,
                notes,
                *controller,
                *depth_percent,
                *delay_ms / 1000.0,
                *fade_ms / 1000.0,
            )?,
            StoreNoteLilt { clip, takes } => lilt::store(self, *clip, takes)?,
            SetNoteLiltBypass {
                clip,
                notes,
                bypassed,
            } => lilt::edit(self, *clip, notes, Some(*bypassed))?,
            RemoveNoteLilt { clip, notes } => lilt::edit(self, *clip, notes, None)?,
            SetNoteBendRoute { note, route } => {
                let (position, index) = self.note_position(*note)?;
                self.edit_notes(
                    position,
                    NoteEdit::BendRoute {
                        index,
                        route: *route,
                    },
                )?;
            }
            SetNoteExpression {
                note,
                dimension,
                points,
            } => {
                let (position, index) = self.note_position(*note)?;
                let length = note_length(&self.clip(position)["notes"][index])?;
                validate_expression(*dimension, points, length)?;
                self.edit_notes(
                    position,
                    NoteEdit::Expression {
                        index,
                        dimension: *dimension,
                        points,
                    },
                )?;
            }
        }
        Ok(())
    }

    pub(crate) fn track_index(&self, id: TrackId) -> Result<usize, SessionError> {
        self.ids
            .track_index(id)
            .ok_or(SessionError::UnknownTrack(id))
    }

    pub(crate) fn track_mut(&mut self, id: TrackId) -> Result<&mut Value, SessionError> {
        let index = self.track_index(id)?;
        self.tracks_mut()?
            .get_mut(index)
            .ok_or(SessionError::UnknownTrack(id))
    }

    fn tracks(&self) -> &[Value] {
        items(&self.manifest["tracks"])
    }

    pub(crate) fn tracks_mut(&mut self) -> Result<&mut Vec<Value>, SessionError> {
        list(&mut self.manifest, "tracks")
    }

    pub(crate) fn create_track(&mut self, kind: TrackKind, name: &str) -> Result<(), SessionError> {
        self.create_track_with_id(kind, name, None)
    }

    pub(crate) fn create_track_with_id(
        &mut self,
        kind: TrackKind,
        name: &str,
        id: Option<TrackId>,
    ) -> Result<(), SessionError> {
        // Nota starts a new track unnamed. Explicit renames still require text.
        if !name.is_empty() {
            validate_name(name)?;
        }
        let return_index = if kind == TrackKind::Return {
            routing::next_return_slot(self.tracks())?
        } else {
            -1
        };
        let mut track = json!({
            "type": kind.code(), "name": name, "volume": 1, "pan": 0, "mute": false,
            "solo": false, "armed": false, "returnIndex": return_index, "groupId": -1,
            "colorIndex": -1, "recordInput": 0, "monitor": false, "midiFrom": -1,
            "sends": [0, 0, 0, 0], "midiEffects": [], "devices": [], "midiClips": [],
            "audioClips": [], "sessionSlots": [], "automation": [], "modulators": [], "cvLinks": []
        });
        if kind == TrackKind::Audio {
            track["inputChannels"] = json!(1);
            track["inputFirst"] = json!(1);
            track["inputWidth"] = json!(1);
        } else if kind == TrackKind::Instrument {
            track["instrument"] = json!({ "kind": 0 });
        }
        let id = id.unwrap_or_else(TrackId::new);
        self.ids.0.push(TrackIdentity::with_id(&track, id));
        self.tracks_mut()?.push(track);
        Ok(())
    }

    fn move_track(&mut self, id: TrackId, destination: usize) -> Result<(), SessionError> {
        if destination >= self.tracks().len() {
            return Err(SessionError::InvalidEdit(
                "track destination index is out of bounds",
            ));
        }
        let source = self.track_index(id)?;
        if let Some(order) = track_move_order(self.tracks(), source, destination)? {
            self.apply_track_order(order)?;
        }
        Ok(())
    }

    // Grouping and stem insertion use the original manifest slots, including returns.
    pub(crate) fn insert_track_at(
        &mut self,
        id: TrackId,
        destination: usize,
    ) -> Result<(), SessionError> {
        let source = self.track_index(id)?;
        if source == destination {
            return Ok(());
        }
        let mut order: Vec<_> = (0..self.tracks().len()).collect();
        if destination >= order.len() || track_is_return(&self.tracks()[source]) {
            return Err(SessionError::InvalidEdit("invalid track insertion"));
        }
        move_item(&mut order, source, destination);
        self.apply_track_order(order)
    }

    fn apply_track_order(&mut self, order: Vec<usize>) -> Result<(), SessionError> {
        let mut positions = vec![None; order.len()];
        for (new, old) in order.into_iter().enumerate() {
            positions[old] = Some(new);
        }
        routing::remap(&mut self.manifest, &positions)?;
        // Each swap fixes the item at its destination while preserving the remaining permutation.
        for current in 0..positions.len() {
            while let Some(next) = positions[current].filter(|&next| next != current) {
                self.tracks_mut()?.swap(current, next);
                self.ids.0.swap(current, next);
                positions.swap(current, next);
            }
        }
        Ok(())
    }

    pub(crate) fn delete_track(&mut self, id: TrackId) -> Result<(), SessionError> {
        let index = self.track_index(id)?;
        let count = self.tracks().len();
        let return_slot = self.tracks()[..index]
            .iter()
            .filter(|track| track_is_return(track))
            .count();
        let positions: Vec<_> = (0..count)
            .map(|old| (old != index).then(|| if old < index { old } else { old - 1 }))
            .collect();
        crate::live_freeze::before_remove(self, &positions)?;
        let removed = self.tracks_mut()?.remove(index);
        self.ids.0.remove(index);
        routing::remap(&mut self.manifest, &positions)?;
        if track_is_return(&removed) {
            routing::remove_return(&mut self.manifest, &removed, return_slot)?;
        }
        Ok(())
    }

    fn edit_session_clip(
        &mut self,
        track: TrackId,
        scene: usize,
        clip: ClipId,
        commands: &[Command],
    ) -> Result<(), SessionError> {
        use Command::*;
        if commands.iter().any(|command| {
            !matches!(
                command,
                CreateNote { .. }
                    | CreateMutedNote { .. }
                    | MoveNote { .. }
                    | MoveNotes { .. }
                    | DuplicateNote { .. }
                    | DeleteNote { .. }
                    | SplitNote { .. }
                    | SetNoteMute { .. }
                    | SetNotePitch { .. }
                    | SetNoteLength { .. }
                    | WheelNoteVelocity { .. }
                    | SetNoteVelocity { .. }
                    | SetNoteArticulation { .. }
                    | SetNoteExpression { .. }
                    | SetNoteBendRoute { .. }
                    | TransformMidiNotes { .. }
                    | PasteNotes { .. }
                    | ReplaceClipControllerCurve { .. }
                    | GenerateNoteVibrato { .. }
                    | GenerateNoteVibratoController { .. }
                    | StoreNoteLilt { .. }
                    | SetNoteLiltBypass { .. }
                    | RemoveNoteLilt { .. }
                    | SetControllerPoint { .. }
                    | SetClipGain { .. }
                    | SetClipReversed { .. }
                    | SetClipPitch { .. }
                    | SetAudioClipTrim { .. }
                    | SetClipEnvelope { .. }
                    | SetAudioClipAdsr { .. }
                    | SetAudioClipWarpWindow { .. }
                    | SetAudioClipWarpMode { .. }
                    | SetAudioClipWarp { .. }
            )
        }) {
            return Err(SessionError::InvalidEdit(
                "edit is unavailable for Session clips",
            ));
        }
        let slot = crate::session_slots::Slot::resolve(self, track, scene)?;
        let index = slot.existing(self)?;
        let (pos, id) = self
            .ids
            .session_clip(&self.manifest, track, scene)
            .ok_or(SessionError::UnknownClip(clip))?;
        if pos.index != index || id.id != clip {
            return Err(SessionError::UnknownClip(clip));
        }
        self.session_clip = Some(pos);
        if pos.kind == ClipKind::Midi && self.clip(pos)["notes"].is_null() {
            let data = self.clip_mut(pos)?;
            if data.get("notes").is_some() {
                data["notes"] = json!([]);
            }
        }
        let result = self.apply_all(commands);
        self.session_clip = None;
        result
    }

    pub(crate) fn clip_position(&self, id: ClipId) -> Result<ClipPosition, SessionError> {
        if let Some(pos) = self.session_clip {
            return (self.ids.clip(pos).id == id)
                .then_some(pos)
                .ok_or(SessionError::UnknownClip(id));
        }
        self.ids
            .clip_position(id)
            .ok_or(SessionError::UnknownClip(id))
    }

    fn note_position(&self, id: NoteId) -> Result<(ClipPosition, usize), SessionError> {
        if let Some(pos) = self.session_clip {
            return self
                .ids
                .clip(pos)
                .notes
                .binary_search(&id)
                .map(|index| (pos, index))
                .map_err(|_| SessionError::UnknownNote(id));
        }
        self.ids
            .note_position(id)
            .ok_or(SessionError::UnknownNote(id))
    }

    pub(crate) fn clip(&self, position: ClipPosition) -> &Value {
        let track = &self.tracks()[position.track];
        if position.session {
            let slot = &track["sessionSlots"][position.index];
            if position.kind == ClipKind::Audio {
                &slot["audio"]
            } else {
                slot
            }
        } else {
            &track[position.kind.field()][position.index]
        }
    }

    pub(crate) fn clip_mut(&mut self, position: ClipPosition) -> Result<&mut Value, SessionError> {
        clip_mut(&mut self.manifest, position)
    }

    pub(crate) fn clip_track(&self, track: usize, kind: ClipKind) -> Result<(), SessionError> {
        let code = self.tracks()[track]["type"].as_u64().unwrap_or(0);
        if code != u64::from(kind.track_kind().code()) {
            return Err(SessionError::InvalidEdit(
                "clip kind does not match destination track",
            ));
        }
        Ok(())
    }

    pub(crate) fn insert_clip(
        &mut self,
        track: usize,
        kind: ClipKind,
        clip: Value,
    ) -> Result<(), SessionError> {
        self.clip_track(track, kind)?;
        let identity = ClipIdentity::from_clip(&clip);
        list(&mut self.tracks_mut()?[track], kind.field())?.push(clip);
        self.ids.0[track].clips_mut(kind).push(identity);
        Ok(())
    }

    fn remove_clip(
        &mut self,
        position: ClipPosition,
    ) -> Result<(Value, ClipIdentity), SessionError> {
        let clip = list(
            &mut self.tracks_mut()?[position.track],
            position.kind.field(),
        )?
        .remove(position.index);
        let identity = self.ids.0[position.track]
            .clips_mut(position.kind)
            .remove(position.index);
        Ok((clip, identity))
    }

    /// A clip by its index on the track, which counts the MIDI clips first.
    fn arrangement_clip(&self, track: TrackId, index: usize) -> Result<ClipId, SessionError> {
        let ids = &self.ids.0[self.track_index(track)?];
        ids.clips(ClipKind::Midi)
            .iter()
            .chain(ids.clips(ClipKind::Audio))
            .nth(index)
            .map(|clip| clip.id)
            .ok_or(SessionError::InvalidEdit("unknown clip index"))
    }

    /// Put a clip after the others of its kind on the track.
    fn raise_clip(&mut self, id: ClipId) -> Result<(), SessionError> {
        let position = self.clip_position(id)?;
        let (clip, identity) = self.remove_clip(position)?;
        list(
            &mut self.tracks_mut()?[position.track],
            position.kind.field(),
        )?
        .push(clip);
        self.ids.0[position.track]
            .clips_mut(position.kind)
            .push(identity);
        Ok(())
    }

    fn validate_placement(
        &self,
        source: ClipPosition,
        destination: usize,
        start: f64,
    ) -> Result<(), SessionError> {
        self.clip_track(destination, source.kind)?;
        validate_position(start)?;
        let clip = self.clip(source);
        match source.kind {
            ClipKind::Midi => {
                let length = clip["lengthBeats"]
                    .as_f64()
                    .ok_or(SessionError::MalformedField("lengthBeats"))?;
                validate_span(start, length)?;
                if source.track != destination
                    && items(&clip["notes"])
                        .iter()
                        .any(|note| note["articulation"].as_u64().is_some_and(|id| id != 0))
                    && self.tracks()[source.track]["articulationMap"]
                        != self.tracks()[destination]["articulationMap"]
                {
                    return Err(SessionError::InvalidEdit(
                        "destination track has a different articulation map",
                    ));
                }
            }
            ClipKind::Audio => {
                if source.track != destination && !clip["takeId"].is_null() {
                    return Err(SessionError::InvalidEdit(
                        "audio take clips cannot change tracks",
                    ));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn move_clip(
        &mut self,
        id: ClipId,
        track: TrackId,
        start: f64,
    ) -> Result<(), SessionError> {
        let source = self.clip_position(id)?;
        let destination = self.track_index(track)?;
        self.validate_placement(source, destination, start)?;
        if source.track == destination {
            place(self.clip_mut(source)?, start)?;
        } else {
            let (mut clip, identity) = self.remove_clip(source)?;
            place(&mut clip, start)?;
            list(&mut self.tracks_mut()?[destination], source.kind.field())?.push(clip);
            self.ids.0[destination]
                .clips_mut(source.kind)
                .push(identity);
        }
        Ok(())
    }

    pub(crate) fn duplicate_clip(
        &mut self,
        id: ClipId,
        track: TrackId,
        start: f64,
        linked: bool,
    ) -> Result<(), SessionError> {
        let source = self.clip_position(id)?;
        let destination = self.track_index(track)?;
        self.validate_placement(source, destination, start)?;
        let mut clip = self.clip(source).clone();
        let existing_link = source_id(&clip)?;
        if linked {
            let group = existing_link.unwrap_or_else(|| self.new_clip_source());
            object(self.clip_mut(source)?, "clip")?.insert("clipSourceId".into(), json!(group));
            object(&mut clip, "clip")?.insert("clipSourceId".into(), json!(group));
        } else {
            object(&mut clip, "clip")?.remove("clipSourceId");
        }
        place(&mut clip, start)?;
        self.insert_clip(destination, source.kind, clip)
    }

    pub(crate) fn new_clip_source(&self) -> u64 {
        let used: std::collections::HashSet<_> = self
            .tracks()
            .iter()
            .flat_map(|track| {
                [ClipKind::Midi, ClipKind::Audio]
                    .into_iter()
                    .flat_map(|kind| items(&track[kind.field()]))
            })
            .filter_map(|clip| clip["clipSourceId"].as_u64())
            .collect();
        (1..)
            .find(|id| !used.contains(id))
            .expect("unused project clip source ID")
    }

    fn transfer_midi_note(
        &mut self,
        note: NoteId,
        clip: ClipId,
        start: f64,
        copy: bool,
    ) -> Result<(), SessionError> {
        let (source, index) = self.note_position(note)?;
        let destination = self.clip_position(clip)?;
        let target = self.clip(destination);
        if destination.kind != ClipKind::Midi
            || source == destination
            || source.track != destination.track
            || source_id(self.clip(source))?.is_some()
            || source_id(target)?.is_some()
            || !self.clip(source)["loop"].is_null()
            || !target["loop"].is_null()
        {
            return Err(SessionError::InvalidEdit("incompatible MIDI clip transfer"));
        }
        let original = &self.clip(source)["notes"][index];
        let length = note_length(original)?;
        validate_span(start, length)?;
        let clip_length = target["lengthBeats"]
            .as_f64()
            .ok_or(SessionError::MalformedField("lengthBeats"))?;
        if start + length > clip_length + 1e-9 {
            return Err(SessionError::InvalidEdit("transfer exceeds the MIDI clip"));
        }
        let mut value = original.clone();
        set_number(&mut value, "start", start, 0.0)?;
        if copy {
            lilt::retime(
                &mut value,
                length,
                pitch_expression::seconds_per_beat(&self.manifest),
                true,
            )?;
        } else {
            list(self.clip_mut(source)?, "notes")?.remove(index);
            self.ids.clip_mut(source).notes.remove(index);
        }
        let id = if copy { NoteId::new() } else { note };
        let ids = &mut self.ids.clip_mut(destination).notes;
        let index = ids.partition_point(|&peer| peer < id);
        ids.insert(index, id);
        list(self.clip_mut(destination)?, "notes")?.insert(index, value);
        Ok(())
    }

    fn edit_notes(
        &mut self,
        position: ClipPosition,
        edit: NoteEdit<'_>,
    ) -> Result<(), SessionError> {
        if position.kind != ClipKind::Midi {
            return Err(SessionError::InvalidEdit("notes require a MIDI clip"));
        }
        let original = self.clip(position);
        let mut peers = vec![position];
        if let Some(group) = source_id(original)?.filter(|_| !position.session) {
            for (track, value) in self.tracks().iter().enumerate() {
                for (index, clip) in items(&value["midiClips"]).iter().enumerate() {
                    let peer = ClipPosition {
                        track,
                        kind: ClipKind::Midi,
                        index,
                        session: false,
                    };
                    if peer != position && clip["clipSourceId"].as_u64() == Some(group) {
                        let notes = items(&original["notes"]);
                        let peer_notes = items(&clip["notes"]);
                        if notes.len() != peer_notes.len()
                            || match &edit {
                                NoteEdit::Replace(_) => notes
                                    .iter()
                                    .zip(peer_notes)
                                    .any(|(note, peer)| !same_note(note, peer)),
                                _ => edit.index().is_some_and(|index| {
                                    !same_note(&notes[index], &peer_notes[index])
                                }),
                            }
                        {
                            return Err(SessionError::InvalidEdit(
                                "linked MIDI clips have different notes",
                            ));
                        }
                        peers.push(peer);
                    }
                }
            }
        }
        if let NoteEdit::Append(added) | NoteEdit::Replace(added) = &edit {
            for peer in &peers {
                for note in *added {
                    if let Some(id) = note["articulation"].as_u64() {
                        validate_articulation(&self.tracks()[peer.track], id as u32)?;
                    }
                }
            }
        }
        for peer in peers {
            if let NoteEdit::BendRoute { index, route } = edit {
                lilt::check_destination(&self.tracks()[peer.track], self.clip(peer), index, route)?;
            }
            let clip = self.ids.clip(peer).id;
            let change = edit.apply(clip, list(self.clip_mut(peer)?, "notes")?)?;
            match change {
                NoteIdentityChange::Append(count) => self
                    .ids
                    .clip_mut(peer)
                    .notes
                    .extend((0..count).map(|_| NoteId::new())),
                NoteIdentityChange::Replace(count) => {
                    self.ids.clip_mut(peer).notes = (0..count).map(|_| NoteId::new()).collect();
                }
                NoteIdentityChange::Delete(index) => {
                    self.ids.clip_mut(peer).notes.remove(index);
                }
                NoteIdentityChange::Keep => {}
            }
        }
        Ok(())
    }

    fn replace_midi_controller(
        &mut self,
        track: TrackId,
        index: usize,
        controller: u16,
        points: &[(f64, f64)],
    ) -> Result<(), SessionError> {
        if matches!(controller, 6 | 38 | 96..=101 | 120..=127 | 130..) {
            return Err(SessionError::InvalidEdit(
                "unknown or reserved MIDI controller",
            ));
        }
        let min = if controller == 128 { -1. } else { 0. };
        if points.iter().any(|(beat, value)| {
            !(-64. ..=100_000_000.).contains(beat) || !(min..=1.).contains(value)
        }) || points.windows(2).any(|pair| pair[0].0 >= pair[1].0)
        {
            return Err(SessionError::InvalidEdit("invalid MIDI controller points"));
        }
        let track = self.track_index(track)?;
        if self.ids.0[track].clips(ClipKind::Midi).get(index).is_none() {
            return Err(SessionError::InvalidEdit("unknown MIDI clip index"));
        }
        let position = ClipPosition {
            track,
            kind: ClipKind::Midi,
            index,
            session: false,
        };
        let clip = self.clip_mut(position)?;
        if clip["controllers"].is_null() {
            if points.is_empty() {
                return Ok(());
            }
            clip["controllers"] = json!([]);
        }

        // Controller edits are local to this clip, including when its notes have a source link.
        let curves = list(clip, "controllers")?;
        let existing = curves.iter().position(|curve| {
            curve["ctl"] == controller
                && (curve["channel"].is_null() || matches!(curve["channel"].as_u64(), Some(0 | 1)))
        });
        if points.is_empty() {
            if let Some(existing) = existing {
                curves.remove(existing);
            }
        } else {
            let (beats, values): (Vec<_>, Vec<_>) = points.iter().copied().unzip();
            let curve = json!({"ctl":controller,"beats":beats,"values":values});
            if let Some(existing) = existing {
                curves[existing] = curve;
            } else {
                let position = curves
                    .iter()
                    .position(|curve| {
                        curve["ctl"]
                            .as_u64()
                            .is_some_and(|id| id > u64::from(controller))
                    })
                    .unwrap_or(curves.len());
                curves.insert(position, curve);
            }
        }
        Ok(())
    }

    fn move_note_at(
        &mut self,
        position: ClipPosition,
        index: usize,
        start: f64,
    ) -> Result<(), SessionError> {
        validate_note_move(&self.clip(position)["notes"][index], start)?;
        self.edit_notes(position, NoteEdit::Move { index, start })
    }
}

/// New arrangement in original manifest indices, or None for a no-op.
/// A move counts non-return tracks and leaves returns at the end in their original order.
pub fn track_move_order(
    tracks: &[Value],
    source: usize,
    destination: usize,
) -> Result<Option<Vec<usize>>, SessionError> {
    let (mut regular, returns): (Vec<_>, Vec<_>) =
        (0..tracks.len()).partition(|&i| !track_is_return(&tracks[i]));
    let from = regular
        .iter()
        .position(|&i| i == source)
        .ok_or(SessionError::InvalidEdit("a regular track is required"))?;
    let to = destination.min(regular.len() - 1);
    if from == to {
        return Ok(None);
    }
    move_item(&mut regular, from, to);
    regular.extend(returns);
    Ok(Some(regular))
}

fn track_is_return(track: &Value) -> bool {
    track["type"].as_u64() == Some(u64::from(TrackKind::Return.code()))
}

fn move_item<T>(items: &mut Vec<T>, source: usize, destination: usize) {
    let item = items.remove(source);
    items.insert(destination, item);
}

pub(crate) fn source_id(clip: &Value) -> Result<Option<u64>, SessionError> {
    let source = &clip["clipSourceId"];
    if source.is_null() || source.as_u64() == Some(0) {
        return Ok(None);
    }
    source
        .as_u64()
        .map(Some)
        .ok_or(SessionError::MalformedField("clipSourceId"))
}

fn same_note(left: &Value, right: &Value) -> bool {
    [
        "pitch",
        "start",
        "length",
        "velocity",
        "mpe",
        "articulation",
        "muted",
    ]
    .into_iter()
    .all(|field| left[field] == right[field])
}

pub(crate) fn validate_name(name: &str) -> Result<(), SessionError> {
    if name.trim().is_empty() || name.contains('\0') {
        return Err(SessionError::InvalidEdit(
            "track name must have visible text and no NUL",
        ));
    }
    Ok(())
}

pub(crate) fn validate_number(
    number: f64,
    min: f64,
    max: f64,
    message: &'static str,
) -> Result<(), SessionError> {
    if (min..=max).contains(&number) {
        Ok(())
    } else {
        Err(SessionError::InvalidEdit(message))
    }
}

pub(crate) fn validate_position(start: f64) -> Result<(), SessionError> {
    validate_number(
        start,
        0.,
        f64::MAX,
        "beat position must be finite and nonnegative",
    )
}

pub(crate) fn validate_span(start: f64, length: f64) -> Result<(), SessionError> {
    validate_position(start)?;
    if length <= 0. || !(start + length).is_finite() {
        return Err(SessionError::InvalidEdit(
            "length must define a finite positive span",
        ));
    }
    Ok(())
}

fn authored_note(pitch: u8, start: f64, length: f64, velocity: f64) -> Result<Value, SessionError> {
    validate_position(start)?;
    source_note(pitch, start, length, velocity)
}

// Trimming a clip can leave a note onset before its visible start.
fn source_note(pitch: u8, start: f64, length: f64, velocity: f64) -> Result<Value, SessionError> {
    validate_number(start, -1e8, 1e8, "note start outside the MIDI range")?;
    if !(length > 0. && length <= 1e8) {
        return Err(SessionError::InvalidEdit("invalid MIDI note length"));
    }
    validate_number(velocity, 0., 1., "note velocity must be between 0 and 1")?;
    if pitch > 127 {
        return Err(SessionError::InvalidEdit(
            "MIDI pitch must be between 0 and 127",
        ));
    }
    Ok(json!({ "pitch": pitch, "start": start, "length": length, "velocity": velocity }))
}

fn validate_articulation(track: &Value, id: u32) -> Result<(), SessionError> {
    if id == 0
        || id > u16::MAX as u32
        || !items(&track["articulationMap"]["articulations"])
            .iter()
            .any(|item| item["id"].as_u64() == Some(u64::from(id)))
    {
        return Err(SessionError::InvalidEdit(
            "articulation is not on the note's track",
        ));
    }
    Ok(())
}

fn note_length(note: &Value) -> Result<f64, SessionError> {
    note["length"]
        .as_f64()
        .ok_or(SessionError::MalformedField("note.length"))
}

// Drag events can repeat the committed starts, especially while snap is enabled.
// Only certify no-op batches on a single unlinked clip, where peer edits cannot occur.
pub(crate) fn unchanged_note_moves(
    manifest: &Value,
    ids: &Identities,
    commands: &[Command],
) -> bool {
    let mut moves = note_moves(commands).peekable();
    let Some(first) = moves.peek() else {
        return true;
    };
    let Some((note, _)) = *first else {
        return false;
    };
    let Some((position, mut index)) = ids.note_position(note) else {
        return false;
    };
    let clip = &manifest["tracks"][position.track]["midiClips"][position.index];
    if !matches!(source_id(clip), Ok(None)) {
        return false;
    }
    let notes = items(&clip["notes"]);
    let note_ids = &ids.clip(position).notes;

    for (ordinal, command) in moves.enumerate() {
        let Some((note, start)) = command else {
            return false;
        };
        if ordinal != 0 {
            if note_ids.get(index + 1) == Some(&note) {
                index += 1;
            } else if note_ids.get(index) != Some(&note) {
                let Ok(found) = note_ids.binary_search(&note) else {
                    return false;
                };
                index = found;
            }
        }
        let Some(note) = notes.get(index) else {
            return false;
        };
        // An absent start defaults to zero. An explicit null is replaced by the edit.
        if note.get("start").map_or(Some(0.), Value::as_f64) != Some(start)
            || validate_note_move(note, start).is_err()
        {
            return false;
        }
    }
    true
}

pub(crate) const NOTE_EXPRESSION_TIME_FIELDS: [&str; 8] = [
    "bend",
    "pressure",
    "slide",
    "bendRoute",
    "liltVibrato",
    "liltExpression",
    "liltRelease",
    "liltDrift",
];

pub(crate) fn validate_note_expression_length(
    note: &Value,
    length: f64,
) -> Result<(), SessionError> {
    if note["mpe"].as_object().is_some_and(|mpe| {
        mpe.iter().any(|(field, points)| {
            NOTE_EXPRESSION_TIME_FIELDS.contains(&field.as_str())
                && items(points)
                    .iter()
                    .step_by(2)
                    .any(|beat| beat.as_f64().is_some_and(|beat| beat > length))
        })
    }) {
        return Err(SessionError::InvalidEdit(
            "note would end before its expression points",
        ));
    }
    Ok(())
}

fn validate_note_move(note: &Value, start: f64) -> Result<(), SessionError> {
    validate_span(start, note_length(note)?)
}

fn validate_expression(
    dimension: ExpressionDimension,
    points: &[[f64; 2]],
    length: f64,
) -> Result<(), SessionError> {
    let (min, max) = dimension.range();
    let mut previous = 0.;
    for &[beat, value] in points {
        validate_number(
            beat,
            previous,
            length,
            "expression beats must be ordered and within the note",
        )?;
        validate_number(value, min, max, "expression value out of range")?;
        previous = beat;
    }
    Ok(())
}

enum NoteEdit<'a> {
    Field {
        index: usize,
        key: &'static str,
        value: Value,
    },
    Append(&'a [Value]),
    Paste {
        notes: &'a [crate::NoteSnapshot],
        duplicate: bool,
        seconds: f64,
        generation: u64,
    },
    Replace(&'a [Value]),
    Move {
        index: usize,
        start: f64,
    },
    Duplicate {
        index: usize,
        start: f64,
        seconds_per_beat: f64,
    },
    Split {
        index: usize,
        beat: f64,
    },
    Delete {
        index: usize,
    },
    BendRoute {
        index: usize,
        route: ndms_engine::BendRoute,
    },
    Expression {
        index: usize,
        dimension: ExpressionDimension,
        points: &'a [[f64; 2]],
    },
    Vibrato {
        index: usize,
        settings: pitch_expression::ManualVibrato,
        curve: &'a Value,
    },
    StoreLilt {
        index: usize,
        take: &'a crate::NoteLiltEdit,
    },
    Lilt {
        index: usize,
        bypassed: Option<bool>,
    },
    Resize {
        index: usize,
        length: f64,
        seconds_per_beat: f64,
    },
}

// A bulk note has no ID or expression fields. Match by onset and pitch in
// source order so inserting a note cannot shift another note's hidden data.
fn replace_note_rows(notes: &mut Vec<Value>, replacement: &[Value]) -> Result<(), SessionError> {
    if replacement.is_empty() {
        notes.clear();
        return Ok(());
    }
    let key = |row: &Value| {
        let start = row["start"].as_f64().unwrap_or(0.);
        (
            row["pitch"].as_u64().unwrap_or(0),
            if start == 0. { 0 } else { start.to_bits() },
        )
    };
    let mut destinations = HashMap::<_, Vec<usize>>::new();
    for (index, row) in replacement.iter().enumerate().rev() {
        destinations.entry(key(row)).or_default().push(index);
    }
    let mut output = replacement.to_vec();
    for mut row in notes.drain(..) {
        let Some(index) = destinations.get_mut(&key(&row)).and_then(Vec::pop) else {
            continue;
        };
        let next = &replacement[index];
        let length = note_length(next)?;
        if row["length"].as_f64().is_some_and(|old| length < old) {
            validate_note_expression_length(&row, length)?;
        }
        set_number(&mut row, "length", length, 0.)?;
        set_number(
            &mut row,
            "velocity",
            next["velocity"].as_f64().expect("validated velocity"),
            1.,
        )?;
        if row["articulation"].as_u64().unwrap_or(0) != next["articulation"].as_u64().unwrap_or(0) {
            if next["articulation"].is_null() {
                object(&mut row, "note")?.remove("articulation");
            } else {
                row["articulation"] = next["articulation"].clone();
            }
        }
        output[index] = row;
    }
    *notes = output;
    Ok(())
}

enum NoteIdentityChange {
    Keep,
    Append(usize),
    Replace(usize),
    Delete(usize),
}

impl NoteEdit<'_> {
    fn index(&self) -> Option<usize> {
        match self {
            Self::Append(_) | Self::Replace(_) | Self::Paste { .. } => None,
            Self::Move { index, .. }
            | Self::Field { index, .. }
            | Self::Duplicate { index, .. }
            | Self::Split { index, .. }
            | Self::Delete { index }
            | Self::Vibrato { index, .. }
            | Self::BendRoute { index, .. }
            | Self::StoreLilt { index, .. }
            | Self::Lilt { index, .. }
            | Self::Resize { index, .. }
            | Self::Expression { index, .. } => Some(*index),
        }
    }

    fn apply(
        &self,
        clip: ClipId,
        notes: &mut Vec<Value>,
    ) -> Result<NoteIdentityChange, SessionError> {
        match *self {
            Self::Field {
                index,
                key,
                ref value,
            } => {
                let note = object(&mut notes[index], "note")?;
                if value.is_null() {
                    note.remove(key);
                } else if !note.get(key).is_some_and(|old| {
                    old == value
                        || old
                            .as_f64()
                            .is_some_and(|number| value.as_f64() == Some(number))
                }) {
                    note.insert(key.into(), value.clone());
                }
                Ok(NoteIdentityChange::Keep)
            }
            Self::Paste {
                notes: added,
                duplicate,
                seconds,
                generation,
            } => {
                for snapshot in added {
                    notes.push(note_transform::pasted_note(
                        clip, snapshot, duplicate, seconds, generation,
                    )?);
                }
                Ok(NoteIdentityChange::Append(added.len()))
            }
            Self::Append(added) => {
                notes.extend_from_slice(added);
                Ok(NoteIdentityChange::Append(added.len()))
            }
            Self::Replace(replacement) => {
                replace_note_rows(notes, replacement)?;
                Ok(NoteIdentityChange::Replace(replacement.len()))
            }
            Self::Move { index, start } => {
                set_number(&mut notes[index], "start", start, 0.)?;
                Ok(NoteIdentityChange::Keep)
            }
            Self::Duplicate {
                index,
                start,
                seconds_per_beat,
            } => {
                let mut copy = notes[index].clone();
                set_number(&mut copy, "start", start, 0.)?;
                let length = note_length(&copy)?;
                lilt::retime(&mut copy, length, seconds_per_beat, true)?;
                notes.push(copy);
                Ok(NoteIdentityChange::Append(1))
            }
            Self::Split { index, beat } => {
                let (left, right) = note_split::split(&notes[index], beat)?;
                notes[index] = left;
                notes.push(right);
                Ok(NoteIdentityChange::Append(1))
            }
            Self::Delete { index } => {
                notes.remove(index);
                Ok(NoteIdentityChange::Delete(index))
            }
            Self::Vibrato {
                index,
                settings,
                curve,
            } => {
                pitch_expression::store(&mut notes[index], settings, curve)?;
                Ok(NoteIdentityChange::Keep)
            }
            Self::BendRoute { index, route } => {
                lilt::set_route(&mut notes[index], route)?;
                Ok(NoteIdentityChange::Keep)
            }
            Self::StoreLilt { index, take } => {
                lilt::store_take(&mut notes[index], take)?;
                Ok(NoteIdentityChange::Keep)
            }
            Self::Lilt { index, bypassed } => {
                lilt::apply(&mut notes[index], bypassed)?;
                Ok(NoteIdentityChange::Keep)
            }
            Self::Resize {
                index,
                length,
                seconds_per_beat,
            } => {
                let note = &mut notes[index];
                pitch_expression::resize(note, length, seconds_per_beat)?;
                validate_note_expression_length(note, length)?;
                set_number(note, "length", length, 0.0)?;
                Ok(NoteIdentityChange::Keep)
            }
            Self::Expression {
                index,
                dimension,
                points,
            } => {
                set_expression(&mut notes[index], dimension, points)?;
                Ok(NoteIdentityChange::Keep)
            }
        }
    }
}

fn set_expression(
    note: &mut Value,
    dimension: ExpressionDimension,
    points: &[[f64; 2]],
) -> Result<(), SessionError> {
    let note = object(note, "note")?;
    let field = dimension.field();
    if points.is_empty() && note.get("mpe").is_none_or(Value::is_null) {
        return Ok(());
    }
    let mpe = note.entry("mpe").or_insert_with(|| json!({}));
    if mpe.is_null() {
        *mpe = json!({});
    }
    let mpe = object(mpe, "mpe")?;
    if let Some(stored) = mpe.get(field).filter(|value| !value.is_null())
        && !stored.as_array().is_some_and(|points| {
            points.len().is_multiple_of(2) && points.iter().all(Value::is_number)
        })
    {
        return Err(SessionError::MalformedField("note.mpe curve"));
    }
    if points.is_empty() {
        let mut removed = mpe.remove(field).is_some();
        if dimension == ExpressionDimension::Bend {
            for key in lilt::LAYERS
                .into_iter()
                .chain(["bendRoute", "liltSettings"])
            {
                removed |= mpe.remove(key).is_some();
            }
        }
        if !removed {
            return Ok(());
        }
        if mpe.is_empty() {
            note.remove("mpe");
        }
    } else {
        let flat: Vec<_> = points.iter().flatten().copied().collect();
        let same = mpe.get(field).and_then(Value::as_array).is_some_and(|old| {
            old.len() == flat.len()
                && old
                    .iter()
                    .zip(&flat)
                    .all(|(value, number)| value.as_f64() == Some(*number))
        });
        if same {
            return Ok(());
        }
        mpe.insert(field.into(), json!(flat));
        if dimension == ExpressionDimension::Bend {
            pitch_expression::ensure_bend_route(mpe);
        }
    }
    note.remove("ndmsAbiExprId");
    Ok(())
}

fn set_mute(track: &mut Value, on: bool) -> Result<(), SessionError> {
    let solo = track["solo"].as_bool().unwrap_or(false);
    if solo && !on {
        return Ok(());
    }
    set_bool(track, "mute", on)?;
    if on {
        set_bool(track, "solo", false)?;
    }
    clear_saved_mute(track)
}

fn set_solo(track: &mut Value, on: bool) -> Result<(), SessionError> {
    let was_solo = track["solo"].as_bool().unwrap_or(false);
    if on == was_solo {
        return Ok(());
    }
    let mute = track["mute"].as_bool().unwrap_or(false);
    let saved = track["muteBeforeSolo"].as_bool().unwrap_or(false) || mute;
    set_bool(track, "solo", on)?;
    if on {
        set_bool(track, "mute", false)?;
        if mute {
            set_bool(track, "muteBeforeSolo", true)?;
        } else {
            clear_saved_mute(track)?;
        }
    } else {
        set_bool(track, "mute", saved)?;
        clear_saved_mute(track)?;
    }
    Ok(())
}

fn clear_saved_mute(track: &mut Value) -> Result<(), SessionError> {
    if track["muteBeforeSolo"].as_bool() == Some(true) {
        object(track, "track")?.remove("muteBeforeSolo");
    }
    Ok(())
}

pub(crate) fn object<'a>(
    value: &'a mut Value,
    field: &'static str,
) -> Result<&'a mut Map<String, Value>, SessionError> {
    value
        .as_object_mut()
        .ok_or(SessionError::MalformedField(field))
}

fn clip_mut(manifest: &mut Value, position: ClipPosition) -> Result<&mut Value, SessionError> {
    let track = list(manifest, "tracks")?
        .get_mut(position.track)
        .ok_or(SessionError::MalformedField("tracks"))?;
    let field = if position.session {
        "sessionSlots"
    } else {
        position.kind.field()
    };
    let clip = list(track, field)?
        .get_mut(position.index)
        .ok_or(SessionError::MalformedField(field))?;
    if position.session && position.kind == ClipKind::Audio {
        Ok(&mut clip["audio"])
    } else {
        Ok(clip)
    }
}

pub(crate) fn list<'a>(
    value: &'a mut Value,
    field: &'static str,
) -> Result<&'a mut Vec<Value>, SessionError> {
    object(value, field)?
        .entry(field)
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or(SessionError::MalformedField(field))
}

/// Put a clip on a beat. An audio clip that keeps its own timing keeps it only on the beat that the
/// timing belongs to (placeAudioClip, ClipArrangementOps.cpp:33).
pub(crate) fn place(clip: &mut Value, start: f64) -> Result<(), SessionError> {
    if clip["startBeat"].as_f64().unwrap_or(0.) != start {
        object(clip, "clip")?.remove("retainedTiming");
    }
    set_number(clip, "startBeat", start, 0.)
}

pub(crate) fn set_number(
    value: &mut Value,
    field: &'static str,
    number: f64,
    default: f64,
) -> Result<(), SessionError> {
    let object = object(value, field)?;
    if let Some(current) = object.get_mut(field) {
        if current.as_f64() != Some(number) {
            *current = Value::from(number);
        }
    } else if number != default {
        object.insert(field.into(), Value::from(number));
    }
    Ok(())
}

pub(crate) fn set_bool(
    value: &mut Value,
    field: &'static str,
    flag: bool,
) -> Result<(), SessionError> {
    let object = object(value, field)?;
    if object.get(field).map_or(Some(false), Value::as_bool) != Some(flag) {
        object.insert(field.into(), json!(flag));
    }
    Ok(())
}
