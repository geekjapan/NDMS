// SPDX-License-Identifier: AGPL-3.0-only

using System.Text;
using Nota.Engine;

Require(args.Length == 1);
var path = Path.Combine(args[0], "preview-pulse-managed.wav");
const int frames = 4800;
using (var writer = new BinaryWriter(File.Create(path)))
{
    writer.Write(Encoding.ASCII.GetBytes("RIFF"));
    writer.Write(36 + 4 * frames);
    writer.Write(Encoding.ASCII.GetBytes("WAVEfmt "));
    writer.Write(16);
    writer.Write((ushort)1);
    writer.Write((ushort)2);
    writer.Write(48000);
    writer.Write(192000);
    writer.Write((ushort)4);
    writer.Write((ushort)16);
    writer.Write(Encoding.ASCII.GetBytes("data"));
    writer.Write(4 * frames);
    for (int i = 0; i < frames; ++i)
    {
        writer.Write((short)8192);
        writer.Write((short)16384);
    }
}

using var engine = new Engine();
using var other = new Engine();
var preview = engine.Preview;
var scope = new float[4097];
scope[^1] = 8;
Require(preview.ReadScope(scope) == 4096 && scope.Take(4096).All(value => value == 0) && scope[^1] == 8);
Call("nota_engine_preview_scope");
using (var rig = preview.CreateAuditionRig())
{
    Require(preview.StoreAudition(rig, "empty") && !preview.IsAuditionCached("empty"));
    Require(!preview.PlayAudition("missing"));
    Require(rig.SetSourceFile(path, 0.1));
    Require(rig.Render([], 120, 0.2, 0) >= frames);
    for (int i = 0; i < 32; ++i)
        Require(preview.StoreAudition(rig, $"試聴-{i}"));
    Call("nota_engine_audition_store");
    Require(preview.IsAuditionCached("試聴-0") && !other.Preview.IsAuditionCached("試聴-0"));
    Call("nota_engine_audition_cached");
    Require(preview.PlayAudition("試聴-0", 0.01));
    Require(preview.IsPlaying && Math.Abs(preview.PositionSeconds - 0.01) < 1e-9);
    Call("nota_engine_preview_cached_at");
    var device = new float[256];
    engine.Diagnostics.RenderDeviceBlock(device, 128);
    var tail = new float[128];
    Require(preview.ReadScope(tail) == tail.Length);
    Require(tail[^1] > 0.01f && MathF.Abs(tail[^1] - (device[^2] + device[^1]) * 0.5f) < 1e-6f);
    Require(preview.PositionSeconds > 0.01);
    Require(preview.StoreAudition(rig, "new"));
    Require(preview.IsAuditionCached("試聴-0") && !preview.IsAuditionCached("試聴-1"));
}

Require(preview.PlayAudition("new", -1) && preview.PositionSeconds == 0);
preview.Stop();
Require(!preview.IsPlaying);

static void Call(string name) => Console.WriteLine($"call {name}");
static void Require(bool condition, [System.Runtime.CompilerServices.CallerArgumentExpression(nameof(condition))] string? description = null)
{
    if (!condition) throw new InvalidOperationException($"Audition cache check failed: {description}");
}
