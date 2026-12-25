// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

static void Check(bool condition)
{
    if (!condition) throw new InvalidOperationException("Freeze ABI behavior differed");
}

static void Receipt(string symbol) => Console.WriteLine("call " + symbol);

using var engine = new Engine();
var track = engine.Tracks.AddAudio();
engine.SetOfflineRender(true, 48000);
engine.Transport.SetBpm(120);

float[] original = new float[13000];
original[4096] = 0.6f;
original[4097] = -0.5f;
Check(track.PasteAudioFrames(original, 6500, 0, "合成") == 0);
Receipt("nota_track_paste_audio_frames");

void Render(double start, int count, float[] buffer)
{
    engine.Transport.Seek(start);
    engine.Transport.Play();
    engine.RenderOffline(buffer, count, null);
    engine.Transport.Stop();
}

float[] output = new float[13000];
float[] capture = new float[13000];
Check(track.BeginBounce(0.25) == 6000);
Render(0, 1024, output);
Check(engine.Tracks.TakeFreezeCapture(new float[80]) == 40);
Receipt("nota_track_bounce_begin");
Check(track.BeginBounceRange(0.05, 0.25) == 4800);
Render(0.05, 4800, output);
Check(engine.Tracks.TakeFreezeCapture(capture) == 4800 &&
      Math.Abs(capture[1696] - 0.6f) < 1e-5 && Math.Abs(capture[1697] + 0.5f) < 1e-5);
Receipt("nota_track_bounce_range_begin");
Receipt("nota_track_freeze_take");

Check(track.BeginFreeze(0.25) == 102000);
engine.Tracks.CancelFreeze();
Render(0, 6500, output);
Check(engine.Tracks.TakeFreezeCapture(capture) == 0);
Receipt("nota_track_freeze_cancel");

Check(track.BeginFreeze(0.25) == 102000 && !track.IsFrozen);
Render(0, 6500, output);
float dry = output[4096];
track.EndFreeze();
Check(track.IsFrozen);
Render(0, 6500, output);
Check(Math.Abs(output[4096] - dry) < 1e-5);
Receipt("nota_track_freeze_begin");
Receipt("nota_track_freeze_end");
Receipt("nota_track_is_frozen");

byte[] state = track.GetFreezeState();
Check(state.Length >= 16 + 102000 * 8);
Receipt("nota_track_freeze_get_state");

track.Unfreeze();
Check(!track.IsFrozen && track.GetFreezeState().Length == 0);
Receipt("nota_track_unfreeze");

track.SetFreezeState(state[..16]);
Check(!track.IsFrozen);
track.SetFreezeState(state);
Check(track.IsFrozen);
Render(0, 6500, output);
Check(Math.Abs(output[4096] - dry) < 1e-5);
Receipt("nota_track_freeze_set_state");
