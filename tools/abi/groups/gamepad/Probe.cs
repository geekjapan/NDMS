// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

using var engine = new Engine();
var gamepad = engine.Gamepads;
gamepad.Stop();
gamepad.Stop();
Require(gamepad.Count == 0 && gamepad.GetDevices().Count == 0);
Calls("nota_gamepad_stop", "nota_gamepad_count");

var edges = new[] { new GamepadButtonEdge(true, -1000, 7) };
Require(gamepad.ReadButtonEvents(edges) == 0 && edges[0] == new GamepadButtonEdge(true, -1000, 7));
Calls("nota_gamepad_poll_events");

int[] axes = [-1, -2, -3, -4, -5, -6];
Require(gamepad.ReadAxisValues(0, axes) == 0 && axes.SequenceEqual([-1, -2, -3, -4, -5, -6]));
Require(gamepad.ReadAxisValues(-1, axes) == 0);
Calls("nota_gamepad_axis_values");

static void Require(bool condition)
{
    if (!condition)
        throw new InvalidOperationException("Gamepad ABI assertion failed");
}

static void Calls(params string[] names)
{
    foreach (var name in names)
        Console.WriteLine($"call {name}");
}
