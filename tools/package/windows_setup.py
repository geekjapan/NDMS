# SPDX-License-Identifier: AGPL-3.0-only
"""Name every file of a Windows stage for packaging/windows/ndms.nsi."""

import re

UNINSTALLER = "Uninstall.exe"
RESERVED = re.compile(r"(?:con|prn|aux|nul|com[0-9]|lpt[0-9])(?:\..*)?", re.IGNORECASE)


def check_name(name):
    """Refuse a path that Windows or NSIS would read as another file."""
    for part in name.split("/"):
        if (not re.fullmatch(r"[A-Za-z0-9 ()+,\-._@=]+", part)
                or part.endswith((".", " ")) or RESERVED.fullmatch(part)):
            raise ValueError(f"A Windows setup cannot install this file name: {name!r}")


def setup_files(names, programs):
    """The NSIS include that installs and removes exactly these files."""
    names = sorted(names)
    folded = [name.lower() for name in names]
    if len(set(folded)) != len(names) or UNINSTALLER.lower() in folded:
        raise ValueError("Two files of the setup would share one name on Windows")
    folders = set()
    for name in names:
        check_name(name)
        parts = name.split("/")
        folders.update("/".join(parts[:end]) for end in range(1, len(parts)))
    if {folder.lower() for folder in folders} & set(folded):
        raise ValueError("A file and a folder of the setup would share one name on Windows")

    def macro(name, rows):
        body = "".join(f"    !insertmacro ${{OP}} {row}\n" for row in rows)
        return f"!macro {name} OP\n{body}!macroend\n"

    def quoted(folder, *rest):
        path = "".join("\\" + part for part in folder.split("/") if part)
        return " ".join(f'"{text}"' for text in (path, *rest))

    split = [name.rpartition("/") for name in names]
    # Folders come after everything inside them.
    deepest = sorted(folders, key=lambda folder: (-folder.count("/"), folder))
    return ("; Written by tools/package/windows_setup.py from the staged files.\n"
            + macro("NDMS_FILES", [quoted(folder, name) for folder, _, name in split])
            + macro("NDMS_FOLDERS", [quoted(folder) for folder in deepest])
            + macro("NDMS_PROGRAMS", [f'"{name}"' for name in programs]))


def without_uninstaller(extracted):
    """Drop the one file that makensis adds to the stage, which 7-Zip may name either way."""
    found = [path for path in extracted.iterdir()
             if path.name in (UNINSTALLER, f"{UNINSTALLER}.nsis")]
    if len(found) != 1 or found[0].is_symlink() or not found[0].is_file():
        raise ValueError("The Windows setup needs exactly one uninstaller")
    found[0].unlink()
