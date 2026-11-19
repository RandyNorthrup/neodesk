"""Power, keep awake and fingerprints against mocked UPower, power-profiles-daemon, logind and fprintd.

Prints one result per line for tests/integration/test_backend_power.py; argv[1] is a scratch folder.
"""

import sys
from pathlib import Path
from typing import Any

import dbus

from neodesk.helper import client
from neodesk.settings import controls as c
from neodesk.settings.backends import fingerprint as fpr
from neodesk.settings.backends import power as pwr
from tests.integration.nm_mock import report, spin

FPRINT_DEVICE = "/net/reactivated/Fprint/Device/0"
# What the mocked reader does on EnrollStart: one passed stage, then done.
ENROLL_SIGNALS = (
    "self.EmitSignal('net.reactivated.Fprint.Device', 'EnrollStatus', 'sb', ['enroll-stage-passed', False]); "
    "self.EmitSignal('net.reactivated.Fprint.Device', 'EnrollStatus', 'sb', ['enroll-completed', True])"
)


def mock(bus_name: str, path: str) -> Any:  # noqa: ANN401 - dbus-python is untyped
    return dbus.Interface(dbus.SystemBus().get_object(bus_name, path), "org.freedesktop.DBus.Mock")


def refused(action: Any, expected: str) -> bool:  # noqa: ANN401
    try:
        action()
    except c.SettingError as err:
        return expected in str(err)
    return False


def power(scratch: Path) -> None:
    upower = mock("org.freedesktop.UPower", "/org/freedesktop/UPower")
    battery = upower.AddDischargingBattery("BAT0", "Battery", 42.0, 5400)
    upower.SetupDisplayDevice(2, 2, 42.0, 40.0, 80.0, 2.5, 5400, 0, True, "battery-good-symbolic", 0)
    # The mock's battery has no Capacity (health); add it as UPower reports it.
    mock("org.freedesktop.UPower", battery).AddProperty("org.freedesktop.UPower.Device", "Capacity", dbus.Double(87.5))
    logind = scratch / "logind"
    (logind / "conf.d").mkdir(parents=True)
    (logind / "logind.conf").write_text("[Login]\nHandleLidSwitch=lock\n#HandlePowerKey=reboot\n", encoding="utf-8")
    (logind / "conf.d" / "50-a.conf").write_text("[Login]\nHandleLidSwitch=hibernate\n", encoding="utf-8")
    (logind / "conf.d" / "90-b.conf").write_text("[Login]\nHandlePowerKey=ignore\n", encoding="utf-8")
    supply = scratch / "ps" / "BAT0"
    supply.mkdir(parents=True)
    (supply / "charge_control_end_threshold").write_text("80\n", encoding="utf-8")
    helper_calls: list[list[str]] = []

    def helper(argv: Any) -> tuple[int, str]:  # noqa: ANN401
        helper_calls.append(list(argv))
        return (0, "") if argv[-1] != "PowerOff" else (126, "")

    backend = pwr.Power(
        helper=helper,
        logind_configs=(logind / "logind.conf", logind / "conf.d"),
        upower_configs=(scratch / "none",),
        power_supply=scratch / "ps",
    )
    found = backend.battery()
    report("battery read (health to whole percent)", found == pwr.Battery(42.0, "On battery", 90, 88.0))
    report("profiles listed", backend.profiles() == ["power-saver", "balanced", "performance"])
    report("active profile", backend.profile() == "balanced")
    backend.set_profile("power-saver")
    report("profile switched", spin(lambda: backend.profile() == "power-saver"))
    report("unknown profile refused", refused(lambda: backend.set_profile("turbo"), "not a power profile"))
    report("later drop-ins win, comments ignored", backend.button("HandleLidSwitch") == "hibernate")
    report("drop-in sets the power key", backend.button("HandlePowerKey") == "ignore")
    report("unset keys use logind's default", backend.button("HandleSuspendKey") == "suspend")
    report("missing UPower config uses its default", backend.critical_action() == "HybridSleep")
    report("charge limit read", backend.charge_limit() == 80)
    backend.set_button("HandleLidSwitch", "suspend")
    backend.set_charge_limit(60)
    report(
        "root changes go through the helper",
        helper_calls
        == [
            [client.PKEXEC, str(client.HELPER), "logind", "HandleLidSwitch", "suspend"],
            [client.PKEXEC, str(client.HELPER), "charge-limit", "60"],
        ],
    )
    report(
        "a refused prompt is explained",
        refused(lambda: backend.set_critical_action("PowerOff"), "password was not given"),
    )
    report("keep awake starts off", not backend.keeping_awake())
    backend.keep_awake(True)
    backend.keep_awake(True)  # a second switch-on keeps one lock

    def inhibitors() -> list[Any]:
        manager = dbus.SystemBus().get_object("org.freedesktop.login1", "/org/freedesktop/login1")
        return list(dbus.Interface(manager, "org.freedesktop.login1.Manager").ListInhibitors())

    report("keep awake holds one idle lock", backend.keeping_awake() and [str(i[0]) for i in inhibitors()] == ["idle"])
    backend.keep_awake(False)
    report("switching it off releases the lock", spin(lambda: not inhibitors()) and not backend.keeping_awake())
    report("no battery limit file: none", pwr.Power(power_supply=scratch / "nothing").charge_limit() is None)


def fingerprints() -> None:
    manager = mock("net.reactivated.Fprint", "/net/reactivated/Fprint/Manager")
    manager.AddMethod("net.reactivated.Fprint.Manager", "GetDefaultDevice", "", "o", f"ret = '{FPRINT_DEVICE}'")
    manager.AddObject(
        FPRINT_DEVICE,
        "net.reactivated.Fprint.Device",
        dbus.Dictionary({}, signature="sv"),
        [
            ("Claim", "s", "", ""),
            ("Release", "", "", ""),
            ("EnrollStop", "", "", ""),
            ("ListEnrolledFingers", "s", "as", "ret = ['right-index-finger']"),
            ("DeleteEnrolledFinger", "s", "", ""),
            (
                "EnrollStart",
                "s",
                "",
                ENROLL_SIGNALS,
            ),
        ],
    )
    prints = fpr.Fingerprints(user="tester")
    report("reader found", prints.device() == FPRINT_DEVICE)
    report("saved fingers listed", prints.enrolled() == ["right-index-finger"])
    report("next free finger", prints.next_finger() == "left-index-finger")
    report("removal reported", prints.remove("right-index-finger") == "Right index finger removed")
    steps: list[str] = []
    outcome: list[tuple[bool, str]] = []
    prints.enroll("left-index-finger", steps.append, lambda ok, message: outcome.append((ok, message)))
    report("enrolment finishes", spin(lambda: bool(outcome)) and outcome == [(True, "Fingerprint saved")])
    report("progress is shown", steps[0] == "Touch the sensor with your left index finger" and len(steps) == 2)
    device = mock("net.reactivated.Fprint", FPRINT_DEVICE)
    calls = [str(call[1]) for call in device.GetCalls()]
    report("the reader is claimed and freed", calls[-2:] == ["EnrollStop", "Release"] and "Claim" in calls)


def main() -> int:
    power(Path(sys.argv[1]))
    fingerprints()
    return 0


sys.exit(main())
