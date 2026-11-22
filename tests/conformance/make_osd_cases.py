"""Write the key OSD's conformance cases from the Python implementation (the reference while both exist).

What every card shows (``neodesk.osd.cards``) for levels, mutes, players and keys, what a player is shown as right
after a key, and the volume a volume key asks for (``neodesk.osd.actions.volume_after``). The native OSD must give the
same for every case (crates/neodesk-shell/tests/osd_conformance.rs).

Run: .venv/bin/python tests/conformance/make_osd_cases.py
"""

import json
import sys
from dataclasses import asdict
from pathlib import Path
from typing import Any

from neodesk.bar import audio
from neodesk.osd import actions, cards, keys

OUT = Path(__file__).with_name("osd_cases.json")
PERCENTS = (0, 1, 2, 5, 33, 34, 35, 50, 66, 67, 68, 99, 100, 150)
STATUSES = ("Playing", "Paused", "Stopped", "", "Buffering")
KEYS = (None, cards.NEXT, cards.PREVIOUS, cards.PLAY_PAUSE)
VOLUMES = (0.0, 0.02, 0.05, 0.4, 0.449999, 0.95, 0.98, 1.0, 1.2)
type Case = dict[str, Any]


def card(found: cards.Card) -> Case:
    return asdict(found)


def media_states() -> list[cards.MediaState]:
    states = []
    for status in STATUSES:
        states += [
            cards.MediaState(status, "A song", "An artist", "A player"),
            cards.MediaState(status, "", "", "A player"),
            cards.MediaState(status, "A song", "", ""),
            cards.MediaState(status, "", "An artist", ""),
        ]
    return states


def make() -> Case:
    states = media_states()
    return {
        "brightness": [{"percent": p, "card": card(cards.brightness_card(p))} for p in PERCENTS],
        "keyboard": [{"percent": p, "card": card(cards.keyboard_card(p))} for p in PERCENTS],
        "volume": [
            {"percent": p, "muted": m, "device": d, "card": card(cards.volume_card(p, muted=m, device=d))}
            for p in PERCENTS
            for m in (False, True)
            for d in ("Speakers", "")
        ],
        "no_output": card(cards.no_output_card()),
        "media": [{"state": None, "key": k, "card": card(cards.media_card(None, k))} for k in KEYS]
        + [{"state": asdict(s), "key": k, "card": card(cards.media_card(s, k))} for s in states for k in KEYS],
        "expected": [
            {"state": asdict(s), "key": k, "before": b, "shown": asdict(cards.expected(s, k, b))}
            for s in states[::4]
            for k in KEYS
            for b in (None, "Playing", "Paused", "Stopped")
        ],
        "volume_after": [
            {
                "volume": v,
                "muted": m,
                "action": a,
                "after": asdict(actions.volume_after(audio.Level(v, muted=m), a)),
            }
            for v in VOLUMES
            for m in (False, True)
            for a in keys.VOLUME_KEYS
        ],
    }


def main() -> int:
    OUT.write_text(json.dumps(make(), indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
