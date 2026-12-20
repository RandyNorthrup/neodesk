# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""AC-ENV-SCREENSHOT: while a screen recording runs, the bar shows the time recorded, and a click on it stops it.

The native bar runs on the headless compositor. The recording file is written as the desktop process writes it
(``$XDG_RUNTIME_DIR/neodesk-recording.json``), and a stand-in for the desktop process's socket records what the bar
asks of it; what the bar shows is read from its accessibility tree and the screen.
"""

import json
import re
import threading
import time
from pathlib import Path

import pytest

from tests.neodesk import ipc
from tests.ui.bar_drive import running_bar, wait

pytestmark = [pytest.mark.ui]

RECORDING = "neodesk-recording.json"
STOP = re.compile(r"Stop recording \((\d+):(\d\d) recorded\)")
SHOWN_S = 10.0


def indicator(drive: object) -> list[dict[str, object]]:
    return [n for n in drive.tree() if STOP.fullmatch(str(n.get("name", ""))) and n.get("showing")]  # type: ignore[attr-defined]


def test_the_bar_shows_the_time_recorded_first_on_the_right_and_a_click_stops_it(tmp_path: Path) -> None:
    with running_bar("native", tmp_path) as drive:
        state = drive.session.runtime_dir / RECORDING
        assert indicator(drive) == [], "an indicator without a recording"
        state.write_text(json.dumps({"started": time.time() - 65, "path": "/p/a.mp4"}), encoding="utf-8")
        assert wait(lambda: bool(indicator(drive)), SHOWN_S), "the recording is not shown"
        [item] = indicator(drive)
        minutes, seconds = STOP.fullmatch(str(item["name"])).groups()  # type: ignore[union-attr]
        assert (int(minutes), int(seconds)) >= (1, 5), "the time is counted from the recording's start"
        # it counts on, once a second
        first = str(item["name"])
        assert wait(lambda: bool(indicator(drive)) and str(indicator(drive)[0]["name"]) != first, 3.0)
        # first on the right: left of every other item on the right half of the bar
        x, y, width, height = (int(item[k]) for k in ("x", "y", "width", "height"))  # type: ignore[call-overload]
        right = [
            int(n["x"])
            for n in drive.find("button")
            if n["window"] == 0 and not STOP.fullmatch(str(n["name"])) and int(n["x"]) > x - 400
        ]
        assert right, "no other item on the right"
        assert x < min(right), "the indicator is not first on the right"
        assert x > drive.shot().width // 2, "the indicator is not on the right half"
        asked: list[dict[str, ipc.JsonValue]] = []

        def stop(args: dict[str, ipc.JsonValue]) -> ipc.JsonValue:
            asked.append(args)
            state.unlink()  # the desktop process stops and says so
            return {"open": False, "recording": True}

        socket_path = drive.session.runtime_dir / "neodesk-warm.sock"
        with ipc.listening(socket_path) as server:
            serving = threading.Thread(target=ipc.answer_one, args=(server, {"screenshot": stop}), daemon=True)
            serving.start()
            drive.click(x + width // 2, y + height // 2)
            serving.join(timeout=SHOWN_S)
        assert [a.get("action") for a in asked] == ["stop"], asked
        assert wait(lambda: not indicator(drive), SHOWN_S), "the indicator stays after the recording stopped"
        assert drive.alive()
