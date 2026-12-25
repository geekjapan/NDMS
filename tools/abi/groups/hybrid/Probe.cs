// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

static void Check(bool condition)
{
    if (!condition) throw new InvalidOperationException("Hybrid diagnostics differed");
}

using var engine = new Engine();
Check(engine.Diagnostics.Lookahead == LookaheadMode.Off);
engine.Diagnostics.Lookahead = LookaheadMode.Auto;
Check(engine.Diagnostics.Lookahead == LookaheadMode.Auto);
var inactive = engine.Diagnostics.ReadLookaheadStatistics();
Check(!inactive.Active && inactive.AnticipativeTracks == 0);
Check(inactive.LookaheadFrames == 4096 && inactive.ChunkFrames > 0);
Check(inactive.CacheHits == 0 && inactive.CacheMisses == 0 && inactive.DropTicks == 0);
engine.Diagnostics.Lookahead = LookaheadMode.Off;
Check(engine.Diagnostics.Lookahead == LookaheadMode.Off);
Console.WriteLine("call nota_engine_set_hybrid_buffering");
Console.WriteLine("call nota_engine_hybrid_buffering");
Console.WriteLine("call nota_engine_hybrid_stats");
