// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

static void Check(bool condition)
{
    if (!condition) throw new InvalidOperationException("Device observation differed");
}

static void Wave(string path, bool impulse)
{
    using var stream = File.Create(path);
    using var writer = new BinaryWriter(stream);
    int frames = impulse ? 1024 : 8192;
    writer.Write("RIFF"u8);
    writer.Write(36 + 2 * frames);
    writer.Write("WAVEfmt "u8);
    writer.Write(16);
    writer.Write((short)1);
    writer.Write((short)1);
    writer.Write(48000);
    writer.Write(96000);
    writer.Write((short)2);
    writer.Write((short)16);
    writer.Write("data"u8);
    writer.Write(2 * frames);
    for (int i = 0; i < frames; ++i)
        writer.Write((short)(impulse ? i == 32 ? 24000 : i == 383 ? -12000 : 0
            : 27000.0 * Math.Sin(2 * Math.PI * 997.0 * i / 48000.0)));
}

string directory = Path.Combine(Path.GetTempPath(), "ndms-device-telemetry-" + Guid.NewGuid());
Directory.CreateDirectory(directory);
string signal = Path.Combine(directory, "test-signal.wav");
string ir = Path.Combine(directory, "test-ir.wav");
Wave(signal, false);
Wave(ir, true);
using (var engine = new Engine())
{
    var track = engine.Tracks.AddAudio();
    Check(track.Clips.AddAudio(signal, 0) == 0);
    var chain = track.Devices;
    int compressor = chain.AddAudioEffectIndex(1), pan = chain.AddAudioEffectIndex(9);
    Check(compressor == 0 && pan == 1);
    chain.SetAudioEffectParameter(compressor, 0, -36f);
    chain.SetAudioEffectParameter(compressor, 1, 10f);
    chain.SetAudioEffectParameter(compressor, 2, 0.1f);
    chain.SetAudioEffectParameter(pan, 0, 1f);
    chain.SetAudioEffectParameter(pan, 1, 0.8f);
    chain.SetAudioEffectParameter(pan, 6, 0f);
    engine.SetOfflineRender(true, 48000);
    engine.Transport.Play();
    float[] pcm = new float[256], scope = new float[64];
    for (int i = 0; i < 5; ++i)
        engine.Diagnostics.RenderDeviceBlock(pcm, 128);
    float peak = pcm.Max(MathF.Abs);
    Check(peak > 0.001f && peak < 0.4f && chain.GetAudioEffectGainReduction(compressor) > 6f);
    Console.WriteLine("call nota_device_gain_reduction");
    Check(chain.ReadAudioEffectScope(pan, scope, scope.Length) == 32);
    float phase = scope[6];
    Check(phase > 0.3f && scope[0] > -80f);
    Console.WriteLine("call nota_device_scope");
    chain.SendAudioEffectAction(pan, 0, 0, 0f);
    engine.Diagnostics.RenderDeviceBlock(pcm, 128);
    Check(chain.ReadAudioEffectScope(pan, scope, scope.Length) == 32 && scope[6] >= 0f && scope[6] + 0.2f < phase);
    Console.WriteLine("call nota_device_action");
    string description = chain.GetAudioEffectText(pan, 0);
    Check(description.Contains("40.00 Hz") && description.Contains("amount 80 %"));
}

using (var engine = new Engine())
{
    var chain = engine.Tracks.AddAudio().Devices;
    int chamber = chain.AddAudioEffectIndex(20);
    Check(chamber == 0 && chain.LoadAudioEffectFile(chamber, ir));
    Console.WriteLine("call nota_device_load_file");
    Check(chain.GetAudioEffectText(chamber, 2) == "test-ir");
    Console.WriteLine("call nota_device_text");
    var wave = new float[128];
    Check(chain.ReadAudioEffectLayerWave(chamber, 0, wave, wave.Length) == 128 && wave.Max() > 0.5f && wave.Min() < 0.05f);
    Console.WriteLine("call nota_device_layer_wave");
}
