// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;
using Nota.Infrastructure;

static void Check(bool condition, string detail)
{
    if (!condition) throw new InvalidOperationException(detail);
}

static void WriteImpulse(string path)
{
    using var stream = File.Create(path);
    using var wave = new BinaryWriter(stream);
    const int frames = 1024;
    const int rate = 48000;
    wave.Write("RIFF"u8);
    wave.Write(36 + frames * sizeof(short));
    wave.Write("WAVEfmt "u8);
    wave.Write(16);
    wave.Write((short)1);
    wave.Write((short)1);
    wave.Write(rate);
    wave.Write(rate * sizeof(short));
    wave.Write((short)sizeof(short));
    wave.Write((short)16);
    wave.Write("data"u8);
    wave.Write(frames * sizeof(short));
    for (var i = 0; i < frames; i++)
        wave.Write((short)(i == 512 ? 8192 : 0));
}

Check(args.Length == 1, "expected an empty scratch directory");
var scratch = Path.GetFullPath(args[0]);
Check(!Directory.EnumerateFileSystemEntries(scratch).Any(), "expected an empty scratch directory");
var bundle = Path.Combine(scratch, "source.nota");
var samples = Path.Combine(bundle, "samples");
Directory.CreateDirectory(samples);
var wavePath = Path.Combine(samples, "impulse.wav");
WriteImpulse(wavePath);
var manifestPath = Path.Combine(bundle, "project.json");
File.WriteAllText(manifestPath, """
{
  "formatVersion":39,
  "transport":{"bpm":120,"masterVolume":1,"timeSigNumerator":4,"timeSigDenominator":4},
  "tracks":[
    {
      "type":0,"name":"Synthetic audio","volume":0.5,"pan":0,
      "midiClips":[],
      "audioClips":[
        {"sample":"samples/impulse.wav","startBeat":0,"sourceOffsetFrames":0,"lengthFrames":0,
         "gain":1,"warpEnabled":0,"active":true,
         "adsr":{"attack":0.125,"sustain":0.8,"attackCurve":0.3}}
      ]
    },
    {
      "type":1,"name":"Synthetic MIDI","volume":0.5,"pan":0,
      "instrument":{"kind":0},
      "midiClips":[
        {"startBeat":0.25,"lengthBeats":2,"active":true,
         "notes":[{"pitch":60,"start":0.125,"length":0.25,"velocity":0.7,
                   "mpe":{"bend":[0,0.25,0.125,0.5]}}],
         "velocityEnvelope":[{"beat":0,"value":0.25,"curve":0.2},{"beat":1,"value":0.5}],
         "controllers":[{"ctl":74,"beats":[0,0.5],"values":[0.2,0.6]}]}
      ],
      "audioClips":[]
    }
  ]
}
""");
var original = File.ReadAllBytes(manifestPath);
var originalWave = File.ReadAllBytes(wavePath);
Engine.SetDataDirectory(Path.Combine(scratch, "isolated"));
using var engine = new Engine();
var store = new ProjectStore(
    new Nota.Application.ProjectReset(engine.Reset), engine.Tracks, engine.Transport, engine.Mixer,
    engine.Midi, engine.Session, engine.Audio, new Nota.Application.Samples.SampleProvenance(engine.Tracks));
var loaded = store.Load(bundle);
Check(loaded.Warnings.Count == 0, string.Join("\n", loaded.Warnings));
Check(engine.Tracks.Count == 2, "track count");
var audio = engine.Tracks.At(0)!.Clips;
Check(audio.GetAdsr(0) is { AttackBeats: 0.125, Sustain: 0.8f, AttackCurve: 0.3f }, "audio ADSR");
var midi = engine.Tracks.At(1)!.Clips;
var note = midi.GetNotes(0);
Check(note is [{ Pitch: 60, StartBeat: 0.125, LengthBeats: 0.25, Velocity: 0.7f }], "MIDI note");
Check(engine.Midi.GetNoteExpression(note[0].ExpressionId) is
      [{ Dimension: 0, Value: 0.25f }, { Dimension: 0, Value: 0.5f }], "MIDI expression");
Check(midi.GetMidiEnvelope(0, MidiEnvelopeKind.Velocity) is
      [{ Value: 0.25f, Curve: 0.2f }, { Value: 0.5f }], "velocity envelope");
Check(midi.GetMidiController(0, 74) is [{ Value: 0.2f }, { Value: 0.6f }], "controller");
Check(File.ReadAllBytes(manifestPath).SequenceEqual(original), "source manifest changed");
Check(File.ReadAllBytes(wavePath).SequenceEqual(originalWave), "source WAV changed");
Console.WriteLine("PASS unchanged ProjectStore.Load with audio ADSR, MIDI notes, expression, envelope and CC");
