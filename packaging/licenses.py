"""Prints the licenses of everything that is built into the app for a system, such as aarch64-apple-darwin. They ask for that wherever a copy goes."""
import collections
import json
import pathlib
import subprocess
import sys

# Windows would write another encoding
sys.stdout.reconfigure(encoding="utf-8")
metadata = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--format-version", "1", "--locked", "--filter-platform", sys.argv[1]]))
nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
packages = {package["id"]: package for package in metadata["packages"]}

# Tools that only build the app aren't in it
root = metadata["resolve"]["root"]
inside, left = set(), [root]
while left:
    current = left.pop()
    if current not in inside:
        inside.add(current)
        left += [d["pkg"] for d in nodes[current]["deps"] if any(kind["kind"] is None for kind in d["dep_kinds"])]
inside.discard(root)

texts = collections.defaultdict(list)
print("PingPong is made with these packages. Their source is at the addresses.\n")
for package in sorted((packages[id] for id in inside), key=lambda package: (package["name"], package["version"])):
    name = f'{package["name"]} {package["version"]}'
    if not (package["license"] or package["license_file"]):
        raise SystemExit(f"{name} has no license, so nobody may get it")
    address = package["repository"] or f'https://crates.io/crates/{package["name"]}'
    print(f'{name}: {package["license"] or package["license_file"]}, {address}')
    for file in sorted(pathlib.Path(package["manifest_path"]).parent.iterdir()):
        if file.is_file() and file.name.upper().startswith(("LICEN", "COPYING", "NOTICE", "UNLICENSE")):
            texts[file.read_text(encoding="utf-8", errors="replace").strip()].append(name)
for text, names in texts.items():
    print(f'\n{"=" * 80}\n{", ".join(names)}\n\n{text}')
