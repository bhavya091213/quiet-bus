#!/usr/bin/env python3
"""Writes the licence texts of every Rust crate inside the given programs.

    crate-licences.py <output file> <package> [<package> ...]

Stops with an error when a crate has no licence text, so that a new dependency
cannot slip into a release without one.
"""

import json
import re
import subprocess
import sys
from collections import defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
MANIFEST = HERE.parent.parent / "Cargo.toml"
TARGET = "aarch64-apple-darwin"

LICENCE_NAME = re.compile(r"licen[cs]e|copying|copyright|notice|authors", re.IGNORECASE)
# Anything shorter only points to a licence, such as "see LICENSE-MIT".
SHORTEST_LICENCE = 500
# Slint is offered under three licences. Quietbus uses the royalty-free one.
NOT_CHOSEN = {"GPL-3.0-only.txt", "LicenseRef-Slint-Software-3.0.md"}

# Some crates name a licence but leave its text out of the package. These texts
# come from each project's repository.
TEXT_FOR_REPOSITORY = {
    "github.com/AccessKit/accesskit": "accesskit.txt",
    "github.com/DioxusLabs/taffy": "taffy.txt",
    "github.com/SSheldon/rust-dispatch": "dispatch.txt",
    "github.com/coupler-rs/vst3-rs": "vst3-rs.txt",
    "github.com/madsmtm/objc2": "objc2.txt",
    "github.com/nical/lyon": "lyon.txt",
    "github.com/rust-bakery/nom": "nom.txt",
}


def cargo(*arguments):
    command = ["cargo", *arguments, "--locked", "--manifest-path", str(MANIFEST)]
    return subprocess.run(command, check=True, stdout=subprocess.PIPE, text=True).stdout


def linked_crates(packages):
    """The (name, version) of all crates in the programs, not build tools."""
    chosen = [word for package in packages for word in ("-p", package)]
    tree = cargo("tree", *chosen, "--target", TARGET, "--prefix", "none",
                 "--edges", "normal,no-proc-macro", "--format", "{p}")
    lines = (line.split() for line in tree.splitlines() if line.strip())
    return {(words[0], words[1].lstrip("v")) for words in lines}


def third_party(packages):
    """What cargo knows about each linked crate that is not our own."""
    linked = linked_crates(packages)
    metadata = json.loads(cargo("metadata", "--format-version", "1"))
    found = [crate for crate in metadata["packages"]
             if crate["source"] and (crate["name"], crate["version"]) in linked]
    return sorted(found, key=lambda crate: (crate["name"], crate["version"]))


def is_licence(path, root):
    inside = path.relative_to(root).parts
    return (path.is_file() and path.suffix != ".rs" and path.name not in NOT_CHOSEN
            and "tests" not in inside
            and bool(LICENCE_NAME.search(path.name) or "LICENSES" in inside))


def licence_texts(crate):
    root = Path(crate["manifest_path"]).parent
    files = sorted(path for path in root.rglob("*") if is_licence(path, root))
    texts = [path.read_text(encoding="utf-8", errors="replace").strip() for path in files]
    if any(len(text) >= SHORTEST_LICENCE for text in texts):
        return texts
    repository = re.sub(r"^https?://|\.git$|/$", "", crate["repository"] or "")
    name = TEXT_FOR_REPOSITORY.get(repository)
    if name is None:
        return []
    return [*texts, (HERE / "licences" / name).read_text(encoding="utf-8").strip()]


def report(crates, texts):
    """One list of crates, then each different text once with its crates."""
    users = defaultdict(list)
    wording = {}
    for crate in crates:
        name = f"{crate['name']} {crate['version']}"
        for text in texts[crate["id"]]:
            key = " ".join(text.split())
            wording.setdefault(key, text)
            if name not in users[key]:
                users[key].append(name)
    listed = [f"{crate['name']} {crate['version']}: {crate['license']}" for crate in crates]
    parts = ["Rust crates inside Quietbus, with the licence each one names.\n"
             "Their licence texts follow the list.", "\n".join(listed)]
    line = "=" * 78
    parts += [f"{line}\nUsed by: {', '.join(names)}\n{line}\n\n{wording[key]}"
              for key, names in users.items()]
    return "\n\n".join(parts) + "\n"


def main():
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    output, packages = Path(sys.argv[1]), sys.argv[2:]
    crates = third_party(packages)
    texts = {crate["id"]: licence_texts(crate) for crate in crates}
    missing = [f"{crate['name']} {crate['version']}" for crate in crates if not texts[crate["id"]]]
    if missing:
        sys.exit(f"error: no licence text for {', '.join(missing)}. Add it to "
                 f"{HERE / 'licences'} and to TEXT_FOR_REPOSITORY in {Path(__file__).name}")
    if not crates:
        sys.exit("error: cargo listed no crates")
    output.write_text(report(crates, texts), encoding="utf-8")
    print(f"Collected the licences of {len(crates)} crates")


if __name__ == "__main__":
    main()
