# ruff: noqa: INP001 - a script run inside the CI container, not a module of a package
"""Run one GitHub Actions job's steps in this container, as the runner would (for packaging/ci-in-container.sh).

Each ``run`` step is written to a file and run with the step's ``shell`` (``{0}`` is the file) or bash, in the
workspace, with the job's ``env`` and GITHUB_WORKSPACE. ``actions/checkout`` unpacks the given tarball into the
workspace; other actions are not supported. Optional step names after the arguments stop the job after the last of
them.
"""

import os
import shlex
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

import yaml

WORKSPACE = Path("/github/workspace")
GIT = "/usr/bin/git"
DEFAULT_SHELL = "bash -e {0}"  # what the runner uses for bash without a shell given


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


def main() -> int:
    """Run the job named on the command line; returns the failing step's exit status (0 when every step passed)."""
    workflow, job_name, tarball, *stop_after = sys.argv[1:]
    stop_after = [name for name in stop_after if name]  # an empty name: run the whole job
    job = yaml.safe_load(Path(workflow).read_text(encoding="utf-8"))["jobs"][job_name]
    env = (
        os.environ
        | {str(k): str(v) for k, v in (job.get("env") or {}).items()}
        | {
            "GITHUB_WORKSPACE": str(WORKSPACE),
            "CI": "true",
        }
    )
    WORKSPACE.mkdir(parents=True, exist_ok=True)
    for step in job["steps"]:
        name = step.get("name") or step.get("uses", "")
        say(f"::group::{name}")
        if "uses" in step:
            if not step["uses"].startswith("actions/checkout@"):
                say(f"unsupported action {step['uses']}", error=True)
                return 1
            checkout(tarball)
        else:
            with tempfile.NamedTemporaryFile("w", suffix=".sh", delete=False, dir="/tmp") as script:
                script.write(step["run"])
            Path(script.name).chmod(0o644)  # readable by the user a step's shell switches to
            command = [part.replace("{0}", script.name) for part in shlex.split(step.get("shell", DEFAULT_SHELL))]
            result = subprocess.run(command, cwd=WORKSPACE, env=env, check=False)  # noqa: S603 - the workflow's own step
            if result.returncode != 0:
                say(f"step failed: {name} (exit {result.returncode})", error=True)
                return result.returncode
        if stop_after and name == stop_after[-1]:
            break
    say("job passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
