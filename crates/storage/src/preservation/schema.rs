// SPDX-License-Identifier: AGPL-3.0-only
// Copyright (c) 2026 Nota DAW Team and contributors. See AUTHORS and LICENSES/.

#[derive(Clone, Copy)]
pub(super) enum Shape {
    Leaf,
    String,
    Object(&'static str),
    Array(&'static str),
    Opaque,
}

pub(super) fn field(record: &str, key: &str) -> Shape {
    use Shape::*;

    match record {
        "ProjectDocument" => match key {
            "formatVersion" | "app" | "uid" | "tempoClamped" | "sceneCount" => Leaf,
            "transport" => Object("TransportDto"),
            "session" => Object("SessionDto"),
            "tracks" => Array("TrackDto"),
            "midiOutputRoles" => Array("MidiOutputRoleDto"),
            "masterVolumeAutomation" => Array("AutomationPointDto"),
            "master" => Object("MasterDto"),
            "mixer" => Object("MixerDto"),
            "sections" => Array("SectionDto"),
            "scripting" => Object("ScriptingDto"),
            _ => Opaque,
        },
        "MasterDto" => match key {
            "name" | "colorIndex" | "pan" => Leaf,
            "devices" => Array("DeviceDto"),
            "nestedSidechains" => Array("NestedSidechainDto"),
            "automation" => Array("AutomationLaneDto"),
            "modulators" => Array("ModulatorDto"),
            "cvLinks" => Array("CvLinkDto"),
            _ => Opaque,
        },
        "MixerDto" => match key {
            "panLaw" | "panLawLegacy" | "cueVolume" => Leaf,
            _ => Opaque,
        },
        "SectionDto" => match key {
            "start" | "length" | "name" => Leaf,
            _ => Opaque,
        },
        "TransportDto" => match key {
            "bpm" | "masterVolume" | "metronomeOn" | "loopOn" | "loopStart" | "loopEnd"
            | "timeSigNumerator" | "timeSigDenominator" | "key" => Leaf,
            "meterMarkers" => Array("MeterMarkerDto"),
            _ => Opaque,
        },
        "MeterMarkerDto" => match key {
            "bar" | "numerator" | "denominator" | "clickCount" | "clickAccents" | "gridCount"
            | "gridAccents" => Leaf,
            _ => Opaque,
        },
        "TrackDto" => match key {
            "type"
            | "name"
            | "volume"
            | "pan"
            | "mute"
            | "solo"
            | "muteBeforeSolo"
            | "armed"
            | "cue"
            | "returnIndex"
            | "groupId"
            | "mainOutput"
            | "colorIndex"
            | "pianoFold"
            | "editLink"
            | "recordInput"
            | "monitor"
            | "inputChannels"
            | "inputFirst"
            | "inputWidth"
            | "midiFrom"
            | "midiFromTracks"
            | "midiInputUid"
            | "midiInputChannel"
            | "midiInputAllChannels"
            | "midiOffsetMs"
            | "articulationMap"
            | "sends"
            | "sendPre"
            | "sessionNoStop"
            | "liveFreezeSource"
            | "liveFreezeBounce"
            | "liveFreezeEditing"
            | ndms_project::LEGACY_FREEZE_REVISION
            | "frozenState" => Leaf,
            "midiInputs" => Array("MidiInputRouteDto"),
            "instrument" => Object("InstrumentDto"),
            "midiEffects" => Array("MidiDeviceDto"),
            "devices" => Array("DeviceDto"),
            "midiClips" => Array("MidiClipDto"),
            "audioClips" => Array("AudioClipDto"),
            "takes" => Array("AudioTakeDto"),
            "sessionSlots" => Array("SessionSlotDto"),
            "sessionTakeLengths" => Array("SlotTakeLengthDto"),
            "sessionLandingRules" => Array("SlotLandingRuleDto"),
            "automation" => Array("AutomationLaneDto"),
            "modulators" => Array("ModulatorDto"),
            "cvLinks" => Array("CvLinkDto"),
            "nestedSidechains" => Array("NestedSidechainDto"),
            "nestedCcRoutes" => Array("NestedCcRouteDto"),
            _ => Opaque,
        },
        "ModulatorDto" => match key {
            "id" | "kind" | "waveform" | "tempoSync" | "rateHz" | "rateSyncBeats" | "depth"
            | "phase" | "attack" | "release" | "decay" | "sustain" | "inputA" | "inputB"
            | "mathOffset" | "scopeWindowMs" | "scopeSync" | "scopeWindowBeats" | "scopeZoom"
            | "scopeTrigger" | "scopeHeight" => Leaf,
            _ => Opaque,
        },
        "CvLinkDto" => match key {
            "source" | "sourceKind" | "sourceDevice" | "sourceParam" | "targetKind"
            | "targetTrack" | "device" | "param" | "sourceChain" | "sourceSlot" | "targetChain"
            | "targetSlot" | "depth" | "mode" | "base" => Leaf,
            _ => Opaque,
        },
        "NestedSidechainDto" => match key {
            "host" | "chain" | "slot" | "source" | "part" | "tapPre" | "gainDb" | "mix" => Leaf,
            _ => Opaque,
        },
        "NestedCcRouteDto" => match key {
            "host" | "chain" | "index" | "destDevice" | "destChain" | "destSlot" | "param"
            | "depth" => Leaf,
            _ => Opaque,
        },
        "AutomationLaneDto" => match key {
            "target" | "deviceIndex" | "paramIndex" | "pluginParamId" | "chain" | "slot" => Leaf,
            "points" => Array("AutomationPointDto"),
            _ => Opaque,
        },
        "AutomationPointDto" => match key {
            "beat" | "value" | "curve" => Leaf,
            _ => Opaque,
        },
        "ControllerCurveDto" => match key {
            "ctl" | "beats" | "values" | "curves" | "channel" => Leaf,
            _ => Opaque,
        },
        "PresetTagDto" => match key {
            "id" | "name" | "loaded" => Leaf,
            _ => Opaque,
        },
        "MidiInputRouteDto" => match key {
            "uid" | "name" | "channels" => Leaf,
            _ => Opaque,
        },
        "MidiOutputRoleDto" => match key {
            "id" | "name" | "outputUid" | "outputName" => Leaf,
            _ => Opaque,
        },
        "ExternalMidiDto" => match key {
            "outputUid" | "outputName" | "roleId" | "channel" => Leaf,
            _ => Opaque,
        },
        "DeviceDto" | "InstrumentDto" | "MidiDeviceDto" if key == "ndmsGroupedCards" => {
            Object("GroupedCards")
        }
        "GroupedCards" => match key {
            "instrument" => Object("GroupedCard"),
            "devices" | "midiEffects" => Array("GroupedCard"),
            _ => Opaque,
        },
        "GroupedCard" => match key {
            "kind" | "pluginId" | "pluginName" | "folded" | "params" | "bypassed" => Leaf,
            "preset" => Object("PresetTagDto"),
            _ => Opaque,
        },
        "InstrumentDto" => match key {
            "kind" | "pluginId" | "state" | "preview" | "sidechainSource" | "sidechainPart"
            | "folded" | "bypassed" => Leaf,
            "auroraTableSerials" => Leaf,
            "mosaicProgramText" => String,
            "preset" => Object("PresetTagDto"),
            "sampler" => Object("SamplerDto"),
            "voiceSamples" => Array("VoiceSampleDto"),
            "mosaicSamples" => Array("MosaicSampleRef"),
            "rackGrainSamples" => Array("RackGrainSample"),
            "wavetables" => Array("WavetableDto"),
            "externalMidi" => Object("ExternalMidiDto"),
            _ => Opaque,
        },
        "WavetableDto" => match key {
            "osc" | "sample" | "name" | "origin" | "frames" | "useCustom" | "missing"
            | "truncatedLength" | "truncatedFrames" => Leaf,
            _ => Opaque,
        },
        "MosaicSampleRef" => match key {
            "sample" => Leaf,
            _ => Opaque,
        },
        "SamplerDto" | "RackGrainSample" if key == "ndmsPreparedSample" => Object("PreparedSample"),
        "SamplerDto" | "RackGrainSample" if key == "ndmsGrainSource" => Object("GrainSource"),
        "PreparedSample" => match key {
            "sampleId" | "name" | "channels" | "frames" | "sampleRate" | "digest"
            | "programLoop" => Leaf,
            _ => Opaque,
        },
        "GrainSource" => match key {
            "id" | "sampleId" => Leaf,
            _ => Opaque,
        },
        "RackGrainSample" => match key {
            "deviceIndex" | "chain" | "sample" | "rootNote" | "loop" | "name" => Leaf,
            _ => Opaque,
        },
        "VoiceSampleDto" => match key {
            "voice" | "sample" | "name" | "source" | "synth" => Leaf,
            _ => Opaque,
        },
        "SamplerDto" => match key {
            "sample" | "rootNote" | "loop" | "name" | "params" => Leaf,
            _ => Opaque,
        },
        "AudioLoopTimingDto" => match key {
            "offset" | "duration" | "fades" => Leaf,
            _ => Opaque,
        },
        "AudioClipDto" => match key {
            "clipSourceId" | "sample" | "name" | "active" | "startBeat" | "sourceOffsetFrames"
            | "lengthFrames" | "gain" | "pitchSemitones" | "warpEnabled" | "warpMode"
            | "warpBeats" | "warpPlayStart" | "warpPlayEnd" | "reversed" | "takeId"
            | "joinedEdges" | "source" | "warpMarkedRegion" => Leaf,
            "loopTiming" => Object("AudioLoopTimingDto"),
            "loop" => Object("ArrangementClipLoopDto"),
            "warpMarkers" => Array("WarpMarkerDto"),
            "warpSourceWindow" => Object("WarpSourceWindow"),
            "volumeEnvelope" => Array("AutomationPointDto"),
            "panEnvelope" => Array("AutomationPointDto"),
            "retainedTiming" => Object("RetainedAudioTimingDto"),
            "adsr" => Object("ClipAdsrDto"),
            _ => Opaque,
        },
        "RetainedAudioTimingDto" => match key {
            "originalStartBeat" | "flatBpm" | "startSeconds" | "endSeconds" => Leaf,
            "tempoPoints" => Array("AutomationPointDto"),
            _ => Opaque,
        },
        "AudioTakeDto" => match key {
            "id" | "number" | "group" | "sample" | "source" | "originBeat"
            | "sourceOffsetFrames" | "lengthFrames" => Leaf,
            _ => Opaque,
        },
        "ClipAdsrDto" => match key {
            "attack" | "decay" | "sustain" | "release" | "attackCurve" | "decayCurve"
            | "releaseCurve" => Leaf,
            _ => Opaque,
        },
        "WarpSourceWindow" => match key {
            "playStart" | "playEnd" | "startBeat" => Leaf,
            _ => Opaque,
        },
        "WarpMarkerDto" => match key {
            "src" | "beat" => Leaf,
            _ => Opaque,
        },
        "MidiDeviceDto" => match key {
            "kind" | "bypassed" | "folded" | "params" | "ccDestDevice" | "ccDestParam"
            | "ccDestChain" | "ccDestSlot" | "ccDepth" | "state" => Leaf,
            "preset" => Object("PresetTagDto"),
            _ => Opaque,
        },
        "DeviceDto" => match key {
            "builtinKind" | "bypassed" | "folded" | "params" | "pluginId" | "state" | "preview"
            | "sidechainSource" | "sidechainPart" | "sidechainGain" | "sidechainMix"
            | "sidechainTapPre" => Leaf,
            "preset" => Object("PresetTagDto"),
            _ => Opaque,
        },
        "ArrangementClipLoopDto" => match key {
            "begin" | "end" | "offset" | "duration" => Leaf,
            _ => Opaque,
        },
        "MidiClipDto" => match key {
            "clipSourceId" | "name" | "active" | "startBeat" | "lengthBeats" => Leaf,
            "loop" => Object("ArrangementClipLoopDto"),
            "notes" => Array("NoteDto"),
            "velocityEnvelope" => Array("AutomationPointDto"),
            "volumeEnvelope" => Array("AutomationPointDto"),
            "controllers" => Array("ControllerCurveDto"),
            "events" => Array("MidiEvent"),
            _ => Opaque,
        },
        "SessionDto" => match key {
            "launchQuant" | "follow" | "recordLength" => Leaf,
            "scenes" => Array("SceneDto"),
            _ => Opaque,
        },
        "SceneDto" => match key {
            "index" | "name" | "color" | "tempo" | "sigNum" | "sigDen" | "follow"
            | "followBeats" => Leaf,
            _ => Opaque,
        },
        "SlotTakeLengthDto" => match key {
            "scene" | "mode" | "bars" | "beats" => Leaf,
            _ => Opaque,
        },
        "SlotLandingRuleDto" => match key {
            "scene" | "action" | "targetScene" | "quantBeats" => Leaf,
            _ => Opaque,
        },
        "SessionSlotDto" => match key {
            "scene" | "lengthBeats" | "name" | "color" | "launchMode" | "quant" | "legato"
            | "loop" | "velocityAmount" | "followA" | "followB" | "chanceA" | "chanceB"
            | "followBeats" | "jumpScene" | "followBypass" => Leaf,
            "notes" => Array("NoteDto"),
            "controllers" => Array("ControllerCurveDto"),
            "events" => Array("MidiEvent"),
            "audio" => Object("AudioClipDto"),
            _ => Opaque,
        },
        // NDMS records these fields in the v39 extension data and reads them during playback.
        "MidiEvent" => match key {
            "beat" | "channel" | "controller" | "value" | "program" | "pitch" | "pressure"
            | "channelPressure" | "pitchBend" => Leaf,
            _ => Opaque,
        },
        "NoteDto" => match key {
            "pitch" | "start" | "length" | "velocity" | "articulation" | "muted" | "channel"
            | "releaseVelocity" => Leaf,
            "mpe" => Object("NoteMpeDto"),
            _ => Opaque,
        },
        "NoteMpeDto" => match key {
            "bend" | "pressure" | "slide" | "bendRoute" | "liltVibrato" | "liltExpression"
            | "liltRelease" | "liltDrift" | "liltSettings" => Leaf,
            _ => Opaque,
        },
        "ScriptingDto" => match key {
            "items" => Array("ScriptItemDto"),
            "devices" => Array("CustomDeviceSourceDto"),
            "samples" => Array("CustomDeviceSourceDto"),
            _ => Opaque,
        },
        "CustomDeviceSourceDto" => match key {
            "fingerprint" | "file" => Leaf,
            _ => Opaque,
        },
        "ScriptItemDto" => match key {
            "id" | "kind" | "name" | "file" | "fingerprint" | "version" | "enabled" | "author"
            | "description" => Leaf,
            "draft" => Object("ScriptDraftDto"),
            _ => Opaque,
        },
        "ScriptDraftDto" => match key {
            "source" | "by" | "request" | "ndmsNew" => Leaf,
            _ => Opaque,
        },
        _ => Opaque,
    }
}
