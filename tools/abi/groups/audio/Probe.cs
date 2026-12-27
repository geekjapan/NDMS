// SPDX-License-Identifier: AGPL-3.0-only

using Nota.Engine;

using var engine = new Engine();
var audio = engine.Audio;
bool supportsAsio = OperatingSystem.IsWindows() && Environment.Is64BitProcess;
Require(AudioIo.IsAsioAvailable == supportsAsio);
Require(audio.Backend == AudioBackend.Wasapi && audio.ActiveBackend == AudioBackend.Wasapi);
audio.SetBackend(AudioBackend.Asio);
Require(audio.Backend == (supportsAsio ? AudioBackend.Asio : AudioBackend.Wasapi) &&
    audio.ActiveBackend == AudioBackend.Wasapi);
Calls("nota_audio_asio_available", "nota_audio_set_system", "nota_audio_system", "nota_audio_active_system");
const string missingDriver = "fake:unavailable";
audio.SetAsioDriver(missingDriver);
Require(audio.AsioDriver == (supportsAsio ? missingDriver : ""));
audio.SetAsioDriver(null);
Require(audio.AsioDriver == "");
Calls("nota_audio_set_asio_driver", "nota_audio_asio_driver");
foreach (bool input in new[] { false, true })
{
    Require(audio.GetAsioChannels(input).Count == 0);
    audio.SetAsioPair(input, 4);
    Require(audio.GetAsioPair(input) == (supportsAsio ? 4 : 0));
}
Calls("nota_audio_asio_channel_count", "nota_audio_set_asio_pair", "nota_audio_asio_pair");
Require(!audio.TryOpenAsioControlPanel() && !audio.IsAsioControlPanelOpen);
Calls("nota_audio_asio_open_control_panel", "nota_audio_asio_panel_open");
Require(audio.InputLatencyFrames == 0);
engine.Diagnostics.SetTestInputDevice(4);
Require(audio.InputLatencyFrames == 0);
engine.Diagnostics.SetTestInputDevice(0);
Calls("nota_audio_input_latency_frames");

audio.SetOutputDevice("確認出力");
audio.SetInputDevice("確認入力");
audio.SetBufferFrames(128);
audio.SetSampleRate(96000);
audio.SetWasapiExclusive(true);
Require(audio.GetConfiguration() == new AudioConfiguration("確認出力", "確認入力", 96000, 128, true));
Calls("nota_audio_set_output_device", "nota_audio_set_input_device",
    "nota_audio_set_buffer_frames", "nota_audio_set_sample_rate", "nota_audio_set_wasapi_exclusive",
    "nota_audio_output_device", "nota_audio_input_device", "nota_audio_sample_rate",
    "nota_audio_buffer_frames", "nota_audio_wasapi_exclusive");
var defaultInput = audio.EffectiveInputUid;
var defaultOutput = audio.EffectiveOutputUid;
audio.SetInputDevice("");
audio.SetOutputDevice("");
Require(audio.EffectiveInputUid == defaultInput && audio.EffectiveOutputUid == defaultOutput);
audio.SetInputDevice("確認入力");
audio.SetOutputDevice("確認出力");
Calls("nota_audio_effective_input_uid", "nota_audio_effective_output_uid");
Require(audio.NegotiatedSampleRate == 0 && audio.NegotiatedBufferFrames == 0);
Calls("nota_audio_negotiated_sample_rate", "nota_audio_negotiated_buffer_frames");
Require(!audio.ExclusiveFallback && !audio.SilentFallback && audio.FallbackReason == "");
Calls("nota_audio_exclusive_fallback", "nota_audio_silent_fallback", "nota_audio_fallback_reason");
Require(audio.OutputLatencyFrames == 0 && audio.PollDeviceEvent() == AudioIoEvent.None);
Calls("nota_audio_output_latency_frames", "nota_audio_poll_device_event");

var midi = engine.Midi;
const string name = "仮想パッド";
const string uid = "test:仮想パッド";
midi.SetInputEnabled(uid, false);
Require(!midi.IsInputEnabled(uid));
midi.SetInputEnabled(uid, true);
Require(midi.IsInputEnabled(uid));
Calls("nota_midi_set_input_enabled", "nota_midi_input_enabled");
midi.SetMpe(true, 24);
Require(midi.GetMpe() == (true, 24));
midi.ApplySettings();
Calls("nota_midi_set_mpe", "nota_midi_mpe_enabled", "nota_midi_mpe_bend_range", "nota_midi_apply");

uint before = MidiIo.PortsGeneration;
int source = midi.AddTestPort(name);
Require(source == 15);
Require(midi.GetPorts().Single() == new MidiPort(uid, name, source, uid, false));
Require(midi.GetOutputs().Single() == new ConnectedDevice(uid, name));
Calls("nota_midi_test_port_add", "nota_midi_port_count", "nota_midi_port_source",
    "nota_midi_port_uid", "nota_midi_port_name", "nota_midi_port_output_uid",
    "nota_midi_port_over_limit", "nota_midi_output_count", "nota_midi_output_uid", "nota_midi_output_name");

Require(midi.TrySetClaims([new MidiMessageClaim(source, false, 0xb0, 2, 20)]));
Require(!midi.TrySetClaims([new MidiMessageClaim(-1, true, 0, 0, 0)]));
Require(midi.TryInjectTestMessage(source, [0xb2, 20, 30, 21, 40]));
var surface = new int[5];
var learn = new int[4];
Require(midi.ReadSurfaceEvents(surface) == 1 && surface.SequenceEqual([source, 0xb0, 2, 20, 30]));
Require(midi.ReadControlEvents(learn) == 1 && learn.SequenceEqual([0, 2, 21, 40]));
midi.SetLearnListening(true);
Require(midi.TryInjectTestMessage(source, [0xb2, 20, 60]));
Require(midi.ReadControlEvents(learn) == 1 && learn.SequenceEqual([0, 2, 20, 60]));
Require(midi.DroppedSurfaceEvents == 0);
Calls("nota_midi_set_claims", "nota_midi_set_learn_listening", "nota_midi_poll_control_events",
    "nota_midi_poll_surface_events", "nota_midi_surface_dropped");

Require(midi.TryInjectTestMessage(source, [0xf0, 1]));
Require(midi.TryInjectTestMessage(source, [2, 0xf7]));
var bytes = new byte[4];
Require(midi.ReadSysex(out int origin, bytes) == 4 && origin == source && bytes.SequenceEqual(new byte[] {0xf0, 1, 2, 0xf7}));
Calls("nota_midi_poll_sysex");
Require(midi.TrySend(uid, [0x92, 36, 1]));
Require(!midi.TrySend("test:missing", [0x92, 36, 1]));
Require(midi.ReadTestMessages(source, bytes) == 3 && bytes.AsSpan(0, 3).SequenceEqual(new byte[] {0x92, 36, 1}));
var sent = midi.ReadTestOutput(name).Single();
Require(sent.Bytes.SequenceEqual(new byte[] {0x92, 36, 1}) && sent.DueNanoseconds == 0);
Calls("nota_midi_send", "nota_midi_test_take_sent", "nota_midi_test_output_read");

Require(midi.RemoveTestPort(name) && !midi.RemoveTestPort(name));
Require(MidiIo.PortsGeneration != before);
Require(!midi.TryInjectTestMessage(source, [0xb2, 20, 30]));
Require(midi.GetPorts().Count == 0 && midi.AddTestPort(name) == source);
Calls("nota_midi_test_port_remove", "nota_midi_ports_generation", "nota_midi_test_inject");
Require(MidiIo.RunMpeSelfTest() == 0 && MidiIo.RunSurfaceSelfTest() == 0 && MidiIo.RunIndexSelfTest(50) == 0);
Calls("nota_mpe_selftest", "nota_midi_surface_selftest", "nota_engine_midi_index_selftest");

static void Require(bool condition)
{
    if (!condition)
        throw new InvalidOperationException("Audio ABI assertion failed");
}

static void Calls(params string[] names)
{
    foreach (var name in names)
        Console.WriteLine($"call {name}");
}
