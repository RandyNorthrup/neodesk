"""AC-APPS-2/3 (unit): overrides are written next to, never over, the app's own entry, and Reset removes them."""

from pathlib import Path

import pytest

from neodesk import app_overrides as ov
from neodesk import paths

ENTRY = """[Desktop Entry]
Type=Application
Name=Viewer
Name[de]=Betrachter
GenericName=Image viewer
Keywords=photo;
Keywords[de]=Foto;
Icon=viewer
Exec=viewer %f
Path=/srv
Categories=Graphics;
"""


@pytest.fixture
def store(xdg_env: paths.XdgDirs, tmp_path: Path) -> ov.Overrides:
    apps = tmp_path / "system" / "applications"
    (apps / "kde").mkdir(parents=True)
    (apps / "viewer.desktop").write_text(ENTRY, encoding="utf-8")
    (apps / "kde" / "editor.desktop").write_text(ENTRY.replace("Viewer", "Editor"), encoding="utf-8")
    return ov.Overrides(xdg_env, [tmp_path / "nothing", tmp_path / "system"])


def test_read_the_original(store: ov.Overrides) -> None:
    props = store.read("viewer.desktop")
    assert props == ov.AppProperties(
        "Viewer", "viewer", "viewer %f", "/srv", (), False, ("Graphics",), ("photo",), hidden=False, autostart=False
    )
    assert store.read("kde-editor.desktop").name == "Editor"  # the spec's prefix rule
    assert not store.modified("viewer.desktop")


def test_write_drops_translations_of_changed_fields_only(store: ov.Overrides) -> None:
    props = ov.with_value(store.read("viewer.desktop"), "name", "Photos")
    store.write("viewer.desktop", ov.with_value(props, "working_folder", ""))
    text = store.override_path("viewer.desktop").read_text(encoding="utf-8")
    assert "Name=Photos" in text
    assert "Name[de]" not in text
    assert "GenericName=Image viewer" in text
    assert "Keywords[de]" not in text  # keywords are rewritten as a whole
    assert "Path=" not in text
    assert "X-NeoDesk-Override=true" in text
    assert "NoDisplay=false" in text
    assert store.modified("viewer.desktop")
    same = ov.with_value(store.read("viewer.desktop"), "hidden", True)
    store.write("viewer.desktop", same)
    assert store.read("viewer.desktop").name == "Photos"
    assert store.read("viewer.desktop").hidden


def test_environment_goes_into_the_command(store: ov.Overrides) -> None:
    props = ov.with_value(store.read("viewer.desktop"), "environment", ("A=1", "B=two words"))
    store.write("viewer.desktop", props)
    text = store.override_path("viewer.desktop").read_text(encoding="utf-8")
    assert "Exec=env A=1 'B=two words' viewer %f" in text
    assert store.read("viewer.desktop").command == "viewer %f"
    assert store.read("viewer.desktop").environment == ("A=1", "B=two words")


def test_autostart_and_reset(store: ov.Overrides, xdg_env: paths.XdgDirs) -> None:
    store.write("viewer.desktop", ov.with_value(store.read("viewer.desktop"), "autostart", True))
    auto = xdg_env.config_home / "autostart" / "viewer.desktop"
    assert ov.is_ours(auto)
    assert store.read("viewer.desktop").autostart
    store.write("viewer.desktop", ov.with_value(store.read("viewer.desktop"), "autostart", False))
    assert not auto.exists()
    store.write("viewer.desktop", ov.with_value(store.read("viewer.desktop"), "autostart", True))
    store.reset("viewer.desktop")
    assert not auto.exists()
    assert not store.override_path("viewer.desktop").exists()
    auto.parent.mkdir(parents=True, exist_ok=True)
    auto.write_text("[Desktop Entry]\nName=mine\n", encoding="utf-8")
    with pytest.raises(ov.OverrideError, match="user's own autostart entry"):
        store.write("viewer.desktop", ov.with_value(store.read("viewer.desktop"), "autostart", True))


@pytest.mark.parametrize(
    ("field", "value", "message"),
    [
        ("name", "  ", "needs a name"),
        ("command", "", "the command is one line"),
        ("command", "a\nb", "the command is one line"),
        ("command", "'open", "unbalanced quotes"),
        ("environment", ("=1",), "is not NAME=value"),
        ("environment", ("1A=2",), "is not NAME=value"),
        ("working_folder", "relative", "is not a folder"),
        ("keywords", ("a;b",), "cannot contain ';'"),
    ],
)
def test_invalid_changes_are_refused(
    store: ov.Overrides, field: str, value: str | tuple[str, ...], message: str
) -> None:
    with pytest.raises(ov.OverrideError, match=message):
        store.write("viewer.desktop", ov.with_value(store.read("viewer.desktop"), field, value))
    assert not store.modified("viewer.desktop")


def test_ids_and_values_are_checked(store: ov.Overrides) -> None:
    for bad in ("../x.desktop", "viewer", "a b.desktop"):
        with pytest.raises(ov.OverrideError, match="not a desktop file id"):
            store.read(bad)
    with pytest.raises(ov.OverrideError, match="not installed"):
        store.read("missing.desktop")
    with pytest.raises(ov.OverrideError, match="cannot be set"):
        ov.with_value(store.read("viewer.desktop"), "hidden", "yes")
    assert ov._id_paths("a-b-c.desktop") == ["a-b-c.desktop", "a/b-c.desktop", "a/b/c.desktop"]


def test_the_users_own_entry_counts_as_the_original(store: ov.Overrides) -> None:
    own = store.override_path("viewer.desktop")
    own.parent.mkdir(parents=True, exist_ok=True)
    own.write_text(ENTRY.replace("Name=Viewer", "Name=Mine"), encoding="utf-8")
    assert store.original("viewer.desktop") == own
    assert store.read("viewer.desktop").name == "Mine"
    store.reset("viewer.desktop")
    assert own.exists()


def test_a_file_that_cannot_be_written_is_an_override_error(store: ov.Overrides) -> None:
    """Found porting to Rust: the OSError of a blocked folder escaped the page instead of being its message."""
    store.user_dir.parent.mkdir(parents=True, exist_ok=True)
    store.user_dir.write_text("not a folder", encoding="utf-8")
    with pytest.raises(ov.OverrideError, match=r"^\[Errno 17\] File exists: "):
        store.write("viewer.desktop", ov.with_value(store.read("viewer.desktop"), "name", "Photos"))
    assert not store.modified("wine-Programs-Notepad++.desktop"), "an id no override can have is never modified"
