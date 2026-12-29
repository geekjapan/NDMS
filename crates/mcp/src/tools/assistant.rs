// SPDX-License-Identifier: AGPL-3.0-only

use super::{
    Access, BATCH_TOOLS, ClipKind, Command, DeviceKind, EditInput, MIN_CLIP_BEATS, ProjectSession,
    SkillSource, Toolsets, TrackId, TrackKind, TransportView, Value, at_least, catalog, clip_at,
    device, json, parse_notes, project_command, query, track_at,
};
use ndms_assistant::ToolDescriptor;
use ndms_session::DeviceId;

const REFERENCES: &[&str] = &["search_skills", "get_skill", "list_skills", "search_manual"];
const READS: &[&str] = &[
    "get_overview",
    "get_transport",
    "get_project_key",
    "list_sections",
    "list_returns",
    "list_factory_presets",
    "list_drum_kits",
    "list_device_kinds",
    "list_midi_fx_kinds",
    "list_instrument_kinds",
    "get_send",
    "get_group_link",
    "get_track_monitor",
    "get_piano_fold",
    "list_automation",
    "get_automation_points",
    "list_devices",
    "list_midi_fx",
    "describe_device",
    "get_device_state",
];

fn check_scope(args: &Value, scope: &[TrackId]) -> Result<(), String> {
    if scope.iter().any(|track| args["trackId"] == json!(track)) {
        Ok(())
    } else {
        Err("Select the requested track before editing it.".into())
    }
}

/// Edits that add something and change nothing that exists.
const CREATIONS: &[&str] = &[
    "add_audio_track",
    "add_instrument_track",
    "add_midi_clip",
    "add_notes",
];

/// The command behind one of the [CREATIONS], checked against the current project.
pub(super) fn creation(
    name: &str,
    args: &Value,
    session: &ProjectSession,
) -> Result<Command, String> {
    match name {
        "add_audio_track" => Ok(Command::CreateTrack {
            kind: TrackKind::Audio,
            name: String::new(),
        }),
        "add_instrument_track" => {
            let kind = args["kind"]
                .as_u64()
                .and_then(|kind| u32::try_from(kind).ok())
                .filter(|kind| DeviceKind::supports_builtin_instrument(*kind))
                .ok_or("Unsupported built-in instrument kind")?;
            Ok(Command::CreateInstrumentTrack { kind })
        }
        "add_midi_clip" => {
            let (track, _) = track_at(session, args)?;
            Ok(Command::CreateMidiClip {
                track,
                start_beat: at_least(&args["startBeat"], 0.),
                length_beats: at_least(&args["lengthBeats"], MIN_CLIP_BEATS),
            })
        }
        "add_notes" => {
            let (track, value) = track_at(session, args)?;
            let (kind, index, _) = clip_at(value, args)?;
            if kind != ClipKind::Midi {
                return Err("Clip does not contain MIDI notes".into());
            }
            let notes = parse_notes(&args["notes"]).map_err(
                |_| "Invalid note fields (pitch, start, length, velocity, articulation)",
            )?;
            Ok(Command::AppendMidiNotes {
                track,
                index,
                notes,
            })
        }
        _ => Err("This edit is unavailable".into()),
    }
}

fn check_device(
    address: &Value,
    session: &ProjectSession,
    track: TrackId,
    selected: DeviceId,
) -> Result<(), String> {
    let chain: DeviceKind = serde_json::from_value(address["chain"].clone())
        .map_err(|_| "Expected audio, midi or instrument.")?;
    let index = match address.get("index") {
        Some(_) => super::index(address, "index")?,
        None => 0,
    };
    if address["track"] != json!(track)
        || !address["rack"].is_null()
        || (chain == DeviceKind::Instrument && index != 0)
        || session.device_id(track, chain, index) != Some(selected)
    {
        return Err("Select the requested device first.".into());
    }
    Ok(())
}

impl Toolsets {
    /// Only local references, bounded project reads and edits that have an Assistant preview.
    pub fn assistant_tools(&self) -> Vec<ToolDescriptor> {
        catalog(self)
            .filter(|tool| match tool.access {
                Access::Reference => REFERENCES.contains(&tool.name),
                Access::Read => READS.contains(&tool.name),
                Access::Change => {
                    BATCH_TOOLS.contains(&tool.name)
                        || CREATIONS.contains(&tool.name)
                        || matches!(tool.name, "apply_edits" | "set_send" | "set_device_params")
                }
                _ => false,
            })
            .map(|tool| ToolDescriptor {
                name: tool.name.into(),
                group: tool.groups[0].into(),
                description: tool.description.into(),
                schema: tool.definition(self)["inputSchema"].take(),
                read_only: tool.access != Access::Change,
            })
            .collect()
    }

    /// Query the local references, with the skills of `source`.
    pub fn assistant_reference(
        &self,
        name: &str,
        args: Value,
        source: &SkillSource,
    ) -> Option<Result<Value, String>> {
        REFERENCES
            .contains(&name)
            .then(|| source.read(|skills| self.reference(name, args, skills)))
    }

    pub fn assistant_read(
        &self,
        name: &str,
        mut args: Value,
        session: &ProjectSession,
        transport: TransportView,
        loop_record_replace: bool,
        selection: Option<(TrackId, Option<DeviceId>)>,
    ) -> Result<Value, String> {
        if REFERENCES.contains(&name) {
            return self.bundled_reference(name, args);
        }
        let tool = catalog(self)
            .find(|tool| tool.name == name && tool.access == Access::Read && READS.contains(&name))
            .ok_or("This project query is unavailable.")?;
        tool.bind(&mut args)?;
        if let Some(id) = args.get("trackId")
            && selection.is_none_or(|(track, _)| {
                *id != json!(track) || session.track_index(track).is_none()
            })
        {
            return Err("Select the requested track first.".into());
        }
        if let Some(address) = args.get("device") {
            let Some((track, Some(device))) = selection else {
                return Err("Select a device first.".into());
            };
            check_device(address, session, track, device)?;
        }
        query(
            tool.name,
            &args,
            session,
            transport,
            loop_record_replace,
            &Default::default(),
        )
    }

    /// Use the MCP parameter parser and return its uncommitted preview and staged readback.
    pub fn assistant_device_preview(
        &self,
        mut args: Value,
        session: &mut ProjectSession,
        transport: TransportView,
        track: TrackId,
        selected: DeviceId,
    ) -> Result<(device::DeviceParameterEdit, Value), String> {
        let tool = catalog(self)
            .find(|tool| tool.name == "set_device_params" && tool.access == Access::Change)
            .ok_or("Device editing is unavailable.")?;
        tool.bind(&mut args)?;
        check_device(&args["device"], session, track, selected)?;
        let mut preview = None;
        let result = device::edit_parameters(
            &args,
            session,
            session.stamp(),
            transport,
            &Default::default(),
            |_, edit| {
                preview = Some(edit);
                Ok(())
            },
        )?;
        Ok((
            preview.ok_or("No device parameters were supplied.")?,
            result,
        ))
    }

    /// The commands behind an edit. `scope` holds the track the user selected and the tracks
    /// this request created. No other track can change.
    pub fn assistant_edits(
        &self,
        name: &str,
        mut args: Value,
        session: &ProjectSession,
        scope: &[TrackId],
    ) -> Result<Vec<Command>, String> {
        if CREATIONS.contains(&name) {
            let tool = catalog(self)
                .find(|tool| tool.name == name && tool.access == Access::Change)
                .ok_or("This edit is unavailable")?;
            tool.bind(&mut args)?;
            if args.get("trackId").is_some() {
                check_scope(&args, scope)?;
            }
            return creation(name, &args, session).map(|command| vec![command]);
        }
        if name != "apply_edits" {
            return self
                .assistant_control(name, args, scope)
                .map(|command| vec![command]);
        }
        let tool = catalog(self)
            .find(|tool| tool.name == name && tool.access == Access::Change)
            .ok_or("Batch edits are unavailable.")?;
        tool.bind(&mut args)?;
        let entries = super::items(&args["edits"]);
        if entries.is_empty() {
            return Err("Provide at least one edit.".into());
        }
        entries
            .iter()
            .map(|entry| {
                let item: EditInput =
                    serde_json::from_value(entry.clone()).map_err(|_| "Invalid edit entry.")?;
                if !BATCH_TOOLS.contains(&item.name.as_str()) {
                    return Err("This edit is unavailable in a batch.".into());
                }
                self.assistant_control(&item.name, item.arguments, scope)
            })
            .collect()
    }

    fn assistant_control(
        &self,
        name: &str,
        mut args: Value,
        scope: &[TrackId],
    ) -> Result<Command, String> {
        let tool = catalog(self)
            .find(|tool| {
                tool.name == name
                    && tool.access == Access::Change
                    && (BATCH_TOOLS.contains(&name) || name == "set_send")
            })
            .ok_or("This edit is unavailable")?;
        tool.bind(&mut args)?;
        if name != "set_tempo" {
            check_scope(&args, scope)?;
        }
        project_command(name, &args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ndms_project::ProjectDocument;

    #[test]
    fn assistant_contract_never_executes_or_broadens_the_track_selection() {
        let doc = ProjectDocument::new()
            .with_manifest(json!({"formatVersion":39,"tracks":[{"type":0},{"type":0}]}))
            .unwrap();
        let session = ProjectSession::new(doc);
        let track = session.track_id(0).unwrap();
        let tools = Toolsets::default();
        let args = json!({"trackId":track,"name":"A"});
        assert!(
            tools
                .assistant_control("rename_track", args.clone(), &[track])
                .is_ok()
        );
        assert!(
            tools
                .assistant_control(
                    "rename_track",
                    args.clone(),
                    &[session.track_id(1).unwrap()]
                )
                .is_err()
        );
        assert!(
            tools
                .assistant_control("undo", json!({}), &[track])
                .is_err()
        );
        assert!(
            Toolsets::parse("skills")
                .unwrap()
                .assistant_control("rename_track", args, &[track])
                .is_err()
        );
        assert!(
            tools
                .assistant_read(
                    "get_overview",
                    json!({"trackId":track}),
                    &session,
                    TransportView::default(),
                    false,
                    None
                )
                .is_err()
        );
        let overview = tools
            .assistant_read(
                "get_overview",
                json!({}),
                &session,
                TransportView {
                    playing: true,
                    position_beats: 4.,
                },
                false,
                None,
            )
            .unwrap();
        assert_eq!(overview["playing"], true);
        assert_eq!(overview["tracks"][0]["name"], "");
        assert!(!session.can_undo());
    }

    #[test]
    fn assistant_readbacks_and_batches_stay_on_the_chosen_track() {
        use ndms_assistant::{Cancellation, Decision, Mode, propose_act};
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120},
                "tracks":[{"type":0,"name":"A","devices":[{"builtinKind":4}]},{"type":0,"name":"B"}]
            }))
            .unwrap();
        let mut session = ProjectSession::new(doc);
        let a = session.track_id(0).unwrap();
        let b = session.track_id(1).unwrap();
        let tools = Toolsets::default();
        let read = |name, args| {
            tools.assistant_read(
                name,
                args,
                &session,
                TransportView::default(),
                true,
                Some((a, None)),
            )
        };
        assert_eq!(
            read("get_transport", json!({})).unwrap()["loopRecordReplace"],
            true
        );
        assert_eq!(
            read("list_devices", json!({"trackId":a}))
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert!(read("list_devices", json!({"trackId":b})).is_err());
        assert!(read("get_send", json!({"trackId":b,"bus":0})).is_err());
        assert!(read("list_devices", json!({"trackId":0})).is_err());
        assert!(read("get_transport", json!({"trackId":a})).is_err());
        assert!(read("get_clip_notes", json!({"trackId":a,"clipIndex":0})).is_err());
        let edits = |id| {
            json!({"edits":[
                {"name":"set_tempo","arguments":{"bpm":151}},
                {"name":"rename_track","arguments":{"trackId":id,"name":"Updated"}}
            ]})
        };
        for bad in [
            edits(b),
            json!({"edits":[{"name":"remove_track","arguments":{"trackId":a}}]}),
            json!({"edits":[{"name":"set_tempo","arguments":{"bpm":141,"extra":0}}]}),
            json!({"edits":[{"name":"apply_edits","arguments":edits(a)}]}),
        ] {
            assert!(
                tools
                    .assistant_edits("apply_edits", bad, &session, &[a])
                    .is_err()
            );
        }
        let commands = tools
            .assistant_edits("apply_edits", edits(a), &session, &[a])
            .unwrap();
        let original = session.document().manifest().clone();
        let cancel = Cancellation::default();
        let proposal =
            propose_act(Mode::Act, &session, session.stamp(), &commands, &cancel).unwrap();
        assert!(!session.can_undo());
        proposal
            .resolve(&mut session, Decision::Confirm, &cancel)
            .unwrap();
        let edited = session.document().manifest().clone();
        assert_eq!(edited["transport"]["bpm"], 151.);
        assert_eq!(edited["tracks"][0]["name"], "Updated");
        assert_eq!(edited["tracks"][1], original["tracks"][1]);
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &edited);
    }

    #[test]
    fn assistant_creations_stay_on_tracks_in_scope_and_match_the_mcp_edits() {
        use ndms_assistant::{Cancellation, Decision, Mode, propose_act};
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "transport":{"bpm":120},
                "tracks":[{"type":0,"name":"Other"}]
            }))
            .unwrap();
        let tools = Toolsets::default();
        let cancel = Cancellation::default();
        let mut session = ProjectSession::new(doc.clone());
        let mut by_mcp = ProjectSession::new(doc);
        let other = session.track_id(0).unwrap();
        let mut scope = Vec::new();
        let steps = |track| {
            [
                ("add_instrument_track", json!({"kind":1})),
                (
                    "add_midi_clip",
                    json!({"trackId":track,"startBeat":4,"lengthBeats":8}),
                ),
                (
                    "add_notes",
                    json!({"trackId":track,"clipIndex":0,"notes":[
                        {"pitch":60,"start":0,"length":1,"velocity":0.5},
                        {"pitch":64,"start":1,"length":1,"velocity":0.5}
                    ]}),
                ),
            ]
        };
        for step in 0..3 {
            let (name, args) = steps(scope.first().copied().unwrap_or(other))[step].clone();
            let commands = tools.assistant_edits(name, args, &session, &scope).unwrap();
            let proposal =
                propose_act(Mode::Act, &session, session.stamp(), &commands, &cancel).unwrap();
            let planned = proposal.track_id(1);
            proposal
                .resolve(&mut session, Decision::Confirm, &cancel)
                .unwrap();
            assert!(planned.is_some());
            assert_eq!(session.track_id(1), planned);
            scope = vec![planned.unwrap()];

            let (name, args) = steps(by_mcp.track_id(1).unwrap_or(other))[step].clone();
            let stamp = by_mcp.stamp();
            super::super::edit(
                name,
                &args,
                &mut by_mcp,
                stamp,
                Toolsets::default(),
                48_000,
                0.0,
            )
            .unwrap();
        }
        let strip = |session: &ProjectSession| session.document().manifest()["tracks"].clone();
        assert_eq!(strip(&session), strip(&by_mcp));
        let notes = &session.document().manifest()["tracks"][1]["midiClips"][0]["notes"];
        assert_eq!(notes.as_array().unwrap().len(), 2);

        for (name, args) in [
            (
                "add_midi_clip",
                json!({"trackId":other,"startBeat":0,"lengthBeats":4}),
            ),
            (
                "add_notes",
                json!({"trackId":other,"clipIndex":0,"notes":[]}),
            ),
            ("add_instrument_track", json!({"kind":9999})),
            ("add_midi_clip", json!({"trackId":scope[0],"startBeat":0})),
            ("remove_track", json!({"trackId":scope[0]})),
            ("clear_notes", json!({"trackId":scope[0],"clipIndex":0})),
            (
                "set_clip_notes",
                json!({"trackId":scope[0],"clipIndex":0,"notes":[]}),
            ),
        ] {
            assert!(
                tools.assistant_edits(name, args, &session, &scope).is_err(),
                "{name}"
            );
        }
        let offered = tools.assistant_tools();
        for name in CREATIONS {
            assert!(
                offered
                    .iter()
                    .any(|tool| tool.name == *name && !tool.read_only)
            );
        }
        assert!(!offered.iter().any(|tool| tool.name == "set_clip_notes"));
    }

    #[test]
    fn selected_device_read_and_preview_validate_the_mcp_address_and_commit_once() {
        let doc = ProjectDocument::new()
            .with_manifest(json!({
                "formatVersion":39, "tracks":[
                    {"type":0,"devices":[{"builtinKind":4,"params":[-6.]},{"builtinKind":4}]},
                    {"type":0,"devices":[{"builtinKind":4}]}
                ]
            }))
            .unwrap();
        let mut session = ProjectSession::new(doc);
        let track = session.track_id(0).unwrap();
        let other = session.track_id(1).unwrap();
        let selected = session.device_id(track, DeviceKind::Audio, 0).unwrap();
        let target = json!({"track":track,"chain":"audio","index":0});
        let tools = Toolsets::default();
        let read = |session: &ProjectSession, device: Value| {
            tools.assistant_read(
                "get_device_state",
                json!({"device":device,"raw":true}),
                session,
                TransportView::default(),
                false,
                Some((track, Some(selected))),
            )
        };
        let edit = |session: &mut ProjectSession, device: Value| {
            tools.assistant_device_preview(
                json!({"device":device,"raw":[{"index":0,"value":3}]}),
                session,
                TransportView::default(),
                track,
                selected,
            )
        };
        let original = session.document().manifest().clone();
        for wrong in [
            json!({"track":other,"chain":"audio","index":0}),
            json!({"track":track,"chain":"audio","index":1}),
            json!({"track":track,"chain":"audio","rack":{"chain":0,"kind":"audio"}}),
            json!({"track":track,"chain":"audio","extra":1}),
        ] {
            assert!(read(&session, wrong.clone()).is_err());
            assert!(edit(&mut session, wrong).is_err());
        }
        let (stale, _) = edit(&mut session, target.clone()).unwrap();
        let (preview, state) = edit(&mut session, target.clone()).unwrap();
        assert_eq!(state["parameters"][0]["value"], 3.);
        assert_eq!(
            read(&session, target.clone()).unwrap()["parameters"][0]["value"],
            -6.
        );
        assert!(!session.can_undo());
        preview.commit(&mut session, None, |_| false).unwrap();
        assert!(stale.commit(&mut session, None, |_| false).is_err());
        assert_eq!(
            read(&session, target).unwrap()["parameters"][0]["value"],
            3.
        );
        let edited = session.document().manifest().clone();
        session.undo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &original);
        session.redo(session.stamp()).unwrap();
        assert_eq!(session.document().manifest(), &edited);
    }
}
