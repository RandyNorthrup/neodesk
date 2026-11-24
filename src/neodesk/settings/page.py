"""Renders a PageSpec as GTK widgets and keeps them in step with the real settings."""

from collections.abc import Callable, Sequence

import gi

gi.require_version("Gtk", "4.0")
from gi.repository import Gio, GLib, Gtk, Pango  # noqa: E402 - must follow gi.require_version

from neodesk.settings import controls as c  # noqa: E402
from neodesk.settings.arrangement_view import ArrangementView  # noqa: E402
from neodesk.ui import a11y  # noqa: E402

ROW_SPACING = 12
SLIDER_WIDTH_PX = 220
METER_INTERVAL_MS = 100
APP_ICON_PX = 32
TEXT_WIDTH_CHARS = 34


class Page:
    """The widgets of one page; ``refresh`` re-reads every value from its backend."""

    def __init__(self, spec: c.PageSpec) -> None:
        """Build the page for ``spec``."""
        self.spec = spec
        self.refreshers: list[Callable[[], None]] = []
        self.watchers: list[Callable[[bool], None]] = []  # told when the page comes on or goes off screen
        self.shown = False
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
        """Show every control's current value; a backend that cannot be read is reported on the page."""
        problems = []
        for refresh in self.refreshers:
            try:
                refresh()
            except c.SettingError as err:
                problems.append(str(err))
        if problems:
            self.show_message(problems[0])

    def set_shown(self, shown: bool) -> None:  # noqa: FBT001 - a state
        """Settings shows or hides this page (live readings such as the input meter run only while shown)."""
        if shown != self.shown:
            self.shown = shown
            for watcher in self.watchers:
                watcher(shown)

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
        # A live list (networks, devices, apps) can be taller than the window: its label goes above it, where
        # it stays in view, and the list takes the full width.
        row = Gtk.Box(spacing=ROW_SPACING)
        if isinstance(control, c.Rows):
            row.set_orientation(Gtk.Orientation.VERTICAL)
        row.add_css_class("settings-row")
        text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, hexpand=True, valign=Gtk.Align.CENTER)
        text.append(Gtk.Label(label=control.label, xalign=0))
        description = getattr(control, "description", "")
        if description:
            detail = Gtk.Label(label=description, xalign=0, wrap=True)
            detail.add_css_class("settings-detail")
            text.append(detail)
        row.append(text)
        first = len(self.refreshers)
        widget = self._widget(control)
        a11y.name(widget, control.label, description or None)
        row.append(widget)
        shown = getattr(control, "shown", None)
        if shown is not None:  # the row shows only while ``shown`` says so, and its value is read only then
            reads, self.refreshers[first:] = self.refreshers[first:], []

            def refresh() -> None:
                visible = shown()
                row.set_visible(visible)
                if visible:
                    for read in reads:
                        read()

            self.refreshers.append(refresh)
        return row

    def _widget(self, control: c.Control) -> Gtk.Widget:  # noqa: PLR0911, C901 - one branch per control kind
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
            case c.Rows():
                return self._rows(control)
            case c.Meter():
                return self._meter(control)
            case c.Group():
                return self._group(control)
            case c.Arrangement():
                return self._arrangement(control)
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

    def _meter(self, control: c.Meter) -> Gtk.Widget:
        bar = Gtk.LevelBar(min_value=0, max_value=1, valign=Gtk.Align.CENTER)
        bar.set_size_request(SLIDER_WIDTH_PX, -1)
        timer: list[int] = []

        def tick() -> bool:
            bar.set_value(control.level())
            return True

        def watch(shown: bool) -> None:  # noqa: FBT001 - a state
            while timer:
                GLib.source_remove(timer.pop())
            if shown:
                control.start()
                timer.append(GLib.timeout_add(METER_INTERVAL_MS, tick))
            else:
                control.stop()
                bar.set_value(0)

        self.watchers.append(watch)
        return bar

    def _arrangement(self, control: c.Arrangement) -> Gtk.Widget:
        view = ArrangementView(control, lambda name, x, y: self._apply(lambda: control.move(name, x, y)))
        self.refreshers.append(view.refresh)
        return view.area

    def _group(self, control: c.Group) -> Gtk.Widget:
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)
        shown: list[str] = []
        own: list[Callable[[], None]] = []

        def refresh() -> None:
            controls = list(control.controls())
            labels = [child.label for child in controls]
            if labels != shown:  # rebuild only when the set changes, so a slider being dragged survives
                while (widget := box.get_first_child()) is not None:
                    box.remove(widget)
                shown[:] = labels
                outer, self.refreshers = self.refreshers, []
                try:
                    for child in controls:
                        box.append(self._row(child))
                    if not controls:
                        box.append(Gtk.Label(label=control.empty, xalign=0))
                finally:
                    own[:], self.refreshers = self.refreshers, outer
            for child_refresh in own:
                child_refresh()

        self.refreshers.append(refresh)
        return box

    def _toggle(self, control: c.Toggle) -> Gtk.Widget:
        switch = Gtk.Switch(valign=Gtk.Align.CENTER)
        updating = [False]

        def refresh() -> None:
            updating[0] = True
            try:  # a value that cannot be read must not leave the switch ignoring the user
                switch.set_active(control.get())
            finally:
                updating[0] = False

        def changed(*_args: object) -> None:
            if not updating[0]:
                self._apply(lambda: control.set(switch.get_active()))

        switch.connect("notify::active", changed)
        self.refreshers.append(refresh)
        return switch

    def _choice(self, control: c.Choice) -> Gtk.Widget:
        menu = Gtk.DropDown(valign=Gtk.Align.CENTER)
        # A long option (a date format, a time zone) widened the whole sheet, and with it every page: the menu shows
        # the chosen option ending in "…" when it does not fit, and its list shows every option whole.
        menu.set_list_factory(menu.get_factory())
        menu.set_factory(_shortened_option())
        values: list[str] = []
        updating = [False]

        def refresh() -> None:
            updating[0] = True
            try:  # a value that cannot be read must not leave the menu ignoring the user
                options = list(control.options())
                values[:] = [value for value, _ in options]
                menu.set_model(Gtk.StringList.new([label for _, label in options]))
                current = control.get()
                if current in values:
                    menu.set_selected(values.index(current))
            finally:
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
            try:  # a value that cannot be read must not leave the slider ignoring the user
                scale.set_value(control.get())
            finally:
                updating[0] = False

        def changed(*_args: object) -> None:
            if not updating[0]:
                self._apply(lambda: control.set(scale.get_value()))

        scale.connect("value-changed", changed)
        self.refreshers.append(refresh)
        return scale

    def _text(self, control: c.Text) -> Gtk.Widget:
        # Wide enough for a path or a font name to be read whole (GTK's default shows ~20 characters).
        entry = Gtk.Entry(placeholder_text=control.placeholder, valign=Gtk.Align.CENTER, width_chars=TEXT_WIDTH_CHARS)

        def refresh() -> None:
            # Pages refresh when the system changes under them (a Wi-Fi scan, a device event); rewriting a
            # field the user is typing in would undo their typing and put the cursor back at the start.
            editing = bool(entry.get_state_flags() & Gtk.StateFlags.FOCUS_WITHIN)
            if not editing and entry.get_text() != control.get():
                entry.set_text(control.get())

        self.refreshers.append(refresh)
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
        row.append(Gtk.Label(label=control.describe(item), xalign=0, hexpand=True, ellipsize=Pango.EllipsizeMode.END))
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

    def _rows(self, control: c.Rows) -> Gtk.Widget:
        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=4)

        def refresh() -> None:
            while (child := box.get_first_child()) is not None:
                box.remove(child)
            rows = list(control.rows())
            if not rows:
                box.append(Gtk.Label(label=control.empty, xalign=0))
            for row in rows:
                box.append(self._dynamic_row(row))

        self.refreshers.append(refresh)
        return box

    def _dynamic_row(self, row: c.Row) -> Gtk.Widget:
        line = Gtk.Box(spacing=8)
        if row.icon:
            line.append(Gtk.Image.new_from_icon_name(row.icon))
        if row.app_icon:
            image = Gtk.Image.new_from_gicon(Gio.Icon.new_for_string(row.app_icon))
            image.set_pixel_size(APP_ICON_PX)
            line.append(image)
        text = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, hexpand=True)
        # Names come from the outside world (network names, device and app names) and can be any length: a long
        # one ends in "…" instead of stretching the sheet or pushing the buttons out of it.
        text.append(Gtk.Label(label=row.title, xalign=0, ellipsize=Pango.EllipsizeMode.END))
        if row.detail:
            detail = Gtk.Label(label=row.detail, xalign=0, ellipsize=Pango.EllipsizeMode.END)
            detail.add_css_class("settings-detail")
            text.append(detail)
        line.append(text)
        for action in row.actions:
            line.append(self._row_action(row, action))
        a11y.name(line, f"{row.title}, {row.detail}" if row.detail else row.title)
        return line

    def _row_action(self, row: c.Row, action: c.RowAction) -> Gtk.Widget:
        button = Gtk.Button(label=action.label)
        a11y.name(button, f"{action.label} {row.title}")
        if action.destructive:
            button.add_css_class("settings-danger")
        if action.text_hint is None:
            button.connect("clicked", lambda *_: self._run_row_action(action, ""))
            return button
        holder = Gtk.Box(spacing=4)
        entry = Gtk.PasswordEntry(show_peek_icon=True) if action.secret else Gtk.Entry()
        entry.set_visible(False)
        entry.set_property("placeholder-text", action.text_hint)
        a11y.name(entry, f"{action.text_hint} for {row.title}")

        def clicked(*_args: object) -> None:
            if not entry.get_visible():
                entry.set_visible(True)
                entry.grab_focus()
                return
            self._run_row_action(action, entry.get_text())

        button.connect("clicked", clicked)
        entry.connect("activate", lambda *_: self._run_row_action(action, entry.get_text()))
        holder.append(entry)
        holder.append(button)
        return holder

    def _run_row_action(self, action: c.RowAction, text: str) -> None:
        try:
            self.show_message(action.run(text))
        except c.SettingError as err:
            self.show_message(str(err))
        self.refresh()


def _shortened_option() -> Gtk.ListItemFactory:
    """A menu's chosen option as a label that ends in "…" when it does not fit."""
    factory = Gtk.SignalListItemFactory()

    def setup(_factory: Gtk.SignalListItemFactory, item: Gtk.ListItem) -> None:
        item.set_child(Gtk.Label(xalign=0, ellipsize=Pango.EllipsizeMode.END))

    def bind(_factory: Gtk.SignalListItemFactory, item: Gtk.ListItem) -> None:
        label, option = item.get_child(), item.get_item()
        if isinstance(label, Gtk.Label) and isinstance(option, Gtk.StringObject):
            label.set_label(option.get_string())

    factory.connect("setup", setup)
    factory.connect("bind", bind)
    return factory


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
