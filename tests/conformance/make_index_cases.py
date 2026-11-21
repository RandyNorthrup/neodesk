"""Write the file index's conformance cases from the Python implementation (the reference while both exist).

Each case is an input and what the reference made of it: a name lowercased as the index's ``lname`` column holds
it, a name scored against a query as the launcher ranks it, the folders the config names turned into the index's
roots and exclusions, and an entry's depth below its root. The native indexer must give the same for every case
(crates/neodesk-indexer/tests/conformance.rs).
Run: .venv/bin/python tests/conformance/make_index_cases.py
"""

import json
import sys
from pathlib import Path

from neodesk import config
from neodesk.indexer import service, store, walker

OUT = Path(__file__).with_name("index_cases.json")

NAMES = [
    "Report.PDF",
    "ΣΊΣΥΦΟΣ.txt",
    "\u038c\u03a3\u039f\u03a3 \u039a\u0391\u0399 \u038c\u03a3\u039f\u03a3",  # Greek, with final sigmas
    "İstanbul",
    "STRASSE ẞ",
    "ǅungla",
    "Ⅻ chapter",
    "ﬁle",
    "Résumé final.docx",
    "ΑΣ.",
    "xİy",
    "emoji 😀 Notes",
    "\uff21\uff22\uff23 wide",  # full-width letters
    "\u13a0 cherokee",  # Cherokee: its lowercase letters lie in another block
]

QUERIES = [
    ("report.pdf", "report"),
    ("report.pdf", "Report.PDF"),
    (".bashrc", ".bashrc"),
    (".bashrc", "bashrc"),
    ("a.b.c", "a.b"),
    ("archive.tar.gz", "archive.tar"),
    ("Reports", "report"),
    ("old report final.docx", "report final"),
    ("old report final.docx", "final  report"),
    ("myreport.txt", "report"),
    ("new_report.md", "report"),
    ("a-plan b", "plan b"),
    ("x(plan)", "plan"),
    ("x[plan]", "plan"),
    ("x.plan", "plan"),
    ("ΣΊΣΥΦΟΣ.txt", "σίσυφος"),
    ("Résumé final.docx", "RÉSUMÉ"),
    ("café crème", "crème café"),
    ("tab\tseparated name", "separated"),
    ("unit\u001fsep", "sep"),
    ("nbsp\u00a0name", "name"),
    ("İstanbul", "i̇stanbul"),
    ("aaa", "aa aa"),
    ("é", "é"),
]

FOLDERS = [
    ("/home/u", ["~"], []),
    ("/home/u/", ["~/", "~/Music/", "~//etc", "/data//x/./y/"], ["~/tmp", "~/a/../b", "/x/./y//", "~/tmp/."]),
    ("/home/u", ["//net/share", "///three", "~/a/../b"], ["//net/share/x", "///three/x", "/../root"]),
    ("//home//u/.", ["~", "~/Documents"], ["~/Documents/../Private/."]),
]

DEPTHS = [
    ("/h/a.txt", "/h"),
    ("/h/x/y/b.txt", "/h"),
    ("/a.txt", "/"),
    ("/h/x", "/h/x"),
]


def folders_case(home: str, indexed: list[str], excluded: list[str]) -> dict[str, object]:
    cfg = config.with_value(config.DEFAULT, "search", "indexed_folders", tuple(indexed))
    cfg = config.with_value(cfg, "search", "excluded_folders", tuple(excluded))
    rules = service.rules_from(cfg, Path(home))
    excluded_out = sorted(rules.excluded)
    return {
        "home": home,
        "indexed": indexed,
        "excluded": excluded,
        "roots": [str(r) for r in rules.roots],
        "out": excluded_out,
    }


def main() -> int:
    scores = []
    for name, query in QUERIES:
        words = query.lower().split()
        scores.append(
            {"name": name, "query": query, "words": words, "score": store.score(name, words, " ".join(words))}
        )
    cases = {
        "lower": [{"name": name, "lower": name.lower()} for name in NAMES],
        "score": scores,
        "folders": [folders_case(*case) for case in FOLDERS],
        "depth": [{"path": p, "root": r, "depth": walker.make_entry(p, False, 0.0, Path(r)).depth} for p, r in DEPTHS],
    }
    OUT.write_text(json.dumps(cases, indent=1, ensure_ascii=False) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
