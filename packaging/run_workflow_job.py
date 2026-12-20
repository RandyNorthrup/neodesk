# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
# ruff: noqa: INP001 - a script run inside the CI container, not a module of a package
"""Run one GitHub Actions job's steps in this container, as the runner would (for packaging/ci-in-container.sh).

Each ``run`` step is written to a file and run with the step's ``shell`` (``{0}`` is the file) or bash, in the
workspace, with the workflow's, the job's and the step's ``env`` and GITHUB_WORKSPACE. ``actions/checkout`` unpacks
the given tarball into the workspace; ``actions/upload-artifact`` copies its ``path`` into the artifacts folder under
its ``name``, and ``actions/download-artifact`` copies the artifacts matching its ``pattern`` back to its ``path``
(merged), as a later job sees them; other actions are not supported. The only expressions are a matrix value
(``${{ matrix.NAME }}``, given with ``--matrix NAME=VALUE``) and ``${{ strategy.job-total }}``. ``--plan`` prints the
container jobs to run, one combination of matrix values per line, in the workflow's order. Optional step names after
the arguments stop the job after the last of them.
"""

import argparse
import fnmatch
import itertools
import os
import re
import shlex
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path
from typing import Any

import yaml

WORKSPACE = Path("/github/workspace")
GIT = "/usr/bin/git"
DEFAULT_SHELL = "bash -e {0}"  # what the runner uses for bash without a shell given
EXPRESSION = re.compile(r"\$\{\{\s*([^}]*?)\s*\}\}")
MATRIX = "matrix."
JOB_TOTAL = "strategy.job-total"


def say(text: str, *, error: bool = False) -> None:
    """A line of the job's log."""
    (sys.stderr if error else sys.stdout).write(text + "\n")
    (sys.stderr if error else sys.stdout).flush()


def checkout(tarball: str) -> None:
    """What actions/checkout leaves: the commit's files in the workspace, as a repository."""
    with tarfile.open(tarball) as tar:
        for member in tar.getmembers():
            member.name = member.name.removeprefix("checkout/")
        tar.extractall(WORKSPACE, filter="data")
    for args in (
        ["init", "-q"],
        ["add", "-A"],
        ["-c", "user.name=ci", "-c", "user.email=ci@localhost", "commit", "-qm", "ci"],
    ):
        subprocess.run([GIT, "-C", str(WORKSPACE), *args], check=True)  # noqa: S603 - git on our own checkout


def combinations(job: dict[str, Any]) -> list[dict[str, str]]:
    """Every combination of the job's matrix values (one empty one without a matrix)."""
    matrix = (job.get("strategy") or {}).get("matrix") or {}
    names = sorted(matrix)
    values = itertools.product(*(matrix[name] for name in names))
    return [dict(zip(names, map(str, combination), strict=True)) for combination in values]


def expand(text: str, matrix: dict[str, str], total: int) -> str:
    """``text`` with its expressions replaced; an expression this runner does not know stops it."""

    def value(match: re.Match[str]) -> str:
        expression = match[1]
        if expression == JOB_TOTAL:
            return str(total)
        if expression.startswith(MATRIX) and expression.removeprefix(MATRIX) in matrix:
            return matrix[expression.removeprefix(MATRIX)]
        msg = f"unsupported expression: {match[0]}"
        raise ValueError(msg)

    return EXPRESSION.sub(value, text)


def plan(jobs: dict[str, Any]) -> None:
    """The container jobs, each combination on a line: the job's name, then NAME=VALUE for each matrix value."""
    for name, job in jobs.items():
        if "container" in job:
            for matrix in combinations(job):
                say(shlex.join([name, *(f"{k}={v}" for k, v in matrix.items())]))


def upload(step: dict[str, str], artifacts: Path) -> None:
    """actions/upload-artifact: the files under ``path`` kept as the artifact ``name``."""
    source = WORKSPACE / step["path"]
    if source.is_dir():
        files = sorted(p for p in source.rglob("*") if p.is_file())
    else:
        files = [source] if source.is_file() else []
    if not files:
        msg = f"no files to upload in {step['path']}"
        raise FileNotFoundError(msg)
    target = artifacts / step["name"]
    shutil.rmtree(target, ignore_errors=True)
    for file in files:
        relative = file.relative_to(source) if source.is_dir() else Path(file.name)
        (target / relative).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(file, target / relative)


def download(step: dict[str, str], artifacts: Path) -> None:
    """actions/download-artifact with ``merge-multiple``: the artifacts matching ``pattern``, merged into ``path``."""
    target = WORKSPACE / step["path"]
    found = [a for a in sorted(artifacts.iterdir()) if fnmatch.fnmatch(a.name, step["pattern"])]
    if not found:
        msg = f"no artifact matches {step['pattern']}"
        raise FileNotFoundError(msg)
    for artifact in found:
        shutil.copytree(artifact, target, dirs_exist_ok=True)


def main() -> int:
    """Run the job named on the command line; returns the failing step's exit status (0 when every step passed)."""
    parser = argparse.ArgumentParser()
    parser.add_argument("workflow", type=Path)
    parser.add_argument("job", nargs="?")
    parser.add_argument("tarball", nargs="?")
    parser.add_argument("stop_after", nargs="*", help="stop after the last of these steps")
    parser.add_argument("--plan", action="store_true", help="print the container jobs to run")
    parser.add_argument("--matrix", action="append", default=[], metavar="NAME=VALUE")
    parser.add_argument("--artifacts", type=Path, default=Path("/artifacts"))
    args = parser.parse_args()
    workflow = yaml.safe_load(args.workflow.read_text(encoding="utf-8"))
    if args.plan:
        plan(workflow["jobs"])
        return 0
    job = workflow["jobs"][args.job]
    matrix = dict(pair.split("=", 1) for pair in args.matrix)
    total = len(combinations(job))
    stop_after = [name for name in args.stop_after if name]  # an empty name: run the whole job
    env = (
        os.environ
        | {str(k): str(v) for k, v in (workflow.get("env") or {}).items()}
        | {str(k): str(v) for k, v in (job.get("env") or {}).items()}
        | {"GITHUB_WORKSPACE": str(WORKSPACE), "CI": "true"}
    )
    WORKSPACE.mkdir(parents=True, exist_ok=True)
    for step in job["steps"]:
        name = expand(step.get("name") or step.get("uses", ""), matrix, total)
        say(f"::group::{name}")
        if "uses" in step:
            action = step["uses"].split("@", 1)[0]
            given = {k: expand(str(v), matrix, total) for k, v in (step.get("with") or {}).items()}
            if action == "actions/checkout":
                checkout(args.tarball)
            elif action == "actions/upload-artifact":
                upload(given, args.artifacts)
            elif action == "actions/download-artifact":
                download(given, args.artifacts)
            else:
                say(f"unsupported action {step['uses']}", error=True)
                return 1
        else:
            with tempfile.NamedTemporaryFile("w", suffix=".sh", delete=False, dir="/tmp") as script:
                script.write(step["run"])
            Path(script.name).chmod(0o644)  # readable by the user a step's shell switches to
            command = [part.replace("{0}", script.name) for part in shlex.split(step.get("shell", DEFAULT_SHELL))]
            step_env = env | {str(k): expand(str(v), matrix, total) for k, v in (step.get("env") or {}).items()}
            result = subprocess.run(command, cwd=WORKSPACE, env=step_env, check=False)  # noqa: S603 - the workflow's own step
            if result.returncode != 0:
                say(f"step failed: {name} (exit {result.returncode})", error=True)
                return result.returncode
        if stop_after and name == stop_after[-1]:
            break
    say("job passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
