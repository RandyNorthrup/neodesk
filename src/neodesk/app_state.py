"""Per-user app preferences that are state, not configuration: favourites (ids in a JSON list)."""

import json
from pathlib import Path

FAVORITES_FILE = "favorites.json"


class Favorites:
    """The set of favourite app ids, saved on every change."""

    def __init__(self, path: Path) -> None:
        """Read the favourites at ``path`` (missing or unreadable: none)."""
        self.path = path
        try:
            data = json.loads(path.read_text(encoding="utf-8"))
        except OSError, ValueError:
            data = []
        self.ids: list[str] = [i for i in data if isinstance(i, str)] if isinstance(data, list) else []

    def __contains__(self, app_id: object) -> bool:
        """Whether ``app_id`` is a favourite."""
        return app_id in self.ids

    def toggle(self, app_id: str) -> bool:
        """Add or remove ``app_id``; returns whether it is now a favourite."""
        if app_id in self.ids:
            self.ids.remove(app_id)
        else:
            self.ids.append(app_id)
        self._save()
        return app_id in self.ids

    def discard(self, app_id: str) -> None:
        """Forget ``app_id`` (it was uninstalled)."""
        if app_id in self.ids:
            self.ids.remove(app_id)
            self._save()

    def _save(self) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        temp = self.path.with_suffix(".tmp")
        temp.write_text(json.dumps(self.ids), encoding="utf-8")
        temp.replace(self.path)
