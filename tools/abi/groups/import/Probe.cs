// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

static void Require(bool result)
{
    if (!result) throw new InvalidOperationException("Import ABI contract failed");
}

static void Call(string export) => Console.WriteLine("call " + export);

string path = Path.Combine(args[0], "合成.wav");
using (var writer = new BinaryWriter(File.Create(path)))
{
    writer.Write("RIFF"u8); writer.Write(4800 * 4 + 36);
    writer.Write("WAVEfmt "u8); writer.Write(16);
    writer.Write((short)1); writer.Write((short)2); writer.Write(48000); writer.Write(192000);
    writer.Write((short)4); writer.Write((short)16);
    writer.Write("data"u8); writer.Write(4800 * 4);
    for (int frame = 0; frame < 4800; ++frame)
    {
        writer.Write((short)(frame == 257 ? 16384 : 0));
        writer.Write((short)(frame == 257 ? -8192 : 0));
    }
}

using (var job = AudioImport.Open(path) ?? throw new InvalidOperationException("Import rejected"))
{
    Call("nota_audio_import_open");
    var info = job.GetStatus();
    Require(info is { Channels: 2, SampleRate: 48000, TotalFrames: 4800, DecodedFrames: 0, IsDone: false });
    var peaks = new float[4];
    Require(job.ReadPeaks(peaks, 2) == 2 && peaks[0] == 1f && peaks[1] == -1f);
    var table = job.ReadPeakTable();
    Require(table.Length == 20 && job.SeedPeakTable(table));
    Call("nota_audio_import_seed_peak_table");
    Require(job.Step(512) == 1 && job.GetStatus().DecodedFrames == 512 && job.Step(4800) == 0);
    Call("nota_audio_import_step");
    Require(job.GetStatus() is { DecodedFrames: 4800, IsDone: true });
    Call("nota_audio_import_info");
    Require(job.ReadPeaks(peaks, 2) == 2 && peaks[0] == 0f && peaks[1] == 0.125f);
    Call("nota_audio_import_peaks");
    Require(job.ReadPeakTable()[1] == 0.125f);
    Call("nota_audio_import_peak_table");
    Require(job.DetectTempo() == 0);
    Call("nota_audio_import_detect_tempo");
    Require(job.Analyze() is { DurationSeconds: 0.1, Channels: 2, KeyTonic: -1 });
    Call("nota_audio_import_analyze");
}
Call("nota_audio_import_close");
Require(AudioMedia.Analyze(path, 0.01) is { DurationSeconds: 0.1, Channels: 2 });
Call("nota_sample_analyze_file");
Require(AudioMedia.DecodeMono(path, 0.01, out double sampleRate) is { Length: 480 } mono && mono[257] == .125f && sampleRate == 48000);
Call("nota_file_decode_mono");

string font = Path.Combine(Path.GetDirectoryName(args[0])!, "c-work", "試験.sf2");
Require(Sf2Native.Inspect(font).Contains("preset 2\t4\t0\tPulse\n", StringComparison.Ordinal));
Call("nota_sf2_inspect");
Require(Sf2Native.Inspect(File.ReadAllBytes(font)).StartsWith("status 0\tSynthetic%25\n", StringComparison.Ordinal));
Call("nota_sf2_inspect_bytes");
Require(Sf2Native.ImportPreset(font, 2, 4).Contains("file 0\t0\t0\n", StringComparison.Ordinal));
Call("nota_sf2_import_preset");
