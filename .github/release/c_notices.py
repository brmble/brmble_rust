"""Writes the licence files and the notices in the source files of every crate that builds C, assembly or shaders.

cargo-about names the licence of each crate. It leaves out many notices at the top of source files, and those have other
owners than the crate: Google, Intel, Cisco and more. All files count, also those for other systems.

    python .github/release/c_notices.py FILE
"""

import json
import re
import subprocess
import sys
from pathlib import Path

CODE = {".c", ".h", ".cc", ".cpp", ".hpp", ".inl", ".s", ".asm", ".pl", ".hlsl"}
ABOUT = """Notices in the crates that build C, assembly or shaders, as they are in the source files.
Where one only names its licence, the text is in rust-crates.html or further down in this file.
"""
LICENCES = re.compile(r"(licen[sc]e|copying|copyright|notice|authors)[^/]*", re.IGNORECASE)
C_COMMENTS = re.compile(r"(?:(?:/\*.*?\*/|//[^\n]*)\s*)+", re.DOTALL)
LINE_COMMENTS = re.compile(r"(?:^[ \t]*[#;][^\n]*\n\s*)+", re.MULTILINE)


def cargo(*arguments):
    return subprocess.run(["cargo", *arguments], check=True, stdout=subprocess.PIPE, encoding="utf-8").stdout


def program():
    """The packages that are linked into the program for Windows, and so neither build nor test tools."""
    windows = "x86_64-pc-windows-msvc"
    tree = cargo("tree", "--locked", "-p", "brmble-app", "--target", windows, "-e", "normal", "--prefix", "none")
    linked = {tuple(line.split()[:2]) for line in tree.splitlines() if line}
    metadata = json.loads(cargo("metadata", "--locked", "--format-version=1", f"--filter-platform={windows}"))
    return [package for package in metadata["packages"] if (package["name"], f"v{package['version']}") in linked]


def notices(package):
    """Each text once, with the files that have it."""
    root = Path(package["manifest_path"]).parent
    texts = {}
    for path in sorted(root.rglob("*")):
        name = path.relative_to(root).as_posix()
        if not path.is_file():
            continue
        if path.suffix.lower() in CODE | {".rs"}:
            text = path.read_text(encoding="utf-8", errors="replace")
            comments = LINE_COMMENTS if path.suffix.lower() in {".pl", ".asm"} else C_COMMENTS
            found = [comment for comment in comments.findall(text) if "copyright" in comment.lower()]
        elif LICENCES.fullmatch(path.name):
            found = [path.read_text(encoding="utf-8", errors="replace")]
        else:
            continue
        for text in found:
            texts.setdefault(" ".join(text.split()), (text.strip(), []))[1].append(name)
    return texts.values()


def main():
    parts = [ABOUT]
    for package in program():
        builds = any("custom-build" in target["kind"] for target in package["targets"])
        root = Path(package["manifest_path"]).parent
        if builds and any(path.suffix.lower() in CODE for path in root.rglob("*")):
            title = f"{package['name']} {package['version']}"
            print(title)
            for text, names in notices(package):
                more = f" and {len(names) - 3} more" if len(names) > 3 else ""
                parts.append(f"{'=' * 80}\n{title}: {', '.join(names[:3])}{more}\n{'=' * 80}\n\n{text}\n")
    if len(parts) == 1:
        sys.exit("no crate with C code, and libopus is one")
    Path(sys.argv[1]).write_text("\n".join(parts), encoding="utf-8", newline="\n")


main()
