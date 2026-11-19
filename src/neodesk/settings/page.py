"""Renders a PageSpec as GTK widgets and keeps them in step with the real settings."""

from collections.abc import Callable, Sequence

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gtk  # noqa: E402 - must follow gi.require_version

from neodesk.settings import controls as c  # noqa: E402
from neodesk.ui import a11y  # noqa: E402

ROW_SPACING = 12
SLIDER_WIDTH_PX = 220


class Page:
    """The widgets of one page; ``refresh`` re-reads every value from its backend."""

    def __init__(self, spec: c.PageSpec) -> None:
        """Build the page for ``spec``."""
        self.spec = spec
        self.refreshers: list[Callable[[], None]] = []
        self.root = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=ROW_SPACING)
        heading = Gtk.Label(label=spec.title, xalign=0)
        heading.add_css_class("heading")
        self.root.append(heading)
        self.message = Gtk.Label(xalign=0, wrap=True, visible=False)
        self.message.add_css_class("settings-message")
        self.root.append(self.message)
        for section in spec.basic():
            self.root.append(self._section(section))
        advanced = list(spec.advanced())
        if advanced:
            box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=ROW_SPACING)
            for section in advanced:
                box.append(self._section(section))
            self.expander = Gtk.Expander(label="Advanced", child=box)
            a11y.name(self.expander, f"Advanced {spec.title} settings")
            self.root.append(self.expander)
        self.refresh()

    def refresh(self) -> None:
        """Show every control's current value."""
        for refresh in self.refreshers:
            refresh()

    def show_message(self, text: str | None) -> None:
        """Show (or hide) the page's status line."""
        self.message.set_label(text or "")
        self.message.set_visible(bool(text))

    def _apply(self, action: Callable[[], None]) -> None:
        try:
            action()
        except c.SettingError as err:
            self.show_message(str(err))
        else:
            self.show_message(None)
        self.refresh()

    def _section(self, section: c.Section) -> Gtk.Widget:
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=6)
        title = Gtk.Label(label=section.title.upper(), xalign=0)
        title.add_css_class("accent-text")
        title.add_css_class("settings-section")
        box.append(title)
        for control in section.controls:
            box.append(self._row(control))
        return box

    def _row(self, control: c.Control) -> Gtk.Widget:
        row = Gtk.Box(spacing=ROW_SPACING)
        row.add_css_class("settings-row")
        text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, hexpand=True, valign=Gtk.Align.CENTER)
        text.append(Gtk.Label(label=control.label, xalign=0))
        description = getattr(control, "description", "")
        if description:
            detail = Gtk.Label(label=description, xalign=0, wrap=True)
            detail.add_css_class("settings-detail")
            text.append(detail)
        row.append(text)
        widget = self._widget(control)
        a11y.name(widget, control.label, description or None)
        row.append(widget)
        return row

    def _widget(self, control: c.Control) -> Gtk.Widget:  # noqa: PLR0911 - one branch per control kind
        match control:
            case c.Toggle():
                return self._toggle(control)
            case c.Choice():
                return self._choice(control)
            case c.Slider():
                return self._slider(control)
            case c.Text():
                return self._text(control)
            case c.Items():
                return self._items(control)
            case c.Action():
                button = Gtk.Button(label=control.label)
                if control.destructive:
                    button.add_css_class("settings-danger")
                button.connect("clicked", lambda *_: self.show_message(_run_action(control)))
                return button
            case c.Info():
                value = Gtk.Label(xalign=1, selectable=True, wrap=True)
                self.refreshers.append(lambda: value.set_label(control.get()))
                return value

    def _toggle(self, control: c.Toggle) -> Gtk.Widget:
        switch = Gtk.Switch(valign=Gtk.Align.CENTER)
        updating = [False]

        def refresh() -> None:
            updating[0] = True
            switch.set_active(control.get())
            updating[0] = False

        def changed(*_args: object) -> None:
            if not updating[0]:
                self._apply(lambda: control.set(switch.get_active()))

        switch.connect("notify::active", changed)
        self.refreshers.append(refresh)
        return switch

    def _choice(self, control: c.Choice) -> Gtk.Widget:
        menu = Gtk.DropDown(valign=Gtk.Align.CENTER)
        values: list[str] = []
        updating = [False]

        def refresh() -> None:
            updating[0] = True
            options = list(control.options())
            values[:] = [value for value, _ in options]
            menu.set_model(Gtk.StringList.new([label for _, label in options]))
            current = control.get()
            if current in values:
                menu.set_selected(values.index(current))
            updating[0] = False

        def changed(*_args: object) -> None:
            index = menu.get_selected()
            if not updating[0] and 0 <= index < len(values):
                self._apply(lambda: control.set(values[index]))

        menu.connect("notify::selected", changed)
        self.refreshers.append(refresh)
        return menu

    def _slider(self, control: c.Slider) -> Gtk.Widget:
        scale = Gtk.Scale.new_with_range(Gtk.Orientation.HORIZONTAL, control.minimum, control.maximum, control.step)
        scale.set_size_request(SLIDER_WIDTH_PX, -1)
        scale.set_draw_value(True)
        scale.set_format_value_func(lambda _s, v: f"{v:g}{control.unit}")
        updating = [False]

        def refresh() -> None:
            updating[0] = True
            scale.set_value(control.get())
            updating[0] = False

        def changed(*_args: object) -> None:
            if not updating[0]:
                self._apply(lambda: control.set(scale.get_value()))

        scale.connect("value-changed", changed)
        self.refreshers.append(refresh)
        return scale

    def _text(self, control: c.Text) -> Gtk.Widget:
        entry = Gtk.Entry(placeholder_text=control.placeholder, valign=Gtk.Align.CENTER)
        self.refreshers.append(lambda: entry.set_text(control.get()))
        entry.connect("activate", lambda *_: self._apply(lambda: control.set(entry.get_text())))
        return entry

    def _items(self, control: c.Items) -> Gtk.Widget:
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)

        def refresh() -> None:
            while (child := box.get_first_child()) is not None:
                box.remove(child)
            items = list(control.get())
            for index, item in enumerate(items):
                box.append(self._item_row(control, items, index, item))
            if control.add is not None:
                add = Gtk.Button(label=control.add_label, halign=Gtk.Align.START)
                a11y.name(add, f"{control.add_label} {control.label}")
                add.connect("clicked", lambda *_: self._add_item(control, items))
                box.append(add)

        self.refreshers.append(refresh)
        return box

    def _item_row(self, control: c.Items, items: list[str], index: int, item: str) -> Gtk.Widget:
        row = Gtk.Box(spacing=6)
        row.append(Gtk.Label(label=control.describe(item), xalign=0, hexpand=True))
        buttons: list[tuple[str, str, Callable[[], list[str]]]] = []
        if control.reorderable:
            buttons += [
                ("go-up-symbolic", f"Move {item} up", lambda: _moved(items, index, -1)),
                ("go-down-symbolic", f"Move {item} down", lambda: _moved(items, index, 1)),
            ]
        buttons.append(
            ("list-remove-symbolic", f"Remove {control.describe(item)}", lambda: items[:index] + items[index + 1 :])
        )
        for icon, name, change in buttons:
            button = Gtk.Button(icon_name=icon)
            a11y.name(button, name)
            button.connect("clicked", lambda *_, f=change: self._apply(lambda: control.set(f())))
            row.append(button)
        return row

    def _add_item(self, control: c.Items, items: Sequence[str]) -> None:
        if control.add is None:
            return
        new = control.add()
        if new is not None and new not in items:
            self._apply(lambda: control.set([*items, new]))


def _moved(items: list[str], index: int, step: int) -> list[str]:
    target = index + step
    if not 0 <= target < len(items):
        return items
    moved = list(items)
    moved[index], moved[target] = moved[target], moved[index]
    return moved


def _run_action(action: c.Action) -> str | None:
    try:
        return action.run()
    except c.SettingError as err:
        return str(err)
