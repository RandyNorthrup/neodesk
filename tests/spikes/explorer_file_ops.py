# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""File Explorer's Phase 0 file-operation spikes: GIO copy, extended attributes, the trash and drive letters.

Run from the repository root, after ``cargo build -p neodesk-explorer-core --examples``::

    packaging/test-scope.sh .venv/bin/python -m tests.spikes.explorer_file_ops [copy|xattrs-trash|drives ...]

Everything runs in the private test session (``tests/sandbox.py``). The other filesystems the spikes need are
mounted in a private user and mount namespace that only this run sees (nothing appears in the owner's file manager
and nothing needs root): a tmpfs (user extended attributes, but GLib calls it a system mount), a ramfs (no user
extended attributes: it stands in for FAT and exFAT) and a bind mount of a folder on the root ext4 filesystem (a
second device with its own ``.Trash-UID``). The trash is listed through a private ``gvfsd`` on the session's own bus,
as File Explorer lists it. Timings wait for an idle machine and record the load. Results go to
``reports/files-spikes.json`` (this script's four keys) and are written up in ``reports/files-spike-*.md``.
"""

import contextlib
import json
import os
import shutil
import statistics
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

from tests import cargo_target, idle, sandbox

ROOT = Path(__file__).resolve().parents[2]
REPORT = ROOT / "reports" / "files-spikes.json"
WORK = sandbox.REAL_HOME / ".cache" / "neodesk-tests" / "explorer-spikes"  # on the root ext4 filesystem
SPIKE_COPY = "spike_copy"
SPIKE_DRIVES = "spike_drives"
MIB = 1 << 20
SMALL_FILES, SMALL_BYTES, LARGE_FILES, LARGE_BYTES = 5000, 4096, 2, 256 * MIB
CANCEL_BYTES = 1024 * MIB
CROSS_BYTES = 512 * MIB
ROUNDS = 3
# Every wait has a ceiling. Timings wait for an idle machine for at most IDLE_BUDGET_S of wall-clock time over the
# whole run (wall clock: a monotonic clock stops while the laptop sleeps); after that each timing is taken at the load
# it finds, and recorded as not idle.
IDLE_BUDGET_S = 1200.0
IDLE_POLL_S = 5.0
RUN_TIMEOUT_S = 600
_idle_deadline: list[float] = []
TAGS = "user.neodesk.tags"
OTHER = "user.example.note"
GVFSD = "/usr/lib/gvfsd"
GVFSD_METADATA = "/usr/lib/gvfsd-metadata"
FSTAB = "/etc/fstab"
GDBUS = shutil.which("gdbus") or "/usr/bin/gdbus"
GIO = shutil.which("gio") or "/usr/bin/gio"
UNSHARE = shutil.which("unshare") or "/usr/bin/unshare"
MOUNT = shutil.which("mount") or "/usr/bin/mount"
START_S = 10
JSON_INDENT = 2

type Result = dict[str, Any]


def _example(name: str) -> str:
    path = cargo_target.debug() / "examples" / name
    if not path.is_file():
        msg = f"{path} is missing: run cargo build -p neodesk-explorer-core --examples"
        raise SystemExit(msg)
    return str(path)


def _run(*argv: str) -> None:
    subprocess.run(argv, check=True, timeout=RUN_TIMEOUT_S)  # noqa: S603 - the spike's own programs, fixed arguments


def _spike(*args: str, out: Path) -> Result:
    _run(_example(SPIKE_COPY), *args, str(out))
    result: Result = json.loads(out.read_text(encoding="utf-8"))
    return result


def _make_tree(root: Path, small: int, small_bytes: int, large: int, large_bytes: int) -> None:
    """A generated tree at ``root`` (kept between runs; made in a side folder first, so it is never half made)."""
    if root.is_dir():
        return
    part = root.with_name(root.name + ".part")
    shutil.rmtree(part, ignore_errors=True)
    _run(_example(SPIKE_COPY), "tree", str(part), str(small), str(small_bytes), str(large), str(large_bytes), "-")
    part.rename(root)


def _timed(what: str) -> Result:
    """Wait (within the run's budget) for an idle machine before a timing; the load it ran at, and whether idle."""
    if not _idle_deadline:
        _idle_deadline.append(time.time() + IDLE_BUDGET_S)
    print(f"waiting for an idle machine: {what}", flush=True)  # noqa: T201 - progress of a long run
    while idle.busy() is not None and time.time() < _idle_deadline[0]:
        time.sleep(IDLE_POLL_S)
    return {"load": idle.load(), "idle": idle.busy() is None}


# 1. Copy: progress and cancel ─────────────────────────────────────────────────────────────────────────────────


def copy_spike(work: Path, scratch: Path) -> Result:
    """GIO's per-file copy over our own walk against ``cp -r``; progress, cancel and name clashes."""
    src = work / "tree"
    _make_tree(src, SMALL_FILES, SMALL_BYTES, LARGE_FILES, LARGE_BYTES)
    rounds: list[Result] = []
    for _ in range(ROUNDS):
        load = _timed("copy throughput")
        row: Result = dict(load)
        for metadata in ("0", "1"):
            dst = work / "copy"
            row[f"gio_metadata_{metadata}"] = _spike("copy", str(src), str(dst), metadata, out=work / "copy.json")
            shutil.rmtree(dst)
        started = time.monotonic()
        _run("cp", "-r", str(src), str(work / "cp"))
        row["cp_seconds"] = time.monotonic() - started
        shutil.rmtree(work / "cp")
        rounds.append(row)
    big = work / "big"
    _make_tree(big, 0, 0, 1, CANCEL_BYTES)
    cross = scratch / "cross"
    _make_tree(cross, 500, SMALL_BYTES, 1, CROSS_BYTES)
    cancels: dict[str, Result] = {}
    for name, args in {
        "gio_same_fs_50ms": ("cancel", str(big / "large-0.bin"), str(work / "c.bin"), "50"),
        "gio_same_fs_400ms": ("cancel", str(big / "large-0.bin"), str(work / "c.bin"), "400"),
        "gio_cross_fs_100ms": ("cancel", str(cross / "large-0.bin"), str(work / "c.bin"), "100"),
        "chunked_8mib_same_fs_50ms": ("chunked", str(big / "large-0.bin"), str(work / "c.bin"), "8", "50"),
        "chunked_8mib_same_fs_whole": ("chunked", str(big / "large-0.bin"), str(work / "c.bin"), "8", "0"),
        "gio_same_fs_whole": ("cancel", str(big / "large-0.bin"), str(work / "c.bin"), "60000"),
    }.items():
        load = _timed(f"cancel {name}")
        cancels[name] = _spike(*args, out=work / "cancel.json") | load
        (work / "c.bin").unlink(missing_ok=True)
    load = _timed("cross-device copy")
    cross_copy = _spike("copy", str(cross), str(work / "cross-copy"), "0", out=work / "cross.json") | load
    shutil.rmtree(work / "cross-copy")
    shutil.rmtree(cross)
    clash_dir = scratch / "clash"
    clash_dir.mkdir()
    clash = _spike("clash", str(clash_dir), out=scratch / "clash.json")
    gio_s = [r["gio_metadata_0"]["seconds"] for r in rounds]
    meta_s = [r["gio_metadata_1"]["seconds"] for r in rounds]
    cp_s = [r["cp_seconds"] for r in rounds]
    return {
        "tree": {
            "small_files": SMALL_FILES,
            "small_bytes": SMALL_BYTES,
            "large_files": LARGE_FILES,
            "large_bytes": LARGE_BYTES,
        },
        "rounds": rounds,
        "median_seconds": {
            "gio": statistics.median(gio_s),
            "gio_all_metadata": statistics.median(meta_s),
            "cp_r": statistics.median(cp_s),
        },
        "cancel": cancels,
        "cross_device_copy": cross_copy,
        "clash": clash,
    }


# 2 and 3. Extended attributes and the trash, in a private mount namespace ─────────────────────────────────────


def _xattrs(path: Path) -> dict[str, str] | str:
    try:
        return {name: os.getxattr(path, name, follow_symlinks=False).decode() for name in sorted(os.listxattr(path))}
    except OSError as error:
        return f"error: {error.strerror}"


def _tag(path: Path) -> None:
    os.setxattr(path, TAGS, b"1,4")
    os.setxattr(path, OTHER, b"kept?")


def _probe(folder: Path) -> str:
    """Whether ``folder``'s filesystem keeps user extended attributes: set and remove one on the folder itself."""
    name = "user.neodesk.probe"
    try:
        os.setxattr(folder, name, b"1")
        os.removexattr(folder, name)
    except OSError as error:
        return f"no ({error.strerror})"
    return "yes"


def _gio_ops(work: Path) -> Result:
    """Run with gvfsd on the bus: the GIO side of the xattr and trash spikes."""
    import gi  # noqa: PLC0415 - GIO starts only here, once gvfsd is on the bus

    gi.require_version("Gio", "2.0")
    from gi.repository import Gio, GLib  # noqa: PLC0415

    def gfile(path: Path) -> Gio.File:
        return Gio.File.new_for_path(str(path))

    def attempt(action: str, source: Path, target: Path, flags: Gio.FileCopyFlags) -> Result:
        try:
            if action == "copy":
                gfile(source).copy(gfile(target), flags, None, None, None)
            else:
                gfile(source).move(gfile(target), flags, None, None, None)
        except GLib.Error as error:
            return {"ok": False, "error": error.message}
        return {"ok": True, "xattrs": _xattrs(target), "source_left": source.exists()}

    home = Path(os.environ["HOME"])
    places = {
        "home (tmpfs)": home / "x",
        "ext4 (other device)": work / "ext4" / "x",
        "ramfs (no xattrs)": work / "ramfs" / "x",
    }
    for place in places.values():
        place.mkdir(parents=True, exist_ok=True)
    filesystems = {
        name: {
            "type": gfile(place)
            .query_filesystem_info("filesystem::type", None)
            .get_attribute_string("filesystem::type"),
            "user_xattrs": _probe(place),
            "device": "other" if place.stat().st_dev != home.stat().st_dev else "home's",
        }
        for name, place in places.items()
    }
    gio_view: Result = {}
    probe = home / "x" / "gio-view.txt"
    probe.write_text("tags")
    gfile(probe).set_attribute_string("xattr::neodesk.tags", "1,4", Gio.FileQueryInfoFlags.NONE, None)
    gio_view["set_through_gio_reads_as"] = _xattrs(probe)
    info = gfile(probe).query_info("xattr::*", Gio.FileQueryInfoFlags.NONE, None)
    gio_view["queried_through_gio"] = info.get_attribute_as_string("xattr::neodesk.tags")
    matrix: list[Result] = []
    flags = {"none": Gio.FileCopyFlags.NONE, "all_metadata": Gio.FileCopyFlags.ALL_METADATA}
    for source_name in ("home (tmpfs)", "ext4 (other device)"):
        for target_name, target_folder in places.items():
            for action in ("copy", "move"):
                for flag_name, flag in flags.items():
                    source = places[source_name] / f"{action}-{flag_name}-{len(matrix)}.txt"
                    source.write_text("tagged file")
                    _tag(source)
                    target = target_folder / f"to-{source.name}"
                    row = {"source": source_name, "target": target_name, "action": action, "flags": flag_name}
                    matrix.append(row | attempt(action, source, target, flag))
    folder_copies = _folder_attributes(places, gfile, Gio, GLib)
    trash = _trash_ops(work, home, gfile, Gio, GLib)
    return {
        "filesystems": filesystems,
        "gio_xattr_namespace": gio_view,
        "matrix": matrix,
        "folder_attributes": folder_copies,
        "trash": trash,
    }


def _folder_attributes(places: dict[str, Path], gfile: Any, gio: Any, glib: Any) -> Result:  # noqa: ANN401 - PyGObject
    """A folder's extended attributes onto a new folder: GIO's copy_attributes, or the xattr:: attributes alone."""
    folder = places["home (tmpfs)"] / "tagged-folder"
    folder.mkdir()
    _tag(folder)
    copies: Result = {}
    nofollow = gio.FileQueryInfoFlags.NOFOLLOW_SYMLINKS
    for target_name, target_folder in places.items():
        for flag_name in ("none", "all_metadata", "xattr:: only"):
            target = target_folder / f"folder-copy-{len(copies)}"
            gfile(target).make_directory(None)
            key = f"{target_name}, {flag_name}"
            try:
                if flag_name == "xattr:: only":
                    attributes = gfile(folder).query_info("xattr::*", nofollow, None)
                    gfile(target).set_attributes_from_info(attributes, nofollow, None)
                else:
                    flag = gio.FileCopyFlags.ALL_METADATA if flag_name == "all_metadata" else gio.FileCopyFlags.NONE
                    gfile(folder).copy_attributes(gfile(target), flag, None)
                copies[key] = {"ok": True, "xattrs": _xattrs(target)}
            except glib.Error as error:
                copies[key] = {"ok": False, "error": error.message, "xattrs": _xattrs(target)}
    return copies


def _trash_ops(work: Path, home: Path, gfile: Any, gio: Any, glib: Any) -> Result:  # noqa: ANN401 - PyGObject modules
    folders = {
        "home": home / "docs",
        "ext4": work / "ext4" / "docs",
        "tmpfs": work / "tmpfs" / "docs",
        "ramfs": work / "ramfs" / "docs",
    }
    trashed: Result = {}
    for name, folder in folders.items():
        folder.mkdir(parents=True, exist_ok=True)
        for leaf in ("report.txt", "same.txt"):
            path = folder / leaf
            path.write_text(f"{name} {leaf}")
            with contextlib.suppress(OSError):
                _tag(path)
            try:
                gfile(path).trash(None)
                trashed[f"{name}/{leaf}"] = {"ok": True}
            except glib.Error as error:
                trashed[f"{name}/{leaf}"] = {"ok": False, "error": error.message}
    # A second "report.txt" from another folder: both stay in the one trash, under different names.
    twin = home / "other" / "report.txt"
    twin.parent.mkdir()
    twin.write_text("home other/report.txt")
    gfile(twin).trash(None)
    physical: Result = {}
    for trash_dir in (home / ".local/share/Trash", work / "ext4" / f".Trash-{os.getuid()}"):
        key = "home trash" if trash_dir.is_relative_to(home) else "ext4 $topdir/.Trash-UID"
        infos = sorted((trash_dir / "info").glob("*.trashinfo")) if trash_dir.is_dir() else []
        physical[key] = {
            "files": sorted(p.name for p in (trash_dir / "files").iterdir()) if trash_dir.is_dir() else [],
            "trashinfo": {p.name: p.read_text().replace(str(home), "$HOME").replace(str(work), "$WORK") for p in infos},
            "xattrs_of_trashed": {p.name: _xattrs(p) for p in sorted((trash_dir / "files").iterdir())}
            if trash_dir.is_dir()
            else {},
        }
    attributes = "standard::name,standard::display-name,standard::target-uri,trash::orig-path,trash::deletion-date"
    listed: list[Result] = []
    items: dict[str, tuple[str, str]] = {}
    root = gio.File.new_for_uri("trash:///")
    for info in root.enumerate_children(attributes, gio.FileQueryInfoFlags.NONE, None):
        orig = info.get_attribute_byte_string("trash::orig-path") or ""
        items[orig] = (info.get_name(), info.get_attribute_string("standard::target-uri") or "")
        listed.append(
            {
                "name": info.get_name().replace(str(work), "$WORK").replace(str(home), "$HOME"),
                "display_name": info.get_display_name(),
                "orig_path": orig.replace(str(home), "$HOME").replace(str(work), "$WORK"),
                "deletion_date": info.get_attribute_string("trash::deletion-date"),
                "target_uri_is_physical": (info.get_attribute_string("standard::target-uri") or "").startswith(
                    "file://"
                ),
            }
        )
    cli = subprocess.run([GIO, "trash", "--list"], capture_output=True, text=True, check=False, timeout=RUN_TIMEOUT_S)  # noqa: S603
    count = root.query_info("trash::item-count", gio.FileQueryInfoFlags.NONE, None).get_attribute_uint32(
        "trash::item-count"
    )
    restores: Result = {}

    def restore(case: str, orig: Path, flags: Any = None) -> None:  # noqa: ANN401 - Gio.FileCopyFlags
        if str(orig) not in items:
            restores[case] = {"ok": False, "error": "not listed in trash:///"}
            return
        name, _ = items[str(orig)]
        item = root.get_child(name)
        try:
            item.move(gfile(orig), flags or gio.FileCopyFlags.NONE, None, None, None)
            restores[case] = {"ok": True, "restored": orig.read_text(), "xattrs": _xattrs(orig)}
        except glib.Error as error:
            restores[case] = {"ok": False, "error": error.message}

    restore("home file to its folder", folders["home"] / "report.txt")
    restore("ext4 file to its folder (other device)", folders["ext4"] / "report.txt")
    shutil.rmtree(folders["home"])
    restore("original folder gone", folders["home"] / "same.txt")
    folders["home"].mkdir()
    restore("original folder recreated first", folders["home"] / "same.txt")
    (folders["ext4"] / "same.txt").write_text("a new file in its place")
    restore("name taken at the original place", folders["ext4"] / "same.txt")
    restore("name taken, with OVERWRITE", folders["ext4"] / "same.txt", gio.FileCopyFlags.OVERWRITE)
    after = {
        "item_count": root.query_info("trash::item-count", gio.FileQueryInfoFlags.NONE, None).get_attribute_uint32(
            "trash::item-count"
        ),
        "home_trashinfo_left": sorted(p.name for p in (home / ".local/share/Trash/info").glob("*")),
        "ext4_trashinfo_left": sorted(p.name for p in (work / "ext4" / f".Trash-{os.getuid()}" / "info").glob("*")),
    }
    return {
        "trash": trashed,
        "physical": physical,
        "listed_through_gvfs": listed,
        "gio_trash_list_lines": len(cli.stdout.splitlines()),
        "item_count": count,
        "restore": restores,
        "after_restore": after,
    }


def _wait_for_gvfsd() -> None:
    _run(GDBUS, "wait", "--session", "--timeout", str(START_S), "org.gtk.vfs.Daemon")


def _stage_ops(work: Path, out: Path) -> None:
    """As the owner's uid again, with every mount in place: start gvfsd, run the GIO side in a fresh process."""
    daemons = [
        subprocess.Popen([program, "--replace"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)  # noqa: S603
        for program in (GVFSD, GVFSD_METADATA)
    ]
    try:
        _wait_for_gvfsd()
        _run(sys.executable, "-m", "tests.spikes.explorer_file_ops", "gio-ops", str(work), str(out))
    finally:
        # gvfsd's back ends (gvfsd-trash) are its children and outlive it: stop the whole tree.
        sandbox.kill(sandbox.descendants().values())
        for daemon in daemons:
            daemon.wait(timeout=START_S)


def _stage_mounts(work: Path, out: Path, backing: Path, ids: tuple[str, str]) -> None:
    """As root of a private user namespace: mount the other filesystems, then go back to the owner's uid."""
    for name, args in {
        "tmpfs": ("-t", "tmpfs", "-o", "mode=0777"),
        "ramfs": ("-t", "ramfs", "-o", "mode=0777"),
    }.items():
        (work / name).mkdir()
        _run(MOUNT, *args, "none", str(work / name))
        (work / name).chmod(0o777)  # ramfs ignores mode=
    shutil.rmtree(backing, ignore_errors=True)
    backing.mkdir(parents=True)
    (work / "ext4").mkdir()
    _run(MOUNT, "--bind", str(backing), str(work / "ext4"))
    # GLib calls every bind mount system internal (its root is not the filesystem's root) and refuses to trash on
    # it; a real stick under /run/media is not one. An fstab entry with x-gvfs-trash (GLib's documented override,
    # read here from a private fstab over /etc/fstab, in this namespace only) makes the bind mount stand for one.
    fstab = work / "fstab"
    fstab.write_text(f"{backing} {work / 'ext4'} ext4 defaults,x-gvfs-trash 0 0\n", encoding="utf-8")
    _run(MOUNT, "--bind", str(fstab), FSTAB)
    _run(
        UNSHARE,
        "--user",
        f"--map-user={ids[0]}",
        f"--map-group={ids[1]}",
        sys.executable,
        "-m",
        "tests.spikes.explorer_file_ops",
        "ops",
        str(work),
        str(out),
    )


def xattrs_and_trash(scratch: Path) -> Result:
    """The extended-attribute and trash spikes, in a private user and mount namespace."""
    work = scratch / "ns"
    work.mkdir()
    out = scratch / "ns.json"
    _run(
        UNSHARE,
        "--user",
        "--map-root-user",
        "--mount",
        sys.executable,
        "-m",
        "tests.spikes.explorer_file_ops",
        "mounts",
        str(work),
        str(out),
        str(WORK / "ext4-backing"),
        str(os.getuid()),
        str(os.getgid()),
    )
    result: Result = json.loads(out.read_text(encoding="utf-8"))
    shutil.rmtree(WORK / "ext4-backing", ignore_errors=True)
    return result


# 4. Drive letters ───────────────────────────────────────────────────────────────────────────────────────────────


def drives(scratch: Path) -> Result:
    """This machine's drives and their letters, twice over one scratch state file (the letters must not move)."""
    state = scratch / "drive-letters"
    first, second = scratch / "d1.json", scratch / "d2.json"
    _run(_example(SPIKE_DRIVES), str(state), str(first))
    _run(_example(SPIKE_DRIVES), str(state), str(second))
    one, two = (json.loads(p.read_text(encoding="utf-8")) for p in (first, second))
    return {
        "first_run": one,
        "letters_stable_across_runs": one["drives"] == two["drives"],
        "state_lines": len(state.read_text().splitlines()),
    }


def main(argv: list[str]) -> int:
    """Run the spikes named (default: all) and merge their results into the report."""
    if argv[:1] == ["mounts"]:
        _stage_mounts(Path(argv[1]), Path(argv[2]), Path(argv[3]), (argv[4], argv[5]))
        return 0
    if argv[:1] == ["ops"]:
        _stage_ops(Path(argv[1]), Path(argv[2]))
        return 0
    if argv[:1] == ["gio-ops"]:
        Path(argv[2]).write_text(json.dumps(_gio_ops(Path(argv[1])), indent=JSON_INDENT) + "\n", encoding="utf-8")
        return 0
    session = sandbox.enter()
    names = argv or ["drives", "xattrs-trash", "copy"]
    report: Result = json.loads(REPORT.read_text(encoding="utf-8")) if REPORT.is_file() else {}
    scratch = session / "spikes"
    scratch.mkdir(exist_ok=True)
    WORK.mkdir(parents=True, exist_ok=True)
    results: Result = {}
    if "drives" in names:
        results["drive_letters"] = drives(scratch)
    if "xattrs-trash" in names:
        both = xattrs_and_trash(scratch)
        results["xattrs"] = {
            key: both[key] for key in ("filesystems", "gio_xattr_namespace", "matrix", "folder_attributes")
        }
        results["trash_restore"] = both["trash"]
    if "copy" in names:
        results["copy_progress_cancel"] = copy_spike(WORK, scratch)
    for key, result in results.items():
        report[key] = {"command": f"{COMMAND} {SPIKE_ARGUMENT[key]}", "result": result}
    for key, entry in report.items():
        if key in SUMMARIES and "result" in entry:
            entry |= {"summary": SUMMARIES[key](entry["result"]), "decision": DECISIONS[key]}
    REPORT.write_text(json.dumps(report, indent=JSON_INDENT, sort_keys=True) + "\n", encoding="utf-8")
    return 0


# The report's summaries (from each run's results) and the decisions they settle (reports/files-spike-*.md).


def _summary_drives(result: Result) -> str:
    letters = ", ".join(
        f"{d['letter']}: {d['id']}{' (system)' if d['system'] else ''}" for d in result["first_run"]["drives"]
    )
    return f"drives and letters: {letters}; the same on a second run: {result['letters_stable_across_runs']}"


def _summary_xattrs(result: Result) -> str:
    rows = result["matrix"]
    to_ramfs = [r for r in rows if r["target"].startswith("ramfs")]
    kept = [r for r in rows if r not in to_ramfs and r["ok"] and len(r["xattrs"]) == len(XATTR_NAMES)]
    dropped = [r for r in to_ramfs if r["ok"] and not r["xattrs"]]
    return (
        f"user xattrs kept by {len(kept)}/{len(rows) - len(to_ramfs)} GIO copies and moves to filesystems with them "
        f"(with and without ALL_METADATA); dropped silently by {len(dropped)}/{len(to_ramfs)} to ramfs, which all "
        "succeeded (moves deleted the source); folders: g_file_copy_attributes fails (standard::size), "
        "xattr:: alone works"
    )


def _summary_trash(result: Result) -> str:
    done = [name for name, t in result["trash"].items() if t["ok"]]
    restored = [case for case, r in result["restore"].items() if r["ok"]]
    return (
        f"trashed {len(done)}/{len(result['trash'])} (home and the second device; tmpfs and ramfs refused as system "
        f"mounts); trash:/// listed {len(result['listed_through_gvfs'])} items; restored by moving out of trash:///: "
        f"{', '.join(restored)}; failed: {', '.join(c for c in result['restore'] if c not in restored)}"
    )


def _summary_copy(result: Result) -> str:
    cancel = result["cancel"]
    rounds = "; ".join(
        f"{'idle' if r['idle'] else 'NOT idle'} (load {r['load']:.2f}): GIO {r['gio_metadata_0']['seconds']:.2f} s, "
        f"GIO all metadata {r['gio_metadata_1']['seconds']:.2f} s, cp -r {r['cp_seconds']:.2f} s"
        for r in result["rounds"]
    )
    loads = sorted({f"{c['load']:.1f}" for c in cancel.values() if not c["idle"]})
    measured = f"at load {', '.join(loads)}, NOT idle" if loads else "idle"
    return (
        f"tree copy rounds: {rounds}. Same-filesystem GIO copy gives one progress callback per file and cancels only "
        f"after the whole file ({cancel['gio_same_fs_50ms']['cancel_latency_ms']:.0f} ms after a cancel at 50 ms on "
        f"1 GiB), leaving a {cancel['gio_same_fs_50ms']['partial_file_bytes']}-byte file; cross-device GIO reports "
        f"every 1 MiB and cancels in {cancel['gio_cross_fs_100ms']['cancel_latency_ms']:.0f} ms, leaving a partial "
        f"file; 8 MiB copy_file_range chunks cancel in "
        f"{cancel['chunked_8mib_same_fs_50ms']['cancel_latency_ms']:.0f} ms (cancel timings {measured})"
    )


XATTR_NAMES = (TAGS, OTHER)
COMMAND = "packaging/test-scope.sh .venv/bin/python -m tests.spikes.explorer_file_ops"
SPIKE_ARGUMENT = {
    "drive_letters": "drives",
    "xattrs": "xattrs-trash",
    "trash_restore": "xattrs-trash",
    "copy_progress_cancel": "copy",
}
SUMMARIES = {
    "drive_letters": _summary_drives,
    "xattrs": _summary_xattrs,
    "trash_restore": _summary_trash,
    "copy_progress_cancel": _summary_copy,
}
DECISIONS = {
    "drive_letters": (
        "drives are known by filesystem UUID, else by the location they are mounted from; C: is the root, others "
        "keep the letter of first sight in $XDG_STATE_HOME/neodesk/explorer/drive-letters; when all are held the "
        "absent drive seen longest ago gives its letter up (crates/neodesk-explorer-core/src/drive_letters.rs)"
    ),
    "xattrs": (
        "GIO carries file xattrs; File Explorer copies folder xattrs as xattr::* with set_attributes_from_info and, "
        "before copying tagged items, probes the destination with a set-and-remove of user.neodesk.probe to warn "
        "(FIRST-04), since GIO drops them silently"
    ),
    "trash_restore": (
        "restore is g_file_move from the trash:/// item to trash::orig-path; a missing folder is created first; a "
        "taken name goes to the paste conflict dialog (Replace = OVERWRITE); where GIO refuses to trash, Delete asks "
        "to delete permanently; tests run a private gvfsd and stop its whole tree"
    ),
    "copy_progress_cancel": (
        "the operations engine copies local files itself in bounded copy_file_range chunks (progress and cancel "
        "between chunks, kernel copy kept) into a temporary name renamed into place, removed on cancel or error; "
        "GIO copies only non-local (GVfs) locations; conflicts are decided before copying, never by GIO flags"
    ),
}


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
