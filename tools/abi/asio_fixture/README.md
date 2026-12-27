<!-- SPDX-License-Identifier: AGPL-3.0-only -->

# Synthetic Windows ASIO fixture

This dependency-free test DLL implements the COM class at
`{8D066640-7BD5-47E6-9B89-ED27A61BF1E3}`. Load the DLL directly in the
isolated Windows test process. Resolve `DllGetClassObject`, ask for
`IID_IClassFactory`, then call `CreateInstance` with the class ID as the
IASIO interface ID. The fixture supports one live driver per process.
It uses in-memory buffers, a worker thread, and a synthetic clock.
Release the driver and class factory before unloading the DLL.

Build with Rust 1.95.0 and the linker for the intended 64-bit Windows target.

```sh
rustc --edition=2024 --crate-type cdylib --crate-name ndms_asio_fixture lib.rs
rustc --edition=2024 --test lib.rs -o fixture_test.exe
```

The driver starts with four input and four output channels, 48 kHz,
128 frames per buffer, Float32LSB, and 128/256 frames of input/output
latency. Input samples are
`((channel + 1) * 128 + (absolute_frame % 256) - 128) / 1024`.
Indices start at zero. The worker fills each registered output half
with 0.75 before calling the host so the test can detect unwritten
channels. The worker alternates halves starting at zero and captures
the submitted PCM after each callback. It uses the time-info callback
when negotiated. Audio buffer access and `outputReady` are synchronous
from the callback. Call lifecycle methods from the control thread.

Resolve the six C ABI exports using the function types in `fixture.h`.

- `ndms_asio_fixture_reset` clears control state, counters, masks and
  captured PCM. It returns 1 when all driver references have been released.
- `ndms_asio_fixture_fail_init` sets the forced init failure flag. A
  failed init returns false and reports "synthetic init failure".
- `ndms_asio_fixture_request_reset` returns 1 when a running stream
  queues a request without one already pending. The worker sends
  `kAsioResetRequest` through the host callback and counts delivery and
  positive replies. Stopping the stream may cancel a pending request.
- `ndms_asio_fixture_request_rate` queues a clock change to 44.1 kHz.
  The callback thread updates the reported rate and notifies the host.
  The new rate lasts until the fixture is reset.
- `ndms_asio_fixture_snapshot` copies the counters, latest registration
  masks and running state. Each mask uses bit N for registered channel N.
  It returns 1 for a valid destination.
- `ndms_asio_fixture_read_output` copies the last completed block for a
  zero-based channel and half into a destination with room for at least
  128 floats. It returns 128 on success and 0 when the block is unavailable
  or the arguments are invalid. A new buffer registration clears output
  availability. Stop and disposal preserve captured PCM.

The worker exits and joins before `stop`, buffer disposal, or the final
release returns. A timing test should poll the counters for completed
blocks rather than assuming timer accuracy under Wine. The fixture
calibrates ABI and PCM behavior.

## Run the C ABI probe in disposable Wine

Use a fresh 64-bit Wine prefix with audio and MIDI hardware inaccessible.
Place the NDMS engine DLL and fixture DLL on a local Windows drive. Register
the fixture in the prefix's ASIO catalog and set its COM `InprocServer32`
default value to the fixture DLL's absolute path. Use the CLSID above.
Set Wine's temporary directory inside the disposable environment. The engine
creates temporary WAVs when it finalizes the synthetic recording.

Set `NOTA_SDK_INCLUDE` to the original Nota header directory
`src/native/nota.engine/modules/c_abi/include` at
`ea4778c2d0b1048340542d955fdaec28642636e7`. From this directory, build with:

```sh
x86_64-w64-mingw32-gcc -std=c11 -Wall -Wextra -Werror -municode \
    -I "$NOTA_SDK_INCLUDE" probe.c -ladvapi32 -o probe.exe
```

Run one mode per process. Leave `NOTA_DATA_DIR` unset.

```sh
NDMS_ASIO_FIXTURE_DISPOSABLE=1 wine probe.exe 'C:\fixtures\nota.engine.dll' \
    'C:\fixtures\ndms_asio_fixture.dll' stream
```

- `stream` reads back staged settings, starts the fixture, then checks channel
  names, latencies, both PCM buffer halves, and the reset event. It reapplies with
  a different output pair and stages 44.1 kHz to verify that the engine clears
  the refused preference and uses the negotiated 48 kHz clock.
- `record` checks the first 896 PCM frames of each recording for stereo inputs
  3 and 4 and mono input 2. It also verifies that the clip skips the first
  384 frames of input and output latency and retains at least 512 frames.
  The simultaneous master capture contains the internal synth and uses
  no device compensation.
- `record-count-in` repeats the recording after a one-bar count-in at 173 BPM.
- `record-reset` interrupts recording with a reset. The first Stop reports
  the device error and preserves the buffered audio.
- `rate` checks that the clock change silences both halves, reports a single
  event, clears the stale rate preference and restarts at 44.1 kHz.
- `preferences` uses an empty Windows temporary directory. A second engine
  restores the last applied settings without opening the driver. A pair
  selected after the last apply stays unsaved.
- `fallback` forces fixture initialization to fail and checks that the engine
  starts silently, reports the fixture's failure reason, and frees the driver.

The probe checks the registered COM DLL path, requires the exact fixture CLSID
as the sole ASIO catalog entry, and requires empty system audio inventories
before applying settings. It makes read-only registry calls. Exit status 0
means all checks for that mode passed. Exit 2 means the invocation was refused.
Exit 1 reports a setup or behavior failure.
