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
