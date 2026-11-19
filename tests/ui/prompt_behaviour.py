"""Drives the agent prompt inside a real compositor and prints one result per line."""

import sys

from neodesk.ui import layer_shell

layer_shell.ensure_preloaded()

from gi.repository import Gdk, GLib, Gtk  # noqa: E402

from neodesk.theme import model  # noqa: E402
from neodesk.ui import prompt, style  # noqa: E402

SETTLE_MS = 300


def widgets[W: Gtk.Widget](root: Gtk.Widget | None, kind: type[W]) -> list[W]:
    found: list[W] = []
    child = root.get_first_child() if root is not None else None
    while child is not None:
        if isinstance(child, kind):
            found.append(child)
        found += widgets(child, kind)
        child = child.get_next_sibling()
    return found


def button(shown: prompt.Prompt, label: str) -> Gtk.Button:
    return next(b for b in widgets(shown.window, Gtk.Button) if b.get_label() == label)


def main() -> int:
    Gtk.init()
    style.Stylesheet(model.builtin("powder-blue"))
    shown = prompt.Prompt()
    answers: list[prompt.Answer | None] = []
    wifi = prompt.Question(
        "HomeNet",
        "Wi-Fi: enter the password",
        [prompt.Field("psk", "Password")],
        "Connect",
        "Save password",
        answers.append,
    )
    pin = prompt.Question(
        "Pair with Keyboard",
        "Enter the PIN",
        [prompt.Field("pin", "PIN", secret=False, value="0000")],
        "Pair",
        None,
        answers.append,
    )
    confirm = prompt.Question("Pair with Phone?", "Check that Phone shows 004242.", [], "Pair", None, answers.append)
    gone = prompt.Question(
        "Office", "VPN password", [prompt.Field("password", "Password")], "Connect", None, answers.append
    )
    loop = GLib.MainLoop()

    def first() -> bool:
        try:
            steps()
        except Exception as err:  # noqa: BLE001 - reported as a failed line instead of hanging the main loop
            print(f"the scenario runs to the end: False ({err!r})", flush=True)
        loop.quit()
        return False

    def steps() -> None:
        print(f"the prompt is shown: {shown.window.get_visible()}", flush=True)
        entry = widgets(shown.window, Gtk.PasswordEntry)
        print(f"a secret field hides its text: {len(entry) == 1}", flush=True)
        print(
            f"the field has the keyboard: {entry[0].get_focus_child() is not None or entry[0].has_focus()}", flush=True
        )
        print(
            f"later requests wait their turn: {shown.current is wifi and shown.queue == [pin, confirm, gone]}",
            flush=True,
        )
        entry[0].set_text("correct horse")
        entry[0].emit("activate")
        saved = prompt.Answer({"psk": "correct horse"}, remember=True)
        print(f"Enter answers with the text and the switch: {answers == [saved]}", flush=True)
        print(f"the next request follows: {shown.current is pin and shown.window.get_visible()}", flush=True)
        field = widgets(shown.window, Gtk.Entry)[0]
        print(f"a plain field shows its suggested value: {field.get_text() == '0000'}", flush=True)
        print(f"no switch when nothing can be saved: {widgets(shown.window, Gtk.Switch) == []}", flush=True)
        button(shown, "Pair").emit("clicked")
        print(f"the button answers too: {answers[-1] == prompt.Answer({'pin': '0000'}, remember=False)}", flush=True)
        print(
            f"a question without fields focuses its button: {shown.window.get_focus() is button(shown, 'Pair')}",
            flush=True,
        )
        keys = Gtk.EventControllerKey()
        print(f"other keys are left alone: {shown._key(keys, Gdk.KEY_a, 0, Gdk.ModifierType(0)) is False}", flush=True)
        shown._key(keys, Gdk.KEY_Escape, 0, Gdk.ModifierType(0))
        print(f"Escape cancels: {answers[-1] is None and shown.current is gone}", flush=True)
        shown.withdraw(gone)
        print(
            f"a withdrawn request closes without an answer: {len(answers) == 3 and not shown.window.get_visible()}",
            flush=True,
        )
        shown.ask(wifi)
        shown.withdraw(pin)  # not queued any more: nothing happens
        button(shown, "Cancel").emit("clicked")
        print(f"Cancel answers None: {answers[-1] is None and shown.current is None}", flush=True)

    for question in (wifi, pin, confirm, gone):
        shown.ask(question)
    GLib.timeout_add(SETTLE_MS, first)
    loop.run()
    return 0


sys.exit(main())
