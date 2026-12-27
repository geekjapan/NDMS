// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

using var engine = new Engine();
var transport = engine.Transport;
var automation = engine.MasterTrack.Automation;
var lane = automation.Add(AutomationTarget.Tempo);
automation.SetPoints(lane, [new(0.0, 120f), new(8.0, 180f)]);
transport.Seek(4.0);
Check(transport.PositionBeats == 0.0);
engine.RenderOffline(new float[2]);
var renderedTempo = transport.TempoAt(transport.PositionBeats);

transport.SetBpmByHand(99.0);
Check(!transport.IsTempoAutomated && transport.TempoAt(transport.PositionBeats) == 99.0);
Check(Math.Abs(transport.PositionBeats - 4.0) < 0.0001);
transport.ReenableTempoAutomation();
Check(transport.IsTempoAutomated && Math.Abs(transport.TempoAt(transport.PositionBeats) - renderedTempo) < 0.002);

var before = automation.GetPoints(lane);
int result = transport.RunTempoLaneSelfTest();
if (result != 0) throw new InvalidOperationException($"Tempo lane selftest failed at check {result}");
Check(transport.IsTempoAutomated && before.SequenceEqual(automation.GetPoints(lane)));
Console.WriteLine("call nota_engine_tempo_lane_selftest");
result = engine.Midi.RunControllerSelfTest();
if (result != 0) throw new InvalidOperationException($"MIDI controller selftest failed at check {result}");
Check(transport.IsTempoAutomated && before.SequenceEqual(automation.GetPoints(lane)));
Console.WriteLine("call nota_engine_midi_ctl_selftest");
Check(engine.Diagnostics.RunTimedEventsSelfTest());
Check(transport.IsTempoAutomated && before.SequenceEqual(automation.GetPoints(lane)));
Console.WriteLine("call nota_engine_timed_events_selftest");

result = engine.Diagnostics.RunArticulationSelfTest();
if (result != 0) throw new InvalidOperationException($"Articulation selftest failed at check {result}");
Check(transport.IsTempoAutomated && before.SequenceEqual(automation.GetPoints(lane)));
Console.WriteLine("call nota_engine_articulation_selftest");

static void Check(bool condition)
{
    if (!condition) throw new InvalidOperationException("Tempo ownership state differed");
}
