// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

static void Check(bool condition)
{
    if (!condition) throw new InvalidOperationException("MIDI effect readback differed");
}

using var engine = new Engine();
var track = engine.Tracks.AddInstrument();
var chain = track.Devices;
int arp = chain.AddMidiEffect(0);
int velocity = chain.AddMidiEffect(4);
Check(arp == 0 && velocity == 1);
chain.SetMidiEffectParameter(velocity, 4, 2f);
chain.SetMidiEffectParameter(velocity, 1, 0.5f);
engine.SetOfflineRender(true, 48000);
float[] pcm = new float[256], scope = new float[36];
Check(chain.GetMidiEffectLastIn(velocity) == -1 && chain.GetMidiEffectLastOut(velocity) == -1);
engine.Midi.NoteOn(track, 61, 1f);
engine.Diagnostics.RenderDeviceBlock(pcm, 128);
Check(chain.GetMidiEffectLastIn(velocity) > 0 && chain.GetMidiEffectLastOut(velocity) == 64);
Console.WriteLine("call nota_midi_effect_last_in");
Console.WriteLine("call nota_midi_effect_last_out");
Check(chain.ReadMidiEffectScope(arp, scope) == 5 && scope[0] == 0 && scope[1] == 0 &&
    scope[2] == 1 && scope[3] == 1 && scope[4] == 61);
Console.WriteLine("call nota_midi_effect_scope");
for (int i = 0; i < 52; ++i)
    engine.Diagnostics.RenderDeviceBlock(pcm, 128);
Check(chain.ReadMidiEffectScope(arp, scope) == 5 && scope[1] >= 1);
chain.SendMidiEffectCommand(arp, 1);
engine.Diagnostics.RenderDeviceBlock(pcm, 128);
Check(chain.ReadMidiEffectScope(arp, scope) == 5 && scope[1] == 0);
Console.WriteLine("call nota_midi_effect_command");

static float[] RouteCc(float depth)
{
    using var engine = new Engine();
    var track = engine.Tracks.AddInstrument();
    var chain = track.Devices;
    int arp = chain.AddMidiEffect(0);
    int utility = chain.AddAudioEffectIndex(4);
    Check(arp == 0 && utility == 0);
    chain.SetMidiEffectParameter(arp, 109, 127f);
    chain.SetMidiEffectCcDestination(arp, utility, 7);
    chain.SetMidiEffectCcDepth(arp, depth);
    engine.SetOfflineRender(true, 48000);
    engine.Midi.NoteOn(track, 61, 1f);
    var pcm = new float[256];
    engine.Diagnostics.RenderDeviceBlock(pcm, 128);
    return pcm;
}

var dry = RouteCc(0.25f);
var wet = RouteCc(0.75f);
float peak = 0f;
for (int i = 0; i < dry.Length; i += 2)
{
    peak = MathF.Max(peak, MathF.Abs(dry[i]));
    Check(MathF.Abs(dry[i] + wet[i]) < 2e-6f && MathF.Abs(dry[i + 1] - wet[i + 1]) < 2e-6f);
}
Check(peak > 1e-4f);
Console.WriteLine("call nota_midi_effect_set_cc_dest");
Console.WriteLine("call nota_midi_effect_set_cc_depth");
