// SPDX-License-Identifier: AGPL-3.0-only
// Tool names and wire shapes adapted from Nota DAW, Copyright (c) 2026 Nota DAW Team and contributors.

use std::{collections::HashMap, io};

use ndms_session::{
    ClipKind, Command, DeviceKind, ProjectSession, SessionError, SessionMedia, SessionNote, Stamp,
    TrackId, TrackKind,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::TransportView;

mod arrangement;
mod assistant;
pub(crate) mod automation;
pub(crate) mod device;
pub(crate) mod device_ops;
pub(crate) mod dsp_source;
pub(crate) mod kit_tools;
pub(crate) mod launcher;
pub(crate) mod midi_routes;
pub(crate) mod mixer;

pub use dsp_source::{ApprovedDeviceSource, CustomDeviceStatus};
pub use launcher::{SessionRuntimeView, SessionSlotState, SessionSlotView};
pub use mixer::{AudioInputView, CpuLoad, EngineDiagnosticsView, MeterLevels, MeterView};
mod project_settings;
mod rack;
pub(crate) mod rhythm;
pub(crate) mod skills;
mod track_edits;
pub use skills::{BundledSkill, SkillDocument, SkillSource, bundled_skills};
pub(crate) mod twin;

const GROUPS: &[&str] = &[
    "core",
    "project",
    "arrangement",
    "session",
    "mixer",
    "devices",
    "instruments",
    "library",
    "plugins",
    "skills",
    "controllers",
    "export",
    "ai",
    "settings",
    "scripting",
];
const MAX_EDITS: usize = 256;
const MAX_NOTES: usize = 4096;
const MAX_CURVE_POINTS: usize = 2 * ndms_transport::TempoMap::MAX_POINTS;

#[derive(Clone, Copy, Debug)]
pub struct Toolsets(u16);

impl Default for Toolsets {
    fn default() -> Self {
        Self(u16::MAX)
    }
}

impl Toolsets {
    pub fn parse(selection: &str) -> io::Result<Self> {
        if selection.trim().eq_ignore_ascii_case("all") {
            return Ok(Self::default());
        }
        let mut selection_bits = 1;
        for name in selection.split(',').map(str::trim) {
            let index = GROUPS
                .iter()
                .position(|group| name.eq_ignore_ascii_case(group))
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!("Unknown MCP toolset '{name}'"),
                    )
                })?;
            selection_bits |= 1 << index;
        }
        Ok(Self(selection_bits))
    }

    /// Look up a built-in contract without opening a listener or granting access to a project.
    pub fn definition(&self, name: &str) -> Option<Value> {
        catalog(self)
            .find(|tool| tool.name == name)
            .map(|tool| tool.definition(self))
    }

    /// Query bundled data only. No live project or owner permissions are available here.
    pub fn bundled_reference(&self, name: &str, args: Value) -> Result<Value, String> {
        self.reference(name, args, &skills::BUNDLED)
    }

    fn reference(
        &self,
        name: &str,
        mut args: Value,
        skills: &skills::SkillLibrary,
    ) -> Result<Value, String> {
        let tool = catalog(self)
            .find(|tool| tool.name == name)
            .ok_or("Unknown reference operation")?;
        tool.bind(&mut args)?;
        match tool.name {
            "list_device_kinds" | "list_midi_fx_kinds" | "list_instrument_kinds" => {
                device::kinds(name)
            }
            "list_factory_presets" => Ok(crate::presets::factory_listing()),
            "list_mosaic_presets" => Ok(json!(
                crate::mosaic_packs::factory_rows().collect::<Vec<_>>()
            )),
            _ if tool.access == Access::Reference => reference(name, &args, skills),
            _ => Err("Expected a bundled reference operation".into()),
        }
    }

    pub(crate) fn includes(&self, group: &str) -> bool {
        GROUPS
            .iter()
            .position(|name| *name == group)
            .is_some_and(|index| self.0 & (1 << index) != 0)
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum Access {
    Read,
    Reference,
    Samples,
    Models,
    SessionView,
    DspSource,
    ScriptView,
    Meters,
    AudioInputs,
    MidiRoutes,
    MidiOutputRead,
    MidiOutputEdit,
    MidiInputEdit,
    MidiRoleEdit,
    MidiRoleDelete,
    Diagnostics,
    CpuLoad,
    MonitorControl,
    AutomationChange,
    ControllerView,
    HostChange,
    HostDestroy,
    DownloadCatalog,
    PluginRead,
    PluginChange,
    ProjectHistory,
    UserPresetView,
    MosaicPresetView,
    UserPresetChange,
    AppearanceView,
    SampleInstrumentInfo,
    Transport,
    Change,
    Destroy,
}

pub(crate) struct Tool {
    pub name: &'static str,
    pub access: Access,
    groups: &'static [&'static str],
    description: &'static str,
    fields: &'static [Argument],
}

struct Argument {
    name: &'static str,
    kind: &'static str,
    default: Option<fn() -> Value>,
}

impl Argument {
    fn optional(&self) -> bool {
        self.kind.ends_with('?')
    }

    fn schema(&self, toolsets: &Toolsets) -> Value {
        let mut schema = field_schema(self.kind, toolsets);
        if let Some(default) = self.default {
            schema["default"] = default();
        } else if self.optional() {
            if let Some(kind) = schema["type"].as_str() {
                schema["type"] = json!([kind, "null"]);
            }
            schema["default"] = Value::Null;
        }
        schema
    }
}

fn field_schema(kind: &str, toolsets: &Toolsets) -> Value {
    match kind.trim_end_matches('?') {
        "midi_inputs" => json!({"type":"array","maxItems":16,"items":{"type":"object",
            "properties":{"uid":{"type":"string"},"channels":{"type":"array","minItems":1,"maxItems":16,
            "items":{"type":"integer","minimum":1,"maximum":16}}},
            "required":["uid","channels"],"additionalProperties":false}}),
        "rhythm_steps" => {
            json!({"type":"array","maxItems":16,"items":{"type":"object","properties":{
            "index":{"type":"integer","minimum":0,"maximum":15},"velocity":{"type":"number"},"accent":{"type":"boolean"}
        },"required":["index","velocity","accent"],"additionalProperties":false}})
        }
        "rhythm_values" => {
            json!({"type":"object","maxProperties":64,"additionalProperties":{"type":"number"}})
        }
        "rhythm_rows" => {
            json!({"type":"object","maxProperties":8,"additionalProperties":{"type":"string","maxLength":64}})
        }
        "download_ids" => {
            json!({"type":"array","minItems":1,"maxItems":32,"items":{"type":"string","minLength":1,"maxLength":96},"uniqueItems":true})
        }
        "track_ids" | "group_track_ids" => {
            let mut schema =
                json!({"type":"array","maxItems":MAX_EDITS,"items":{"type":"integer","minimum":1}});
            if kind == "group_track_ids" {
                schema["minItems"] = json!(1);
            }
            schema
        }
        "notes" => json!({"type": "array", "maxItems": MAX_NOTES, "items": {
            "type": "object", "properties": {"pitch": {"type": "integer", "minimum": 0, "maximum": 127},
                "start": {"type": "number"}, "length": {"type": "number"}, "velocity": {"type": "number"},
                "articulation": {"type": "integer", "minimum": 0,"default":0}},
            "required": ["pitch", "start", "length", "velocity"], "additionalProperties": false
        }}),
        "device" => {
            let whitespace =
                r"[\t-\r \u0085\u00A0\u1680\u2000-\u200A\u2028\u2029\u202F\u205F\u3000]*";
            let family = json!({
                "type":"string",
                "pattern":format!(
                    "^{whitespace}(?:[aA][uU][dD][iI][oO]|[mM][iI][dD][iI]|[iI][nN][sS][tT][rR][uU][mM][eE][nN][tT]){whitespace}$"
                ),
                "examples":["audio","midi","instrument"],
            });
            json!({"type":"object","properties":{
                "track":{"type":"integer"},"chain":family,
                "index":{"type":"integer","default":0},"rack":{"type":["object","null"],"default":null,"properties":{
                    "chain":{"type":"integer"},"kind":family,"slot":{"type":"integer","default":0}
                },"required":["chain","kind"],"additionalProperties":false}
            },"required":["track","chain"],"additionalProperties":false})
        }
        "text_indices" => json!({"type":"array","items":{"type":"integer"}}),
        "raw" => json!({"type":"array","maxItems":MAX_EDITS,"items":{"type":"object","properties":{
            "index":{"type":["integer","null"],"default":null},"id":{"type":["string","null"],"default":null},"value":{"type":"number","default":0}
        },"additionalProperties":false}}),
        "sections" => {
            json!({"type":"array","maxItems":MAX_EDITS,"items":{"type":"object","properties":{
            "startBeat":{"type":"number"},"lengthBeats":{"type":"number"},"name":{"type":"string"},"automatic":{"type":"boolean","default":false}
        },"required":["startBeat","lengthBeats","name"],"additionalProperties":false}})
        }
        "controller_points" => {
            json!({"type":"array","maxItems":MAX_CURVE_POINTS,"items":{"type":"object","properties":{
            "beat":{"type":"number"},"value":{"type":"number"}
        },"required":["beat","value"],"additionalProperties":false}})
        }
        "points" => {
            json!({"type":"array","maxItems":MAX_CURVE_POINTS,"items":{"type":"object","properties":{
            "beat":{"type":"number"},"value":{"type":"number"},"curve":{"type":"number"}
        },"required":["beat","value","curve"],"additionalProperties":false}})
        }
        "any" => json!({}),
        "preview_surfaces" => {
            json!({"type":"array","maxItems":crate::theme_preview::MAX_SURFACE_NAMES,
            "items":{"type":["string","null"],"maxLength":crate::theme_preview::MAX_NAME_BYTES}})
        }
        "nullable_string" => json!({"type":["string","null"]}),
        "edits" => json!({"type": "array", "minItems": 1, "maxItems": MAX_EDITS, "items": {
            "type": "object", "properties": {
                "name": {"enum": catalog(toolsets).map(|tool| tool.name).filter(|name| BATCH_TOOLS.contains(name)).collect::<Vec<_>>()},
                "arguments": {"type": "object"}
            }, "required": ["name", "arguments"], "additionalProperties": false
        }}),
        kind => json!({"type": kind}),
    }
}

impl Tool {
    pub fn definition(&self, toolsets: &Toolsets) -> Value {
        let fields = self
            .fields
            .iter()
            .map(|arg| (arg.name.into(), arg.schema(toolsets)));
        let required: Vec<_> = self
            .fields
            .iter()
            .filter(|arg| !arg.optional())
            .map(|arg| arg.name)
            .collect();
        json!({
            "name": self.name, "description": self.description,
            "inputSchema": {"type": "object", "properties": fields.collect::<serde_json::Map<_, _>>(),
                "required": required, "additionalProperties": false},
            "annotations": {"readOnlyHint": matches!(self.access, Access::Read | Access::Reference | Access::Samples | Access::Models | Access::SessionView | Access::DspSource | Access::Meters | Access::AudioInputs | Access::ControllerView | Access::MidiRoutes | Access::MidiOutputRead | Access::Diagnostics | Access::CpuLoad | Access::DownloadCatalog | Access::AppearanceView | Access::SampleInstrumentInfo | Access::ProjectHistory | Access::UserPresetView | Access::MosaicPresetView | Access::PluginRead | Access::ScriptView),
                "destructiveHint": matches!(self.access, Access::Destroy | Access::HostDestroy | Access::MidiRoleDelete)}
        })
    }

    pub fn bind(&self, args: &mut Value) -> Result<(), String> {
        let provided = args.as_object_mut().ok_or("arguments must be an object")?;
        if provided
            .keys()
            .any(|key| self.fields.iter().all(|field| key != field.name))
        {
            return Err("Unknown tool argument".into());
        }
        for arg in self.fields {
            let (name, kind) = (arg.name, arg.kind);
            if let Some(default) = arg.default {
                if !provided.contains_key(name) {
                    provided.insert(name.into(), default());
                }
            } else if arg.optional() && provided.get(name).is_some_and(Value::is_null) {
                provided.remove(name);
            }
            let Some(value) = provided.get(name) else {
                if arg.optional() {
                    continue;
                }
                return Err(format!("Missing argument '{name}'"));
            };
            let matches = match kind.trim_end_matches('?') {
                "integer" => value.is_i64() || value.is_u64(),
                "number" => value.is_number(),
                "boolean" => value.is_boolean(),
                "string" => value.is_string(),
                "nullable_string" => value.is_string() || value.is_null(),
                "object" | "device" => value.is_object(),
                "rhythm_rows" => value.as_object().is_some_and(|rows| rows.len() <= 8),
                "rhythm_values" => value.as_object().is_some_and(|values| values.len() <= 64),
                "rhythm_steps" | "midi_inputs" => {
                    value.as_array().is_some_and(|steps| steps.len() <= 16)
                }
                "notes" => value
                    .as_array()
                    .is_some_and(|notes| notes.len() <= MAX_NOTES),
                "points" | "controller_points" => value
                    .as_array()
                    .is_some_and(|points| points.len() <= MAX_CURVE_POINTS),
                "array" | "raw" | "sections" | "edits" | "track_ids" | "group_track_ids"
                | "download_ids" => value
                    .as_array()
                    .is_some_and(|items| items.len() <= MAX_EDITS),
                "preview_surfaces" => value.as_array().is_some_and(|names| {
                    names.len() <= crate::theme_preview::MAX_SURFACE_NAMES
                        && names.iter().all(|name| name.is_string() || name.is_null())
                }),
                "text_indices" => value.as_array().is_some_and(|items| {
                    items.len() <= MAX_EDITS && items.iter().all(|n| n.is_i64() || n.is_u64())
                }),
                "any" => true,
                _ => false,
            };
            if !matches {
                return Err(format!("Invalid argument '{name}'"));
            }
        }
        Ok(())
    }
}

macro_rules! tool {
    (@default) => { None };
    (@default $value:expr) => { Some(|| Value::from($value)) };
    ($name:literal, [$($group:literal),+], $access:ident, $description:literal $(, $field:literal : $kind:literal $(= $default:expr)?)*) => {
        Tool { name: $name, groups: &[$($group),+], access: Access::$access, description: $description,
            fields: &[$(Argument { name: $field, kind: $kind, default: tool!(@default $($default)?) }),*] }
    };
}

static TOOLS: &[Tool] = &[
    tool!(
        "get_midi_activity",
        ["controllers"],
        ControllerView,
        "Read note and CC activity on shared inputs. Performance input rows include their device uid."
    ),
    tool!(
        "clear_midi_activity",
        ["controllers"],
        HostChange,
        "Clear the window of recent controller activity."
    ),
    tool!(
        "get_midi_mappings",
        ["controllers"],
        ControllerView,
        "Read learned mappings on the owner-shared controller inputs."
    ),
    tool!("set_midi_learn", ["controllers"], HostChange, "Arm or disarm MIDI Learn. The owner still selects the target in the MIDI monitor.", "armed":"boolean"),
    tool!("remove_midi_mapping", ["controllers"], HostDestroy, "Remove one learned mapping by its index from get_midi_mappings.", "index":"integer"),
    tool!(
        "clear_midi_mappings",
        ["controllers"],
        HostDestroy,
        "Remove learned mappings on owner-shared controller inputs."
    ),
    tool!("set_midi_mapping_range", ["controllers"], HostChange, "Set a learned mapping's normalized range and direction.", "index":"integer","rangeMin":"number","rangeMax":"number","invert":"boolean"),
    tool!(
        "list_midi_devices",
        ["controllers"],
        ControllerView,
        "List explicitly shared performance inputs, the selected controller and approved test ports. Use uid for listening and routeUid, when separately shared, for track MIDI input."
    ),
    tool!("set_midi_device_enabled", ["controllers"], HostChange, "Start or stop listening to a shared MIDI device by uid. Performance input changes affect playback and recording.", "uid":"string","enabled":"boolean"),
    tool!(
        "list_controllers",
        ["controllers"],
        ControllerView,
        "List controller ports shared by the owner, their enabled state and active profile."
    ),
    tool!(
        "list_controller_profiles",
        ["controllers"],
        ControllerView,
        "List loaded controller profiles and profile file warnings."
    ),
    tool!(
        "reload_controller_profiles",
        ["controllers"],
        HostChange,
        "Re-read the owner-selected controller profile JSON files and re-match shared controllers."
    ),
    tool!("set_controller", ["controllers"], HostChange, "Choose auto, none, mcu, hui or a loaded profile ID for an owner-shared port. Omitted settings stay as they are.", "portUid":"string","profileId":"string?","enabled":"boolean?","pickup":"boolean?"),
    tool!("get_controller_focus", ["controllers"], ControllerView, "Read the selected device or the selected track's default device and up to eight available parameter values.", "portUid":"string?"),
    tool!("step_controller_device", ["controllers"], HostChange, "Select the next (+1) or previous (-1) top-level device on the focused track and report its focus.", "direction":"integer","portUid":"string?"),
    tool!(
        "get_session_selection",
        ["controllers"],
        ControllerView,
        "Read the current Session slot or scene selection shared by the desktop owner."
    ),
    tool!("controller_inject", ["controllers"], HostChange, "Inject complete MIDI note, CC or pitch bend messages in hex into an approved in-memory test port.", "portName":"string","bytes":"string"),
    tool!("controller_sent", ["controllers"], ControllerView, "Drain the hex MIDI feedback sent to an approved in-memory test port.", "portName":"string"),
    tool!("read_custom_device", ["scripting"], DspSource, "Read the Custom audio effect source explicitly published for this project revision.", "trackId":"integer","deviceIndex":"integer"),
    tool!(
        "get_session",
        ["session"],
        SessionView,
        "Read the project's Session launcher and its owner-supplied live slot state."
    ),
    tool!("add_session_audio_file", ["session"], HostChange, "Load an approved sample reference into a Session audio slot after desktop confirmation.", "trackId":"integer","scene":"integer","path":"string"),
    tool!("add_session_midi_clip", ["session"], Change, "Create a looping MIDI clip in an empty Session slot.", "trackId":"integer","scene":"integer","lengthBeats":"number?" = 4),
    tool!("clear_session_slot", ["session"], Destroy, "Clear the clip in a Session slot, or return false if it is empty.", "trackId":"integer","scene":"integer"),
    tool!("copy_session_slot", ["session"], Destroy, "Copy or move a Session clip to a track of the same kind. Replace the destination in one undo step.", "srcTrackId":"integer","srcScene":"integer","dstTrackId":"integer","dstScene":"integer","move":"boolean?" = false),
    tool!("set_session_notes", ["session"], Destroy, "Replace all notes in a Session MIDI clip. Omitted notes are deleted. Shorter notes keep their expression scaled to fit.", "trackId":"integer","scene":"integer","notes":"notes"),
    tool!("set_session_slot_length", ["session"], Change, "Set the loop length of a Session MIDI slot.", "trackId":"integer","scene":"integer","lengthBeats":"number"),
    tool!("session_slot_to_arrangement", ["session"], Change, "Copy a Session slot to an arrangement beat on its own track. Returns the new clip index.", "trackId":"integer","scene":"integer","startBeat":"number"),
    tool!("arrangement_clip_to_session", ["session"], Destroy, "Copy an authored arrangement clip into a Session slot, replacing its clip in one undo step.", "trackId":"integer","clipIndex":"integer","scene":"integer"),
    tool!(
        "list_factory_presets",
        ["library"],
        Read,
        "List shipped presets for supported built-in devices."
    ),
    tool!("apply_factory_preset", ["library"], Change, "Apply a factory preset by id. Instruments create a new track. Effects append to targetTrackId, which can be the overview's masterTrackId for an audio effect. Returns an empty string on success or a warning.", "id":"string","targetTrackId":"integer?"),
    tool!("apply_factory_preset_in_place", ["library"], Change, "Apply a factory preset to a matching existing device. Use deviceIndex -1 for the track instrument. The overview's masterTrackId addresses the Master's audio effects.", "id":"string","trackId":"integer","deviceIndex":"integer"),
    tool!("read_preset_state", ["library"], Read, "Read the preset id, name and whether sound parameters changed. Use deviceIndex -1 for the instrument and midiEffect true for a MIDI effect.", "trackId":"integer","deviceIndex":"integer","midiEffect":"boolean?" = false),
    tool!(
        "list_user_presets",
        ["library"],
        UserPresetView,
        "List owner-approved Browser presets. Use the returned opaque path value with apply_user_preset."
    ),
    tool!("apply_user_preset", ["library"], UserPresetChange, "Apply an approved Browser preset. Instruments create a new track. Effects append to targetTrackId, which can be the overview's masterTrackId for an audio effect. Returns an empty string on success or a warning.", "path":"string","targetTrackId":"integer"),
    tool!("save_preset", ["library"], HostDestroy, "Ask the desktop owner to save a device, rack or hosted plug-in as a new Browser preset. Use deviceIndex -1 for the instrument or -1000 minus index for a MIDI effect.", "trackId":"integer","deviceIndex":"integer","displayName":"string"),
    tool!("search_samples", ["library"], Samples, "Search the approved local sample index by names, kind, tempo, and key. Returns opaque sample references.", "kind":"string?", "bpmMin":"number?" = 0, "bpmMax":"number?" = 0, "key":"string?", "text":"string?", "limit":"integer?" = 50),
    tool!("get_sample_info", ["library"], Samples, "Read metadata for an approved sample reference returned by search_samples.", "path":"string"),
    tool!("find_similar_samples", ["library"], Samples, "Rank approved samples with indexed timbre against a returned sample reference.", "path":"string", "count":"integer?" = 20),
    tool!("convert_audio_to_midi", ["ai"], HostChange, "With owner approval, transcribe the first 30 million source frames of a project audio clip into a new Volt track with Basic Pitch. Use harmony (default) or melody.", "trackId":"integer","clipIndex":"integer","mode":"string?" = "harmony"),
    tool!("separate_stems", ["ai"], HostChange, "With owner approval, split a project audio clip from 0.1 seconds to 10 minutes into drums, bass, other and vocals with HTDemucs, then switch off the source clip in one edit.", "trackId":"integer","clipIndex":"integer"),
    tool!(
        "list_ai_models",
        ["ai"],
        Models,
        "Read the approved model/runtime inventory. This tool does not install anything."
    ),
    tool!("set_sections", ["project"], Change, "Replace the arrangement sections in one undo step.", "sections":"sections"),
    tool!("set_time_signature", ["core"], Change, "Set the project's initial time signature.", "numerator":"integer","denominator":"integer"),
    tool!(
        "list_versions",
        ["project"],
        ProjectHistory,
        "List the owner's published project history and current version."
    ),
    tool!("save_version", ["project"], HostChange, "Ask the owner to save a version in the current working copy when available, or in a fresh project bundle. While version recording is off, the working copy is saved without a version and the result is null.", "note":"string?"),
    tool!("switch_version", ["project"], HostDestroy, "Ask the owner to switch a working copy or open a version in a fresh bundle. Undo starts fresh. Unsaved edits require both explicit discard and owner approval.", "versionId":"string","discardUnsavedChanges":"boolean?" = false),
    tool!("annotate_version", ["project"], HostChange, "Ask the owner to name, note or star a saved version. Empty text clears a field.", "versionId":"string","label":"string?","note":"string?","starred":"boolean?"),
    tool!("set_metronome", ["core"], Change, "Enable or disable the project metronome.", "enabled":"boolean"),
    tool!(
        "retry_take",
        ["core"],
        HostChange,
        "Request owner approval to restart the current Arrangement take or record the same Session slot at the next launch quantum. Returns none, arrangement, session, or failed."
    ),
    tool!("set_loop_record_mode", ["core"], HostChange, "Request owner approval to set the app's MIDI loop recording mode. False overdubs. True replaces earlier recorded passes on the next pass with a new note.", "replace":"boolean"),
    tool!("set_loop", ["core"], Change, "Set the arrangement loop region and enabled state.", "enabled":"boolean","startBeat":"number","endBeat":"number"),
    tool!("set_master_volume", ["mixer"], Change, "Set the master linear fader gain from 0 to 1.", "volume":"number"),
    tool!("set_master_pan", ["mixer"], Change, "Set the master pan between -1 and 1.", "pan":"number"),
    tool!("set_track_color", ["arrangement"], Change, "Set a track's colour index.", "trackId":"integer","colorIndex":"integer"),
    tool!("move_section", ["project"], Change, "Move a section and its supported Arrangement content to a section boundary.", "index":"integer","toBoundary":"integer"),
    tool!("duplicate_section_with_content", ["project"], Change, "Duplicate a section with its supported Arrangement content.", "index":"integer"),
    tool!("delete_section_with_content", ["project"], Destroy, "Delete a section and its supported Arrangement content and close the gap.", "index":"integer"),
    tool!("set_piano_fold", ["arrangement"], Change, "Set the saved piano-roll fold flag without adding a project undo step.", "trackId":"integer","on":"boolean"),
    tool!("set_group_link", ["arrangement"], Change, "Set a group's saved edit-link flag.", "trackId":"integer","on":"boolean"),
    tool!("add_automation_lane", ["arrangement"], Change, "Create an empty editable built-in or mixer automation lane.", "trackId":"integer","target":"string","deviceIndex":"integer?" = -1,"paramIndex":"integer?" = -1,"ctl":"string?"),
    tool!("remove_automation_lane", ["arrangement"], Destroy, "Remove the selected automation lane.", "trackId":"integer","laneIndex":"integer"),
    tool!(
        "list_dsp_library",
        ["scripting"],
        Reference,
        "List the supported built-in DSP intrinsics and their arguments."
    ),
    tool!("list_patch_blocks", ["scripting"], Reference, "List supported visual DSP blocks, ports and defaults for a Nota v1 device patch. Kind defaults to audioEffect.", "kind":"string?" = "audioEffect"),
    tool!("check_dsp", ["scripting"], Reference, "Check text DSP or a supported Nota v1 device patch without running or applying it.", "source":"string"),
    tool!(
        "list_user_tools",
        ["scripting"],
        ScriptView,
        "List the user tool whose approved source the owner shares, and the drafts you sent that still wait for the owner."
    ),
    tool!("read_user_tool", ["scripting"], ScriptView, "Read the source, declaration and waiting draft of the owner-shared tool. Omit id for the selected tool. An id from your own waiting drafts returns the draft text.", "id":"string?"),
    tool!("draft_user_tool", ["scripting"], HostChange, "Propose JavaScript for the Scripts editor. Use export default tool({name, description, can, params, run(args) { … }}) to declare a tool. Omit id for a new script. Several items can hold a draft at once. A second draft for the same item replaces the first. Returns the item UUID after a syntax check. Saving and approving execution are owner actions.", "source":"string","id":"string?","request":"string?"),
    tool!("draft_tool_patch", ["scripting"], HostChange, "Propose a Nota v1 tool patch as JSON text. Omit id for a new item. The owner reviews the draft before saving it.", "patch":"string","id":"string?","request":"string?"),
    tool!("draft_custom_device", ["scripting"], HostChange, "Propose text DSP or a Nota v1 patch for a Custom audio effect. The owner reviews the draft in the device editor.", "trackId":"integer","deviceIndex":"integer","source":"string","request":"string?"),
    tool!("set_track_arm", ["mixer"], Change, "Change the saved track arming flag.", "trackId":"integer","armed":"boolean"),
    tool!(
        "play",
        ["core"],
        Transport,
        "Start playback from the current playhead."
    ),
    tool!(
        "stop",
        ["core"],
        Transport,
        "Stop playback. During a take the owner must approve, then the recording is finished and added to the project before this returns."
    ),
    tool!("seek", ["core"], Transport, "Move the playhead to the given song beat.", "beat":"number"),
    tool!("load_device_file", ["devices"], HostChange, "Request owner approval to load an approved audio reference as the Chamber impulse response. Four or more channels load the first four as true stereo, and three channels load the first two.", "trackId":"integer", "deviceIndex":"integer", "path":"string"),
    tool!("group_devices", ["devices"], Change, "Group a contiguous run of devices into a single rack in one undo step. Plug-ins need project edit permission. Plug-ins and Custom effects need new playback approval inside the rack.", "trackId":"integer", "midiFirst":"integer?" = -1, "midiCount":"integer?" = 0, "withInstrument":"boolean?" = false, "fxFirst":"integer?" = -1, "fxCount":"integer?" = 0),
    tool!("ungroup_rack", ["devices"], Change, "Restore devices from a one-chain rack in order, dropping its macros and chain mix. Plug-ins need project edit permission. Plug-ins and Custom effects need new playback approval.", "trackId":"integer", "chain":"string", "index":"integer?" = 0),
    tool!("set_effect_rack_mode", ["devices"], Change, "Select audio rack mode: parallel, series, or select.", "trackId":"integer", "deviceIndex":"integer", "mode":"integer"),
    tool!("set_effect_rack_drywet", ["devices"], Change, "Set the rack dry/wet balance.", "trackId":"integer", "deviceIndex":"integer", "value":"number"),
    tool!("set_effect_rack_volume", ["devices"], Change, "Set the overall rack output gain.", "trackId":"integer", "deviceIndex":"integer", "value":"number"),
    tool!("set_effect_rack_chain_select", ["devices"], Change, "Set the normalized rack selector.", "trackId":"integer", "deviceIndex":"integer", "value":"number"),
    tool!("add_effect_rack_chain", ["devices"], Change, "Append an empty audio rack chain.", "trackId":"integer", "deviceIndex":"integer", "instrumentKind":"integer?" = -1),
    tool!("remove_effect_rack_chain", ["devices"], Destroy, "Remove a chain and its rack mappings.", "trackId":"integer", "deviceIndex":"integer", "chain":"integer"),
    tool!("set_effect_rack_chain_instrument", ["devices"], Change, "Replace the chain's stored built-in source instrument. Audio Effect Rack playback uses the audio inserts.", "trackId":"integer", "deviceIndex":"integer", "chain":"integer", "instrumentKind":"integer"),
    tool!("set_effect_rack_chain_mix", ["devices"], Change, "Set a chain gain, pan, mute, or solo value.", "trackId":"integer", "deviceIndex":"integer", "chain":"integer", "field":"string", "value":"number"),
    tool!("set_effect_rack_macro", ["devices"], Change, "Set the normalized macro value.", "trackId":"integer", "deviceIndex":"integer", "macro":"integer", "value":"number"),
    tool!("add_effect_rack_mapping", ["devices"], Change, "Assign a rack macro to a supported chain target.", "trackId":"integer", "deviceIndex":"integer", "macro":"integer", "chain":"integer", "targetDevice":"integer", "paramIndex":"integer", "rangeMin":"number?" = 0, "rangeMax":"number?" = 1),
    tool!("remove_effect_rack_mapping", ["devices"], Destroy, "Remove the indexed rack macro mapping.", "trackId":"integer", "deviceIndex":"integer", "index":"integer"),
    tool!("add_midi_rack_chain", ["devices"], Change, "Append an empty MIDI rack chain.", "trackId":"integer", "midiIndex":"integer", "name":"string?"),
    tool!("remove_midi_rack_chain", ["devices"], Destroy, "Remove a MIDI rack chain and its mappings.", "trackId":"integer", "midiIndex":"integer", "chain":"integer"),
    tool!("set_midi_rack_chain_name", ["devices"], Change, "Rename a MIDI rack chain.", "trackId":"integer", "midiIndex":"integer", "chain":"integer", "name":"string"),
    tool!("set_midi_rack_chain_mix", ["devices"], Change, "Set MIDI chain mute, solo, transpose, or velocity scale.", "trackId":"integer", "midiIndex":"integer", "chain":"integer", "mute":"boolean?", "solo":"boolean?", "transpose":"integer?", "velScale":"number?"),
    tool!("set_midi_rack_chain_zone", ["devices"], Change, "Edit MIDI key, velocity and selection zones.", "trackId":"integer", "midiIndex":"integer", "chain":"integer", "keyLo":"string?", "keyHi":"string?", "velLo":"integer?", "velHi":"integer?", "selLo":"integer?", "selHi":"integer?"),
    tool!("set_midi_rack_mode", ["devices"], Change, "Set parallel or select MIDI rack mode.", "trackId":"integer", "midiIndex":"integer", "mode":"string"),
    tool!("set_midi_rack_selector", ["devices"], Change, "Set the MIDI rack selector from 0 to 127.", "trackId":"integer", "midiIndex":"integer", "value":"integer"),
    tool!("set_midi_rack_output", ["devices"], Change, "Set MIDI merge and through flags.", "trackId":"integer", "midiIndex":"integer", "merge":"boolean?", "thru":"boolean?"),
    tool!("set_midi_rack_macro", ["devices"], Change, "Set a MIDI rack macro value or name.", "trackId":"integer", "midiIndex":"integer", "macro":"integer", "value":"number?", "name":"string?"),
    tool!("add_midi_rack_mapping", ["devices"], Change, "Assign a MIDI rack macro to a supported parameter or the selector.", "trackId":"integer", "midiIndex":"integer", "macro":"integer", "chain":"integer", "device":"integer", "param":"integer", "min":"number?" = 0, "max":"number?" = 1),
    tool!("remove_midi_rack_mapping", ["devices"], Destroy, "Remove the indexed MIDI macro mapping.", "trackId":"integer", "midiIndex":"integer", "index":"integer"),
    tool!("set_midi_rack_mapping", ["devices"], Change, "Edit the range or response curve of a MIDI rack mapping.", "trackId":"integer", "midiIndex":"integer", "index":"integer", "min":"number?", "max":"number?", "curve":"string?"),
    tool!("add_rack_chain", ["instruments"], Change, "Append a built-in instrument chain. For a nested Drum Rack (kind 4), use get_rack with nestedChain or effect rack tools with deviceIndex = -100000 - chain.", "trackId":"integer", "instrumentKind":"integer"),
    tool!("remove_rack_chain", ["instruments"], Destroy, "Remove an instrument rack chain and its mappings.", "trackId":"integer", "chain":"integer"),
    tool!("set_chain_name", ["instruments"], Change, "Rename an instrument rack chain.", "trackId":"integer", "chain":"integer", "name":"string"),
    tool!("set_chain_instrument", ["instruments"], Change, "Replace a chain instrument with a supported built-in.", "trackId":"integer", "chain":"integer", "instrumentKind":"integer"),
    tool!("set_chain_trigger_note", ["instruments"], Change, "Assign a drum pad to a MIDI note.", "trackId":"integer", "chain":"integer", "note":"integer"),
    tool!("set_chain_mix", ["instruments"], Change, "Set a chain gain, pan, mute, or solo value.", "trackId":"integer", "chain":"integer", "field":"string", "value":"number"),
    tool!("set_chain_zone", ["instruments"], Change, "Edit an instrument chain key and velocity zone.", "trackId":"integer", "chain":"integer", "keyLo":"integer", "keyHi":"integer", "velLo":"integer", "velHi":"integer"),
    tool!("set_macro", ["instruments"], Change, "Set an instrument rack macro knob.", "trackId":"integer", "macro":"integer", "value":"number"),
    tool!("set_macro_name", ["instruments"], Change, "Rename an instrument rack macro.", "trackId":"integer", "macro":"integer", "name":"string"),
    tool!("set_macro_curve", ["instruments"], Change, "Set the response curve for all targets of the rack macro.", "trackId":"integer", "macro":"integer", "curve":"string", "deviceIndex":"integer?" = -1),
    tool!("set_mapping_range", ["instruments"], Change, "Set the range of an existing rack macro mapping.", "trackId":"integer", "index":"integer", "rangeMin":"number", "rangeMax":"number", "deviceIndex":"integer?" = -1),
    tool!("add_macro_mapping", ["instruments"], Change, "Assign an instrument rack macro to a supported parameter.", "trackId":"integer", "macro":"integer", "chain":"integer", "deviceIndex":"integer", "paramIndex":"integer", "rangeMin":"number?" = 0, "rangeMax":"number?" = 1),
    tool!("remove_macro_mapping", ["instruments"], Destroy, "Remove the indexed instrument rack mapping.", "trackId":"integer", "index":"integer"),
    tool!("set_rack_volume", ["instruments"], Change, "Set overall instrument rack gain.", "trackId":"integer", "value":"number"),
    tool!("add_midi_rack_chain_device", ["devices"], Change, "Append a built-in effect to a MIDI rack chain.", "trackId":"integer", "midiIndex":"integer", "chain":"integer", "kind":"integer"),
    tool!("remove_midi_rack_chain_device", ["devices"], Destroy, "Remove a MIDI effect and its rack mappings.", "trackId":"integer", "midiIndex":"integer", "chain":"integer", "device":"integer"),
    tool!("set_midi_rack_chain_bypass", ["devices"], Change, "Bypass or enable a MIDI rack chain effect.", "trackId":"integer", "midiIndex":"integer", "chain":"integer", "device":"integer", "bypassed":"boolean"),
    tool!("add_rack_chain_midi_fx", ["instruments"], Change, "Append a built-in MIDI effect to an instrument rack chain.", "trackId":"integer", "chain":"integer", "kind":"integer"),
    tool!("remove_rack_chain_midi_fx", ["instruments"], Destroy, "Remove a MIDI effect and its rack mappings.", "trackId":"integer", "chain":"integer", "index":"integer"),
    tool!("set_rack_chain_midi_fx_bypass", ["instruments"], Change, "Bypass or enable a MIDI effect in an instrument rack chain.", "trackId":"integer", "chain":"integer", "index":"integer", "bypassed":"boolean"),
    tool!("set_pad_choke", ["instruments"], Change, "Assign a drum pad to a choke group (0 = none).", "trackId":"integer","chain":"integer","group":"integer"),
    tool!("set_pad_tune", ["instruments"], Change, "Transpose a drum pad by semitones.", "trackId":"integer","chain":"integer","semitones":"integer"),
    tool!("set_pad_decay", ["instruments"], Change, "Set the normalized drum pad decay.", "trackId":"integer","chain":"integer","value":"number"),
    tool!("set_kit_swing", ["instruments"], Change, "Set the overall drum rack swing.", "trackId":"integer","value":"number"),
    tool!("set_kit_humanize", ["instruments"], Change, "Set the overall drum rack timing humanization.", "trackId":"integer","value":"number"),
    tool!("set_rack_mono", ["instruments"], Change, "Toggle instrument rack monophonic note handling.", "trackId":"integer","on":"boolean"),
    tool!("set_rack_glide", ["instruments"], Change, "Set the normalized instrument rack glide for mono performance.", "trackId":"integer","value":"number"),
    tool!("get_effect_rack_macros", ["devices"], Read, "Read the audio rack's macro knobs.", "trackId":"integer","deviceIndex":"integer"),
    tool!("list_effect_rack_mappings", ["devices"], Read, "List the audio rack's macro mappings.", "trackId":"integer","deviceIndex":"integer"),
    tool!("duplicate_effect_rack_chain", ["devices"], Change, "Copy an audio rack chain and its macro mappings.", "trackId":"integer","deviceIndex":"integer","chain":"integer"),
    tool!("get_midi_rack_macros", ["devices"], Read, "Read the MIDI rack's macro knobs.", "trackId":"integer","midiIndex":"integer"),
    tool!("list_midi_rack_mappings", ["devices"], Read, "List the MIDI rack's macro mappings.", "trackId":"integer","midiIndex":"integer"),
    tool!("duplicate_midi_rack_chain", ["devices"], Change, "Copy a MIDI rack chain and its macro mappings.", "trackId":"integer","midiIndex":"integer","chain":"integer"),
    tool!("move_midi_rack_chain_device", ["devices"], Change, "Move a MIDI effect within its rack chain.", "trackId":"integer","midiIndex":"integer","chain":"integer","from":"integer","to":"integer"),
    tool!("get_macros", ["instruments"], Read, "Read an instrument rack's macro knobs.", "trackId":"integer"),
    tool!("list_macro_mappings", ["instruments"], Read, "List an instrument rack's macro mappings.", "trackId":"integer"),
    tool!("duplicate_rack_chain", ["instruments"], Change, "Copy an instrument rack chain and its macro mappings.", "trackId":"integer","chain":"integer"),
    tool!("list_rack_chain_midi_fx", ["instruments"], Read, "List ordered MIDI effects in an instrument rack chain.", "trackId":"integer","chain":"integer"),
    tool!("move_rack_chain_midi_fx", ["instruments"], Change, "Move a MIDI effect within an instrument rack chain.", "trackId":"integer","chain":"integer","from":"integer","to":"integer"),
    tool!("set_launch_quant", ["session"], Change, "Set Session launch quantization in beats (0 = immediate).", "beats":"number"),
    tool!("set_session_follow", ["session"], Change, "Enable or disable Session follow actions.", "on":"boolean"),
    tool!("set_session_record_length", ["session"], Change, "Save the requested Session recording length in beats (0 = until stopped).", "beats":"number"),
    tool!("set_session_slot_take_length", ["session"], Change, "Prepare the length for the next take in an empty Session slot.", "trackId":"integer","scene":"integer","mode":"string","bars":"integer?" = 0,"beats":"integer?" = 0),
    tool!("set_session_slot_landing_rule", ["session"], Change, "Set the Session scene to follow a newly recorded take.", "trackId":"integer","scene":"integer","action":"string","targetScene":"integer?" = 0,"quantBeats":"number?" = -1),
    tool!("capture_scene", ["session"], HostChange, "Request owner approval to insert a scene containing the currently playing Session clips.", "at":"integer"),
    tool!("record_session_slot", ["session"], HostChange, "Request owner approval to record into a Session slot: a new take in an empty one, an overdub in a MIDI clip, or a new take in place of an audio clip.", "trackId":"integer","scene":"integer"),
    tool!("record_session_scene", ["session"], HostChange, "Request owner approval to record into the first eligible armed slot in a Session scene.", "scene":"integer"),
    tool!("stop_session_record_slot", ["session"], HostChange, "Request owner approval to stop recording the track's Session slot.", "trackId":"integer"),
    tool!(
        "stop_session_record",
        ["session"],
        HostChange,
        "Request owner approval to stop the current Session take."
    ),
    tool!("insert_scene", ["session"], Change, "Insert a new empty scene row before the given index.", "at":"integer"),
    tool!("duplicate_scene", ["session"], Change, "Copy a scene and its slots to a new row below it.", "scene":"integer"),
    tool!("move_scene", ["session"], Change, "Move a scene with its clips and settings to another row.", "from":"integer","to":"integer"),
    tool!("delete_scene", ["session"], Destroy, "Delete a scene and its clips. At least one row must remain.", "scene":"integer"),
    tool!("set_scene", ["session"], Change, "Update a scene's supplied metadata, leaving omitted properties unchanged.", "scene":"integer","name":"string?","color":"integer?","tempo":"number?","signature":"string?","followNextAfterBeats":"number?"),
    tool!("set_session_clip", ["session"], Change, "Update a filled Session clip's supplied launch and follow settings.", "trackId":"integer","scene":"integer","name":"string?","color":"integer?","launchMode":"string?","quantBeats":"number?","legato":"boolean?","loop":"boolean?","velocityAmount":"number?","followA":"string?","chanceA":"integer?","followB":"string?","chanceB":"integer?","followBeats":"number?","jumpScene":"integer?","followBypass":"boolean?"),
    tool!("set_session_slot_stop_button", ["session"], Change, "Set whether an empty Session slot stops the track on scene launch.", "trackId":"integer","scene":"integer","on":"boolean"),
    tool!("launch_scene", ["session"], HostChange, "Launch a scene on the connected engine. If stopped, start only the Session clock.", "scene":"integer"),
    tool!("launch_slot", ["session"], HostChange, "Launch a slot on the connected engine. If stopped, start only the Session clock. Nondefault velocity is accepted only when the owner supports it.", "trackId":"integer","scene":"integer","velocity":"number?" = 1),
    tool!("release_slot", ["session"], HostChange, "Release a Session slot's gate or repeat trigger.", "trackId":"integer","scene":"integer"),
    tool!("stop_scene", ["session"], HostChange, "Stop the Session clips belonging to a scene without returning to Arrangement.", "scene":"integer"),
    tool!(
        "stop_all_session",
        ["session"],
        HostChange,
        "Stop Session playback. Ending slot takes requires owner approval and skips their landing rules."
    ),
    tool!("stop_slot", ["session"], HostChange, "Stop the track's active Session slot. Ending a take requires owner approval and skips its landing rule.", "trackId":"integer"),
    tool!("cancel_scene_launch", ["session"], HostChange, "Cancel the queued scene and direct slot launches in this row. Return whether any launch was cancelled.", "scene":"integer"),
    tool!("cancel_slot_launch", ["session"], HostChange, "Cancel queued launches in the specified scene on this track and its group descendants. Return whether any launch was cancelled.", "trackId":"integer","scene":"integer"),
    tool!("back_to_arrangement", ["session"], HostChange, "Return Session playback to Arrangement. Returning all tracks ends slot takes with owner approval and skips their landing rules.", "trackId":"integer?"),
    tool!("get_session_notes", ["session"], Read, "Read the notes in a Session MIDI slot.", "trackId":"integer","scene":"integer"),
    tool!("group_tracks", ["arrangement"], Change, "Group the selected tracks under a new group and return its id.", "trackIds":"group_track_ids"),
    tool!("ungroup", ["arrangement"], Change, "Dissolve a group and reparent its children to the group's parent.", "groupId":"integer"),
    tool!("get_clip_controllers", ["arrangement"], Read, "Read channel-one controller curves in a MIDI clip.", "trackId":"integer","clipIndex":"integer"),
    tool!("set_clip_controller", ["arrangement"], Change, "Replace one channel-one MIDI clip curve. Points are clip-relative. At equal beats the last value wins. An empty list removes the curve.", "trackId":"integer","clipIndex":"integer","ctl":"string","points":"controller_points"),
    tool!(
        "list_sections",
        ["project"],
        Read,
        "Read arrangement sections in start order."
    ),
    tool!("get_piano_fold", ["arrangement"], Read, "Read the piano-roll fold flag.", "trackId":"integer"),
    tool!("get_group_link", ["arrangement"], Read, "Read the group edit-link flag.", "trackId":"integer"),
    tool!("export_master", ["export"], HostDestroy, "Request a confirmed offline stereo export. The path argument is a filename suggestion only. The owner selects the destination and returns a receipt.", "path":"string","totalBeats":"number","bitDepth":"string?" = "float32","format":"string?" = "wav","bitrateKbps":"integer?" = 320,"startBeat":"number?" = 0),
    tool!("export_stems", ["export"], HostDestroy, "Request a confirmed offline stems export. The folder argument is a display-name suggestion only. The owner selects the destination and returns the count written.", "folder":"string","totalBeats":"number","bitDepth":"string?" = "float32","format":"string?" = "wav","bitrateKbps":"integer?" = 320,"startBeat":"number?" = 0),
    tool!("list_downloads", ["skills","plugins","library"], DownloadCatalog, "List entries in an owner-published catalog snapshot. Refresh is available in the desktop.", "source":"string","filter":"string?","refresh":"boolean?" = false),
    tool!("install_downloads", ["skills","plugins","library"], HostDestroy, "Ask the owner to approve installation of selected ids from the published catalog.", "source":"string","ids":"download_ids","update":"boolean?" = false),
    tool!("remove_downloads", ["skills","plugins","library"], HostDestroy, "Ask the owner to approve removal of selected installed ids from the published catalog.", "source":"string","ids":"download_ids"),
    tool!("get_track_meter", ["mixer"], Meters, "Read the approved live stereo peak and RMS for this track.", "trackId":"integer"),
    tool!(
        "get_master_meter",
        ["mixer"],
        Meters,
        "Read the approved live stereo master peak and RMS."
    ),
    tool!(
        "list_audio_inputs",
        ["mixer"],
        AudioInputs,
        "List the approved capture device's already available inputs."
    ),
    tool!("get_track_midi_input", ["mixer"], MidiRoutes, "Read an instrument track's saved MIDI input channels and the owner-shared input handles in selectedInputs.", "trackId":"integer"),
    tool!("set_track_midi_input", ["mixer"], MidiInputEdit, "Set an instrument track's MIDI input to All inputs, one owner-shared handle and channel (0 means all channels), or inputs containing distinct owner-shared handles with channels per input. An empty inputs list means All inputs.", "trackId":"integer", "uid":"string?", "channel":"integer?" = 0, "inputs":"midi_inputs?"),
    tool!("get_midi_routes", ["arrangement"], MidiRoutes, "Read saved MIDI routes, internal MIDI sources, and availability of shared outputs. Filter source by all, an input handle, or track:<id>.", "source":"string?", "destination":"string?"),
    tool!("get_external_midi", ["arrangement"], MidiRoutes, "Read an External MIDI track's saved destination, channel and availability.", "trackId":"integer"),
    tool!(
        "list_midi_output_roles",
        ["arrangement"],
        MidiRoutes,
        "Read saved output roles, configured or unbound status, and tracks using them."
    ),
    tool!(
        "list_midi_outputs",
        ["arrangement"],
        MidiOutputRead,
        "List the scoped uid and display name of each shared MIDI output."
    ),
    tool!("rebind_midi_output_role", ["arrangement"], MidiOutputEdit, "Rebind an output role to an approved port while stopped. Preview returns the follower track names without editing.", "role":"string", "outputUid":"string", "preview":"boolean?" = false),
    tool!("set_external_midi", ["arrangement"], MidiOutputEdit, "Set an External MIDI track's destination to an approved port and its channel to 1–16 or keep for MPE.", "trackId":"integer", "outputUid":"string", "channel":"string?" = "1"),
    tool!("set_external_midi_role", ["arrangement"], MidiOutputEdit, "Set an External MIDI track to follow an output role and keep its channel.", "trackId":"integer", "role":"string"),
    tool!("create_midi_output_role", ["arrangement"], MidiRoleEdit, "Create a project MIDI output role, unbound or bound to an approved port.", "name":"string", "outputUid":"string?"),
    tool!("rename_midi_output_role", ["arrangement"], MidiRoleEdit, "Rename a saved MIDI output role by its published handle or name.", "role":"string","name":"string"),
    tool!("delete_midi_output_role", ["arrangement"], MidiRoleDelete, "Delete an unused MIDI output role by its published handle or name.", "role":"string"),
    tool!("get_track_input", ["mixer"], AudioInputs, "Read a track's saved hardware input and its availability.", "trackId":"integer"),
    tool!(
        "list_themes",
        ["settings"],
        AppearanceView,
        "List the published desktop themes, current look and available load problems. A user theme whose ID is also a built-in ID is listed with a user: prefix."
    ),
    tool!("set_look", ["settings"], HostChange, "Request owner approval to store the New or Classic desktop look.", "look":"string"),
    tool!("apply_theme", ["settings"], HostChange, "Request owner approval to wear and store a desktop theme from list_themes in single-theme mode.", "id":"string"),
    tool!("preview_file", ["settings"], HostChange, "Audition an approved ndms-sample reference through the active output after owner confirmation, without adding it to the project.", "path":"string"),
    tool!(
        "stop_preview",
        ["settings"],
        HostChange,
        "Stop the file audition started by preview_file."
    ),
    tool!(
        "list_system_fonts",
        ["settings"],
        AppearanceView,
        "List installed font family names explicitly shared by the desktop owner."
    ),
    tool!("get_theme", ["settings"], AppearanceView, "Read a published desktop theme as JSON using its selector from list_themes. Look selects a built-in palette. User theme documents retain their original ID and colors.", "id":"string","look":"string?"),
    tool!("preview_theme", ["settings"], AppearanceView, "Preview an inline theme as offscreen PNGs of NDMS. Images use a sample project unless the owner separately shares the current overview, top-bar and browser. Omit surfaces for all, or choose overview, top-bar, arrangement, mixer, device-rack, piano-roll, browser, preferences, menu, or dialog. Accent is user (default) or theme. Look is new or classic, or the owner's look when omitted.", "theme":"string","surfaces":"preview_surfaces?","accent":"string?","look":"string?"),
    tool!("try_on_theme", ["settings"], HostChange, "Request a temporary preview of supported desktop colours and radii. The owner reviews each change.", "theme":"string"),
    tool!(
        "revert_try_on",
        ["settings"],
        HostChange,
        "Request owner approval to end a temporary desktop theme preview."
    ),
    tool!("save_theme", ["settings"], HostDestroy, "Request owner review to save a new theme. With overwrite, request confirmation to replace the same ID in the last approved file or the shared Themes folder. Does not apply it.", "theme":"string","overwrite":"boolean?" = false),
    tool!("validate_theme", ["settings"], Reference, "Validate inline theme JSON syntax, formatting, font declarations, radii, contrast and colour distance.", "theme":"string"),
    tool!(
        "get_theme_catalogue",
        ["settings"],
        Reference,
        "Read the theme colour tokens, radius steps, allowed ranges and format versions."
    ),
    tool!(
        "get_engine_info",
        ["settings"],
        Diagnostics,
        "Read sample rate, dropout count and Session scene count."
    ),
    tool!(
        "get_cpu_load",
        ["settings"],
        CpuLoad,
        "Read CPU load. dspLoad is callback time over buffer length, from 0 to 1. processCpu is this app's use over the last few seconds in percent of one core, so it can exceed 100, and is null while still measuring."
    ),
    tool!("set_track_monitor", ["mixer"], MonitorControl, "Enable or disable monitoring of an audio track's previously approved record input.", "trackId":"integer","on":"boolean"),
    tool!("get_track_monitor", ["mixer"], Read, "Read the saved track input-monitor flag.", "trackId":"integer"),
    tool!("get_input_channels", ["mixer"], Read, "Read a track's legacy first-pair input channel setting.", "trackId":"integer"),
    tool!("get_record_input", ["mixer"], Read, "Read a track's input source index.", "trackId":"integer"),
    tool!("set_record_input", ["mixer"], Change, "Select a track's saved recording route.", "trackId":"integer","source":"integer"),
    tool!("set_input_channels", ["mixer"], Change, "Select an audio track's saved first-pair input channels.", "trackId":"integer","channels":"integer"),
    tool!("set_track_input", ["mixer"], Change, "Select the saved one-based hardware-input channel or aligned stereo pair.", "trackId":"integer","first":"integer","width":"integer"),
    tool!("set_instrument_sidechain", ["devices"], Change, "Set a Flux instrument's audio key to another track or part. Use sourceTrackId -1 to clear it.", "trackId":"integer","sourceTrackId":"integer","sourcePart":"integer?"),
    tool!(
        "list_sidechain_sources",
        ["devices"],
        Read,
        "List saved whole-track and instrument-part audio keys and the remaining sidechain routes. A frozen track's parts are silent until it is unfrozen."
    ),
    tool!("get_instrument_sidechain", ["devices"], Read, "Read a built-in instrument's saved audio sidechain route.", "trackId":"integer"),
    tool!("get_device_sidechain", ["devices"], Read, "Read sidechain routing for a built-in effect or a shared plug-in.", "trackId":"integer","deviceIndex":"integer"),
    tool!("set_device_sidechain", ["devices"], Change, "Route another track or an instrument part to a built-in audio effect or an approved VST effect with a shared sidechain input and project edit permission. Omit sourcePart or use -1 for the whole track. Use sourceTrackId -1 to clear. Omitted tapPre and gainDb keep their saved values. Gain is clamped to ±24 dB.", "trackId":"integer","deviceIndex":"integer","sourceTrackId":"integer","tapPre":"boolean?","gainDb":"number?","sourcePart":"integer?"),
    tool!("get_effect_rack", ["devices"], Read, "Read an audio effect rack and its chain layout.", "trackId":"integer", "deviceIndex":"integer"),
    tool!("get_midi_rack", ["devices"], Read, "Read a MIDI effect rack and its chain layout.", "trackId":"integer", "midiIndex":"integer"),
    tool!("get_rack", ["instruments"], Read, "Read an instrument rack or its nested Drum Rack layout.", "trackId":"integer", "nestedChain":"integer?" = -1),
    tool!(
        "list_plugins",
        ["plugins"],
        PluginRead,
        "List owner-shared scanned plug-ins with their stable IDs and current catalog indices."
    ),
    tool!("find_plugin", ["plugins"], PluginRead, "Find the current owner-shared catalog index for a stable plug-in ID, or -1.", "identifier":"string"),
    tool!("add_plugin_instrument", ["plugins"], PluginChange, "Add a track with a bypassed catalog instrument. Returns its track ID, or 0 for an unavailable index.", "catalogIndex":"integer"),
    tool!("set_track_instrument_plugin", ["plugins"], PluginChange, "Replace a track instrument with a bypassed catalog instrument in one edit.", "trackId":"integer","catalogIndex":"integer"),
    tool!("add_plugin_effect", ["plugins"], PluginChange, "Append a bypassed catalog effect to the track. Returns its audio insert index, or -1 when unavailable.", "trackId":"integer","catalogIndex":"integer"),
    tool!("get_plugin_state", ["plugins"], PluginRead, "Read the project-saved opaque plug-in state as base64 for an approved device (-1 selects the instrument).", "trackId":"integer","deviceIndex":"integer"),
    tool!("set_plugin_state", ["plugins"], PluginChange, "Restore a recently shared base64 state to the same approved device (-1 selects the instrument).", "trackId":"integer","deviceIndex":"integer","base64State":"string"),
    tool!("open_plugin_editor", ["plugins"], HostChange, "Ask the owner to open the approved device's native editor, or its parameters when it has none (-1 selects the instrument).", "trackId":"integer","deviceIndex":"integer"),
    tool!("close_plugin_editor", ["plugins"], HostChange, "Ask the owner to close the approved device's native editor (-1 selects the instrument).", "trackId":"integer","deviceIndex":"integer"),
    tool!("run_device_action", ["devices", "instruments", "plugins"], HostChange, "Run a built-in device command. Supply action from describe_device actions or id from numberedActions, with its optional arguments. Returns the action result or device state after the graph acknowledges the command.", "device":"device", "action":"string?", "id":"integer?", "intArg":"integer?" = 0, "floatArg":"number?" = 0),
    tool!("describe_device", ["devices", "instruments", "plugins"], Read, "Describe a device or rack child. Shared plug-ins expose stable IDs and values. Use offset and limit (1 to 256, default 64) to page.", "device":"device", "group":"string?", "offset":"integer?" = 0, "limit":"integer?"),
    tool!("get_device_state", ["devices", "instruments", "plugins"], Read, "Read a device or rack child, including a shared plug-in. Top-level built-in audio effects report a summary (text ID 0) and a reading (ID 1). Pass text as an array of IDs to return them in texts, keyed by ID. See the device skill in get_skill for supported IDs. Use raw=true to include parameter values.", "device":"device", "raw":"boolean?" = false, "text":"text_indices?", "options":"object?"),
    tool!("set_device_params", ["devices", "instruments", "plugins"], Change, "Apply profile values or raw parameter edits atomically and read back the state. For shared plug-ins use raw with index or stable id.", "device":"device", "values":"object?", "part":"string?", "partIndex":"any?", "raw":"raw?"),
    tool!(
        "list_device_kinds",
        ["devices"],
        Read,
        "List audio effect kinds supported by NDMS."
    ),
    tool!("list_devices", ["devices"], Read, "List a track's audio insert effects.", "trackId":"integer"),
    tool!("add_device", ["devices"], Change, "Add a supported built-in audio effect and return its index.", "trackId":"integer", "kind":"integer"),
    tool!("remove_device", ["devices"], Destroy, "Remove an insert device.", "trackId":"integer", "deviceIndex":"integer"),
    tool!("move_device_to_track", ["devices"], Change, "Move or copy a device to another track in one undo step. Plug-ins require catalog sharing and edit permission. Playback requires separate approval at the destination. Master (0) accepts audio effects. Out-of-range positions append. An instrument replaces the target instrument and a move also removes the source track. Moves carry device automation. Copies carry no automation. linksDropped reports detached CC and modulation routes.", "trackId":"integer","chain":"string","index":"integer","targetTrackId":"integer","atIndex":"integer?" = -1,"copy":"boolean?" = false),
    tool!("move_device", ["devices"], Change, "Reorder an insert device.", "trackId":"integer", "fromIndex":"integer", "toIndex":"integer"),
    tool!("set_device_bypass", ["devices"], Change, "Bypass an insert effect. Index -1 addresses the instrument.", "trackId":"integer", "deviceIndex":"integer", "bypassed":"boolean"),
    tool!(
        "list_midi_fx_kinds",
        ["devices"],
        Read,
        "List MIDI effect kinds supported by NDMS."
    ),
    tool!("list_midi_fx", ["devices"], Read, "List a track's MIDI effects.", "trackId":"integer"),
    tool!("add_midi_fx", ["devices"], Change, "Add a MIDI effect and return its index.", "trackId":"integer", "kind":"integer"),
    tool!("remove_midi_fx", ["devices"], Destroy, "Remove a MIDI effect.", "trackId":"integer", "index":"integer"),
    tool!("set_midi_fx_bypass", ["devices"], Change, "Bypass or enable a MIDI effect.", "trackId":"integer", "index":"integer", "bypassed":"boolean"),
    tool!("create_multisample", ["instruments"], HostChange, "Request owner review to map a shared folder, or the published-samples collection, into a Mosaic instrument by note, layer, round robin and release. Name the folder by its path or by any sample in it from search_samples. dryRun defaults to true. savePresets requires owner approval for the selected library folders.", "folder":"string","dryRun":"boolean?" = true,"instrument":"string?","trackId":"integer?" = -1,"savePresets":"boolean?" = false,"octave":"string?","edgeStretch":"integer?" = 12),
    tool!("import_sf2", ["instruments"], HostChange, "Request owner approval to import an approved SF2 reference into Mosaic. Preset accepts bank:program or a name. Omit trackId or use a nonpositive value to add a track.", "path":"string","trackId":"integer?" = -1,"preset":"string?"),
    tool!("import_sfz", ["instruments"], HostChange, "Request owner approval to import an approved SFZ reference and its selected dependencies into Mosaic. Controllers accepts comma-separated CC assignments such as 110=64.", "path":"string","trackId":"integer?" = -1,"controllers":"string?"),
    tool!(
        "list_drum_kits",
        ["instruments"],
        Read,
        "List the factory Drum Rack and Rhythm kits, their pad counts and whether their samples are cached."
    ),
    tool!("add_drum_kit_track", ["instruments"], HostChange, "Request owner approval to add a Drum Rack track loaded with a factory kit.", "kitId":"string"),
    tool!("add_rhythm_kit_track", ["instruments"], HostChange, "Request owner approval to add a Rhythm track loaded from a factory kit.", "kitId":"string"),
    tool!("load_drum_kit", ["instruments"], HostChange, "Request owner approval to replace the sounds of a Drum Rack or Rhythm track with a factory kit. Rhythm patterns remain intact.", "trackId":"integer","kitId":"string"),
    tool!(
        "list_mosaic_presets",
        ["instruments"],
        MosaicPresetView,
        "List the factory sounds and presets in the owner-shared local Mosaic Packs library."
    ),
    tool!("load_mosaic_preset", ["instruments"], HostChange, "Request owner approval to load a listed Mosaic preset. A nonpositive trackId creates a track. The optional chain index selects an existing Instrument Rack chain.", "name":"string", "trackId":"integer?" = -1, "folder":"string?", "chain":"integer?" = -1),
    tool!(
        "scan_sample_packs",
        ["instruments"],
        HostChange,
        "Request owner approval to generate Mosaic presets in the selected library from the selected local sample packs. Returns the number written."
    ),
    tool!("set_mosaic_group", ["instruments"], Change, "Edit a Mosaic group or append one with group -1. Returns its program summary.", "trackId":"integer","group":"integer","name":"string?","gainDb":"number?","tuneCents":"number?","roundRobin":"integer?","roundRobinMode":"string?"),
    tool!("set_mosaic_zone", ["instruments"], Change, "Edit or remove a Mosaic zone. crossfadeMs blends a forward loop's end into its start, up to 2000. Use zone -1 and a sampleFile reference from search_samples to request owner-approved creation. Returns its program summary.", "trackId":"integer","zone":"integer","sampleFile":"string?","root":"string?","keyLo":"string?","keyHi":"string?","velLo":"integer?","velHi":"integer?","gainDb":"number?","tuneCents":"number?","pan":"number?","loop":"string?","crossfadeMs":"number?","group":"integer?","step":"integer?","release":"boolean?","remove":"boolean?" = false),
    tool!("get_rhythm", ["instruments"], Read, "Read the saved Rhythm kit, groove and eight pattern rows for a bank.", "trackId":"integer","bank":"integer?" = -1),
    tool!("select_rhythm_bank", ["instruments"], Change, "Select a Rhythm bank (0–3).", "trackId":"integer","bank":"integer"),
    tool!("select_rhythm_voice", ["instruments"], Change, "Select a Rhythm voice (0–7).", "trackId":"integer","voice":"integer"),
    tool!("clear_rhythm_bank", ["instruments"], Destroy, "Clear all steps in a Rhythm bank (0–3).", "trackId":"integer","bank":"integer"),
    tool!("copy_rhythm_bank", ["instruments"], Change, "Copy all eight Rhythm voice rows between banks (0–3).", "trackId":"integer","from":"integer","to":"integer"),
    tool!("clear_rhythm_voice", ["instruments"], Destroy, "Clear one Rhythm voice in the selected bank.", "trackId":"integer","voice":"integer"),
    tool!("set_rhythm_step", ["instruments"], Change, "Edit a step in the selected Rhythm bank.", "trackId":"integer","voice":"integer","step":"integer","on":"boolean","velocity":"number?" = 0.7,"accent":"boolean?" = false),
    tool!("set_rhythm_row", ["instruments"], Change, "Replace a complete Rhythm voice row with indexed steps.", "trackId":"integer","voice":"integer","onSteps":"rhythm_steps"),
    tool!("set_rhythm_pattern", ["instruments"], Change, "Set named voice rows of 16 steps in the selected Rhythm bank. Use x, X, o or a rest character.", "trackId":"integer","rows":"rhythm_rows"),
    tool!("set_rhythm_voice", ["instruments"], Change, "Set multiple sound controls for one Rhythm voice in a single undo step.", "trackId":"integer","voice":"string","tune":"number?","decay":"number?","punch":"number?","tone":"number?","drive":"number?","level":"number?","pan":"number?","semitones":"number?","start":"number?","length":"number?","reverse":"boolean?"),
    tool!("set_rhythm_perform", ["instruments"], Change, "Set the Rhythm kit's groove, accent, glue, volume or bank-switch mode.", "trackId":"integer","swing":"number?","humanize":"number?","accent":"number?","glue":"number?","volume":"number?","bankSwitch":"string?"),
    tool!("audition_rhythm_voice", ["instruments"], HostChange, "Request owner approval to audition a Rhythm voice (0–7 or its name) on the active project output at velocity 0–1.", "trackId":"integer","voice":"string","velocity":"number?" = 0.8),
    tool!("load_rhythm_voice_sample", ["instruments"], HostChange, "Request owner approval to assign an approved one-shot sample reference to a Rhythm voice and reset its sample region and tuning.", "trackId":"integer","voice":"integer","path":"string"),
    tool!("set_rhythm_voice_source", ["instruments"], Change, "Switch a Rhythm voice between its synth and saved sample assignment.", "trackId":"integer","voice":"integer","source":"string"),
    tool!("get_rhythm_macros", ["instruments"], Read, "Read the saved Rhythm macro names, values and mappings.", "trackId":"integer"),
    tool!("get_rhythm_voice_fx", ["instruments"], Read, "Read saved insert effects and parameter values on one Rhythm voice.", "trackId":"integer","voice":"string"),
    tool!("add_rhythm_voice_fx", ["instruments"], Change, "Append a supported stock insert effect to a Rhythm voice.", "trackId":"integer","voice":"string","kind":"integer"),
    tool!("remove_rhythm_voice_fx", ["instruments"], Destroy, "Remove a Rhythm voice insert effect and the macro mappings that target it.", "trackId":"integer","voice":"string","index":"integer"),
    tool!("set_rhythm_voice_fx", ["instruments"], Change, "Set named Rhythm voice effect parameters in their native units or change bypass.", "trackId":"integer","voice":"string","index":"integer","values":"rhythm_values?","bypassed":"boolean?"),
    tool!("set_rhythm_macro", ["instruments"], Change, "Rename a Rhythm macro or set its normalized value and mapped targets.", "trackId":"integer","macro":"integer","value":"number?","name":"string?"),
    tool!("map_rhythm_macro", ["instruments"], Change, "Add a mapping from a Rhythm macro to a voice, kit or insert effect parameter.", "trackId":"integer","macro":"integer","voice":"string","param":"string","device":"integer?" = -1,"rangeMin":"number?","rangeMax":"number?"),
    tool!("unmap_rhythm_macro", ["instruments"], Change, "Remove a Rhythm macro mapping by index or clear all mappings of one macro.", "trackId":"integer","index":"integer?" = -1,"macro":"integer?" = -1),
    tool!("get_sampler_info", ["instruments"], SampleInstrumentInfo, "Read saved Sampler sample metadata explicitly shared by the project owner.", "trackId":"integer"),
    tool!("get_grain_info", ["instruments"], SampleInstrumentInfo, "Read saved Grain sample metadata explicitly shared by the project owner.", "trackId":"integer"),
    tool!("add_sampler_track", ["instruments"], HostChange, "Request owner approval to add a Sampler using an approved sample reference from search_samples.", "path":"string","rootNote":"integer?" = 60,"detectRoot":"boolean?" = false),
    tool!("load_sampler_sample", ["instruments"], HostChange, "Request owner approval to assign an approved sample reference to a Sampler track.", "trackId":"integer","path":"string","rootNote":"integer?" = 60,"detectRoot":"boolean?" = false),
    tool!("add_grain_track", ["instruments"], HostChange, "Request owner approval to add a Grain instrument using an approved sample reference from search_samples.", "path":"string","rootNote":"integer?" = 60,"detectRoot":"boolean?" = false),
    tool!("load_grain_sample", ["instruments"], HostChange, "Request owner approval to assign an approved sample reference to a Grain track.", "trackId":"integer","path":"string","rootNote":"integer?" = 60,"detectRoot":"boolean?" = false),
    tool!("load_chain_sample", ["instruments"], HostChange, "Request owner approval to assign an approved sample reference to a Sampler in a rack chain.", "trackId":"integer","chain":"integer","path":"string","rootNote":"integer?" = 60),
    tool!("set_sampler_root", ["instruments"], Change, "Set the MIDI root note of a Sampler instrument.", "trackId":"integer","rootNote":"integer"),
    tool!("set_grain_root", ["instruments"], Change, "Set the MIDI root note of a Grain instrument.", "trackId":"integer","rootNote":"integer"),
    tool!("get_twin_pattern", ["instruments"], Read, "Read a Twin pattern (1–8), including text rows and saved motion lanes.", "trackId":"integer","pattern":"integer?" = 1),
    tool!("set_twin_pattern", ["instruments"], Change, "Replace a Twin sequencer pattern with 1–64 text rows in one undo step.", "trackId":"integer","rows":"string","pattern":"integer?" = 1,"play":"boolean?" = true),
    tool!("twin_pattern_to_clip", ["instruments"], Change, "Convert a supported Twin sequencer pattern into a MIDI clip at the selected bar and switch off the sequencer.", "trackId":"integer","pattern":"integer?" = 1,"startBar":"integer?" = 1),
    tool!("set_twin_morph_side", ["instruments"], Change, "Set normalized sound controls on one Twin morph side in one undo step.", "trackId":"integer","side":"string","values":"string","part":"string?" = "lo"),
    tool!("copy_twin_side", ["instruments"], Change, "Copy or swap the two Twin morph sides of one part, including route depths.", "trackId":"integer","edit":"string","part":"string?" = "lo"),
    tool!("copy_twin_part", ["instruments"], Change, "Copy or swap the Twin Lower and Upper parts.", "trackId":"integer","edit":"string"),
    tool!("set_twin_route", ["instruments"], Change, "Set or remove a Twin modulation route by source and destination name.", "trackId":"integer","source":"string?","destination":"string?","depthA":"number?" = 50,"depthB":"number?","slot":"integer?","remove":"boolean?" = false,"part":"string?" = "lo"),
    tool!(
        "list_instrument_kinds",
        ["instruments"],
        Read,
        "List built-in instrument kinds supported by NDMS."
    ),
    tool!("add_instrument_track", ["instruments"], Change, "Add a track using a supported built-in instrument and return its id.", "kind":"integer"),
    tool!("set_track_instrument", ["instruments"], Change, "Replace a track's instrument with a supported native built-in.", "trackId":"integer", "kind":"integer"),
    tool!("add_instrument_param_automation", ["arrangement"], Change, "Add automation for an instrument parameter by the stable id from describe_device. A plug-in instrument must be approved, running and shared by the owner.", "trackId":"integer","paramId":"string"),
    tool!("add_plugin_param_automation", ["arrangement"], AutomationChange, "Add automation for an approved hosted plug-in effect parameter by its stable id from describe_device. Returns the lane index, or -1 if not found.", "trackId":"integer","deviceIndex":"integer","paramId":"string"),
    tool!("reenable_automation", ["arrangement"], AutomationChange, "Resume playback of overridden automation on one lane or all lanes of the track. Returns how many lanes were re-enabled.", "trackId":"integer","laneIndex":"integer?" = -1),
    tool!("list_automation", ["arrangement"], Read, "List track automation lanes.", "trackId":"integer"),
    tool!("get_automation_points", ["arrangement"], Read, "Read an automation lane's points.", "trackId":"integer", "laneIndex":"integer"),
    tool!("set_automation_points", ["arrangement"], Change, "Replace one automation lane in one undo step. Equal-beat points form a jump in input order. Tempo allows 4096 distinct beats including beat zero.", "trackId":"integer", "laneIndex":"integer", "points":"points"),
    tool!("set_track_group", ["arrangement"], Change, "Move a track into a group. Use -1 for top level.", "trackId":"integer", "groupId":"integer"),
    tool!("set_send", ["mixer"], Change, "Set a track's send level to a return bus. Levels clamp to 0..1. Not an undo step.", "trackId":"integer", "returnBus":"integer", "level":"number"),
    tool!("search_manual", ["ai"], Reference, "Search the bundled manual offline.", "query":"string", "limit":"integer?"),
    tool!(
        "get_overview",
        ["core"],
        Read,
        "Read the project, track, device and clip overview."
    ),
    tool!(
        "get_transport",
        ["core"],
        Read,
        "Read playback position, tempo and loop state."
    ),
    tool!(
        "get_project_key",
        ["library"],
        Read,
        "Read the project key as a short name, or null if it is unset."
    ),
    tool!("set_project_key", ["library"], Change, "Set the project key, or clear it with empty text or null.", "key":"nullable_string"),
    tool!("set_tempo", ["core"], Change, "Set the manual project tempo in BPM. A tempo lane is overridden until re-enabled.", "bpm":"number"),
    tool!(
        "undo",
        ["core"],
        Change,
        "Undo the last project edit. Returns whether an edit was undone."
    ),
    tool!(
        "redo",
        ["core"],
        Change,
        "Redo the last undone edit. Returns whether an edit was redone."
    ),
    tool!(
        "add_audio_track",
        ["arrangement"],
        Change,
        "Add an audio track and return its id."
    ),
    tool!(
        "add_group_track",
        ["arrangement"],
        Change,
        "Add a group track and return its id."
    ),
    tool!(
        "add_return_track",
        ["mixer"],
        Change,
        "Add a return track and return its id."
    ),
    tool!("rename_track", ["arrangement"], Change, "Change a track's display name.", "trackId":"integer", "name":"string"),
    tool!("move_track", ["arrangement"], Change, "Move a track to a new arrangement index.", "trackId":"integer", "toIndex":"integer"),
    tool!("remove_track", ["arrangement"], Destroy, "Remove a track by id.", "trackId":"integer"),
    tool!("set_track_volume", ["mixer"], Change, "Set linear fader gain from 0 to 1.", "trackId":"integer", "volume":"number"),
    tool!("set_track_pan", ["mixer"], Change, "Set fader pan between -1 and 1.", "trackId":"integer", "pan":"number"),
    tool!("set_track_mute", ["mixer"], Change, "Mute or unmute a track.", "trackId":"integer", "mute":"boolean"),
    tool!("set_track_solo", ["mixer"], Change, "Solo or unsolo a track.", "trackId":"integer", "solo":"boolean"),
    tool!(
        "list_returns",
        ["mixer"],
        Read,
        "List return tracks with their bus indices."
    ),
    tool!("get_send", ["mixer"], Read, "Read a track's send level.", "trackId":"integer", "bus":"integer"),
    tool!("consolidate_clips", ["arrangement"], Change, "Merge MIDI notes or render audio into one new clip per selected track over [startBeat, endBeat). Parts outside the range are kept. Returns the new clip indices.", "trackIds":"track_ids","startBeat":"number","endBeat":"number"),
    tool!("add_midi_clip", ["arrangement"], Change, "Add a MIDI clip and return its index.", "trackId":"integer", "startBeat":"number", "lengthBeats":"number"),
    tool!("get_clip_notes", ["arrangement"], Read, "Read the notes in a MIDI clip.", "trackId":"integer", "clipIndex":"integer"),
    tool!("move_clip", ["arrangement"], Change, "Move a clip to a new start beat.", "trackId":"integer", "clipIndex":"integer", "newStartBeat":"number"),
    tool!("trim_clip", ["arrangement"], Change, "Resize a clip to a new start and length in beats.", "trackId":"integer", "clipIndex":"integer", "newStartBeat":"number", "newLengthBeats":"number"),
    tool!("add_notes", ["arrangement"], Change, "Append notes to a MIDI clip in one undo step.", "trackId":"integer", "clipIndex":"integer", "notes":"notes"),
    tool!("set_clip_notes", ["arrangement"], Destroy, "Replace notes in a MIDI clip in one undo step.", "trackId":"integer", "clipIndex":"integer", "notes":"notes"),
    tool!("clear_notes", ["arrangement"], Destroy, "Remove notes from a MIDI clip.", "trackId":"integer", "clipIndex":"integer"),
    tool!("apply_edits", ["arrangement", "mixer"], Change, "Apply enabled track fader, pan, mute, solo, name, or tempo calls atomically in one undo step.", "edits":"edits"),
    tool!("list_skills", ["skills", "devices", "instruments", "plugins"], Reference, "List active reference skills by kind.", "kind":"string?"),
    tool!("get_skill", ["skills", "devices", "instruments", "plugins"], Reference, "Read a reference skill as data, including its version and origin.", "id":"string", "file":"string?"),
    tool!("search_skills", ["skills", "devices", "instruments", "plugins"], Reference, "Search active reference skills by target, tag or text.",
        "query":"string?", "kind":"string?", "tag":"string?", "deviceKind":"integer?", "pluginId":"string?", "genre":"string?", "limit":"integer?" = 10, "deviceFamily":"string?"),
];

const BATCH_TOOLS: &[&str] = &[
    "set_tempo",
    "rename_track",
    "set_track_volume",
    "set_track_pan",
    "set_track_mute",
    "set_track_solo",
];

/// Whether a tool of this server has the name, in any toolset.
pub fn is_tool_name(name: &str) -> bool {
    TOOLS.iter().any(|tool| tool.name == name)
}

pub(crate) fn catalog(toolsets: &Toolsets) -> impl Iterator<Item = &'static Tool> {
    TOOLS
        .iter()
        .filter(|tool| tool.groups.iter().any(|group| toolsets.includes(group)))
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn number(value: &Value, default: f64) -> f64 {
    value.as_f64().unwrap_or(default)
}

/// The shortest clip that Nota's MIDI tools make (MidiTools.cs:33-63).
const MIN_CLIP_BEATS: f64 = 0.25;

/// Nota's `Math.Max(floor, value)`. A missing value stays invalid.
fn at_least(value: &Value, floor: f64) -> f64 {
    let value = number(value, f64::NAN);
    if value < floor { floor } else { value }
}

pub(crate) fn track_id(args: &Value) -> Result<TrackId, String> {
    serde_json::from_value(args["trackId"].clone())
        .map_err(|_| "trackId must be a positive track id".into())
}

pub(crate) fn integer(args: &Value, key: &str) -> Result<i32, String> {
    args[key]
        .as_i64()
        .and_then(|value| i32::try_from(value).ok())
        .ok_or_else(|| format!("Invalid {key}"))
}

fn optional_integer(args: &Value, key: &str) -> Result<Option<i32>, String> {
    (!args[key].is_null())
        .then(|| integer(args, key))
        .transpose()
}

pub(crate) fn index(args: &Value, key: &str) -> Result<usize, String> {
    args[key]
        .as_u64()
        .and_then(|index| usize::try_from(index).ok())
        .ok_or_else(|| format!("'{key}' must be a nonnegative index"))
}

fn clips(track: &Value) -> impl Iterator<Item = (ClipKind, usize, &Value)> {
    [
        ("midiClips", ClipKind::Midi),
        ("audioClips", ClipKind::Audio),
    ]
    .into_iter()
    .flat_map(|(field, kind)| {
        items(&track[field])
            .iter()
            .enumerate()
            .map(move |(index, clip)| (kind, index, clip))
    })
}

fn track_at<'a>(session: &'a ProjectSession, args: &Value) -> Result<(TrackId, &'a Value), String> {
    let id = track_id(args)?;
    let position = session.track_index(id).ok_or("Unknown track id")?;
    Ok((id, &session.document().manifest()["tracks"][position]))
}

fn clip_at<'a>(track: &'a Value, args: &Value) -> Result<(ClipKind, usize, &'a Value), String> {
    clips(track)
        .nth(index(args, "clipIndex")?)
        .ok_or_else(|| "Unknown clip index".into())
}

pub(crate) fn query(
    name: &str,
    args: &Value,
    session: &ProjectSession,
    state: TransportView,
    loop_record_replace: bool,
    host: &crate::host_request::HostPublications,
) -> Result<Value, String> {
    let manifest = session.document().manifest();
    let prerecorded = &manifest["transport"];
    let bpm = || {
        session
            .playback_tempo()
            .map(|tempo| tempo.clock_bpm(state.position_beats))
            .map_err(|_| "Project tempo map is invalid".to_string())
    };
    match name {
        "list_factory_presets" => Ok(crate::presets::factory_listing()),
        "read_preset_state" => crate::presets::read(args, session),
        "get_project_key" => Ok(json!(session.document().project_key().map(|key| key.short()))),
        "list_drum_kits" => Ok(crate::factory_kit::listing()),
        "get_rhythm" => rhythm::query(args, session, state),
        "get_rhythm_macros" | "get_rhythm_voice_fx" => rhythm::effects::query(name, args, session),
        "get_twin_pattern" => twin::query(args, session),
        "get_transport" => Ok(json!({
            "playing": state.playing, "positionBeats": state.position_beats, "bpm": bpm()?,
            "loopEnabled": prerecorded["loopOn"].as_bool().unwrap_or(false),
            "loopStart": number(&prerecorded["loopStart"], 0.),
            "loopEnd": number(&prerecorded["loopEnd"], 0.),
            "loopRecordReplace": loop_record_replace
        })),
        "get_overview" => {
            let catalog = host.plugin_catalog(session);
            let tempo = session.playback_tempo().ok();
            let mut samples = HashMap::new();
            // TrackLifecycle.cpp:158-188
            let mut audio_beats = |clip: &Value| {
                let tempo = tempo.as_ref()?;
                let placed = |source| {
                    let extent = SessionMedia::arrangement_audio_extent(clip, tempo, source);
                    extent.ok().flatten().map(|beats| beats.end - beats.start)
                };
                placed(None).or_else(|| {
                    let sample = clip["sample"].as_str()?;
                    let source = samples.entry(sample.to_owned()).or_insert_with(|| {
                        ndms_session::sample_extent(session.document(), sample)
                    });
                    placed(Some((*source)?))
                })
            };
            let tracks = items(&manifest["tracks"]).iter().enumerate().map(|(index, track)| {
                let track_clips = clips(track).enumerate().map(|(index, (kind, _, clip))| json!({
                    "index": index,
                    "startBeat": number(&clip["startBeat"], 0.),
                    "lengthBeats": if kind == ClipKind::Midi { clip["lengthBeats"].as_f64() }
                        else { Some(audio_beats(clip).unwrap_or(0.)) },
                    "isMidi": kind == ClipKind::Midi,
                    "name": clip["name"].as_str().unwrap_or_default()
                })).collect::<Vec<_>>();
                let midi_fx = devices(&track["midiEffects"], DeviceKind::Midi, None);
                let audio_fx = devices(&track["devices"], DeviceKind::Audio, catalog);
                let kind = track["type"].as_u64().and_then(|kind| usize::try_from(kind).ok())
                    .and_then(|kind| ["audio", "instrument", "return", "group"].get(kind))
                    .copied().unwrap_or("unknown");
                let group_id = track["groupId"].as_u64().and_then(|index| usize::try_from(index).ok())
                    .and_then(|index| session.track_id(index)).map_or(json!(-1), |id| json!(id));
                json!({
                    "id": session.track_id(index), "name": track["name"].as_str().unwrap_or_default(), "type": kind,
                    "colorIndex": track["colorIndex"].as_i64().unwrap_or(-1),
                    "muted": track["mute"].as_bool().unwrap_or(false), "soloed": track["solo"].as_bool().unwrap_or(false),
                    "volume": number(&track["volume"], 1.), "pan": number(&track["pan"], 0.),
                    "instrumentKind": track["instrument"]["kind"].as_i64().unwrap_or(-1),
                    "instrumentOff": track["instrument"]["bypassed"].as_bool().unwrap_or(false),
                    "groupId": group_id, "clips": track_clips, "midiFx": midi_fx, "devices": audio_fx
                })
            }).collect::<Vec<_>>();
            Ok(json!({
                "bpm": bpm()?, "playing": state.playing, "positionBeats": state.position_beats, "tracks": tracks,
                "masterTrackId": 0, "tempoAutomated": session.tempo_automated()
            }))
        }
        "get_send" => {
            // An unknown track or bus sends nothing (TrackLifecycle.cpp trackSend).
            let track = session.track_index(track_id(args)?);
            let bus = args["bus"].as_u64().and_then(|bus| usize::try_from(bus).ok());
            Ok(json!(track.zip(bus).map_or(0., |(track, bus)| {
                number(&manifest["tracks"][track]["sends"][bus], 0.)
            })))
        }
        "list_returns" => Ok(json!(
            items(&manifest["tracks"])
                .iter()
                .enumerate()
                .filter(|(_, track)| track["type"] == 2)
                .map(|(index, track)| json!({
                    "id": session.track_id(index), "name": track["name"].as_str().unwrap_or_default(),
                    "bus": track["returnIndex"].as_i64().unwrap_or(-1)
                }))
                .collect::<Vec<_>>()
        )),
        "get_clip_notes" => {
            let (_, track) = track_at(session, args)?;
            let (kind, _, clip) = clip_at(track, args)?;
            if kind != ClipKind::Midi {
                return Err("Clip does not contain MIDI notes".into());
            }
            Ok(note_rows(items(&clip["notes"])))
        }
        "list_automation" | "get_automation_points" => automation::query(name, args, session),
        "get_clip_controllers" | "get_session_notes" | "list_sections" | "get_piano_fold" | "get_group_link" |
        "get_track_monitor" | "get_input_channels" | "get_record_input" => arrangement::query(name, args, session),
        _ => device::query(name, args, session, state, host),
    }
}

fn devices(
    chain: &Value,
    family: DeviceKind,
    catalog: Option<&crate::plugin_tools::PluginPublication>,
) -> Vec<Value> {
    let kind = if family == DeviceKind::Audio {
        "builtinKind"
    } else {
        "kind"
    };
    items(chain)
        .iter()
        .enumerate()
        .map(|(index, device)| {
            let code = device[kind]
                .as_i64()
                .and_then(|code| i32::try_from(code).ok())
                .unwrap_or(-1);
            let name = device["name"]
                .as_str()
                .filter(|name| !name.is_empty())
                .or_else(|| {
                    device["pluginName"]
                        .as_str()
                        .filter(|name| code == -1 && !name.is_empty())
                })
                .or_else(|| {
                    let catalog = catalog.filter(|_| family == DeviceKind::Audio && code == -1)?;
                    let plugin = device["pluginId"].as_str()?.parse().ok()?;
                    Some(catalog.entry_for(plugin, false)?.name())
                })
                .or_else(|| device::name_for(family, code))
                .unwrap_or_default();
            let mut result = json!({
                "index": index, "name": name,
                "bypassed": device["bypassed"].as_bool().unwrap_or(false)
            });
            result[kind] = json!(code);
            result
        })
        .collect()
}

pub(crate) fn edit(
    name: &str,
    args: &Value,
    session: &mut ProjectSession,
    expected: Stamp,
    toolsets: Toolsets,
    sample_rate: u32,
    playhead: f64,
) -> Result<Value, String> {
    let apply = |session: &mut ProjectSession, commands: &[Command]| {
        session.apply(expected, commands).map_err(session_error)
    };
    if let Some(value) = rack::without_target(name, args, session)? {
        let current = session.stamp();
        return if current == expected {
            Ok(value)
        } else {
            Err(session_error(SessionError::Stale { expected, current }))
        };
    }
    match name {
        "set_mosaic_group" | "set_mosaic_zone" => kit_tools::edit(name, args, session, expected),
        "select_rhythm_bank"
        | "select_rhythm_voice"
        | "clear_rhythm_bank"
        | "copy_rhythm_bank"
        | "clear_rhythm_voice"
        | "set_rhythm_step"
        | "set_rhythm_row"
        | "set_rhythm_pattern"
        | "set_rhythm_voice"
        | "set_rhythm_perform"
        | "set_rhythm_voice_source" => rhythm::edit(name, args, session, expected),
        "add_rhythm_voice_fx" | "remove_rhythm_voice_fx" | "set_rhythm_voice_fx" => {
            rhythm::effects::edit(name, args, session, expected)
        }
        "set_rhythm_macro" | "map_rhythm_macro" | "unmap_rhythm_macro" => {
            rhythm::effects::edit_macro(name, args, session, expected)
        }
        "set_twin_pattern"
        | "twin_pattern_to_clip"
        | "set_twin_morph_side"
        | "copy_twin_side"
        | "copy_twin_part"
        | "set_twin_route" => twin::edit(name, args, session, expected),
        "set_sampler_root" | "set_grain_root" => {
            let (track, _) = track_at(session, args)?;
            let root = args["rootNote"]
                .as_i64()
                .and_then(|value| u8::try_from(value).ok())
                .filter(|value| *value <= 127)
                .ok_or("rootNote must be a MIDI note (0..127)")?;
            let kind = if name == "set_sampler_root" {
                ndms_session::SampleInstrumentKind::Sampler
            } else {
                ndms_session::SampleInstrumentKind::Grain
            };
            apply(session, &[Command::SetSampleRoot { track, kind, root }])?;
            Ok(json!(true))
        }
        "undo" | "redo" => {
            let result = if name == "undo" {
                session.undo(expected)
            } else {
                session.redo(expected)
            };
            match result {
                Ok(_) => Ok(json!(true)),
                Err(SessionError::NoUndo | SessionError::NoRedo) => Ok(json!(false)),
                Err(error) => Err(session_error(error)),
            }
        }
        "add_audio_track" | "add_group_track" | "add_return_track" => {
            let tracks = items(&session.document().manifest()["tracks"]);
            let returns = tracks.iter().filter(|track| track["type"] == 2).count();
            if name == "add_return_track" && returns >= 4 {
                return Ok(json!(0));
            }
            let position = tracks.len();
            let command = assistant::creation(name, args, session)?;
            apply(session, &[command])?;
            Ok(json!(session.track_id(position)))
        }
        "add_instrument_track" => {
            // Any other kind adds a Volt (InstrumentTools.cs:59-63).
            const VOLT: u64 = 6;
            let kind = args["kind"].as_u64().filter(|kind| *kind <= 19);
            let args = json!({"kind": kind.unwrap_or(VOLT)});
            let command = assistant::creation(name, &args, session)?;
            let position = items(&session.document().manifest()["tracks"]).len();
            apply(session, &[command])?;
            Ok(json!(session.track_id(position)))
        }
        "group_tracks" => {
            let tracks: Vec<TrackId> = serde_json::from_value(args["trackIds"].clone())
                .map_err(|_| "Invalid track ids")?;
            if tracks.contains(&TrackId::MASTER) {
                return Err("Invalid track ids".into());
            }
            let Some(tracks) = track_edits::group_members(session, &tracks) else {
                return Ok(json!(-1));
            };
            let reservation = session.reserve_track();
            let group = reservation.id();
            apply(
                session,
                &[
                    Command::GroupReservedTracks {
                        reservation,
                        tracks,
                    },
                    Command::ResetTrackName { track: group },
                ],
            )?;
            Ok(json!(group))
        }
        "add_midi_clip" => {
            let (_, value) = track_at(session, args)?;
            let index = items(&value["midiClips"]).len();
            let command = assistant::creation(name, args, session)?;
            apply(session, &[command])?;
            Ok(json!(index))
        }
        "move_clip" => {
            apply(
                session,
                &[Command::MoveArrangementClip {
                    track: track_id(args)?,
                    index: index(args, "clipIndex")?,
                    start_beat: number(&args["newStartBeat"], f64::NAN),
                }],
            )?;
            Ok(Value::Null)
        }
        "trim_clip" => {
            apply(
                session,
                &[Command::SetArrangementClipPlacement {
                    track: track_id(args)?,
                    index: index(args, "clipIndex")?,
                    start_beat: at_least(&args["newStartBeat"], 0.),
                    length_beats: at_least(&args["newLengthBeats"], MIN_CLIP_BEATS),
                }],
            )?;
            Ok(Value::Null)
        }
        "remove_track" => {
            let track = track_id(args)?;
            if session.track_index(track).is_none() {
                return Ok(json!(false));
            }
            apply(session, &[Command::DeleteTrack { track }])?;
            Ok(json!(true))
        }
        "rename_track" | "set_track_volume" | "set_track_pan" | "set_track_mute"
        | "set_track_solo" | "set_track_arm" | "set_track_monitor" | "set_send" | "move_track"
        | "set_track_group" => track_edits::edit(name, args, session, expected),
        "add_notes" => {
            let command = assistant::creation(name, args, session)?;
            apply(session, &[command])?;
            Ok(Value::Null)
        }
        "set_clip_notes" | "clear_notes" => {
            let (track, value) = track_at(session, args)?;
            let (kind, index, _) = clip_at(value, args)?;
            if kind != ClipKind::Midi {
                return Err("Clip does not contain MIDI notes".into());
            }
            let notes = if name == "clear_notes" {
                Vec::new()
            } else {
                parse_notes(&args["notes"]).map_err(
                    |_| "Invalid note fields (pitch, start, length, velocity, articulation)",
                )?
            };
            apply(
                session,
                &[Command::ReplaceMidiNotes {
                    track,
                    index,
                    notes,
                }],
            )?;
            Ok(Value::Null)
        }
        "add_automation_lane" | "remove_automation_lane" => {
            automation::edit(name, args, session, expected)
        }
        "set_sections"
        | "set_time_signature"
        | "set_loop"
        | "set_metronome"
        | "set_master_volume"
        | "set_master_pan"
        | "set_track_color"
        | "set_group_link"
        | "set_piano_fold"
        | "move_section"
        | "duplicate_section_with_content"
        | "delete_section_with_content" => project_settings::edit(name, args, session, expected),
        "add_session_midi_clip"
        | "clear_session_slot"
        | "copy_session_slot"
        | "set_session_notes"
        | "set_session_slot_length"
        | "arrangement_clip_to_session"
        | "session_slot_to_arrangement"
        | "set_launch_quant"
        | "set_session_follow"
        | "set_session_record_length"
        | "set_session_slot_take_length"
        | "set_session_slot_landing_rule"
        | "insert_scene"
        | "duplicate_scene"
        | "move_scene"
        | "delete_scene"
        | "set_scene"
        | "set_session_clip"
        | "set_session_slot_stop_button" => launcher::edit(name, args, session, expected, playhead),
        "set_clip_controller"
        | "set_record_input"
        | "set_input_channels"
        | "set_track_input"
        | "ungroup"
        | "consolidate_clips" => arrangement::edit(name, args, session, expected, sample_rate),
        "set_effect_rack_chain_instrument" => {
            device_ops::set_effect_rack_chain_instrument(args, session, expected)
        }
        "set_effect_rack_mode"
        | "set_effect_rack_drywet"
        | "set_effect_rack_volume"
        | "set_effect_rack_chain_select"
        | "add_effect_rack_chain"
        | "remove_effect_rack_chain"
        | "set_effect_rack_chain_mix"
        | "set_effect_rack_macro"
        | "add_effect_rack_mapping"
        | "remove_effect_rack_mapping"
        | "add_midi_rack_chain"
        | "remove_midi_rack_chain"
        | "set_midi_rack_chain_name"
        | "set_midi_rack_chain_mix"
        | "set_midi_rack_chain_zone"
        | "set_midi_rack_mode"
        | "set_midi_rack_selector"
        | "set_midi_rack_output"
        | "set_midi_rack_macro"
        | "add_midi_rack_mapping"
        | "remove_midi_rack_mapping"
        | "set_midi_rack_mapping"
        | "add_rack_chain"
        | "remove_rack_chain"
        | "set_chain_name"
        | "set_chain_instrument"
        | "set_chain_trigger_note"
        | "set_chain_mix"
        | "set_chain_zone"
        | "set_macro"
        | "set_macro_name"
        | "set_macro_curve"
        | "set_mapping_range"
        | "add_macro_mapping"
        | "remove_macro_mapping"
        | "set_rack_volume"
        | "add_midi_rack_chain_device"
        | "remove_midi_rack_chain_device"
        | "set_midi_rack_chain_bypass"
        | "add_rack_chain_midi_fx"
        | "remove_rack_chain_midi_fx"
        | "set_rack_chain_midi_fx_bypass"
        | "set_pad_choke"
        | "set_pad_tune"
        | "set_pad_decay"
        | "set_kit_swing"
        | "set_kit_humanize"
        | "set_rack_mono"
        | "set_rack_glide"
        | "duplicate_effect_rack_chain"
        | "duplicate_midi_rack_chain"
        | "duplicate_rack_chain"
        | "move_midi_rack_chain_device"
        | "move_rack_chain_midi_fx" => rack::edit(name, args, session, expected),
        "add_device"
        | "remove_device"
        | "move_device"
        | "set_device_bypass"
        | "add_midi_fx"
        | "remove_midi_fx"
        | "set_midi_fx_bypass"
        | "set_track_instrument"
        | "set_device_sidechain"
        | "set_instrument_sidechain" => device::edit(name, args, session, expected),
        "set_project_key" => {
            apply(session, &[project_key(args)?])?;
            Ok(json!(
                session.document().project_key().map(|key| key.short())
            ))
        }
        "apply_edits" => {
            let edits = items(&args["edits"]);
            if edits.is_empty() {
                return Err("Provide at least one edit".into());
            }
            let mut commands = Vec::with_capacity(edits.len());
            for item in edits {
                let mut item: EditInput =
                    serde_json::from_value(item.clone()).map_err(|_| "Invalid edit entry")?;
                let tool = catalog(&toolsets)
                    .find(|tool| tool.name == item.name && BATCH_TOOLS.contains(&tool.name))
                    .ok_or("Edit is disabled or unsupported in a batch")?;
                tool.bind(&mut item.arguments)?;
                commands.push(project_command(tool.name, &item.arguments)?);
            }
            session
                .apply_with_manual_tempo(expected, &commands)
                .map_err(session_error)?;
            Ok(Value::Null)
        }
        _ => {
            apply(session, &[project_command(name, args)?])?;
            Ok(Value::Null)
        }
    }
}

fn project_key(args: &Value) -> Result<Command, String> {
    let key = args["key"]
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| {
            ndms_project::ProjectKey::parse(value)
                .ok_or("Invalid musical key. Try Am, C or F# minor.")
        })
        .transpose()?;
    Ok(Command::SetProjectKey { key })
}

/// The edit of the project's clock or click that a tool makes, if it makes one from `args`.
pub(crate) fn clock_command(name: &str, args: &Value) -> Option<Command> {
    match name {
        "set_tempo" => project_command(name, args).ok(),
        "set_time_signature" | "set_loop" | "set_metronome" => {
            project_settings::command(name, args).ok()
        }
        _ => None,
    }
}

/// The tempo that `set_tempo` asks for (TransportTools.cs:49).
pub(crate) fn tempo(args: &Value) -> f64 {
    number(&args["bpm"], f64::NAN).clamp(20.0, 300.0)
}

/// Take the tempo over by hand.
pub(crate) fn set_tempo(session: &mut ProjectSession, bpm: f64) -> Result<(), String> {
    let commands = [Command::SetTempo { bpm }];
    session
        .apply_with_manual_tempo(session.stamp(), &commands)
        .map(|_| ())
        .map_err(session_error)
}

fn project_command(name: &str, args: &Value) -> Result<Command, String> {
    if name == "set_tempo" {
        return Ok(Command::SetTempo { bpm: tempo(args) });
    }
    let track = track_id(args)?;
    match name {
        "set_track_monitor" => Ok(Command::SetInputMonitor {
            track: track_id(args)?,
            value: args["on"].as_bool().ok_or("Invalid monitor flag")?,
        }),
        "set_track_arm" => Ok(Command::SetArmed {
            track,
            value: args["armed"] == true,
        }),
        "rename_track" => {
            let name = args["name"].as_str().unwrap_or_default();
            // An empty name brings back the one the window derives (TrackNames.cs:14-28).
            Ok(if name.trim().is_empty() {
                Command::ResetTrackName { track }
            } else {
                Command::RenameTrack {
                    track,
                    name: name.into(),
                }
            })
        }
        "set_track_volume" => {
            let value = number(&args["volume"], f64::NAN);
            if !(0.0..=1.0).contains(&value) {
                return Err("volume must be between 0 and 1".into());
            }
            Ok(Command::SetVolume { track, value })
        }
        "set_track_pan" => Ok(Command::SetPan {
            track,
            value: number(&args["pan"], f64::NAN),
        }),
        "set_track_mute" => Ok(Command::SetMute {
            track,
            value: args["mute"].as_bool().unwrap_or(false),
        }),
        "set_send" => {
            let bus = u8::try_from(index(args, "returnBus")?).map_err(|_| "Unknown return bus")?;
            let value = args["level"]
                .as_f64()
                .ok_or("Invalid send level")?
                .clamp(0., 1.);
            Ok(Command::SetSend { track, bus, value })
        }
        "set_track_solo" => Ok(Command::SetSolo {
            track,
            value: args["solo"].as_bool().unwrap_or(false),
        }),
        _ => Err("Unsupported edit".into()),
    }
}

fn note_rows(notes: &[Value]) -> Value {
    Value::Array(
        notes
            .iter()
            .map(|note| {
                json!({
                    "pitch":note["pitch"].as_u64().unwrap_or(0),
                    "start":number(&note["start"],0.),
                    "length":note["length"],
                    "velocity":number(&note["velocity"],1.),
                    "articulation":note["articulation"].as_u64().unwrap_or(0)
                })
            })
            .collect(),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoteInput {
    pitch: u8,
    start: f64,
    length: f64,
    velocity: f64,
    #[serde(default)]
    articulation: u32,
}

fn parse_notes(value: &Value) -> serde_json::Result<Vec<SessionNote>> {
    let notes = Vec::<NoteInput>::deserialize(value)?;
    Ok(notes
        .into_iter()
        .map(|note| SessionNote {
            pitch: note.pitch,
            start: note.start,
            length: note.length,
            velocity: note.velocity,
            articulation: note.articulation,
        })
        .collect())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EditInput {
    name: String,
    arguments: Value,
}

pub(crate) fn session_error(error: SessionError) -> String {
    match error {
        SessionError::Project(_) => "Project validation rejected the edit".into(),
        _ => error.to_string(),
    }
}

pub(crate) fn resource_templates() -> Value {
    json!({"resourceTemplates": [
        {"uriTemplate": "nota://skills/{id}", "name": "skill", "mimeType": "text/markdown"},
        {"uriTemplate": "nota://skills/{id}/{file}", "name": "skill_file", "mimeType": "text/markdown"}
    ]})
}

pub(crate) fn reference(
    name: &str,
    args: &Value,
    library: &skills::SkillLibrary,
) -> Result<Value, String> {
    if name == "get_theme_catalogue" {
        return Ok(crate::theme_validation::catalogue().clone());
    }
    if name == "validate_theme" {
        return crate::theme_validation::query(args["theme"].as_str().unwrap_or_default());
    }
    if name == "list_dsp_library" {
        return Ok(json!(ndms_custom::intrinsics::all().iter().filter(|intrinsic| intrinsic.is_supported()).map(|intrinsic| {
            let args = intrinsic.args.iter().map(|arg| match arg.default {
                Some(default) => format!("{}={default}",arg.name),
                None => arg.name.to_owned(),
            }).collect::<Vec<_>>();
            json!({"name":intrinsic.name,"family":intrinsic.family,"args":args,"outputs":intrinsic.outputs,"description":intrinsic.description})
        }).collect::<Vec<_>>()));
    }
    if name == "list_patch_blocks" {
        let kind = args
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("audioEffect");
        return ndms_session::device_patch::list(kind);
    }
    if name == "check_dsp" {
        let source = args["source"].as_str().unwrap_or_default();
        if source.len() > 64 * 1024 {
            return Err("DSP source must be at most 64 KiB".into());
        }
        return Ok(match ndms_session::device_patch::compile(source, &[]) {
            Ok(_) => json!([]),
            Err(error) => json!([error.to_string()]),
        });
    }
    if name == "search_manual" {
        let limit = args
            .get("limit")
            .filter(|value| !value.is_null())
            .map_or(Ok(8), |_| index(args, "limit"))?;
        let hits = ndms_assistant::search_manual(
            args["query"].as_str().unwrap_or_default(),
            limit,
            &ndms_assistant::Cancellation::default(),
        )
        .map_err(|error| error.to_string())?;
        return serde_json::to_value(hits).map_err(|error| error.to_string());
    }
    library.query(name, args)
}

#[cfg(test)]
mod binding_tests {
    use super::*;

    #[test]
    fn omitted_and_nullable_arguments_follow_the_advertised_defaults() {
        let all = Toolsets::default();
        let tool = catalog(&all)
            .find(|tool| tool.name == "create_multisample")
            .unwrap();
        let schema = tool.definition(&all);
        let properties = &schema["inputSchema"]["properties"];
        assert_eq!(
            properties["dryRun"],
            json!({"type":"boolean","default":true})
        );
        assert_eq!(
            properties["instrument"],
            json!({"type":["string","null"],"default":null})
        );
        let mut args = json!({"folder":"Synthetic", "instrument":null});
        tool.bind(&mut args).unwrap();
        assert_eq!(
            args,
            json!({"folder":"Synthetic","dryRun":true,"trackId":-1,"savePresets":false,"edgeStretch":12})
        );
        args["dryRun"] = json!(false);
        tool.bind(&mut args).unwrap();
        assert_eq!(args["dryRun"], false);
        for mut bad in [
            json!({"folder":"Synthetic", "dryRun":null}),
            json!({"folder":"Synthetic", "dryrun":false}),
            json!({"dryRun":false}),
        ] {
            assert!(tool.bind(&mut bad).is_err());
        }
    }

    #[test]
    fn bundled_lookups_respect_scope_and_cannot_dispatch_project_actions() {
        let scoped = Toolsets::parse("core").unwrap();
        assert!(scoped.definition("get_theme_catalogue").is_none());
        assert!(
            scoped
                .bundled_reference("get_theme_catalogue", json!({}))
                .is_err()
        );
        let all = Toolsets::default();
        for tool in ["add_audio_track", "get_transport", "play", "list_downloads"] {
            assert!(all.definition(tool).is_some());
            assert!(all.bundled_reference(tool, json!({})).is_err());
        }
    }

    #[test]
    fn explicit_nullable_project_key_survives_binding() {
        let tool = catalog(&Toolsets::default())
            .find(|tool| tool.name == "set_project_key")
            .unwrap();
        let mut args = json!({"key":null});
        tool.bind(&mut args).unwrap();
        assert_eq!(args, json!({"key":null}));
        assert!(tool.bind(&mut json!({})).is_err());
    }
}

#[cfg(test)]
mod p24_06_handler {
    use super::*;
    use crate::local_catalog::LocalCatalogs;
    use crate::protocol::{Dispatch, dispatch};
    use crate::user_tool::Publications;
    use ndms_project::ProjectDocument;

    fn call(session: &mut ProjectSession, name: &str, args: Value) -> Value {
        let request = json!({
            "jsonrpc":"2.0", "id":1, "method":"tools/call",
            "params":{"name":name,"arguments":args,
                "_meta":{"ndms.dev/expectedStamp":session.stamp()}}
        });
        let catalogs = LocalCatalogs::default();
        let Dispatch::Project(call) = dispatch(
            request.to_string().as_bytes(),
            &Toolsets::parse("all").unwrap(),
            &Publications::default(),
            false,
            &catalogs,
        ) else {
            panic!("Expected project handler for {name}");
        };
        call.run(
            session,
            &mut TransportView::default(),
            None,
            &catalogs,
            48_000,
            |_, _, _| panic!("Unexpected owner command for {name}"),
        )
    }

    fn value(reply: &Value) -> Value {
        assert_eq!(reply["result"]["isError"], false, "{reply}");
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
    }

    fn read(session: &mut ProjectSession, name: &str, args: Value) -> Value {
        value(&call(session, name, args))
    }

    fn project() -> ProjectSession {
        ProjectSession::new(
            ProjectDocument::new()
                .with_manifest(json!({"formatVersion":39,"tracks":[
                    {"type":0,"name":"Original"},{"type":0,"name":"Other"},
                    {"type":2,"name":"Return","returnIndex":0}
                ]}))
                .unwrap(),
        )
    }

    fn overview(session: &mut ProjectSession) -> Value {
        read(session, "get_overview", json!({}))
    }

    fn snapshot(session: &mut ProjectSession) -> (Value, Value) {
        let view = overview(session);
        (session.document().manifest().clone(), view)
    }

    fn history(session: &mut ProjectSession, tool: &str, target: &(Value, Value)) -> bool {
        let moved = read(session, tool, json!({})) == true;
        let actual = snapshot(session);
        moved && &actual == target
    }

    #[test]
    fn owner_handler_compares_group_rejection_and_controls() {
        let mut accepted = [false; 3];
        for (case, accepted) in accepted.iter_mut().enumerate() {
            let mut session = project();
            let original = snapshot(&mut session);
            let track = &original.1["tracks"][0]["id"];
            let master = &original.1["masterTrackId"];
            assert_eq!(master, 0);
            read(
                &mut session,
                "rename_track",
                json!({"trackId":track,"name":"Middle"}),
            );
            let middle = snapshot(&mut session);
            read(
                &mut session,
                "rename_track",
                json!({"trackId":track,"name":"Later"}),
            );
            let later = snapshot(&mut session);
            assert!(history(&mut session, "undo", &middle));
            let stamp = session.stamp();
            let ids = [
                json!([track, master]),
                json!([master, track]),
                json!([master]),
            ];
            let reply = call(&mut session, "group_tracks", json!({"trackIds":ids[case]}));
            let after = snapshot(&mut session);
            let is_error = reply["result"]["isError"] == true;
            let manifest = middle.0 == after.0;
            let reread = middle.1 == after.1;
            let stamp_equal = stamp == session.stamp();
            let undo = history(&mut session, "undo", &original);
            let redo_middle = history(&mut session, "redo", &middle);
            let redo_later = history(&mut session, "redo", &later);
            println!(
                "group {} reply={} manifest_equal={manifest} reread_equal={reread} stamp_equal={stamp_equal} undo_original={undo} redo_middle={redo_middle} redo_later={redo_later}",
                ids[case], reply["result"],
            );
            *accepted =
                is_error && manifest && reread && stamp_equal && undo && redo_middle && redo_later;
        }

        let mut session = project();
        let original = snapshot(&mut session);
        let tracks = &original.1["tracks"];
        let (first, second, ret) = (&tracks[0]["id"], &tracks[1]["id"], &tracks[2]["id"]);
        let master = &original.1["masterTrackId"];
        let missing = 9_999_999_999_999_u64;
        let stamp = session.stamp();
        for ids in [json!([]), json!([missing, ret])] {
            assert_eq!(
                read(&mut session, "group_tracks", json!({"trackIds":ids})),
                -1
            );
            assert_eq!(snapshot(&mut session), original);
            assert_eq!(session.stamp(), stamp);
        }
        let group = read(
            &mut session,
            "group_tracks",
            json!({"trackIds":[missing,first,ret,second,first]}),
        );
        let grouped = snapshot(&mut session);
        let rows = grouped.1["tracks"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        for member in [first, second, ret] {
            let row = rows.iter().find(|row| &row["id"] == member).unwrap();
            assert_eq!(
                row["groupId"],
                if member == ret {
                    json!(-1)
                } else {
                    group.clone()
                }
            );
        }
        assert!(history(&mut session, "undo", &original));
        assert!(history(&mut session, "redo", &grouped));
        println!(
            "group controls: empty/no eligible=-1, two members once, return excluded, one undo and redo"
        );

        let before = read(&mut session, "list_devices", json!({"trackId":master}));
        let stamp = session.stamp();
        for args in [
            json!({"id":"eq/Init"}),
            json!({"id":"eq/Init","targetTrackId":null}),
        ] {
            assert_eq!(
                read(&mut session, "apply_factory_preset", args),
                "Select a track first."
            );
            assert_eq!(snapshot(&mut session), grouped);
            assert_eq!(session.stamp(), stamp);
        }
        let args = json!({"id":"eq/Init","targetTrackId":master});
        assert_eq!(read(&mut session, "apply_factory_preset", args), "");
        let preset = snapshot(&mut session);
        let after = read(&mut session, "list_devices", json!({"trackId":master}));
        assert_eq!(
            before.as_array().unwrap().len() + 1,
            after.as_array().unwrap().len()
        );
        assert!(history(&mut session, "undo", &grouped));
        assert_eq!(
            read(&mut session, "list_devices", json!({"trackId":master})),
            before
        );
        assert!(history(&mut session, "redo", &preset));
        assert_eq!(
            read(&mut session, "list_devices", json!({"trackId":master})),
            after
        );
        println!(
            "master controls: overview 0, omitted/null no change, explicit appends one device with undo and redo"
        );
        assert_eq!(accepted, [true; 3]);
    }
}
