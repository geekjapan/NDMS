// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

Require(PluginHost.RunPdcSelfTest());
Console.WriteLine("call nota_pdc_selftest");
Require(PluginHost.RunFxSelfTest());
Console.WriteLine("call nota_fx_selftest");

using var engine = new Engine();
Require(DeviceChain.RunReverbWrapSelfTest(engine));
Console.WriteLine("call nota_engine_reverb_wrap_selftest");

static void Require(bool result)
{
    if (!result) throw new InvalidOperationException("DSP self-test failed.");
}
