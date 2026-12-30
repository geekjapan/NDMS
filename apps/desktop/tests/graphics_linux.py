# SPDX-License-Identifier: AGPL-3.0-only
"""Exercise graphics recovery on a private X server with no GPU APIs.

Run python3 apps/desktop/tests/graphics_linux.py target/debug/ndms-desktop
after building. Requires Xvfb, xauth, Openbox, xprop and xdotool. The command
may include a local sandbox runner before the path to the executable.
"""

import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time


def wait_until(predicate, description):
    deadline = time.monotonic() + 35
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(0.1)
    raise TimeoutError(description)


def xdo(*args):
    return subprocess.check_output(["xdotool", *args], text=True).strip()


def visible(pattern):
    return subprocess.run(
        ["xdotool", "search", "--onlyvisible", "--name", pattern],
        text=True, capture_output=True,
    ).stdout.splitlines()


def edit_and_detach(window):
    def fullscreen():
        return "_NET_WM_STATE_FULLSCREEN" in subprocess.check_output(
            ["xprop", "-id", window, "_NET_WM_STATE"], text=True
        )

    xdo("key", "F11")
    wait_until(fullscreen, "enter fullscreen")
    xdo("key", "F11")
    wait_until(lambda: not fullscreen(), "leave fullscreen")
    # Default desktop layout at 1352 x 872 and 100% scale, relative to the client area.
    xdo("sleep", "2", "mousemove", "--window", window, "152", "212", "sleep", "1", "click", "1")
    dirty = lambda: "*" in xdo("getwindowname", window)
    wait_until(dirty, "add instrument")
    for shortcut, changed in [("ctrl+z", False), ("ctrl+shift+z", True), ("ctrl+z", False)]:
        xdo("key", shortcut)
        wait_until(lambda: dirty() == changed, shortcut)

    xdo("key", "ctrl+o")
    picker = wait_until(lambda: visible("Open a Nota project"), "file chooser")[0]
    xdo("windowactivate", "--sync", picker, "key", "Escape")
    wait_until(lambda: not visible("Open a Nota project"), "cancel file chooser")
    xdo("windowactivate", "--sync", window, "sleep", "2")
    # The mixer starts hidden, as in Nota.
    xdo("key", "ctrl+shift+m", "sleep", "1")
    xdo("mousemove", "--window", window, "1276", "572", "sleep", "1", "click", "1")
    mixer = wait_until(lambda: visible("Mixer"), "detached mixer")[0]
    xdo("windowactivate", "--sync", mixer, "key", "alt+F4")
    wait_until(lambda: not visible("Mixer"), "close detached mixer")
    xdo("windowactivate", "--sync", window)


def exercise(command, home, safe):
    config = home / "graphics.json"
    marker = home / "graphics-start.pending"
    settings = b'{"rendering":"vulkan","presentation":"immediate","extra":42}'
    config.write_bytes(settings)
    if safe:
        marker.write_bytes(settings)
    project = home / "Synthetic.nota"
    project.mkdir()
    source = project / "project.json"
    source.write_text(json.dumps({
        "formatVersion": 39,
        "transport": {"bpm": 120},
        "tracks": [{"type": 1, "name": "Synthetic Keys", "instrument": {"kind": 0},
                    "devices": [{"builtinKind": 0}]}],
    }))
    original = source.read_bytes()
    env = dict(
        os.environ,
        NDMS_DESKTOP_STATE_DIR=str(home),
        NDMS_NO_AUDIO_DEVICE="1",
        NDMS_NO_MIDI_DEVICE="1",
    )
    if safe:
        env["NOTA_SAFE_GRAPHICS"] = "yes"
    log = home / "run.log"
    with log.open("w") as output:
        app = subprocess.Popen([*command, "--", project], env=env, stderr=output, stdout=output)
    try:
        window = wait_until(lambda: visible("NDMS.*Synthetic"), "CPU window")[0]
        xdo("windowactivate", "--sync", window, "sleep", "2", "key", "Escape", "sleep", "2")
        assert "CPU · NDMS · Software rasterizer" in log.read_text()
        libraries = Path(f"/proc/{app.pid}/maps").read_text()
        assert all(name not in libraries for name in ("libGLX", "libEGL", "libGLES", "libvulkan"))
        assert config.read_bytes() == settings
        if safe:
            assert marker.read_bytes() == settings
        else:
            assert not marker.exists()
            assert "Could not initialize default graphics" in log.read_text()
            edit_and_detach(window)
        xdo("key", "ctrl+q")
        assert app.wait(timeout=35) == 0
        assert source.read_bytes() == original
        assert (home / "desktop.ron").stat().st_size > 0
        print("PASS", "safe startup" if safe else "Vulkan to default to CPU, editing and detached windows")
    except BaseException:
        print(log.read_text()[-1600:], file=sys.stderr)
        raise
    finally:
        if app.poll() is None:
            app.kill()
            app.wait()


def main(command):
    if not command:
        raise SystemExit(__doc__)
    if command[0] != "--private-display":
        with tempfile.TemporaryDirectory() as profile:
            env = dict(
                PATH=os.defpath, HOME=profile, TMPDIR=profile, LANG="C.UTF-8",
                XDG_RUNTIME_DIR=profile, XDG_CONFIG_HOME=profile, XDG_DATA_HOME=profile,
                XDG_CACHE_HOME=profile, NOTA_FILE_DIALOG="builtin",
                VK_DRIVER_FILES=profile + "/absent.json",
                __EGL_VENDOR_LIBRARY_FILENAMES=profile + "/absent-egl.json",
            )
            subprocess.run([
                "xvfb-run", "-a", "-s", "-screen 0 1600x1050x24 -nolisten tcp -extension GLX",
                sys.executable, __file__, "--private-display", *command,
            ], env=env, check=True)
        return
    wm = subprocess.Popen(["openbox", "--sm-disable"], stdout=subprocess.DEVNULL)
    try:
        time.sleep(0.5)
        for safe in [True, False]:
            with tempfile.TemporaryDirectory() as home:
                exercise(command[1:], Path(home), safe)
    finally:
        wm.terminate()
        wm.wait()


if __name__ == "__main__":
    main(sys.argv[1:])
