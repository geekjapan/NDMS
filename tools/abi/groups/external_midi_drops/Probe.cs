// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

using var engine = new Engine();
var track = engine.Tracks.AddInstrument(InstrumentKind.ExternalMidi);
if (track.ExternalMidiStatus != 0 || track.ExternalMidiDropped != 0)
    throw new InvalidOperationException("An unassigned external MIDI track reported dropped output.");
Console.WriteLine("call nota_external_midi_dropped");
