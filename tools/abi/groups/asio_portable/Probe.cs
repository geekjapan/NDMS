// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

if (!AudioIo.RunAsioSelfTest())
    throw new InvalidOperationException("Portable ASIO self-test failed.");
Console.WriteLine("call nota_asio_selftest");
