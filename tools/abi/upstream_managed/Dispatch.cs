// SPDX-License-Identifier: AGPL-3.0-only

using System.Reflection;
using System.Runtime.ExceptionServices;
using System.Text.Json;
using Nota.Engine;

if (args.Length != 2)
    throw new ArgumentException("Expected one pinned test method and a native data directory.");

if (args[0] == "SoundFontMosaicTests.Run")
{
    string music = Path.GetFullPath(Path.Combine(args[1], "..", "home", "Music"));
    if (Environment.GetFolderPath(Environment.SpecialFolder.MyMusic) != music || !Directory.Exists(music))
        throw new InvalidOperationException("The sample browser requires an isolated Music folder.");
}

Engine.SetDataDirectory(args[1]);
Console.WriteLine($"engine {Engine.Version}");
string[] method = args[0].Split('.');
if (method.Length != 2)
    throw new ArgumentException("Expected Type.Method.");

#if FULL_PROJECT
var tests = Assembly.Load("Nota.SmokeTest");
#else
var tests = Assembly.GetExecutingAssembly();
#endif
// RhythmBankTests is declared in the global namespace of the pinned assembly.
string name = method[0] == "RhythmBankTests" ? method[0] : $"Nota.SmokeTest.{method[0]}";
Type type = tests.GetType(name, throwOnError: true)!;
// Use the non-benchmark overload for the synthetic sampler fixture.
bool slices = args[0] == "SamplerSliceTests.Run";
var entry = type.GetMethod(method[1], BindingFlags.Static | BindingFlags.Public | BindingFlags.NonPublic,
    slices ? [typeof(bool)] : Type.EmptyTypes)
    ?? throw new MissingMethodException(type.Name, method[1]);

int count = 0;
int failures = 0;
try
{
    var result = entry.Invoke(null, slices ? [false] : null);
    IEnumerable<(bool Ok, string Label)> results = result switch
    {
        ValueTuple<bool, string> single => [single],
        IEnumerable<(bool, string)> sequence => sequence,
        _ => throw new InvalidOperationException($"Unsupported test result from {args[0]}.")
    };
    foreach (var (ok, label) in results)
    {
        var data = JsonSerializer.Serialize(new { index = ++count, ok, label });
        Console.WriteLine($"result {data}");
        if (!ok)
            failures++;
    }
}
catch (TargetInvocationException error) when (error.InnerException is not null)
{
    ExceptionDispatchInfo.Capture(error.InnerException).Throw();
}
Console.WriteLine($"done {count}");
return failures == 0 && count > 0 ? 0 : 1;
