// SPDX-License-Identifier: AGPL-3.0-only

use crate::{ScriptError, ScriptRun, wire::RunMode};

pub const MAX_SHARED_LIVE_SNAPSHOT_BYTES: usize = crate::wire::MAX_REQUEST / 4;

pub(crate) const READ_OPERATIONS: &[(&str, &[&str])] = &[
    ("get_track_meter", &["trackId"]),
    ("get_master_meter", &[]),
    ("get_engine_info", &[]),
    ("get_cpu_load", &[]),
    ("list_audio_inputs", &[]),
    ("list_midi_outputs", &[]),
    ("list_system_fonts", &[]),
    ("list_user_presets", &[]),
    ("list_ai_models", &[]),
    ("list_plugins", &[]),
    ("find_plugin", &["identifier"]),
    ("list_downloads", &["source", "filter", "refresh"]),
    ("list_midi_devices", &[]),
    ("list_controllers", &[]),
    ("list_controller_profiles", &[]),
    ("get_midi_mappings", &[]),
    ("get_midi_activity", &[]),
    ("get_controller_focus", &["portUid"]),
];

pub(crate) type PublicationCheck = dyn Fn(bool) -> bool + Send;
pub(crate) type UserPresetResolver =
    dyn Fn(&str) -> Option<ndms_session::preset::PresetPatch> + Send;

pub(crate) fn check(
    current: Option<&PublicationCheck>,
    edits_output: bool,
) -> Result<(), ScriptError> {
    if current.is_some_and(|check| !check(edits_output)) {
        return Err(ScriptError::Input("live engine data is no longer shared"));
    }
    Ok(())
}

impl ScriptRun {
    /// Bind the host publication used to resolve opaque preset references during replay.
    pub fn with_user_preset_edits(
        mut self,
        resolve: impl Fn(&str) -> Option<ndms_session::preset::PresetPatch> + Send + 'static,
    ) -> Result<Self, ScriptError> {
        if self.live_publication.is_none() {
            return Err(ScriptError::Input("user preset catalog is not shared"));
        }
        self.user_preset_resolver = Some(Box::new(resolve));
        Ok(self)
    }

    /// Resolve shared MIDI input and output handles/names against the manifest on the host so
    /// no native port identifier ever crosses into the script worker (F2315-7).
    pub fn with_shared_midi_routes(
        mut self,
        session: &ndms_session::ProjectSession,
        inputs: &[crate::SharedMidiInput],
        outputs: &[crate::SharedMidiOutput],
    ) -> Result<Self, ScriptError> {
        if session.stamp() != self.stamp {
            return Err(ScriptError::Input("stale MIDI route snapshot"));
        }
        let manifest = session.document().manifest();
        if let Some(tracks) = manifest["tracks"].as_array() {
            for (track, node) in self.request.project.tracks.iter_mut().zip(tracks.iter()) {
                if let crate::midi_routes::MidiRouteInput::Ports(ports) =
                    &mut track.inputs.midi_route
                    && let ndms_session::MidiInputRouting::Ports(raw) =
                        ndms_session::MidiInputRouting::from_track(node)
                {
                    for (entry, raw_port) in ports.iter_mut().zip(raw.iter()) {
                        if let Some(shared) = inputs
                            .iter()
                            .find(|shared| shared.project_uid == raw_port.uid)
                        {
                            entry.handle = Some(shared.handle.clone());
                            entry.name = Some(shared.name.clone());
                            entry.availability = Some(shared.availability.clone());
                        }
                    }
                }
                if node["instrument"]["kind"] == 19
                    && let Some(uid) = node["instrument"]["externalMidi"]["outputUid"]
                        .as_str()
                        .filter(|uid| !uid.is_empty())
                    && let Some(shared) = outputs.iter().find(|shared| shared.project_uid == uid)
                {
                    track
                        .external_midi
                        .share_output(shared.handle.clone(), shared.name.clone());
                }
            }
        }
        self.request
            .project
            .midi_roles
            .annotate_shared_outputs(manifest, outputs);
        if let [output] = outputs {
            self.request
                .project
                .midi_roles
                .set_shared_output_name(output.name.clone());
        }
        Ok(self)
    }

    /// Supply the host binding only for the lifetime of the attached live snapshot.
    pub fn with_midi_output(
        mut self,
        output: Option<(String, String)>,
    ) -> Result<Self, ScriptError> {
        if let Some((handle, uid)) = output {
            if self.live_publication.is_none() || handle.is_empty() || uid.is_empty() {
                return Err(ScriptError::Input("no current MIDI output permission"));
            }
            self.request.project.midi_roles.share_output(handle, uid);
        }
        Ok(self)
    }

    /// Attach the owner's snapshot. The predicate receives true only when a change uses the selected MIDI port.
    pub fn with_shared_live(
        mut self,
        snapshot: String,
        is_current: impl Fn(bool) -> bool + Send + 'static,
    ) -> Result<Self, ScriptError> {
        if !matches!(self.request.mode, RunMode::Run)
            || snapshot.len() > MAX_SHARED_LIVE_SNAPSHOT_BYTES
        {
            return Err(ScriptError::Input(
                "live engine data is unavailable for this run",
            ));
        }
        check(Some(&is_current), false)?;
        self.request.project.shared_live = Some(snapshot);
        self.live_publication = Some(Box::new(is_current));
        Ok(self)
    }
}

#[cfg(all(test, feature = "worker"))]
mod tests {
    use super::*;
    use crate::{
        arrangement::Arrangement,
        project_view::ProjectView,
        wire::{Outcome, Request},
    };
    use serde_json::json;

    fn run(mode: RunMode, snapshot: Option<String>) -> Outcome {
        let source = r#"tool({ can: "read", run() {
            const names = ["get_master_meter", "get_track_meter", "get_engine_info", "get_cpu_load", "list_audio_inputs", "list_midi_outputs",
                "list_system_fonts", "list_user_presets", "list_plugins", "find_plugin", "list_downloads", "list_ai_models",
                "list_midi_devices", "list_controllers", "list_controller_profiles", "get_midi_mappings", "get_midi_activity", "get_controller_focus"];
            return names.map(name => {
                let described = false;
                try { nota.describe(name); described = true; } catch {}
                return [typeof nota[name], nota.list().some(t => t.name === name), described];
            });
        }});"#;
        let request = Request {
            mode,
            source: source.into(),
            arguments: json!({}),
            project: ProjectView {
                shared_live: snapshot,
                ..Default::default()
            },
            new_track_ids: None,
            user_tools: Vec::new(),
            arrangement: Arrangement::default(),
        };
        let mut output = Vec::new();
        crate::worker::serve(
            serde_json::to_vec(&request).unwrap().as_slice(),
            &mut output,
        )
        .unwrap();
        serde_json::from_slice(&output).unwrap()
    }

    #[test]
    fn live_reads_are_hidden_unless_the_view_is_shared_for_a_local_run() {
        let view = || Some(json!({"engine":{"sampleRate":48000}}).to_string());
        let closed = json!(["undefined", false, false]);
        let all_closed = vec![closed.clone(); READ_OPERATIONS.len()];
        assert_eq!(run(RunMode::Run, None).unwrap().result, json!(all_closed));
        let mut only_engine = all_closed;
        only_engine[2] = json!(["function", true, true]);
        assert_eq!(
            run(RunMode::Run, view()).unwrap().result,
            json!(only_engine)
        );
        for mode in [
            RunMode::Inspect,
            RunMode::Published {
                expected: serde_json::from_value(json!({"can":"read"})).unwrap(),
            },
            RunMode::Event {
                event: "stop".into(),
                target: None,
            },
        ] {
            assert!(matches!(run(mode, view()), Err(e) if e == "invalid worker request"));
        }
        assert!(
            matches!(run(RunMode::Run, Some(" ".repeat(MAX_SHARED_LIVE_SNAPSHOT_BYTES + 1))), Err(e) if e == "invalid worker request")
        );
    }
}
