// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

using var engine = new Engine();
var source = engine.Tracks.AddInstrument();
var different = engine.Tracks.AddInstrument();
var matching = engine.Tracks.AddInstrument();
Require(source.Devices.AddAudioEffectIndex(4) == 0);
Require(matching.Devices.AddAudioEffectIndex(4) == 0);
matching.Devices.SetAudioEffectParameter(0, 0, 3);
Require(source.Clips.AddMidi(0, 2) == 0);
var lane = source.Automation.Add(AutomationTarget.DeviceParameter, 0, 0);
Require(lane == 0 && !engine.Tracks.LastMoveKeptDeviceAutomation);
source.Automation.SetPoints(lane, [new(2, 3)]);

source.Clips.MoveTo(0, different, 4);
Require(engine.Tracks.LastMoveKeptDeviceAutomation);
Require(source.Automation.GetPoints(lane) is [var retained] && retained.Beat == 2);
different.Clips.Move(0, 6);
Require(!engine.Tracks.LastMoveKeptDeviceAutomation);
Require(source.Clips.AddMidi(0, 2) == 0);
source.Clips.MoveTo(0, matching, 4);
Require(!engine.Tracks.LastMoveKeptDeviceAutomation);
Require(matching.Automation.GetPoints(0) is [var moved] && moved.Beat == 6);
Require(engine.Tracks.MoveClipBlock([new(matching.Id, 0, different.Id, 9)]));
Require(engine.Tracks.LastMoveKeptDeviceAutomation);
engine.Reset();
Require(engine.Tracks.LastMoveKeptDeviceAutomation);
Console.WriteLine("call nota_engine_last_move_kept_device_automation");

static void Require(bool condition)
{
    if (!condition) throw new InvalidOperationException("Clip automation ownership differed.");
}
