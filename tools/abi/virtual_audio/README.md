<!-- SPDX-License-Identifier: AGPL-3.0-only -->

# Virtual audio loopback C ABI probe

Run in a disposable, hardware-isolated Linux sandbox or 64-bit Wine prefix.
Expose only virtual audio endpoints and no host audio server socket, ALSA
hardware device, or personal configuration. Use a private temporary directory
for the engine's recording files. Keep `NOTA_DATA_DIR` unset and set
`NDMS_VIRTUAL_AUDIO_DISPOSABLE=1` only after verifying the routing in the sandbox.

Supply a 48 kHz stereo virtual output and its stereo loopback input. For
PulseAudio, route a private null sink to its monitor source. The ABI can select
PulseAudio endpoints directly when exposed by the engine, or use ALSA PCM
aliases configured to route to that same private sink and monitor. For ALSA
loopback use the paired virtual PCM endpoints. For Wine, expose the private
sink and monitor as WASAPI playback and capture endpoints. Verify the routing
before execution since the ABI reports endpoint names and UIDs without
identifying which devices are virtual.

Use the original ea4778c2d0b1048340542d955fdaec28642636e7
`src/native/nota.engine/modules/c_abi/include` as `NOTA_SDK_INCLUDE`.

```sh
cc -std=c11 -Wall -Wextra -Werror -I "$NOTA_SDK_INCLUDE" probe.c -ldl -lm -o probe
x86_64-w64-mingw32-gcc -std=c11 -Wall -Wextra -Werror -I "$NOTA_SDK_INCLUDE" probe.c -lm -o probe.exe
```

Pass the absolute path of the NDMS engine library. Use `--list` inside the
sandbox to obtain exact selectors. Supply one output and one input name or UID.
Prefer UIDs when display names repeat. Run with an external timeout to also
bound time spent inside library and device-open calls.

```sh
export NDMS_VIRTUAL_AUDIO_DISPOSABLE=1
timeout -k 2s 20s ./probe /fixture/libnota_engine.so --list
timeout -k 2s 20s ./probe /fixture/libnota_engine.so "$VIRTUAL_OUTPUT_UID" "$VIRTUAL_INPUT_UID"
timeout -k 2s 20s wine probe.exe 'C:\fixture\nota.engine.dll' "$VIRTUAL_OUTPUT_UID" "$VIRTUAL_INPUT_UID"
```

The probe sends 730 Hz followed by 1130 Hz through the ABI's output test
tone and records the stereo input on an armed audio track with input monitoring
disabled. It checks advancing transport and capture, the finalized clip's
geometry, and ordered tone energy on both PCM channels. The fixed ABI reports
unknown device latency as zero on this backend. The probe verifies that such
latency leaves the clip untrimmed at the transport origin. Measured hardware
latency is outside this check.

Run `probe /absolute/path/libnota_engine.so --no-output` on Linux with no
hardware, audio server or working default PCM. The fixed Nota compatibility
contract covers fallback for specified input and output devices, including silent
output when no usable output exists. This probe checks the software clock and
the missing-output fallback. It also checks NDMS Linux regressions separately:
the default-output reason matches `no default audio output device` ignoring
case, the explicit missing-output reason contains `NDMS_MISSING`, and the
reason becomes an empty string after stopping each path. These exact reason and
state checks are NDMS regressions, not fixed Nota compatibility requirements.
On Wine use
`probe.exe <absolute-DLL> <virtual-output-UID> --wasapi-cycle` to request
exclusive mode, force a missing endpoint, and reconnect in shared mode.
Check the negotiated mode and fallback reason in the log. A shared fallback
does not establish that an exclusive stream started.

For the loopback test, a missing or ambiguous endpoint, negotiated format mismatch, stream or capture
failure, timeout, or invalid PCM exits nonzero. `probe --self-test` exercises
the PCM validator alone and opens no library or audio endpoints.
