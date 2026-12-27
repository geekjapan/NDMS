# P26 browser compatibility check

Run `tools/reference/remote/run.sh /path/to/nota` from a Unix host with Rust, Node, npm, Python 3.11+, Playwright and headless Chromium available. The checkout must contain Nota commit `ea4778c2d0b1048340542d955fdaec28642636e7`. The runner extracts the pinned web sources and theme files into temporary storage, builds them with the pinned npm lock, runs their native unit tests, and compiles a fixture against the current NDMS workspace crates.

Set `REMOTE_NPM_CACHE` to a populated npm cache directory for an offline build. The runner copies the cache into its temporary directory. Alternatively set `REMOTE_NPM_FETCH=1` to fetch public dependencies without a user npm configuration. `PLAYWRIGHT_MODULE` can point to an existing Playwright package and `CHROMIUM_EXECUTABLE` can select an existing compatible Chromium installation. `REMOTE_CARGO_CACHE` optionally seeds the temporary target directory from an existing target directory.

The runner builds the same Rust server source twice in a temporary crate. One build embeds the unmodified Svelte distribution and the other embeds the current NDMS assets. Both clients load over regular HTTP and use the actual server WebSocket on IPv4 loopback. The fixture delivers freshly generated pairing values to the browser harness over a separate private pipe and outputs only sanitized event metadata. The browser uses two fresh nonpersistent contexts per client build. Service workers, external asset requests and browser audio output are disabled for the probe. The temporary build and browser profiles are removed on normal completion.

The check covers the pairing forms, individual note attack and release, play-only permission, owner authorization and restriction, shared transport state, overlapping notes from two peers, release on the selected peer's disconnection, and reconnect behavior. The pinned client exercises manual reconnection with its prior authorization after a host kick. The embedded client reconnects after a transport interruption and retains the host grant. An explicit host kick clears the embedded client's browser grant, and reloading returns to pairing. With two held notes, the pinned client runs its existing hidden-document release handler and the embedded client uses its Release notes button. The embedded client must send a panic packet. Both clients switch to landscape with two held notes, cancel both touches, and return to portrait. The host checks that one mixer gesture creates one undo step. The probe dispatches a real touch on the Modulation slider, checks the track, peer, controller, channel and value, then assigns an articulation to two selected notes and leaves the third unchanged. One host Undo restores the mixed selection. During the second peer's drag only the first peer sees the holder's label. Revoking control must clear the label and the preview without a commit.

Both clients follow the host to another track and switch tracks with their own controls. The host verifies the target of each note attack and release. The probe closes the live WebSocket without an owner kick and waits for automatic reconnection with the existing identity and play-only access. The host changes the theme, queued scene, clip states and alternate track's macro value while the peer is disconnected. The browser compares its visible theme and accent, numbered scene labels and queued or playing states, and track-specific macro values before and after reconnect. It also verifies that the explicit track selection and disabled follow preference survive the interruption, and that notes still reach the selected track. The second client also reloads the tab and must regain its host-confirmed control access with exactly one hello and no extra pairing. Custom scene titles are absent from the pinned session packet and are reported as unsupported.

For each client the probe measures 40 single touches. It times the Rust note-on action and the first block of software PCM above a peak of 0.001. Both intervals start at dispatch in the browser driver and end when the driver receives the corresponding report. They include browser delivery, the loopback WebSocket, 4 ms host polling and the return pipe. Element lookup and the warm-up tap are excluded.

The fixture compiles the desktop's [remote MIDI input handler](../../../apps/desktop/src/playback/remote/input.rs) and passes its events through the live queue to the built-in synth. The host loop schedules 128 stereo frames every 128/48,000 seconds. The probe waits for three consecutive blocks below 0.000001 after release before the next touch. Each touch must produce exactly one attack and one return to silence. No MIDI or audio device is opened.

This is a loopback browser compatibility result. Physical Safari and Android devices, LAN and USB paths, hardware output, and end-to-end latency require separate verification.

## Desktop access modes

Remote starts stopped. **Start on this computer** listens only on `127.0.0.1`. Leave the TCP port blank for an available port or set a fixed port for a local forward.

For **Private network · unencrypted HTTP**, enter the computer's assigned RFC 1918 IPv4 address and the exact private IPv4 addresses of the allowed clients. The server compares each client's TCP source address with this list. The client should open the numeric HTTP address shown in Remote. The matching HTTP origin is required for the browser WebSocket. NDMS does not discover phones or open a wildcard listener. Private network mode requires fresh confirmation on each start, and starting or stopping it invalidates earlier pairing and control grants.

Pairing codes, session tokens, project data and commands travel in plaintext in private network mode. Anyone able to monitor or interfere with the chosen network may read or alter that traffic. Use this mode only on a trusted network, stop it before changing networks, and avoid router port forwarding. The host offers a pairing code only when requested. It keeps trusted devices in memory. The embedded client uses session storage on that origin so the same tab can reload. Disconnecting, a host kick or revocation clears the stored grant. If storage is disabled, automatic reconnection works only while the page is open. The embedded client does not save the code or project snapshots.

### USB loopback forwarding

For a trusted, already-authorized Android device with ADB over USB, enter an unused fixed port such as `7788` and choose **Start on this computer**. Use an identical device port so the device's HTTP Host and Origin match the host listener.

```sh
adb reverse tcp:7788 tcp:7788
```

Open `http://127.0.0.1:7788/` on the device and enter the pairing code in the Remote form. Stop Remote and remove the forward when finished.

```sh
adb reverse --remove tcp:7788
```

The browser can still show Wi-Fi because the server sees TCP loopback regardless of the forwarded connection's transport. The probe exercises loopback and listener policy. [Android documentation on reverse port forwarding](https://developer.android.com/develop/ui/views/layout/webapps/access-local-server)
