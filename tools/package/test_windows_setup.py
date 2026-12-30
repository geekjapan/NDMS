# SPDX-License-Identifier: AGPL-3.0-only
"""Follow packaging/windows/ndms.nsi in a temporary folder, without Windows or makensis.

The model below knows only the NSIS commands that the script uses and fails on any other.
packaging/windows/test_setup.py runs the same cases with the real tools where they exist.
"""

from pathlib import Path
import re
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True

from package import CONFIG, file_inventory, file_names
from windows_setup import UNINSTALLER, setup_files, without_uninstaller

SCRIPT = CONFIG / "windows/ndms.nsi"
KEY = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\NDMS"
PROGRAMS = file_names("windows")


def words(line):
    return [word[1:-1] if word[0] in "\"'`" else word
            for word in re.findall(r"\"[^\"]*\"|'[^']*'|`[^`]*`|\S+", line)]


class Setup:
    """One compiled setup: the script, its file list and the stage it was built from."""

    def __init__(self, stage):
        self.payload = {path.relative_to(stage).as_posix(): path.read_bytes()
                        for path in stage.rglob("*") if path.is_file()}
        self.defines = {"STAGE": "STAGE", "VERSION": "0", "OUTPUT": "OUT"}
        self.macros, self.sections, self.top = {}, {}, []
        self.read(setup_files(file_inventory(stage), PROGRAMS))
        self.read(SCRIPT.read_text(encoding="utf-8"))

    def read(self, text):
        body = None
        for line in text.splitlines():
            line = line.strip()
            if not line or line.startswith(";"):
                continue
            first, *rest = words(line)
            if first == "!macro":
                body = []
                self.macros[rest[0]] = (rest[1:], body)
            elif first == "Section":
                body = self.sections[rest[0]] = []
            elif first in ("!macroend", "SectionEnd"):
                body = None
            elif body is not None:
                body.append(line)
            elif first == "!define":
                self.defines[rest[0]] = rest[1]
            else:
                self.top.append(line)

    def expand(self, lines, values):
        for line in lines:
            line = re.sub(r"\$\{(\w+)\}", lambda name: values.get(name[1], name[0]), line)
            row = words(line)
            if row[0] != "!insertmacro":
                yield row
                continue
            names, body = self.macros[row[1]]
            yield from self.expand(body, {**values, **dict(zip(names, row[2:], strict=True))})

    def compile(self, section):
        """Turn LogicLib blocks into jumps."""
        code, open_blocks, rows = [], [], list(self.expand(self.sections[section], self.defines))
        for row in rows:
            word = row[0]
            if word in ("${If}", "${IfNot}"):
                open_blocks.append([len(code), []])
                code.append(["unless", [row[1:]], None, word == "${IfNot}"])
            elif word == "${OrIf}":
                code[open_blocks[-1][0]][1].append(row[1:])
            elif word in ("${ElseIf}", "${Else}"):
                block = open_blocks[-1]
                block[1].append(len(code))
                code.append(["jump", None])
                code[block[0]][2] = len(code)
                block[0] = None
                if word == "${ElseIf}":
                    block[0] = len(code)
                    code.append(["unless", [row[1:]], None, False])
            elif word == "${EndIf}":
                test, ends = open_blocks.pop()
                if test is not None:
                    code[test][2] = len(code)
                for end in ends:
                    code[end][1] = len(code)
            else:
                code.append(row)
        assert not open_blocks
        return code


class Windows:
    """The part of a user's Windows that the setup touches, kept in a folder."""

    def __init__(self, root):
        self.root, self.registry, self.uninstallers = root, {}, {}
        self.locked, self.deleted, self.broken = set(), [], set()
        for folder in ("Local", "Menu", "Temp", "Roaming"):
            (root / folder).mkdir()
        self.installed = root / "Local/Programs/NDMS"
        self.shortcut = root / "Menu/NDMS.lnk"

    def path(self, name):
        assert name.startswith("C:\\") and "*" not in name and ".." not in name, name
        return self.root / name[3:].replace("\\", "/")

    def name(self, path):
        return "C:\\" + path.relative_to(self.root).as_posix().replace("/", "\\")

    def run(self, setup, section="NDMS", parameters="", folder=None):
        """Return the exit code."""
        var = {"$LOCALAPPDATA": r"C:\Local", "$SMPROGRAMS": r"C:\Menu", "$TEMP": r"C:\Temp",
               "$INSTDIR": self.name(folder or self.installed), "$EXEDIR": self.name(folder or self.root),
               "$OUTDIR": "", **{f"${digit}": "" for digit in range(10)}}
        code = setup.compile(section)
        labels = {row[0][:-1]: index for index, row in enumerate(code) if len(row) == 1 and row[0].endswith(":")}
        errors, level, at = False, 0, 0

        def value(word):
            return re.sub(r"\$[A-Z]+|\$\d", lambda name: var[name[0]], word)

        def exists(word):
            if word.endswith("\\*.*"):
                return self.path(word[:-4]).is_dir()
            return self.path(word).exists()

        def test(condition):
            nonlocal errors
            if condition == ["${Errors}"]:
                found, errors = errors, False
                return found
            if condition[0] == "${FileExists}":
                return exists(value(condition[1]))
            left, equal, right = condition
            assert equal == "=="
            return value(left).lower() == value(right).lower()

        while at < len(code):
            row = code[at]
            word, at = row[0], at + 1
            args = [value(arg) for arg in row[1:] if isinstance(arg, str)]
            goto = None
            if word.endswith(":") and word[:-1] in labels:
                continue
            if word == "unless":
                # LogicLib stops at the first condition that holds.
                if any(test(condition) for condition in row[1]) == row[3]:
                    at = row[2]
            elif word == "jump":
                at = row[1]
            elif word == "Goto":
                goto = args[0]
            elif word == "StrCpy":
                var[row[1]] = args[1]
            elif word == "StrCmp":
                goto = [*args[2:], "0"][args[0].lower() != args[1].lower()]
            elif word == "IfErrors":
                goto = [*args, "0"][not errors]
                errors = False
            elif word == "IfFileExists":
                goto = [*args[1:], "0"][not exists(args[0])]
            elif word == "ClearErrors":
                errors = False
            elif word == "${GetParameters}":
                var[row[1]] = parameters
            elif word == "${GetOptions}":
                errors = args[1] not in args[0].split()
            elif word == "SetErrorLevel":
                level = int(args[0])
            elif word == "Abort":
                return level or 2
            elif word == "MessageBox":
                assert row[-2:] == ["/SD", "IDOK"], row
            elif word == "SetOutPath":
                var["$OUTDIR"] = args[0]
                self.path(args[0]).mkdir(parents=True, exist_ok=True)
            elif word == "File":
                source = args[0].removeprefix("STAGE\\").replace("\\", "/")
                target = self.path(var["$OUTDIR"]) / source.rpartition("/")[2]
                if source in self.broken:
                    errors = True
                elif not target.exists():  # SetOverwrite off
                    target.write_bytes(setup.payload[source])
            elif word == "WriteUninstaller":
                content = f"uninstaller {len(self.uninstallers)}".encode()
                self.uninstallers[content] = setup
                self.path(args[0]).write_bytes(content)
            elif word == "Rename":
                source, target = map(self.path, args)
                if target.exists():
                    errors = True
                else:
                    source.rename(target)
            elif word == "FileOpen":
                errors = errors or self.path(args[1]) in self.locked
            elif word == "FileClose":
                pass
            elif word == "Delete":
                target = self.path(args[0])
                if target in self.locked:
                    errors = True
                elif target.is_file():
                    target.unlink()
                    self.deleted.append(target)
            elif word == "RMDir":
                target = self.path(args[0])
                if not target.is_dir() or any(target.iterdir()):
                    errors = True
                else:
                    target.rmdir()
            elif word == "CreateShortCut":
                self.path(args[0]).write_text(args[1], encoding="utf-8")
            elif word in ("WriteRegStr", "WriteRegDWORD"):
                self.registry.setdefault((args[0], args[1]), {})[args[2]] = args[3]
            elif word == "ReadRegDWORD":
                var[row[1]] = self.registry.get((args[1], args[2]), {}).get(args[3], "")
            elif word == "DeleteRegKey":
                self.registry.pop((args[0], args[1]), None)
            elif word == "ExecWait":
                program, options = re.fullmatch(r'"([^"]+)" (.+)', args[0]).groups()
                options, folder_name = options.split(" _?=")
                assert self.path(program).parent == self.path(folder_name)
                var[row[2]] = str(self.uninstall(options, self.path(folder_name)))
            else:
                raise AssertionError(f"The model does not know: {row}")
            if goto is not None and goto != "0":
                at = labels[goto]
        return level

    def uninstall(self, parameters="", folder=None):
        folder = folder or self.installed
        setup = self.uninstallers[(folder / UNINSTALLER).read_bytes()]
        return self.run(setup, "Uninstall", parameters, folder)

    def files(self, folder=None):
        folder = folder or self.root
        return {path.relative_to(folder).as_posix(): path.read_bytes()
                for path in folder.rglob("*") if path.is_file()}


class WindowsSetupTest(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.scratch = Path(scratch.name)
        root = self.scratch / "windows"
        root.mkdir()
        self.windows = Windows(root)
        self.old = self.setup("1.0.0", "licenses/dropped.txt", "licenses/notices/a-1.0+x/LICENSE")
        self.new = self.setup("2.0.0", "licenses/added.txt", "licenses/notices/b-2.0/COPYING")

    def setup(self, version, *extra):
        stage = self.scratch / version / "NDMS"
        for name in (*PROGRAMS, "licenses/LICENSE", "licenses/package.json", *extra):
            path = stage / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(f"{version} {name}", encoding="utf-8")
        return Setup(stage)

    def write(self, name, text="mine"):
        path = self.windows.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8")
        return path

    def own_files(self):
        """Songs, settings and recovery data, in their folders and in the install itself."""
        return [self.write(name, f"mine {name}") for name in (
            "Roaming/io.github.geekjapan.ndms/settings.json", "Roaming/io.github.geekjapan.ndms/recovery/song/journal",
            "Roaming/io.github.geekjapan.ndms/recordings/take.wav", "Music/song.ndms/state.sqlite3",
            "Local/Programs/NDMS/personal.ndms/state.sqlite3", "Local/Programs/NDMS/licenses/my-note.txt",
            "Local/Programs/NDMS/licenses/notices/mine/take.wav", "Local/Programs/other/ndms.exe",
        )]

    def assert_installed(self, setup, *own):
        files = self.windows.files(self.windows.installed)
        self.assertEqual(self.windows.uninstallers[files.pop(UNINSTALLER)], setup)
        for path in own:
            if path.is_relative_to(self.windows.installed):
                del files[path.relative_to(self.windows.installed).as_posix()]
        self.assertEqual(files, setup.payload)

    def test_the_list_holds_exactly_the_staged_files(self):
        stage = self.scratch / "2.0.0/NDMS"
        rows = self.new.macros["NDMS_FILES"][1]
        listed = [words(row)[2] + "\\" + words(row)[3] for row in rows]
        self.assertEqual([name[1:].replace("\\", "/") for name in listed], sorted(file_inventory(stage)))
        folders = [words(row)[2] for row in self.new.macros["NDMS_FOLDERS"][1]]
        self.assertEqual({name[1:].replace("\\", "/") for name in folders},
                         {path.relative_to(stage).as_posix() for path in stage.rglob("*") if path.is_dir()})
        for index, folder in enumerate(folders):
            self.assertFalse(any(later.startswith(folder + "\\") for later in folders[index:]), folders)

    def test_names_that_windows_or_nsis_would_change_are_refused(self):
        for name in ("licenses/a?.txt", "licenses/*", "licenses/$0", 'licenses/"', "licenses/a\\b", "licenses/con.txt",
                     "licenses/ends.", "licenses/../x", "licenses/[a]", "licenses/\N{SNOWMAN}", "LICENSES/license",
                     "uninstall.exe", "licenses", "Licenses"):
            with self.subTest(name), self.assertRaises(ValueError):
                setup_files([*PROGRAMS, "licenses/LICENSE", name], PROGRAMS)

    def test_the_script_deletes_only_listed_names(self):
        text = SCRIPT.read_text(encoding="utf-8")
        removals = {line.strip() for line in text.splitlines()
                    if re.match(r"\s*(?:Delete|RMDir|DeleteReg\w+)\b", line)}
        self.assertEqual(removals, {
            r'Delete "$INSTDIR${FOLDER}\${NAME}"', r'Delete "$INSTDIR\${UNINSTALLER}"', r'Delete "$SMPROGRAMS\NDMS.lnk"',
            r'RMDir "$INSTDIR${FOLDER}"', r'RMDir "$INSTDIR"', r'DeleteRegKey HKCU "${KEY}"',
        })
        self.assertIn("SetOverwrite off", self.new.top)
        self.assertIn("RequestExecutionLevel user", self.new.top)
        self.assertEqual(self.new.defines["KEY"], KEY)
        self.assertEqual(self.new.defines["UNINSTALLER"], UNINSTALLER)

    def test_install_and_removal_leave_nothing_behind(self):
        before = self.windows.files()
        for parameters in ("", "/S"):
            self.assertEqual(self.windows.run(self.old, parameters=parameters), 0)
            self.assert_installed(self.old)
            self.assertEqual(self.windows.shortcut.read_text(), r"C:\Local\Programs\NDMS\ndms-desktop.exe")
            self.assertEqual(self.windows.registry["HKCU", KEY]["UninstallString"],
                             r'"C:\Local\Programs\NDMS\Uninstall.exe"')
            self.assertEqual(self.windows.uninstall(), 0)
            self.assertEqual(self.windows.files(), before)
            self.assertFalse(self.windows.installed.exists())
            self.assertEqual(self.windows.registry, {})

    def test_an_update_replaces_the_program_and_keeps_every_file_of_the_user(self):
        self.windows.run(self.old)
        own = self.own_files()
        contents = [path.read_bytes() for path in own]
        same_name = self.write("Local/Programs/NDMS/licenses/added.txt", "mine")
        self.windows.deleted.clear()
        self.assertEqual(self.windows.run(self.new), 0)
        kept = same_name.with_name("added.txt.ndms-kept")
        self.assertEqual(kept.read_text(), "mine")
        self.assert_installed(self.new, *own, kept)
        self.assertEqual({path.relative_to(self.windows.installed).as_posix() for path in self.windows.deleted},
                         {*self.old.payload, UNINSTALLER})
        self.assertEqual(self.windows.run(self.new), 0)
        self.assert_installed(self.new, *own, kept)

        self.windows.deleted.clear()
        self.assertEqual(self.windows.uninstall("/S"), 0)
        self.assertEqual({path for path in self.windows.deleted},
                         {self.windows.installed / name for name in (*self.new.payload, UNINSTALLER)}
                         | {self.windows.shortcut})
        self.assertEqual([path.read_bytes() for path in own], contents)
        self.assertEqual(kept.read_text(), "mine")
        self.assertEqual(self.windows.run(self.new), 0)
        self.assert_installed(self.new, *own, kept)

    def test_a_running_program_stops_update_and_removal_before_any_change(self):
        self.windows.run(self.old)
        before = self.windows.files()
        for name in PROGRAMS:
            self.windows.locked = {self.windows.installed / name}
            self.assertNotEqual(self.windows.run(self.new), 0)
            self.assertNotEqual(self.windows.uninstall(), 0)
            self.assertEqual(self.windows.files(), before)
        self.windows.locked = set()
        self.assertEqual(self.windows.run(self.new), 0)
        self.assert_installed(self.new)

    def test_a_broken_off_update_or_removal_can_be_repeated(self):
        self.windows.run(self.old)
        own = self.own_files()
        self.windows.locked = {self.windows.installed / "licenses/LICENSE"}
        self.assertNotEqual(self.windows.run(self.new), 0)
        self.assertNotEqual(self.windows.uninstall(), 0)
        self.windows.locked = set()
        self.windows.broken = {"licenses/LICENSE"}
        self.assertNotEqual(self.windows.run(self.new), 0)
        self.windows.broken = set()
        self.assertEqual(self.windows.run(self.new), 0)
        self.assert_installed(self.new, *own)
        self.assertEqual(self.windows.uninstall(), 0)
        self.assertEqual(self.windows.run(self.new), 0)

    def test_an_install_without_an_uninstaller_is_left_alone(self):
        self.windows.run(self.old)
        (self.windows.installed / UNINSTALLER).unlink()
        before = self.windows.files()
        self.assertNotEqual(self.windows.run(self.new), 0)
        self.assertEqual(self.windows.files(), before)

    def test_a_shortcut_of_the_user_survives_install_and_removal(self):
        self.windows.shortcut.write_text("mine")
        self.windows.run(self.old)
        self.windows.run(self.new)
        self.assertEqual(self.windows.uninstall(), 0)
        self.assertEqual(self.windows.shortcut.read_text(), "mine")

    def test_the_updater_of_the_app_gets_a_folder_with_its_own_uninstaller(self):
        self.windows.run(self.old)
        before = self.windows.files()
        scratch = self.windows.root / "Local/Programs/.ndms-update-x"
        scratch.mkdir()
        stage = "/S /NDMS-STAGE"
        self.assertEqual(self.windows.run(self.new, parameters=stage, folder=scratch), 0)
        staged = self.windows.files(scratch / "NDMS")
        self.assertNotEqual(self.windows.run(self.new, parameters=stage, folder=scratch), 0)
        self.assertEqual(self.windows.files(scratch / "NDMS"), staged)
        self.assertEqual({name: data for name, data in self.windows.files().items()
                          if ".ndms-update-x" not in name}, before)
        self.assertNotEqual(self.windows.run(self.new, parameters="/S /D=C:\\Other"), 0)

        # The app swaps the folders, as apply_pending does.
        self.windows.installed.rename(scratch / "previous")
        (scratch / "NDMS").rename(self.windows.installed)
        self.assert_installed(self.new)
        previous = self.windows.files(scratch / "previous")
        self.assertNotEqual(self.windows.uninstall(folder=scratch / "previous"), 0)
        self.assertEqual(self.windows.files(scratch / "previous"), previous)
        self.assertEqual(self.windows.uninstall(), 0)
        self.assertFalse(self.windows.installed.exists())
        self.assertFalse(self.windows.shortcut.exists())
        self.assertEqual(self.windows.files(scratch / "previous"), previous)

    def test_only_the_uninstaller_may_come_on_top_of_the_stage(self):
        for name in (UNINSTALLER, f"{UNINSTALLER}.nsis"):
            extracted = self.scratch / name
            extracted.mkdir()
            with self.assertRaises(ValueError):
                without_uninstaller(extracted)
            (extracted / name).touch()
            (extracted / "other").touch()
            without_uninstaller(extracted)
            self.assertEqual([path.name for path in extracted.iterdir()], ["other"])


if __name__ == "__main__":
    unittest.main()
