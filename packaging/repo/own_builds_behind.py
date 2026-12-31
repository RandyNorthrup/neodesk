#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Print one line for every Arch package that NeoDesk builds itself and that Arch has in another version.

`packaging/<name>/PKGBUILD` is made from one version of Arch's package. When Arch has another one, systems take
Arch's, without NeoDesk's fix, until ours is built again. `.github/workflows/own-builds.yml` runs this every day.
"""

import json
import re
import sys
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
# `OWN_BUILDS` in crates/neodesk-helper/src/own_builds.rs, with Arch's repository of each package.
OWN_BUILDS = {"gtk4": "extra"}
ARCH = "https://archlinux.org/packages/{repository}/x86_64/{name}/json/"
TIMEOUT_S = 30


def made_from(pkgbuild: str) -> str:
    """The version of Arch's package that `pkgbuild` is made from: our release is Arch's with ".1" after it."""
    fields = dict(re.findall(r"^(epoch|pkgver|pkgrel)=(\S+)$", pkgbuild, re.MULTILINE))
    release = fields["pkgrel"].partition(".")[0]
    return f"{fields.get('epoch', '0')}:{fields['pkgver']}-{release}"


def in_arch(answer: str) -> str:
    """The version in archlinux.org's answer about a package."""
    package = json.loads(answer)
    return f"{package['epoch']}:{package['pkgver']}-{package['pkgrel']}"


def ask_arch(name: str) -> str:
    """archlinux.org's answer about the package `name`."""
    url = ARCH.format(repository=OWN_BUILDS[name], name=name)
    with urllib.request.urlopen(url, timeout=TIMEOUT_S) as answer:  # noqa: S310 - a fixed HTTPS address
        text: str = answer.read().decode()
    return text


def main() -> None:
    """Compare all of them."""
    for name in OWN_BUILDS:
        ours = made_from((ROOT / "packaging" / name / "PKGBUILD").read_text(encoding="utf-8"))
        arch = in_arch(ask_arch(name))
        if arch != ours:
            sys.stdout.write(f"{name}: Arch has {arch}, packaging/{name}/PKGBUILD is made from {ours}\n")


if __name__ == "__main__":
    main()
