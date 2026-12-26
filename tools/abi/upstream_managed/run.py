#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Run allowlisted methods from the pinned Nota C# source against both engines."""

import argparse
from collections import Counter
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tarfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
import contract  # noqa: E402
import smoke  # noqa: E402

TESTS = "tests/Nota.SmokeTest/"
HISTORY_GRAPH = "src/managed/Nota.Presentation/ViewModels/HistoryGraph.cs"
LIBRARY = "libnota_engine.dylib"
DEPENDENCIES = (
    "Nota.Engine.dll",
    "Nota.Application.dll",
    "Nota.Infrastructure.dll",
    "Microsoft.ML.OnnxRuntime.dll",
    "System.Numerics.Tensors.dll",
)
SUITES = {
    "save": (
        "BundleContentTests.Run",
        "LoopPersistenceTests.Run",
        "ProjectTemplateTests.Run",
    ),
    "history": (
        "HistoryTests.Run",
        "HistoryTests.RunGraph",
        "HistoryTests.RunSummary",
        "HistoryTests.RunCleanup",
        "DeviceRemoveUndoTests.Run",
        "MixUndoTests.NotEdits",
        "MixUndoTests.OneHistory",
        "MixUndoTests.Gestures",
        "ParamSectionUndoTests.Gestures",
        "ParamSectionUndoTests.Touches",
        "ParamSectionUndoTests.OneHistory",
        "ParamSectionUndoTests.NotEdits",
        "ParamSectionUndoTests.Sections",
        "ParamSectionUndoTests.SectionFiles",
    ),
    "tempo": (
        "TempoMapTests.Run",
        "TempoMigrationTests.Run",
        "TempoMapCorrectnessTests.Run",
        "TempoMapRenderingTests.Run",
        "TempoMapMoveTests.Run",
        "TempoMapCopyTakeTests.Run",
        "TempoBlockAutomationTests.Run",
        "TempoAudioTimeTests.Run",
        "TempoMappingTests.Run",
        "TapTempoTests.Run",
        "TempoHandOverrideTests.RunSwapTogether",
    ),
    "recording": (
        "TrackInputRecordTests.Run",
        "LoopRecordModeTests.Run",
        "TakeLaneTests.Run",
        "SlotTakeLengthTests.Run",
        "TakeLandedFollowTests.Run",
        "RetryTakeTests.Run",
        "MultiInputSessionTests.Run",
        "LiveRecordTests.Snapshot",
        "LiveRecordTests.Release",
        "LiveRecordTests.CountIn",
        "LiveRecordTests.HeldAcrossRecord",
        "LiveRecordTests.Routed",
        "LiveRecordTests.SessionSlot",
        "LiveRecordTests.RoutedHeldAcrossRecord",
        "LiveRecordTests.SessionCountIn",
    ),
}
EXTENDED_SUITES = {
    "routing": (
        "CvRoutingTests.Run",
        "SidechainRoutingTests.Run",
        "TimelineIndexAndRoutingTests.Run",
        "GlobalRoutingTests.StructuralRouting",
        "GlobalRoutingTests.FeedbackHistory",
        "GlobalRoutingTests.SendConnections",
        "GlobalRoutingTests.Persistence",
        "RoutingFreezeTests.Run",
        "MainRoutingHybridTests.Run",
        "MainRoutingParallelTests.Run",
    ),
    "device_editing": ("DeviceCopyTests.Run", "DeviceGroupTests.Run"),
    "racks": (
        "RackPresetTests.Run",
        "RackClipboardTests.Run",
        "RackClipboardTests.Review",
        "RackNestingTests.MosaicChain",
        "RackNestingTests.NestedDrumRack",
        "MidiRackTests.Routing",
        "MidiRackTests.NoStuckNotes",
        "MidiRackTests.Persistence",
        "RackMacroUndoTests.OtherRacks",
        "RackMacroUndoTests.RackEdits",
        "RackMacroUndoTests.GroupedEdits",
        "RackRedesignTests.V8Compatibility",
        "RackRedesignTests.MappingRules",
        "RackRedesignTests.KeyParamsTable",
        "RackRedesignTests.MonoGlide",
        "RackRedesignTests.DuplicateChain",
        "RackRedesignTests.CurvesAndRanges",
        "RackRedesignTests.AudioSelect",
        "RackRedesignTests.EditsKeepState",
    ),
    "clip_editing": (
        "EditToolTests.Run",
        "NoteEditingTests.Run",
        "EnvelopeEditingTests.Run",
    ),
}
PROJECT_SUITES = {
    "project_history": (
        "MixUndoTests.Mcp",
        "MixUndoTests.McpTrackOperations",
        "ParamSectionUndoTests.Sources",
        "HistoryTests.RunMcp",
        "ScriptingTests.UndoCancel",
        "ScriptingTests.RunHistorySuspend",
        "LanguageProjectTests.Run",
    ),
    "project_time": (
        "MasterTempoLaneTests.Run",
        "MasterAutomationTests.Run",
        "MeterMapTests.Run",
        "TempoFollowTests.Run",
        "TempoHandOverrideTests.Run",
        "ClipEditorTests.Run",
    ),
    "project_racks": (
        "MidiRackTests.Mcp",
        "RackMacroUndoTests.Take",
        "RackMacroUndoTests.Retry",
        "RackMacroUndoTests.Kit",
        "RackChainMidiTests.ChainMidi",
    ),
    "project_recording": (
        "MultiInputRecordTests.Run",
        "GlobalRoutingTests.AudioRendering",
    ),
    "project_session": (
        "SessionLaunchTests.Run",
        "SessionToArrangementTests.Run",
        "CancelLaunchTests.Run",
        "SessionInputTests.Run",
        "ClipLaunchKeyTests.Run",
    ),
    "project_transport": (
        "TransportDisplayTests.Run",
        "PlayCountInTests.Run",
        "PlayPastLoopTests.Run",
        "LoopSeamTests.Run",
    ),
    "project_midi": (
        "MidiClipLoopTests.Run",
        "MidiClipStretchTests.Run",
        "MpeTests.Run",
        "SustainPedalTests.Run",
        "AutomationOverrideTests.Run",
        "MidiSourceSwitchTests.Run",
        "RemoteTests.Engine",
    ),
    "project_mixing": (
        "MuteSoloTests.Run",
        "PanLawTests.Run",
        "GroupLinkTests.Run",
        "GroupMembershipTests.Run",
        "ReturnAutomationTests.Run",
        "ReturnDeleteTests.Run",
        "TrackMeterAndTelemetryTests.Run",
        "StereoMeasureTests.Run",
        "RenderDagParallelTests.Run",
    ),
    "project_arrangement": (
        "DeviceFoldTests.Run",
        "PadAndWarpTests.Run",
        "WarpSplitTests.Run",
        "SplitFadeTests.Run",
        "RangeClipboardTests.Run",
        "AudioClipStretchTests.Run",
        "AudioTailTests.Run",
        "SectionNamingTests.Run",
        "SectionRearrangeTests.Run",
        "InstrumentBypassTests.Run",
    ),
    "project_modulation": (
        "ArrangementAutomationRenderTests.Run",
        "MasterCvRoutingTests.Run",
        "ModulationPersistenceTests.Run",
        "SendAutomationTests.Run",
        "SidechainPartTests.Run",
        "SidechainSyncTests.Run",
    ),
    "project_editing": (
        "ArrangementMovesTests.Run",
        "ArticulationEngineTests.Run",
        "ArticulationImportTests.Run",
        "BendLaneRangeTests.Run",
        "ControllerStrokeTests.Run",
        "DeviceSelectionTests.Run",
        "FoldTests.Run",
        "GroupTrayTests.Run",
        "MeterTests.Run",
        "MultiClipTests.Run",
        "PatternGridTests.Run",
        "PhraseLinesTests.Run",
        "SnapGridTests.Run",
        "VelocityResetTests.Run",
    ),
    "project_device_state": (
        "ArticulationManagerTests.Run",
        "ClipSourceTests.Run",
        "DisplayTests.Run",
        "ColorTests.Run",
        "SamplerSliceTests.Run",
        "DeviceInterfaceTests.Run",
        "PaletteTests.EngineChecks",
        "AssistantToolTests.DeviceGuideChecks",
        "AssistantToolTests.PendingPluginEdit",
        "AssistantToolTests.PendingStemEdit",
        "PluginPreviewTests.Run",
    ),
    "project_audio_io": (
        "SmartSampleTests.EngineAndIndex",
        "DiskStreamingAndHybridBufferTests.Run",
        "PreviewMasterTests.Run",
        "TrackMonitorTests.Run",
        "TrackSnapshotArenaSimdTests.Run",
        "MonitorInputRateTests.Run",
        "UnicodeSamplePathTests.Run",
        "CueOutputTests.Placement",
        "CueOutputTests.Fallbacks",
        "CueOutputTests.RoutingValidation",
        "CueOutputTests.SetupRules",
        "CueOutputTests.Click",
        "CueOutputTests.SavedCue",
    ),
    "project_effects": (
        "DspSilenceBypassTests.Run",
        "EffectLfoExportTests.Run",
        "EqAnalyzerTests.Run",
        "FilterGlideTests.Run",
        "SilenceGateAndBusMaskTests.Run",
        "UtilityTruePeakTests.Run",
        "VocoderTests.Run",
        "CeilingTruePeakTests.Run",
        "FusionTests.Run",
        "LensSyncTests.Run",
        "ShifterTests.Run",
        "DspOptimizationTests.Run",
        "EqLabelTests.Run",
    ),
    "project_instruments": (
        "InstrumentChainTests.Run",
        "KeysTests.Run",
        "MosaicTests.Run",
        "SoundFontMosaicTests.Run",
        "PresetInitTests.Run",
        "PresetStateTests.Run",
        "RcEnvSustainTests.Run",
        "RhythmBankTests.Run",
        "SynthLfoSyncTests.Run",
        "TwinTests.Run",
        "AuroraNullTests.Run",
        "AuroraTableTests.Run",
        "DeviceXlTests.Run",
    ),
    "project_custom_compilers": (
        "CustomDeviceTests.SelfTests",
        "CustomDeviceTests.Golden",
        "CustomDeviceTests.Compiler",
        "CustomMidiDeviceTests.Compiler",
        "CustomInstrumentTests.Compiler",
        "CustomInstrumentTests.NotInRacks",
    ),
    "project_scope": (
        "ScopeViewTests.History",
        "ScopeViewTests.Settings",
        "ScopeViewTests.Trace",
    ),
    "project_milestone_0602": (
        "Milestone0602Tests.EditorKeys",
        "Milestone0602Tests.ChainCompressorKey",
        "Milestone0602Tests.MidiSplitCarries",
        "Milestone0602Tests.MonolithRepeats",
        "Milestone0602Tests.NoHangingNotes",
        "Milestone0602Tests.AudioSplitRebases",
        "Milestone0602Tests.ManyWarpMarkers",
        "Milestone0602Tests.KompaktOpenHat",
        "Milestone0602Tests.UnmutedPadIsQuiet",
    ),
    "project_midi_inputs": (
        "MidiControllerTests.Run",
        "OnScreenControllerTests.Run",
        "MidiFanInTests.ExpressionOwnership",
        "MidiFanInTests.RecordExpressionOwners",
        "MidiFanInTests.Recording",
        "MidiFanInTests.RecordingLifecycle",
        "MidiInputFilterTests.FilterPerTrack",
        "MidiInputFilterTests.InputChangedWhileHeld",
        "MidiInputFilterTests.OtherInputKeepsHeld",
        "MidiInputFilterTests.LinkedGroupRecordsBoth",
        "MidiInputFilterTests.OverdubPerTrack",
        "MidiInputFilterTests.SavedAndDisconnected",
        "MidiInputFilterTests.SessionSlotsTogether",
        "MidiInputFilterTests.SessionSlotsRetry",
        "MidiInputFilterTests.SessionFirstSlotStops",
        "MidiInputFilterTests.PedalSeedsItsOwnTrack",
        "MidiInputFilterTests.SharedPedalRecordsAsHeard",
        "MidiInputFilterTests.RemovedPedalOwnerLeavesTheTake",
        "MidiInputFilterTests.SessionSceneInsertFollows",
        "MidiInputFilterTests.SeventeenthPortNeverShares",
        "MidiInputFilterTests.TwoPortsTheirOwnChannels",
        "MidiInputFilterTests.ChannelSetOnOnePort",
        "MidiInputFilterTests.DisabledPortReleasesOnlyItsNotes",
        "MidiInputFilterTests.RemovedChannelReleasesNoteAndPedal",
        "MidiInputFilterTests.SameKeyFromTwoPorts",
        "MidiInputFilterTests.LegacyPicksAndProjects",
        "MidiInputFilterTests.InputChangeUndoes",
    ),
    "project_midi_outputs": (
        "MidiRoutingTests.ArpSessionClipToChannel5",
        "MidiRoutingTests.LiveInputThroughArp",
        "MidiRoutingTests.EveryRouteChangeReleases",
        "MidiRoutingTests.UnplugAndReturn",
        "MidiRoutingTests.TwoRoutesOneChannel",
        "MidiRoutingTests.MissingOutputSendsNothing",
        "MidiRoutingTests.KeepChannelsIsMpe",
        "MidiRoutingTests.KeepChannelsSharedPitch",
        "MidiRoutingTests.MutedKeySourceSendsNothing",
        "MidiRoutingTests.UnmuteRestoresHeldPedal",
        "MidiRoutingTests.PedalLetGoWhileMutedStaysUp",
        "MidiRoutingTests.SharedPedalStaysDownThroughMute",
        "MidiRoutingTests.RepeatedNoteOnsAllEnd",
        "MidiRoutingTests.NoteHeardOnlyWhileMutedDoesNotHold",
        "MidiRoutingTests.NoteLetGoWhileMutedDoesNotHold",
        "MidiRoutingTests.RemovedInputLiftsEveryPedal",
        "MidiRoutingTests.TwoInputsHoldOnePedal",
        "MidiRoutingTests.EightArpTracksDropNothing",
        "MidiRoutingTests.OutputRoleRebind",
        "MidiFanInTests.RemotePedalOwners",
        "MidiFanInTests.RemoteChannels",
        "MidiFanInTests.RemoteSharedChannelPedal",
        "MidiFanInTests.Session",
        "MidiFanInTests.HybridOwnershipHandback",
        "ExternalMidiReleaseTests.Run",
    ),
    "project_midi_overview": (
        "MidiRoutingTests.MultipleSourceOverview",
        "MidiRoutingTests.RoutesOverview",
    ),
    "project_controllers": (
        "ControllerTests.MackieEndToEnd",
        "ControllerTests.ShippedEndToEnd",
        "ControllerTests.DevicePages",
        "ControllerTests.SurfaceLayer",
        "ControllerTests.FocusStepping",
        "ControllerTests.KnobFocus",
    ),
}
RACK_FIXTURE_FILES = (
    "instrument.bin",
    "instrument.txt",
    "effect.bin",
    "effect.txt",
    "effect.f32",
)
EXTENDED_SUPPORT = {
    "routing": (
        TESTS + "MasterCvRoutingTests.cs",
        TESTS + "ModulationPersistenceTests.cs",
    ),
    "racks": (
        "src/managed/Nota.Presentation/PadLookup.cs",
        "src/managed/Nota.Presentation/Racks/RackKeyParams.cs",
    ),
}
EXTENDED_NOT_RUN = {
    "routing": {
        "GlobalRoutingTests.Run": "aggregator includes external MIDI and audio recording paths outside this audit",
        "GlobalRoutingTests.AudioRendering": "includes the recorder start path, outside this offline slice",
    },
    "racks": {
        "MidiRackTests.Mcp": "requires the unavailable offline MCP dependency",
        "RackMacroUndoTests.Take, Retry and Kit": "recording paths outside this offline slice",
        "RackChainMidiTests.ChainMidi": "includes MCP and cannot be split without changing its test body",
    },
    "clip_editing": {
        "ClipEditorTests.Run": "requires the unbuilt GUI application assembly",
    },
}

NOT_RUN = {
    "MixUndoTests.Mcp and McpTrackOperations": "requires the unavailable offline MCP dependency",
    "ParamSectionUndoTests.Sources": "requires the unavailable offline MCP dependency",
    "MasterTempoLaneTests.Run": "requires the unavailable offline MCP dependency",
    "MasterAutomationTests.Run": "requires the unavailable offline MCP dependency",
    "HistoryTests.RunMcp": "requires the unavailable offline MCP dependency",
    "LiveRecordTests.SessionAudioTake": "starts a capture without a synthetic or internal input route",
    "MultiInputRecordTests.Run": "enumerates installed devices and queries the system default input",
    "MeterMapTests.Run": "full file depends on the unavailable offline Presentation build",
    "TempoFollowTests.Run": "full file depends on the unavailable offline Presentation build",
    "TempoHandOverrideTests.Run": "full file depends on the unavailable offline Presentation build",
    "Nota.SmokeTest.Program": "full entry point includes cases outside the allowlist",
}
PROJECT_NOT_RUN = {
    "CueOutputTests.CueBuses": "enables microphone monitoring before injecting test audio",
    "MidiInputFilterTests.Run": "aggregator repeats the selected input methods",
    "MidiFanInTests.Run": "aggregator repeats selected methods",
    "MidiRoutingTests.Run": "aggregator repeats selected methods, including device inventory queries",
    "RemoteTests.Run": "aggregator starts a network server",
    "RenderPoolTests.Run": "includes host plug-in loading",
    "LiveRecordTests.SessionAudioTake": NOT_RUN["LiveRecordTests.SessionAudioTake"],
    "GlobalRoutingTests.Run": EXTENDED_NOT_RUN["routing"]["GlobalRoutingTests.Run"],
    "Nota.SmokeTest.Program": NOT_RUN["Nota.SmokeTest.Program"],
}


def load_json(path):
    return json.loads(
        path.read_text(encoding="utf-8"), object_pairs_hook=contract.json_object
    )


def isolated_env(root):
    directories = {
        key: root / name
        for key, name in {
            "HOME": "home",
            "DOTNET_CLI_HOME": "dotnet",
            "NUGET_PACKAGES": "packages",
            "TMPDIR": "temp",
            "TMP": "temp",
            "TEMP": "temp",
            "XDG_CACHE_HOME": "cache",
            "XDG_CONFIG_HOME": "config",
            "XDG_DATA_HOME": "data",
        }.items()
    }
    for directory in set(directories.values()):
        directory.mkdir()
    return {key: str(value) for key, value in directories.items()} | {
        "CFFIXED_USER_HOME": str(directories["HOME"]),
        "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
        "DOTNET_CLI_TELEMETRY_OPTOUT": "1",
        "DOTNET_GENERATE_ASPNET_CERTIFICATE": "false",
        "DOTNET_NOLOGO": "1",
        "MSBUILDDISABLENODEREUSE": "1",
    }


def pinned_text(source, path):
    return subprocess.check_output(
        ["git", "-C", source, "show", f"{contract.PIN}:{path}"]
    ).decode("utf-8")


def project_source(name, text):
    for first, last in {
        "GlobalRoutingTests.cs": [
            (
                "    public static IEnumerable<(bool, string)> Run()",
                "    private static IEnumerable<(bool, string)> StructuralRouting()",
            )
        ],
        "MidiRackTests.cs": [
            (
                "    public static IEnumerable<(string title, Func<IEnumerable<(bool ok, string label)>> run)> Sections()",
                "    private sealed class Rig",
            ),
        ],
        "HistoryTests.cs": [
            (
                "    /// <summary>The MCP version tools",
                "    public static IEnumerable<(bool Ok, string Label)> Run()",
            )
        ],
        "McpTestSupport.cs": [
            (
                "internal sealed class SyncDispatch",
                "internal static class PersistenceTestExtensions",
            )
        ],
        "TempoHandOverrideTests.cs": [
            (
                "    public static IEnumerable<(bool, string)> Run()",
                "    // #1450: warped clips stay in sync",
            )
        ],
        "MixUndoTests.cs": [
            (
                "    public static IEnumerable<(bool ok, string label)> Run()",
                "    private static IEnumerable<(bool, string)> NotEdits()",
            )
        ],
        "ParamSectionUndoTests.cs": [
            (
                "    public static IEnumerable<(bool ok, string label)> Run()",
                "    private const int Eq8",
            ),
            (
                "    private static IEnumerable<(bool, string)> Sources()",
                "    private static void Gesture(",
            ),
        ],
    }.get(name, ()):
        start = text.index(first)
        stop = text.index(last, start)
        text = text[:start] + text[stop:]
    if name == "MidiRackTests.cs":
        start = text.index("    private static IEnumerable<(bool, string)> Mcp()")
        text = text[:start] + text[text.rindex("}") :]
    return text


def build(source, managed, output, suites=SUITES):
    build_dir = output / "build"
    originals = build_dir / "original"
    used = build_dir / "tests"
    dependencies = build_dir / "dependencies"
    for path in (originals, used, dependencies):
        path.mkdir(parents=True, exist_ok=False)
    for name in DEPENDENCIES:
        shutil.copyfile(managed / name, dependencies / name)
    for name in ("Runner.csproj", "Dispatch.cs"):
        shutil.copyfile(HERE / name, build_dir / name)
    # Preserve the original bytes separately. Projected units omit complete methods
    # with unavailable dependencies and their aggregators. Selected bodies are unchanged.
    files = {case.split(".")[0] + ".cs" for cases in suites.values() for case in cases}
    texts = {
        name: pinned_text(source, TESTS + name)
        for name in files | {"WavWriter.cs", "TempoLane.cs", "LegacyTempoReference.cs"}
    }
    texts["HistoryGraph.cs"] = pinned_text(source, HISTORY_GRAPH)
    texts["VersionSummary.cs"] = pinned_text(
        source, HISTORY_GRAPH.replace("HistoryGraph", "VersionSummary")
    )
    texts["McpTestSupport.cs"] = pinned_text(source, TESTS + "McpTestSupport.cs")
    for suite in suites:
        for path in EXTENDED_SUPPORT.get(suite, ()):
            texts[Path(path).name] = pinned_text(source, path)
    fixtures = {}
    if "racks" in suites:
        rack_inputs = (
            TESTS + "Fixtures/racks-v8/" + name for name in RACK_FIXTURE_FILES
        )
        for relative in ("Nota.sln", *rack_inputs):
            path = output / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(
                subprocess.check_output(
                    ["git", "-C", source, "show", f"{contract.PIN}:{relative}"]
                )
            )
            fixtures[relative] = contract.sha256(path)
    for name, text in texts.items():
        (originals / name).write_text(text, encoding="utf-8")
        (used / name).write_text(project_source(name, text), encoding="utf-8")
    artifacts = compile_project(output, "Runner.csproj")
    return artifacts, {
        name: {
            "pinned_sha256": contract.sha256(originals / name),
            "compiled_sha256": contract.sha256(used / name),
        }
        for name in sorted(texts)
    } | {name: {"pinned_sha256": digest} for name, digest in fixtures.items()}


def build_project(source, managed, output, packages):
    build_dir = output / "build"
    build_dir.mkdir()
    for name in ("SmokeHost.csproj", "Dispatch.cs"):
        shutil.copyfile(HERE / name, build_dir / name)
    archive = build_dir / "source.tar"
    with archive.open("wb") as stream:
        subprocess.run(
            [
                "git",
                "-C",
                source,
                "archive",
                contract.PIN,
                "--",
                "VERSION",
                "Nota.sln",
                "Directory.Build.props",
                "assets/manual/manual-index.json.gz",
                "src/managed",
                TESTS,
            ],
            stdout=stream,
            check=True,
        )
    with tarfile.open(archive) as pinned:
        pinned.extractall(output / "nota", filter="data")
    sources = {"source.tar": {"pinned_sha256": contract.sha256(archive)}}
    for cases in PROJECT_SUITES.values():
        for case in cases:
            path = TESTS + case.split(".")[0] + ".cs"
            sources[path] = {"pinned_sha256": contract.sha256(output / "nota" / path)}
    artifacts = compile_project(output, "SmokeHost.csproj", packages)
    for path in sources.keys() - {"source.tar"}:
        sources[path]["compiled_sha256"] = contract.sha256(output / "nota" / path)
        if sources[path]["compiled_sha256"] != sources[path]["pinned_sha256"]:
            raise ValueError(f"managed build changed {path}")
    # Keep the application boundary identical to the captured ABI client.
    for name in DEPENDENCIES:
        shutil.copyfile(managed / name, artifacts / name)
    return artifacts, sources


def compile_project(output, filename, packages=None):
    build_dir = output / "build"
    project = build_dir / filename
    config = build_dir / "NuGet.Config"
    config.write_text(
        "<configuration><packageSources><clear /></packageSources></configuration>\n",
        encoding="utf-8",
    )
    build_env = output / "build-env"
    build_env.mkdir()
    restore_env = isolated_env(build_env)
    commands = {
        "restore": [
            "dotnet",
            "restore",
            project,
            "--configfile",
            config,
            "--disable-parallel",
            "-m:1",
        ],
        "build": ["dotnet", "build", project, "-c", "Release", "--no-restore", "-m:1"],
    }
    if packages is not None:
        commands["restore"].extend(["--source", packages])
        for command in commands.values():
            command.extend(
                [
                    "-p:NotaSkipWebBuild=true",
                    "-p:UseSharedCompilation=false",
                    "-p:NuGetAudit=false",
                ]
            )
    for name, command in commands.items():
        path = output / f"{name}.log"
        with path.open("wb") as log:
            status = subprocess.run(
                command,
                cwd=build_dir,
                env=restore_env,
                stdout=log,
                stderr=subprocess.STDOUT,
                check=False,
                timeout=600 if packages is not None else 90,
            ).returncode
        if status:
            raise ValueError(f"{name} failed, see {path}")
    return build_dir / "bin/Release/net10.0"


def client_files(root, artifacts, library, native):
    client = root / "client"
    shutil.copytree(artifacts, client)
    if list(client.glob("libnota*.dylib")):
        raise ValueError("managed build unexpectedly output a native Nota library")
    (client / LIBRARY).symlink_to(library)
    if native:
        for sibling in sorted(library.parent.glob("libnota_*.dylib")):
            if sibling.name != LIBRARY:
                (client / sibling.name).symlink_to(sibling.resolve(strict=True))
    return client


def check_loader(log, expected, native):
    loaded = smoke.verify_loader(log, expected)
    sibling_paths = {
        Path(line.partition("> ")[2]).resolve()
        for line in log.read_text(errors="replace").splitlines()
        if line.startswith("dyld[") and "libnota_" in line
    }
    allowed = {expected}
    if native:
        allowed |= {path.resolve() for path in expected.parent.glob("libnota_*.dylib")}
    if not sibling_paths <= allowed:
        raise ValueError("a foreign Nota library or original sibling was loaded")
    return loaded, sorted(map(str, sibling_paths))


def assertion_status(ok, label):
    if not ok:
        return "fail"
    # A skipped file-format version is an asserted outcome, not a skipped test.
    if re.search(
        r"(?:^\s*skip(?:ped)?\b|\[skip(?:ped)?\]|(?<!\bversion is )\bskipped\s*(?:[:—-]|\((?:set|no)\b))",
        label,
        re.IGNORECASE,
    ):
        return "not_run"
    return "pass"


def run_case(case, client, host, library, native, root, entry="Nota.SmokeTest.dll"):
    root.mkdir()
    env = isolated_env(root)
    if case == "SoundFontMosaicTests.Run":
        (root / "home" / "Music").mkdir()
    env.update(DYLD_PRINT_LIBRARIES="1", NOTA_DATA_DIR=str(root / "engine"))
    (root / "engine").mkdir()
    stdout, stderr = root / "stdout.log", root / "stderr.log"
    status = None
    error = None
    try:
        with stdout.open("wb") as out, stderr.open("wb") as err:
            status = subprocess.run(
                [host, client / entry, case, root / "engine"],
                cwd=root,
                env=env,
                stdout=out,
                stderr=err,
                timeout=45,
                check=False,
            ).returncode
    except subprocess.TimeoutExpired:
        error = "timed out after 45 seconds"

    rows = []
    terminal = None
    for line in stdout.read_text(errors="replace").splitlines():
        if line.startswith("result "):
            value = json.loads(line.removeprefix("result "))
            rows.append(
                {
                    "index": value["index"],
                    "label": value["label"],
                    "status": assertion_status(value["ok"], value["label"]),
                }
            )
        if line.startswith("done "):
            terminal = int(line.removeprefix("done "))

    loaded, siblings = [], []
    try:
        loaded, siblings = check_loader(stderr, library, native)
    except (OSError, ValueError) as failure:
        error = str(failure)
    normal_exit = (
        status == int(any(row["status"] == "fail" for row in rows))
        and terminal == len(rows)
        and len(rows) > 0
        and [row["index"] for row in rows] == list(range(1, len(rows) + 1))
    )
    if error is None and not normal_exit:
        error = f"incomplete or abnormal run, exit code {status}; see {stderr.name}"
    if not loaded:
        for row in rows:
            row["status"] = "unverified"
    return {
        "case": case,
        "exit_code": status,
        "error": error,
        "events": rows,
        "engine_paths": loaded,
        "nota_libraries": siblings,
    }


def run(
    source, capture, rust, abi, tested, managed, output, suites=SUITES, packages=None
):
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        raise ValueError("this runner requires macOS arm64")
    if not output.is_dir() or any(output.iterdir()):
        raise ValueError("output must be an existing empty scratch directory")
    baseline = load_json(capture)
    audit = load_json(abi)
    evidence = load_json(tested)
    native = Path(baseline["library"]["path"]).resolve(strict=True)
    original_sha, rust_sha = contract.sha256(native), contract.sha256(rust)
    if (
        baseline["original_commit"] != contract.PIN
        or baseline["library"]["sha256"] != original_sha
    ):
        raise ValueError("original library does not match the pinned capture")
    triple = contract.run("clang", "-dumpmachine").strip()
    if (
        audit["pinned_revision"] != contract.PIN
        or audit["target"] != triple
        or audit["library_sha256"] != rust_sha
        or evidence["library_sha256"] != rust_sha
        or evidence["target"] != triple
        or evidence["original_commit"] != contract.PIN
    ):
        raise ValueError(
            "Rust library, pinned ABI audit, and client evidence do not match"
        )
    if (
        contract.sha256(managed / "Nota.Engine.dll")
        != evidence["original_managed_sha256"]
    ):
        raise ValueError("original managed assembly differs from the ABI evidence")

    if packages is None:
        entry = "Nota.SmokeTest.dll"
        artifacts, sources = build(source, managed, output, suites)
    else:
        entry = "SmokeHost.dll"
        suites = PROJECT_SUITES
        artifacts, sources = build_project(source, managed, output, packages)
    core_hashes = {name: contract.sha256(managed / name) for name in DEPENDENCIES}
    if any(
        contract.sha256(artifacts / name) != digest
        for name, digest in core_hashes.items()
    ):
        raise ValueError("managed build changed a pinned dependency")
    dotnet_env = output / "dotnet-env"
    dotnet_env.mkdir()
    host = smoke.dotnet_host(isolated_env(dotnet_env))
    results = {}
    for side, library in (("original", native), ("rust", rust)):
        root = output / side
        root.mkdir()
        # Fixture discovery walks up from AppContext.BaseDirectory to Nota.sln.
        client_root = root if packages is None else output / "nota" / side
        client = client_files(client_root, artifacts, library, side == "original")
        results[side] = {
            suite: [
                run_case(
                    case, client, host, library, side == "original", root / case, entry
                )
                for case in cases
            ]
            for suite, cases in suites.items()
        }
        if contract.sha256(library) != (
            original_sha if side == "original" else rust_sha
        ):
            raise ValueError(f"{side} library changed during the run")
    summary = {}
    for suite in suites:
        summary[suite] = {}
        for side in results:
            cases = results[side][suite]
            counts = Counter(row["status"] for case in cases for row in case["events"])
            summary[suite][side] = {
                "methods": len(cases),
                "errors": sum(case["error"] is not None for case in cases),
                **dict(sorted(counts.items())),
            }
        native_cases = results["original"][suite]
        for case, reference in zip(results["rust"][suite], native_cases, strict=True):
            case["assertions_not_reached"] = max(
                0, len(reference["events"]) - len(case["events"])
            )
        summary[suite]["rust"]["assertions_not_reached"] = sum(
            case["assertions_not_reached"] for case in results["rust"][suite]
        )
    omissions = NOT_RUN.copy() if suites.keys() & SUITES.keys() else {}
    if packages is not None:
        omissions.update(PROJECT_NOT_RUN)
    for suite in suites:
        omissions.update(EXTENDED_NOT_RUN.get(suite, {}))
    report = {
        "pinned_revision": contract.PIN,
        "target": triple,
        "libraries": {"original": original_sha, "rust": rust_sha},
        "dependencies": core_hashes,
        "entry": entry,
        "test_assembly_sha256": contract.sha256(artifacts / "Nota.SmokeTest.dll"),
        "sources": sources,
        "explicitly_not_run": omissions,
        "summary": summary,
        "results": results,
        "complete": not omissions
        and all(
            case["error"] is None
            and not case.get("assertions_not_reached")
            and all(event["status"] == "pass" for event in case["events"])
            for suites in results.values()
            for cases in suites.values()
            for case in cases
        ),
    }
    (output / "report.json").write_text(
        json.dumps(report, indent=2) + "\n", encoding="utf-8"
    )
    print(output / "report.json")
    return int(not report["complete"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("source", "capture", "rust", "abi", "tested", "managed", "output"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    selection = parser.add_mutually_exclusive_group()
    selection.add_argument(
        "--extra",
        action="append",
        choices=EXTENDED_SUITES,
        help="run an additional offline suite instead of the default 43 methods (repeatable)",
    )
    selection.add_argument(
        "--full-project",
        nargs="?",
        const=True,
        type=Path,
        metavar="NUGET_DIR",
        help="build the pinned .csproj and run the additional audited methods using NuGet.org or a local package directory",
    )
    args = parser.parse_args()
    suites = (
        {name: EXTENDED_SUITES[name] for name in args.extra} if args.extra else SUITES
    )
    try:
        packages = args.full_project
        if packages is True:
            packages = "https://api.nuget.org/v3/index.json"
        elif packages is not None:
            packages = packages.resolve(strict=True)
            if not packages.is_dir():
                raise ValueError("expected a local NuGet directory")
        return run(
            *(
                getattr(args, name).resolve()
                for name in (
                    "source",
                    "capture",
                    "rust",
                    "abi",
                    "tested",
                    "managed",
                    "output",
                )
            ),
            suites=suites,
            packages=packages,
        )
    except (OSError, ValueError, KeyError, subprocess.SubprocessError) as error:
        print(f"Upstream managed tests: {error}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
