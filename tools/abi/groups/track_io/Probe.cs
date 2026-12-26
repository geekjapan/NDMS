// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

Require(args.Length == 1);
using var engine = new Engine();
var audio = engine.Tracks.AddAudio();
var destination = engine.Tracks.AddAudio();
var instrument = engine.Tracks.AddEmptyInstrument();
var source = engine.Tracks.AddEmptyInstrument();

Require(audio.GetInput() == (0, 1) && audio.InputChannels == 1);
Require(!audio.SetInput(1, 2));
Require(audio.SetInput(2, 2) && audio.GetInput() == (2, 2));
Call("nota_track_set_input");
Call("nota_track_get_input");
audio.InputChannels = 2;
Require(audio.InputChannels == 2 && audio.GetInput() == (1, 1));
Call("nota_track_set_input_channels");
Call("nota_track_get_input_channels");

audio.RecordInputSource = destination.Id;
Require(audio.RecordInputSource == destination.Id);
audio.RecordInputSource = 0;
Require(audio.RecordInputSource == 0);
Call("nota_track_set_record_input");
Call("nota_track_get_record_input");
audio.Monitor = true;
Require(audio.Monitor);
audio.Monitor = false;
Require(!audio.Monitor);
Call("nota_track_set_monitor");
Call("nota_track_get_monitor");
Require(!audio.IsInputAvailable);
Call("nota_track_input_available");

Require(instrument.SetMidiInputSource(4, 6));
Require(instrument.GetMidiInput() == ("source:4", 6, true));
Call("nota_track_set_midi_input");
Require(instrument.SetMidiInput("未接続", 3));
Require(instrument.GetMidiInput() == ("未接続", 3, false));
Call("nota_track_set_midi_input_uid");
Call("nota_track_get_midi_input_uid");
Call("nota_track_get_midi_input");

Require(instrument.SetMidiInputs(false, ushort.MaxValue,
    [new TrackMidiRoute("source:1", 2, "先"), new TrackMidiRoute("source:1", 8, "二重")]));
var midi = instrument.GetMidiInputs();
Require(!midi.AllInputs && midi.Routes.Count == 1 && midi.Routes[0] == new TrackMidiRoute("source:1", 10, "先"));
Require(instrument.SetMidiInputs(true, 0x0100, []));
midi = instrument.GetMidiInputs();
Require(midi.AllInputs && midi.AllChannels == 0x0100 && midi.Routes.Count == 0);
Call("nota_track_set_midi_inputs");
Call("nota_track_midi_input_count");
Call("nota_track_midi_input_at");
Call("nota_track_midi_input_all_channels");

instrument.SetMidiSource(source.Id);
Require(instrument.GetMidiSource() == source.Id);
Call("nota_track_set_midi_source");
Call("nota_track_get_midi_source");
Require(!instrument.SetMidiSources([source.Id, source.Id]));
Require(instrument.GetMidiSources().SequenceEqual([source.Id]));
Require(instrument.SetMidiSources([]) && instrument.GetMidiSources().Length == 0);
Call("nota_track_set_midi_sources");
Call("nota_track_midi_source_count");
Call("nota_track_midi_source_at");

instrument.SetMidiOffsetMs(-2300);
Require(instrument.GetMidiOffsetMs() == -2000);
Call("nota_track_set_midi_offset_ms");
Call("nota_track_get_midi_offset_ms");

Require(audio.GetMainOutput() == -2);
Require(audio.RouteOutputTo(destination) == RoutingResult.Ok);
Require(destination.RouteOutputTo(audio) != RoutingResult.Ok);
Require(audio.GetMainOutput() == destination.Id && destination.GetMainOutput() == -2);
Call("nota_track_set_main_output");
Call("nota_track_main_output");

static void Call(string symbol) => Console.WriteLine($"call {symbol}");

static void Require(bool value)
{
    if (!value) throw new InvalidOperationException("Track I/O ABI assertion failed.");
}
