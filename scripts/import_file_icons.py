"""Import the pinned Material Icon Theme without installing npm or executing package code.

    python scripts/import_file_icons.py [material-icon-theme-5.41.0.tgz]

With a local tarball the entire import is offline. Without one, download it from npm.
This maintenance tool is not a build step. Run it when updating the bundled theme.
"""

import argparse
import base64
import gzip
import hashlib
import io
import json
from pathlib import Path
import re
import tarfile
from urllib.request import urlopen


VERSION = "5.41.0"
TARBALL = f"https://registry.npmjs.org/material-icon-theme/-/material-icon-theme-{VERSION}.tgz"
INTEGRITY = "sha512-IRjOqhhqX0ELmXCVMvNcnLmvE/ARlSTfTF7OtiFQWQSMcD9F0uZSZY/5og+CphDZaIbifITHpNIOldiev7/NYw=="
OUTPUT = Path(__file__).resolve().parents[1] / "assets" / "file-icons"

# An IDE without VS Code language detection needs suffixes for language-only
# associations. Explicit upstream associations win (e.g. .m is Objective-C).
LANGUAGE_EXTENSIONS = {
    "ahk2": "ahk2 ah2",
    "apex": "apex trigger",
    "applescript": "scpt",
    "erlang": "hrl",
    "hack": "hack hhi",
    "jsonl": "ndjson",
    "matlab": "mat mlx mlapp",
    "python": "pyx pxd pxi",
    "ruby": "rbw",
    "systemd-unit-file": "service socket device mount automount swap target path timer slice scope",
    "systemd-conf": "network netdev link",
    "xquery": "xq xqm xqy",
}

# This release already associates primary languages by extension. Preserve that
# coverage (and important exact names and compound suffixes) on future updates.
REQUIRED_FILES = {
    ".gitignore": "git", "makefile": "makefile", "readme.md": "readme",
    "cargo.toml": "toml", "cargo.lock": "lock", "lib.rs": "rust",
    "agents.md": "agent", "claude.md": "claude", "rust-toolchain.toml": "toml",
    "changelog.md": "changelog", "setup.iss": "installation",
    "data.json": "json", "config.toml": "toml", "config.yml": "yaml",
    "config.yaml": "yaml", "app.ts": "typescript", "app.js": "javascript",
    "app.tsx": "react_ts", "app.jsx": "react", "index.d.ts": "typescript-def",
    "app.py": "python", "icon.png": "image", "icon.svg": "svg", "main.c": "c",
    "main.cpp": "cpp", "main.go": "go", "main.java": "java", "index.html": "html",
    "style.css": "css", "script.sh": "console", "sample.txt": "document",
    "job.service": "systemd", "module.hhi": "hack", "model.mlx": "matlab",
}


def check(condition, message):
    if not condition:
        raise ValueError(message)


def read_member(archive, path):
    member = archive.getmember(path)
    check(member.isfile(), f"Expected a regular file: {path}")
    return archive.extractfile(member).read()


def normalized(mapping):
    keys = {key.lower(): value for key, value in mapping.items()}
    check(len(keys) == len(mapping), "Case-insensitive key collision")
    return keys


def import_theme(archive):
    manifest = json.loads(read_member(archive, "package/dist/material-icons.json"))
    # Pin completeness as well as the bytes: a partial catalog must fail loudly.
    for key, expected in {"iconDefinitions": 1261, "fileNames": 2158, "fileExtensions": 1393,
                          "languageIds": 200, "folderNames": 4694, "folderNamesExpanded": 4694}.items():
        check(len(manifest[key]) == expected, f"Unexpected upstream count: {key}")

    files = normalized(manifest["fileNames"])
    extensions = normalized(manifest["fileExtensions"])
    for key in list(extensions):
        if key.startswith("."):
            files.setdefault(key, extensions.pop(key))
    for language, suffixes in LANGUAGE_EXTENSIONS.items():
        for suffix in suffixes.split():
            extensions.setdefault(suffix, manifest["languageIds"][language])
    # Inno Setup scripts use the theme's installer artwork.
    extensions.setdefault("iss", "installation")
    for name, expected in REQUIRED_FILES.items():
        suffixes = (name[i + 1:] for i, char in enumerate(name) if char == ".")
        actual = files.get(name) or next((extensions[s] for s in suffixes if s in extensions), None)
        check(actual == expected, f"{name}: expected {expected}, got {actual}")

    closed = normalized(manifest["folderNames"])
    opened = normalized(manifest["folderNamesExpanded"])
    check(closed.keys() == opened.keys(), "Folder names missing an open/closed state")
    check(all(closed[k] != opened[k] for k in closed), "Identical open/closed folder association")
    default_pair = (manifest["folder"], manifest["folderExpanded"])
    check(default_pair[0] != default_pair[1], "Missing open/closed default folder")

    light = {}
    for group, overrides in manifest["light"].items():
        for key, variant in overrides.items():
            base = manifest[group][key]
            check(light.setdefault(base, variant) == variant, f"Conflicting light variant: {base}")
    used = ({manifest["file"], *default_pair} | set(files.values()) | set(extensions.values())
            | set(closed.values()) | set(opened.values()))
    light = {base: variant for base, variant in light.items() if base in used}
    used.update(light.values())
    # Keep the source and development folder silhouettes and colors, without the code badge.
    plain_folders = {group[key] for group in (closed, opened) for key in ("src", "dev")}
    plain_folders |= {light[name] for name in plain_folders if name in light}

    notice = (f"Material Icon Theme (material-icon-theme@{VERSION})\n"
              "Source: https://github.com/material-extensions/vscode-material-icon-theme\n"
              f"Package: {TARBALL}\nIntegrity: {INTEGRITY}\n\n").encode() + read_member(archive, "package/LICENSE")
    pack = bytearray(notice)
    icons = []
    ranges = {}
    ids = {}
    for name in sorted(used):
        source = manifest["iconDefinitions"][name]["iconPath"]
        basename = source.rsplit("/", 1)[-1]
        check(source == f"./../icons/{basename}" and basename.endswith(".svg"), f"Unexpected icon path: {source}")
        svg = read_member(archive, f"package/icons/{basename}")
        if name in plain_folders:
            svg, removed = re.subn(br'<path id="motive"[^>]*/>', b"", svg)
            check(removed == 1, f"Expected one code badge in {basename}")
        if svg not in ranges:
            ranges[svg] = len(icons)
            icons.append([len(pack), len(svg)])
            pack.extend(svg)
        ids[name] = ranges[svg]

    catalog = {
        "icons": icons,
        "files": {key: ids[name] for key, name in sorted(files.items())},
        "extensions": {key: ids[name] for key, name in sorted(extensions.items())},
        "folders": {key: [ids[closed[key]], ids[opened[key]]] for key in sorted(closed)},
        "file": ids[manifest["file"]],
        "folder": [ids[name] for name in default_pair],
        "light": {ids[base]: ids[variant] for base, variant in sorted(light.items())},
    }
    OUTPUT.mkdir(parents=True, exist_ok=True)
    (OUTPUT / "LICENSE.txt").write_bytes(notice)
    (OUTPUT / "icons.svgpack").write_bytes(pack)
    (OUTPUT / "catalog.json").write_bytes((json.dumps(catalog, ensure_ascii=False, separators=(",", ":")) + "\n").encode())
    print(f"{len(icons)} SVGs, {len(files)} file names, {len(extensions)} extensions, "
          f"{len(closed)} folder names, {len(catalog['light'])} light variants; pack: {len(pack)} bytes")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tarball", nargs="?", type=Path, help="verified offline input")
    args = parser.parse_args()
    if args.tarball:
        data = args.tarball.read_bytes()
    else:
        with urlopen(TARBALL, timeout=30) as response:
            data = response.read()
    digest = base64.b64encode(hashlib.sha512(data).digest()).decode("ascii")
    check("sha512-" + digest == INTEGRITY, "Tarball SHA-512 mismatch")
    with tarfile.open(fileobj=io.BytesIO(gzip.decompress(data)), mode="r:") as archive:
        import_theme(archive)


if __name__ == "__main__":
    main()
