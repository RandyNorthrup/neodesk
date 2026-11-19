"""Asking the privileged helper to do something (one polkit administrator prompt per request)."""

import subprocess
from collections.abc import Callable, Sequence
from pathlib import Path

HELPER = Path("/usr/lib/neodesk/neodesk-helper")
PKEXEC = "/usr/bin/pkexec"
TIMEOUT_S = 600  # the user may take a while at the password prompt; package removal can be slow
EXIT_REFUSED = 2  # the helper's own "refused: nothing was done"
PKEXEC_REASONS = {126: "the administrator password was not given", 127: "authorisation failed"}

type StatusRunner = Callable[[Sequence[str]], tuple[int, str]]


class HelperError(RuntimeError):
    """The helper did not do it; the message says why (refused, cancelled, failed)."""


def run_status(argv: Sequence[str]) -> tuple[int, str]:
    """Run ``argv`` and return (exit status, error output or output)."""
    proc = subprocess.run(  # noqa: S603 - pkexec with the fixed helper path and validated arguments
        list(argv), capture_output=True, text=True, timeout=TIMEOUT_S, check=False
    )
    return proc.returncode, proc.stderr or proc.stdout


def ask(action: Sequence[str], what: str, run: StatusRunner | None = None) -> None:
    """Run one helper action through pkexec; ``what`` names it in the error ("the lid action was not changed")."""
    code, output = (run or run_status)([PKEXEC, str(HELPER), *action])
    if code != 0:
        reason = PKEXEC_REASONS.get(code) or output.strip().removeprefix("neodesk-helper: ") or f"exit {code}"
        msg = f"{what}: {reason}"
        raise HelperError(msg)
