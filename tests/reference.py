"""The upstream sources File Explorer is ported from, fetched read-only at their pinned revisions into a cache.

File Explorer (``crates/neodesk-explorer*``) translates files-community/Files at one pinned commit, and the
helpers Files carries (ByteSizeLib); its look comes from WinUI 3's theme resources at the release Files builds
against (docs/native/files-port.md, "Reference source"). None of them is kept in the repository: each is fetched
here, at its pinned revision, into the test cache below the real home (``~/.cache/neodesk-tests``, as the plan's
fetch command puts Files there), and read as data only. A copy whose revision mark is missing or different is
fetched again. Deleting the cache is always safe.

Run ``python -m tests.reference`` to fetch everything, or ``python -m tests.reference --remove`` to delete it.
"""

import argparse
import io
import os
import pwd
import shutil
import sys
import tarfile
import tempfile
import urllib.request
from dataclasses import dataclass
from pathlib import Path

CACHE = Path(
    os.environ.get("NEODESK_REFERENCE_CACHE") or Path(pwd.getpwuid(os.getuid()).pw_dir) / ".cache" / "neodesk-tests"
)
REVISION_MARK = ".neodesk-revision"
FETCH_TIMEOUT_S = 300
CODELOAD = "https://codeload.github.com/{repository}/tar.gz/{revision}"
RAW = "https://raw.githubusercontent.com/{repository}/{revision}/{path}"


class UpstreamUnavailableError(RuntimeError):
    """An upstream source could not be fetched."""


@dataclass(frozen=True)
class Upstream:
    """A repository at a pinned commit; ``paths`` limits the fetch to those files (empty: the whole tree)."""

    name: str  # the cache folder: <CACHE>/<name>-src
    repository: str  # owner/name on GitHub
    revision: str  # the full commit id
    paths: tuple[str, ...] = ()

    @property
    def short(self) -> str:
        """The abbreviated commit, as port headers name it."""
        return self.revision[:7]

    @property
    def folder(self) -> Path:
        """Where the copy lives."""
        return CACHE / f"{self.name}-src"


FILES = Upstream("files", "files-community/Files", "802ee6831f6882880c5d0613ddab67bd17d3965f")
BYTESIZE = Upstream("bytesize", "omar/ByteSize", "28f1bd5aa265c4a436e4091cf85fc7ad76bd5083")  # v2.1.2, as Files uses
WINUI_REVISION = "1b5b1a0ccc05ce5c8b5931dc303666975b57f498"  # winui3/release/2.7.0: Files builds on WindowsAppSDK 2.7.0
# .NET's collation rules for case-insensitive comparison (crates/neodesk-explorer-core/src/dotnet_collation.rs), at
# the release of the .NET 10 runtime the conformance cases are made with (v10.0.14).
DOTNET_RUNTIME = Upstream(
    "dotnet-runtime",
    "dotnet/runtime",
    "6aa72daa24f66c01c3d7b6a32519e9d21396deec",
    ("LICENSE.TXT", "src/native/libs/System.Globalization.Native/pal_collation.c"),
)
UPSTREAMS = {upstream.repository: upstream for upstream in (FILES, BYTESIZE, DOTNET_RUNTIME)}


def _download(url: str) -> bytes:
    if not url.startswith("https://"):
        msg = f"refusing a non-HTTPS reference URL: {url}"
        raise UpstreamUnavailableError(msg)
    try:
        with urllib.request.urlopen(url, timeout=FETCH_TIMEOUT_S) as response:  # noqa: S310 - HTTPS checked above
            data: bytes = response.read()
    except OSError as error:
        msg = f"could not fetch {url}: {error}"
        raise UpstreamUnavailableError(msg) from error
    return data


def _fetch_tree(upstream: Upstream, into: Path) -> None:
    data = _download(CODELOAD.format(repository=upstream.repository, revision=upstream.revision))
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        members = []
        for member in archive.getmembers():
            _, _, rest = member.name.partition("/")  # GitHub's tarballs hold one top folder: strip it
            if rest:
                member.name = rest
                members.append(member)
        archive.extractall(into, members=members, filter="data")


def _fetch_paths(upstream: Upstream, into: Path) -> None:
    for path in upstream.paths:
        target = into / path
        if into not in target.resolve().parents:
            msg = f"reference path leaves its folder: {path}"
            raise UpstreamUnavailableError(msg)
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_bytes(_download(RAW.format(repository=upstream.repository, revision=upstream.revision, path=path)))


def _mark(upstream: Upstream) -> str:
    return "\n".join((upstream.repository, upstream.revision, *upstream.paths)) + "\n"


def ensure(upstream: Upstream) -> Path:
    """The folder holding ``upstream`` at its pinned revision, fetched first if it is not there yet."""
    folder = upstream.folder
    mark = folder / REVISION_MARK
    if mark.is_file() and mark.read_text(encoding="utf-8") == _mark(upstream):
        return folder
    CACHE.mkdir(parents=True, exist_ok=True)
    staging = Path(tempfile.mkdtemp(prefix=f".{upstream.name}-", dir=CACHE))
    try:
        if upstream.paths:
            _fetch_paths(upstream, staging)
        else:
            _fetch_tree(upstream, staging)
        (staging / REVISION_MARK).write_text(_mark(upstream), encoding="utf-8")
        shutil.rmtree(folder, ignore_errors=True)
        staging.rename(folder)
    finally:
        shutil.rmtree(staging, ignore_errors=True)
    return folder


def remove() -> None:
    """Delete every fetched copy (they are fetched again when next needed)."""
    for upstream in UPSTREAMS.values():
        shutil.rmtree(upstream.folder, ignore_errors=True)


def main(argv: list[str]) -> int:
    """Fetch (or with --remove, delete) the pinned upstream sources."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--remove", action="store_true", help="delete the fetched copies instead")
    args = parser.parse_args(argv)
    if args.remove:
        remove()
        return 0
    for upstream in UPSTREAMS.values():
        print(ensure(upstream))  # noqa: T201 - the command's output
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
