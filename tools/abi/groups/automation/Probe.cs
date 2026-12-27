// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

static void Check(bool condition)
{
    if (!condition) throw new InvalidOperationException("Automation ABI behavior differed");
}

static void Receipt(string symbol) => Console.WriteLine("call " + symbol);

using var engine = new Engine();
var track = engine.Tracks.AddAudio();
var tempo = engine.MasterTrack.Automation;
int tempoIndex = tempo.Add(AutomationTarget.Tempo);
Check(tempoIndex == 0 && track.Automation.Add(AutomationTarget.Tempo) == -1);
Receipt("nota_track_add_automation_lane");
Check(tempo.Count == 1);
Receipt("nota_track_automation_lane_count");
AutomationPoint[] settings = [new(1.0, 180f, 0.25f), new(0.0, 120f)];
tempo.SetPoints(tempoIndex, settings);
Check(engine.Transport.TempoAt(0.5) == 150);
Receipt("nota_track_automation_set_points");
Check(tempo.GetPoints(tempoIndex) is [var start, var end] && start == settings[1] && end == settings[0]);
Receipt("nota_track_automation_get_points");
Check(tempo.TryGetInfo(tempoIndex, out var info) && info == new AutomationLaneInfo(AutomationTarget.Tempo, -1, -1, 2));
Receipt("nota_track_automation_lane_info");
Check(tempo.TryGetPath(tempoIndex, out int chain, out int slot) && chain == -1 && slot == -1);
Receipt("nota_track_automation_lane_path");
Check(tempo.GetParameterId(tempoIndex) == "");
Receipt("nota_track_automation_lane_param_id");
Check(track.Automation.AddPluginLane(0, "no-device") == -1);
Receipt("nota_track_add_plugin_automation_lane");

tempo.SetPoints(tempoIndex, [new(0, 165f)], live: true);
Check(engine.Transport.TempoAt(0.5) == 165);
Receipt("nota_track_automation_set_points_live");
engine.Mixer.SetMasterVolumeAutomation([new(0, 0.5f)]);
Check(engine.Mixer.GetMasterVolumeAutomation() is [var gain] && gain.Value == 0.5f);
Receipt("nota_engine_master_volume_automation_set");
Receipt("nota_engine_master_volume_automation_get");
engine.Mixer.SetMasterVolumeAutomation([new(0, 0.75f)], live: true);
Check(engine.Mixer.GetMasterVolumeAutomation() is [var liveGain] && liveGain.Value == 0.75f);
Receipt("nota_engine_master_volume_automation_set_live");
Check(tempo.Remove(tempoIndex) && !tempo.Remove(tempoIndex));
Receipt("nota_track_remove_automation_lane");

var modulators = track.Modulation;
int lfo = modulators.AddId(ModulatorKind.Lfo);
Check(lfo == 1);
Receipt("nota_track_add_modulator");
var mathSettings = new ModulatorSettings(0, true, 1f, 0.5f, 0.75f, 0f,
    10f, 120f, 200f, 0.7f, 0.25f, 1000f, false, 4f, 1, 0, 76f);
int math = modulators.RestoreModulator(ModulatorKind.Math, mathSettings);
Check(math == 2);
Receipt("nota_track_restore_modulator");
Check(modulators.Count == 2);
Receipt("nota_track_modulator_count");
Check(modulators.GetIdAt(1) == math && modulators.GetIdAt(2) == -1);
Receipt("nota_track_modulator_id_at");
Check(modulators.GetKindById(math) == ModulatorKind.Math);
Receipt("nota_track_modulator_kind");
Check(modulators.SetModulatorInput(math, 10, lfo) && !modulators.SetModulatorInput(math, 10, math));
Receipt("nota_routing_set_mod_input");
Check(modulators.GetModulatorState(1) is { } state && state.Id == math && state.Kind == ModulatorKind.Math
    && state.InputA == lfo && state.InputB == -1 && state.Settings.MathOffset == mathSettings.MathOffset);
Receipt("nota_track_modulator_state");
modulators.SetFieldById(math, 4, 3f);
Check(modulators.ReadFieldById(math, 4) == 2f);
Receipt("nota_track_modulator_set");
Receipt("nota_track_modulator_get");
Check(modulators.RemoveById(math) && !modulators.RemoveById(math));
Receipt("nota_track_remove_modulator");

int device = engine.MasterTrack.Devices.AddAudioEffectIndex(4);
Check(device == 0);
var route = new CvRoute(0, lfo, -1, -1, -1, -1, 0, engine.MasterTrack.Id, device, -1, -1, 0, 1.5f, 2);
Check(modulators.RestoreCvRoute(route, 0.375f) && !modulators.RestoreCvRoute(route, 0.375f));
Receipt("nota_routing_restore_cv");
Check(modulators.CvLinkCount == 1);
Receipt("nota_track_cv_link_count");
Check(modulators.GetCvLinkTargetTrack(0) == engine.MasterTrack.Id);
Receipt("nota_track_cv_link_target_track");
Check(modulators.GetCvLinkPath(0) == (-1, -1, -1, -1));
Receipt("nota_track_cv_link_path");
Check(engine.MasterTrack.Modulation.IsDeviceParameterModulated(device, 0));
Receipt("nota_track_device_param_modulated");
Check(modulators.GetCvLinkMode(0) == 2 && modulators.GetCvLinkDepth(0) == 1.0f);
Receipt("nota_track_cv_link_mode");
Receipt("nota_track_cv_link_depth");
modulators.SetCvLinkBase(0, 0.625f);
Check(modulators.GetCvLinkBase(0) == 0.625f);
Receipt("nota_track_set_cv_link_base");
Receipt("nota_track_cv_link_base");
ulong identity = modulators.GetRoutingCvId(0);
Check(identity != 0 && modulators.GetRoutingCvId(1) == 0);
Receipt("nota_routing_cv_id");
Check(modulators.GetCvRoute(0) is { } restored && restored.Identity == identity &&
    restored.Base == 0.625f && restored.Route.TargetTrack == engine.MasterTrack.Id);
Receipt("nota_routing_cv_info");
Check(modulators.SetRoutingCvDepth(identity, -0.25f) && modulators.SetRoutingCvMode(identity, 1));
Check(modulators.GetCvRoute(0) is { } edited && edited.Identity == identity &&
    edited.Route.Depth == -0.25f && edited.Route.Mode == 1);
Receipt("nota_routing_set_cv_live_settings");

using var scopeEngine = new Engine();
var scopeTrack = scopeEngine.Tracks.AddAudio().Modulation;
int macro = scopeTrack.AddId(ModulatorKind.Macro);
int scope = scopeTrack.AddId(ModulatorKind.Scope);
Check(ModulatorCollection.ScopeHistoryCapacity == 8192);
Receipt("nota_scope_history_capacity");
scopeTrack.SetFieldById(macro, 4, 0.75f);
Check(scopeTrack.SetModulatorInput(scope, 10, macro));
Check(scopeTrack.GetValueById(macro) == 0.75f && scopeTrack.GetValueById(scope) == 0.0f);
scopeTrack.SetFieldById(scope, 13, 250f);
scopeTrack.SetFieldById(scope, 17, 1f);
scopeEngine.Transport.Play();
scopeEngine.RenderOffline(new float[1024], 48000.0);
Check(scopeTrack.GetValueById(scope) == 0.75f);
Receipt("nota_track_modulator_value");
float[] samples = new float[8];
float[] deltas = new float[8];
int samplesRead = scopeTrack.ReadScope(scope, samples);
Check(samplesRead > 0 && samples[samplesRead - 1] == 0.75f);
Receipt("nota_track_modulator_scope");
Check(scopeTrack.ReadScopeTimed(scope, samples, deltas) == samplesRead && deltas[samplesRead - 1] > 0f);
Receipt("nota_track_modulator_scope_timed");
double[] coordinates = new double[8];
var trace = scopeTrack.ReadScopeTrace(scope, coordinates, samples, [-1f, 0.5f, 1f, -0.5f, 0.5f, -1f, 1f],
    [0.125f, 0.125f, 0.125f, 0.125f, 0.125f, 0.125f, 0.125f]);
Check(trace.Triggered && trace.Count == 4 && trace.WindowSeconds == 0.25 &&
    coordinates[0] == -0.25 && coordinates[3] == 1.25);
Receipt("nota_track_modulator_scope_trace");

Check(modulators.GetCvLinkTargetKind(0) == 0 && modulators.GetCvLinkSourceKind(0) == 0);
Receipt("nota_track_cv_link_target_kind");
Receipt("nota_track_cv_link_source_kind");
Check(modulators.GetCvLinkSource(0) == lfo &&
    modulators.GetCvLinkSourceDevice(0) == -1 && modulators.GetCvLinkSourceParameter(0) == -1);
Receipt("nota_track_cv_link_source");
Receipt("nota_track_cv_link_source_device");
Receipt("nota_track_cv_link_source_param");
Check(modulators.GetCvLinkDevice(0) == device && modulators.GetCvLinkParameter(0) == 0);
Receipt("nota_track_cv_link_device");
Receipt("nota_track_cv_link_param");
Check(engine.MasterTrack.Modulation.IsParameterModulated(0, device, 0));
Receipt("nota_track_param_modulated");
modulators.SetCvLinkDepth(0, 0.33f);
modulators.SetCvLinkMode(0, 2);
Check(modulators.GetCvLinkDepth(0) == 0.33f && modulators.GetCvLinkMode(0) == 2);
Receipt("nota_track_set_cv_link_depth");
Receipt("nota_track_set_cv_link_mode");

int sourceDevice = track.Devices.AddAudioEffectIndex(4);
Check(sourceDevice >= 0);
int selfLink = modulators.AddCvLink(lfo, sourceDevice, 0);
Check(selfLink >= 0);
Receipt("nota_track_add_cv_link");
int linkTo = modulators.AddCvLinkTo(lfo, engine.MasterTrack.Id, device, 1);
Check(linkTo >= 0);
Receipt("nota_track_add_cv_link_to");
int targetLink = modulators.AddCvLinkToTarget(lfo, 0, engine.MasterTrack.Id, device, 2);
Check(targetLink >= 0);
Receipt("nota_track_add_cv_link_to_target");
int paramLink = modulators.AddCvLinkFromParameter(sourceDevice, 0, engine.MasterTrack.Id, device, 0);
Check(paramLink >= 0);
Receipt("nota_track_add_cv_link_from_param");
Check(modulators.AddCvLinkFromParameterToTarget(sourceDevice, 1, 0, engine.MasterTrack.Id, device, 0) >= 0);
Receipt("nota_track_add_cv_link_from_param_target");
var requested = route with { TargetParam = 3, Depth = -0.25f, Mode = 1 };
Check(modulators.SetCvRoute(identity, requested) == 0 &&
    modulators.GetCvRoute(0) is { } newInfo && newInfo.Identity == identity && newInfo.Route == requested);
Receipt("nota_routing_set_cv");
Check(modulators.RemoveRoutingCv(identity) && !modulators.RemoveRoutingCv(identity));
Receipt("nota_routing_remove_cv");
modulators.RemoveCvLink(0);
Check(modulators.CvLinkCount >= 1);
Receipt("nota_track_remove_cv_link");

using var writer = new Engine();
var writeTrack = writer.Tracks.AddAudio();
var lanes = writeTrack.Automation;
int volumeLane = lanes.Add(AutomationTarget.Volume);
lanes.SetPoints(volumeLane, [new(0, 0.5f)]);
writer.Transport.Play();
writer.RenderOffline(new float[1024], 48000.0);
lanes.BeginWrite(AutomationTarget.Volume, -1, -1, "");
lanes.EndWrite(AutomationTarget.Volume, -1, -1, "");
Check(writer.Automation.IsOverridden);
Receipt("nota_engine_automation_overridden");
Check(writer.Automation.Overrides is [{ TrackId: var overrideTrack, LaneIndex: var overrideLane }] &&
    overrideTrack == writeTrack.Id && overrideLane == volumeLane);
Receipt("nota_engine_automation_override_count");
Receipt("nota_engine_automation_override_at");
Check(lanes.Reenable(volumeLane) && !lanes.Reenable(volumeLane));
Receipt("nota_track_reenable_automation_lane");
lanes.BeginWrite(AutomationTarget.Volume, -1, -1, "");
writer.Automation.ReenableAll();
Check(writer.Automation.Overrides.Count == 0);
Receipt("nota_engine_reenable_automation");
writer.Automation.IsRecording = true;
Check(writer.Automation.IsRecording);
double clickBeat = writer.Transport.PositionBeats;
writer.Transport.Seek(0.02);
Check(writer.Transport.PositionBeats == clickBeat && Math.Abs(clickBeat - 0.02) > 0.0001);
lanes.BeginWrite(AutomationTarget.Volume, -1, -1, "");
writeTrack.SetVolume(0.75f);
lanes.EndWrite(AutomationTarget.Volume, -1, -1, "");
Check(lanes.GetPoints(volumeLane) is [_, var before, var after] &&
    Math.Abs(before.Beat - clickBeat) < 0.0001 && before.Beat == after.Beat &&
    before.Value == 0.5f && after.Value == 0.75f);
Receipt("nota_track_begin_automation_write");
Receipt("nota_track_end_automation_write");
writer.Automation.IsRecording = false;
Check(!writer.Automation.IsRecording);
Receipt("nota_engine_automation_record");
Receipt("nota_engine_set_automation_record");

using var topologyEngine = new Engine();
var fromTrack = topologyEngine.Tracks.AddAudio();
var targetTrack = topologyEngine.Tracks.AddAudio();
var topologySources = fromTrack.Modulation;
int topologyLfo = topologySources.AddId(ModulatorKind.Lfo);
int topologyMath = topologySources.AddId(ModulatorKind.Math);
int topologyFx = targetTrack.Devices.AddAudioEffectIndex(4);
Check(topologySources.SetModulatorInput(topologyMath, ModulatorInput.A, topologyLfo));
var topologyRoute = new CvRoute(0, topologyLfo, -1, -1, -1, -1, 0, targetTrack.Id, topologyFx, -1, -1, 0);
Check(topologySources.SetCvRoute(0, topologyRoute) == 0);
var snapshot = topologyEngine.Tracks.ReadCvTopology();
Check(snapshot.Links.Count == 1 && snapshot.Modulators.Count == 2);
var topologyLink = snapshot.Links[0];
Check(topologyLink.Source.Track == fromTrack.Id && topologyLink.Target.Track == targetTrack.Id);
Receipt("nota_routing_cv_topology");
var ports = topologyEngine.Tracks.ReadCvParameterPorts(topologyLink.Target);
Check(ports.Length > 15 && (int)ports[0] == 3 && ports[15] == 0);
Receipt("nota_routing_cv_parameter_ports");
var checkedRoute = topologyRoute with { Depth = 0.25f };
Check(topologySources.EditCvRoute(topologyLink.Identity, checkedRoute, topologyLink.Source.Identity,
    topologyLink.Target.Identity, topologyRoute) == CvRouteStatus.Changed);
Check(topologySources.EditCvRoute(topologyLink.Identity, checkedRoute, topologyLink.Source.Identity,
    topologyLink.Target.Identity, topologyRoute) == CvRouteStatus.Stale);
Receipt("nota_routing_edit_cv");
var observedInput = topologySources.ReadInput(topologyMath, ModulatorInput.A);
Check(observedInput.Id == topologyLfo && observedInput.TrackId == fromTrack.Id);
Receipt("nota_routing_mod_input");
var topologyTarget = topologySources.GetEndpoint(topologyMath);
Check(topologySources.EditInput(topologyTarget, ModulatorInput.A, observedInput,
    ModulatorEndpoint.Disconnected) == ModulatorInputResult.Changed);
Check(topologySources.EditInput(topologyTarget, ModulatorInput.A, observedInput,
    ModulatorEndpoint.Disconnected) == ModulatorInputResult.Stale);
Receipt("nota_routing_edit_mod_input");

int rackDevice = targetTrack.Devices.AddAudioEffectIndex(5);
var effectRack = targetTrack.Devices.EffectRackAt(rackDevice);
int rackChain = effectRack.AddChain();
int rackSlot = effectRack.AddAudioEffect(rackChain, 4);
int nestedLane = targetTrack.Automation.AddNested(AutomationTarget.DeviceParameter, rackDevice, rackChain, rackSlot, 0);
Check(nestedLane >= 0 && targetTrack.Automation.TryGetPath(nestedLane, out int nestedChain, out int nestedSlot)
    && nestedChain == rackChain && nestedSlot == rackSlot);
Receipt("nota_track_add_nested_automation_lane");

using var diagnosticsEngine = new Engine();
Check(diagnosticsEngine.Automation.RunAutomationSelfTest());
Receipt("nota_engine_automation_selftest");
Check(diagnosticsEngine.Automation.RunAutomationCurveSelfTest());
Receipt("nota_engine_automation_curve_selftest");
Check(diagnosticsEngine.Automation.RunAutomationDeviceRemapSelfTest());
Receipt("nota_engine_automation_device_remap_selftest");
Check(diagnosticsEngine.Automation.RunAutomationWriteSelfTest());
Receipt("nota_engine_automation_write_selftest");
Check(ModulatorCollection.RunSelfTest(diagnosticsEngine));
Receipt("nota_engine_modulation_selftest");
Check(diagnosticsEngine.Automation.RunRackSelfTest());
Receipt("nota_engine_rack_selftest");
