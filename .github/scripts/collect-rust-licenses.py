#!/usr/bin/env python3
"""Collect license and attribution files from the locked Docker build graph."""

import json
import re
import shutil
import subprocess
import sys
from pathlib import Path


NOTICE_NAME = re.compile(
    r"^(?:licen[cs]es?|(?:third[-_ ]party[-_ ])?notices?|copyrights?|copying|unlicense)(?:$|[._-])",
    re.I,
)


def build_dependencies(metadata):
    resolve = metadata["resolve"]
    nodes = {node["id"]: node for node in resolve["nodes"]}
    packages = {package["id"]: package for package in metadata["packages"]}
    pending = [resolve["root"]]
    seen = set(pending)
    while pending:
        for dependency in nodes[pending.pop()]["deps"]:
            package_id = dependency["pkg"]
            if package_id not in seen and any(
                kind["kind"] in (None, "build") for kind in dependency["dep_kinds"]
            ):
                seen.add(package_id)
                pending.append(package_id)
    seen.remove(resolve["root"])
    return sorted((packages[package_id] for package_id in seen), key=lambda p: p["id"])


def copy_notices(package, output):
    crate_dir = Path(package["manifest_path"]).parent
    if package["name"] == "querying" and (package["source"] or "").startswith(
        "git+https://github.com/LowderPlay/cheburcheck?"
    ):
        # The querying member inherits Cheburcheck's repository-level BSD license.
        crate_dir = crate_dir.parent
        notice_paths = {Path("LICENSE")}
    else:
        notice_paths = set()
        for path in crate_dir.rglob("*"):
            relative = path.relative_to(crate_dir)
            if path.is_file() and (
                NOTICE_NAME.match(path.name)
                or any(part.lower() == "licenses" for part in relative.parts[:-1])
            ):
                notice_paths.add(relative)
        if package["license_file"]:
            notice_paths.add(Path(package["license_file"]))

    crate = f"{package['name']}-{package['version']}"
    if not notice_paths:
        raise SystemExit(f"No license or notice files found for {crate}")
    for relative in sorted(notice_paths):
        source = (crate_dir / relative).resolve()
        try:
            relative = source.relative_to(crate_dir.resolve())
        except ValueError as error:
            raise SystemExit(f"Notice path outside crate source for {crate}") from error
        if not source.is_file() or source.stat().st_size == 0:
            raise SystemExit(f"Missing or empty notice for {crate}: {relative}")
        destination = output / crate / relative
        destination.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, destination)


def main(output):
    version = subprocess.check_output(["rustc", "-vV"], text=True)
    target = next(line.split()[1] for line in version.splitlines() if line.startswith("host: "))
    metadata = json.loads(subprocess.check_output([
        "cargo", "metadata", "--offline", "--locked", "--format-version", "1",
        "--filter-platform", target,
    ]))
    packages = build_dependencies(metadata)
    output.mkdir(parents=True)
    inventory = ["package\tversion\tlicense\tsource"]
    for package in packages:
        copy_notices(package, output)
        inventory.append("\t".join([
            package["name"], package["version"], package["license"] or "See license file",
            package["source"] or package["repository"] or "",
        ]))
    (output / "inventory.tsv").write_text("\n".join(inventory) + "\n", encoding="utf-8")

    sysroot = subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()
    std_notice = Path(sysroot) / "share/doc/rust/COPYRIGHT-library.html"
    shutil.copyfile(std_notice, output / std_notice.name)
    print(f"Collected Rust notices for {len(packages)} dependencies and the standard library")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
