// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

static void Check(bool condition)
{
    if (!condition) throw new InvalidOperationException("Device CPU mode differed");
}

static void Render(Engine engine, int blocks)
{
    float[] pcm = new float[512];
    for (int i = 0; i < blocks; ++i)
        engine.Diagnostics.RenderDeviceBlock(pcm, 256);
    Check(pcm.Max(MathF.Abs) > 1e-5f);
}

static void CheckCpu(Track track, bool timed)
{
    float[] scope = new float[32];
    Check(track.Devices.ReadAudioEffectScope(0, scope, 32) == 14);
    Check(float.IsFinite(scope[11]) && (timed ? scope[11] > 0f : scope[11] == 0f));
    Check(track.Devices.ReadAudioEffectScope(1, scope, 32) == 32);
    Check(float.IsFinite(scope[20]) && (timed ? scope[20] > 0f : scope[20] == 0f));
}

using var engine = new Engine();
using var other = new Engine();
var diagnostics = engine.Diagnostics;
Check(diagnostics.DeviceTelemetry == TelemetryMode.OnDemand);
var track = engine.Tracks.AddInstrument();
Check(track.Devices.AddAudioEffectIndex(1) == 0 && track.Devices.AddAudioEffectIndex(9) == 1);
engine.SetOfflineRender(true, 48000);
engine.Midi.NoteOn(track, 60, 1f);
Render(engine, 8);
CheckCpu(track, false);
Render(engine, 8);
CheckCpu(track, true);
Render(engine, 575);
CheckCpu(track, false);

diagnostics.DeviceTelemetry = TelemetryMode.AlwaysOff;
Check(diagnostics.DeviceTelemetry == TelemetryMode.AlwaysOff && other.Diagnostics.DeviceTelemetry == TelemetryMode.OnDemand);
Render(engine, 8);
CheckCpu(track, false);
diagnostics.DeviceTelemetry = TelemetryMode.AlwaysOn;
Render(engine, 8);
CheckCpu(track, true);
diagnostics.DeviceTelemetry = TelemetryMode.AlwaysOff;
diagnostics.DeviceTelemetry = TelemetryMode.AlwaysOn;
CheckCpu(track, false);
Render(engine, 8);
CheckCpu(track, true);
diagnostics.DeviceTelemetry = TelemetryMode.OnDemand;
Check(diagnostics.DeviceTelemetry == TelemetryMode.OnDemand);
other.Diagnostics.DeviceTelemetry = TelemetryMode.AlwaysOn;
var next = other.Tracks.AddInstrument();
Check(next.Devices.AddAudioEffectIndex(1) == 0 && next.Devices.AddAudioEffectIndex(9) == 1);
int rackIndex = next.Devices.AddAudioEffectIndex(5);
Check(rackIndex == 2);
var rack = next.Devices.EffectRackAt(rackIndex);
Check(rack.AddAudioEffect(0, 1) == 0);
other.SetOfflineRender(true, 48000);
other.Midi.NoteOn(next, 61, 1f);
Render(other, 8);
CheckCpu(next, true);
var leaf = rack.GetChainDeviceTarget(0, 0)?.AudioEffect;
float[] nested = new float[32];
Check(leaf is not null && leaf.ReadScope(nested, 32) == 14 && float.IsFinite(nested[11]) && nested[11] > 0f);
other.Diagnostics.DeviceTelemetry = TelemetryMode.AlwaysOff;
Check(leaf is not null && leaf.ReadScope(nested, 32) == 14 && nested[11] == 0f);
Check(diagnostics.DeviceTelemetry == TelemetryMode.OnDemand);
Console.WriteLine("call nota_engine_set_device_telemetry");
Console.WriteLine("call nota_engine_device_telemetry");
