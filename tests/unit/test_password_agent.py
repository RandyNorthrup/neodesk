"""AC-NETWORK-1: the password agent answers from the keyring, asks only when allowed, and never answers twice."""

from dataclasses import dataclass, field
from typing import Any, override

import pytest
from gi.repository import GLib

from neodesk.settings.backends import password_agent as pa
from neodesk.ui import prompt

NM: Any = pa.NM
INTERACTIVE = int(NM.SecretAgentGetSecretsFlags.ALLOW_INTERACTION)
REQUEST_NEW = int(NM.SecretAgentGetSecretsFlags.REQUEST_NEW)


def wifi(key_mgmt: str = "wpa-psk") -> Any:  # noqa: ANN401 - libnm object
    connection = NM.SimpleConnection.new()
    base = NM.SettingConnection.new()
    base.set_property("id", "HomeNet")
    base.set_property("uuid", "0b6a7a6e-1111-4c2b-9f00-000000000001")
    base.set_property("type", "802-11-wireless")
    security = NM.SettingWirelessSecurity.new()
    security.set_property("key-mgmt", key_mgmt)
    connection.add_setting(base)
    connection.add_setting(security)
    return connection


def vpn(data: dict[str, str]) -> Any:  # noqa: ANN401
    connection = NM.SimpleConnection.new()
    base = NM.SettingConnection.new()
    base.set_property("id", "Office")
    base.set_property("uuid", "0b6a7a6e-1111-4c2b-9f00-000000000002")
    base.set_property("type", "vpn")
    setting = NM.SettingVpn.new()
    setting.set_property("service-type", "org.freedesktop.NetworkManager.openvpn")
    for key, value in data.items():
        setting.add_data_item(key, value)
    connection.add_setting(base)
    connection.add_setting(setting)
    return connection


@dataclass
class FakeKeyring:
    saved: dict[tuple[str, str, str], str] = field(default_factory=dict)

    def get(self, uuid: str, setting: str, key: str) -> str | None:
        return self.saved.get((uuid, setting, key))

    def put(self, uuid: str, setting: str, key: str, value: str, _label: str) -> None:
        self.saved[uuid, setting, key] = value

    def clear(self, uuid: str, setting: str | None = None, key: str | None = None) -> None:
        for k in [k for k in self.saved if k[0] == uuid and setting in {None, k[1]} and key in {None, k[2]}]:
            del self.saved[k]


@dataclass
class Harness:
    keyring: FakeKeyring = field(default_factory=FakeKeyring)
    asked: list[prompt.Question] = field(default_factory=list)
    withdrawn: list[prompt.Question] = field(default_factory=list)
    flags_saved: list[bool] = field(default_factory=list)
    replies: list[tuple[GLib.Variant | None, GLib.Error | None]] = field(default_factory=list)

    def broker(self) -> pa.Broker:
        return pa.Broker(
            self.asked.append,
            self.withdrawn.append,
            self.keyring,  # type: ignore[arg-type]
            lambda _r, _k, saved: self.flags_saved.append(saved),
        )

    def request(self, connection: Any, setting: str, flags: int, hints: list[str] | None = None) -> pa.Request:  # noqa: ANN401
        return pa.Request(
            None,
            connection,
            "/org/freedesktop/NetworkManager/Settings/1",
            setting,
            hints or [],
            flags,
            lambda _a, _c, secrets, error: self.replies.append((secrets, error)),
        )


def error_code(error: GLib.Error | None) -> int:
    assert error is not None
    return error.code


def test_saved_password_is_used_without_asking() -> None:
    h = Harness()
    h.keyring.put(wifi().get_uuid(), pa.WIFI_SECURITY, "psk", "hunter22", "")
    h.broker().handle(h.request(wifi(), pa.WIFI_SECURITY, 0))
    secrets, error = h.replies[0]
    assert error is None
    assert secrets is not None
    assert secrets.unpack() == {pa.WIFI_SECURITY: {"psk": "hunter22"}}
    assert h.asked == []


def test_without_permission_to_ask_an_unsaved_password_is_refused() -> None:
    h = Harness()
    h.broker().handle(h.request(wifi(), pa.WIFI_SECURITY, 0))
    assert error_code(h.replies[0][1]) == int(NM.SecretAgentError.NOSECRETS)
    assert h.asked == []


def test_asks_and_saves_when_the_user_chooses_to() -> None:
    h = Harness()
    h.broker().handle(h.request(wifi(), pa.WIFI_SECURITY, INTERACTIVE))
    assert h.replies == []  # waits for the user; does not block or answer early
    assert [f.key for f in h.asked[0].fields] == ["psk"]
    h.asked[0].on_answer(prompt.Answer({"psk": "correct horse"}, remember=True))
    secrets, error = h.replies[0]
    assert error is None
    assert secrets is not None
    assert secrets.unpack() == {pa.WIFI_SECURITY: {"psk": "correct horse"}}
    assert h.keyring.get(wifi().get_uuid(), pa.WIFI_SECURITY, "psk") == "correct horse"
    assert h.flags_saved == [True]


def test_ask_every_time_clears_an_old_saved_password() -> None:
    h = Harness()
    h.keyring.put(wifi().get_uuid(), pa.WIFI_SECURITY, "psk", "old", "")
    h.broker().handle(h.request(wifi(), pa.WIFI_SECURITY, INTERACTIVE | REQUEST_NEW))
    assert "not accepted" in h.asked[0].message  # a rejected saved password is asked again, not reused
    h.asked[0].on_answer(prompt.Answer({"psk": "new password"}, remember=False))
    assert h.keyring.saved == {}
    assert h.flags_saved == [False]


def test_dismissing_cancels_and_answers_once() -> None:
    h = Harness()
    h.broker().handle(h.request(wifi(), pa.WIFI_SECURITY, INTERACTIVE))
    h.asked[0].on_answer(None)
    h.asked[0].on_answer(prompt.Answer({"psk": "late"}, remember=True))
    assert len(h.replies) == 1
    assert error_code(h.replies[0][1]) == int(NM.SecretAgentError.USERCANCELED)


def test_networkmanager_cancelling_withdraws_the_prompt() -> None:
    h = Harness()
    broker = h.broker()
    request = h.request(wifi(), pa.WIFI_SECURITY, INTERACTIVE)
    broker.handle(request)
    broker.cancel(request.path, "some-other-setting")
    assert h.withdrawn == []
    broker.cancel(request.path, pa.WIFI_SECURITY)
    assert h.withdrawn == h.asked
    assert error_code(h.replies[0][1]) == int(NM.SecretAgentError.AGENTCANCELED)
    assert broker.pending == []


@pytest.mark.parametrize("key_mgmt", ["wpa-eap", "none"])
def test_secrets_this_agent_cannot_ask_for_are_declined(key_mgmt: str) -> None:
    h = Harness()
    h.broker().handle(h.request(wifi(key_mgmt), pa.WIFI_SECURITY, INTERACTIVE))
    assert error_code(h.replies[0][1]) == int(NM.SecretAgentError.NOSECRETS)
    assert h.asked == []


def test_vpn_uses_the_plugin_hints_and_message() -> None:
    hints = ["password", "x-vpn-message:Enter your office password"]
    keys, message = pa.needed(vpn({}), NM.SETTING_VPN_SETTING_NAME, hints)
    assert (keys, message) == (["password"], "Enter your office password")


def test_vpn_without_hints_asks_for_a_password_connection_type_only() -> None:
    assert pa.needed(vpn({"connection-type": "password-tls"}), NM.SETTING_VPN_SETTING_NAME, [])[0] == ["password"]
    assert pa.needed(vpn({"connection-type": "tls"}), NM.SETTING_VPN_SETTING_NAME, [])[0] == []


def test_vpn_secrets_marked_not_required_are_not_asked() -> None:
    not_required = str(int(NM.SettingSecretFlags.NOT_REQUIRED))
    keys, _ = pa.needed(vpn({"password-flags": not_required}), NM.SETTING_VPN_SETTING_NAME, ["password", "cert-pass"])
    assert keys == ["cert-pass"]


def test_vpn_answers_use_the_secrets_dictionary() -> None:
    variant = pa.secrets_variant(NM.SETTING_VPN_SETTING_NAME, {"password": "p"})
    assert variant.unpack() == {"vpn": {"secrets": {"password": "p"}}}


def unregistered_agent(h: Harness) -> pa.Agent:
    agent = pa.Agent(identifier="org.neodesk.test-agent", auto_register=False)  # never talks to NetworkManager
    agent.broker = h.broker()
    agent.keyring = h.keyring  # type: ignore[assignment]
    return agent


def test_the_agent_hands_requests_and_cancellations_to_the_broker() -> None:
    h = Harness()
    agent = unregistered_agent(h)
    answered: list[object] = []
    agent.do_get_secrets(wifi(), "/c/1", pa.WIFI_SECURITY, None, INTERACTIVE, lambda *a: answered.append(a))
    assert [f.key for f in h.asked[0].fields] == ["psk"]
    agent.do_cancel_get_secrets("/c/1", pa.WIFI_SECURITY)
    assert h.withdrawn == h.asked
    assert len(answered) == 1


def test_agent_owned_vpn_secrets_another_tool_saves_are_kept() -> None:
    h = Harness()
    agent = unregistered_agent(h)
    owned, not_saved = (str(int(f)) for f in (NM.SettingSecretFlags.AGENT_OWNED, NM.SettingSecretFlags.NOT_SAVED))
    connection = vpn({"password-flags": owned, "otp-flags": not_saved})
    setting = connection.get_setting_vpn()
    setting.add_secret("password", "s3cret")
    setting.add_secret("otp", "123456")
    done: list[object] = []
    agent.do_save_secrets(connection, "/c/2", lambda *a: done.append(a))
    assert h.keyring.saved == {(connection.get_uuid(), "vpn", "password"): "s3cret"}  # never a not-saved one
    assert len(done) == 1
    agent.do_delete_secrets(connection, "/c/2", lambda *a: done.append(a))
    assert h.keyring.saved == {}
    assert len(done) == 2


class RefusingKeyring(FakeKeyring):
    @override
    def put(self, _uuid: str, _setting: str, _key: str, _value: str, _label: str) -> None:
        raise GLib.Error.new_literal(GLib.quark_from_string("secret-error"), "The keyring is locked", 1)


def test_a_keyring_that_refuses_is_reported_and_networkmanager_still_answered() -> None:
    """Defect fixed: a refused keyring write escaped, and NetworkManager's request was never answered."""
    h = Harness(keyring=RefusingKeyring())
    reported: list[str] = []
    broker = pa.Broker(h.asked.append, h.withdrawn.append, h.keyring, lambda *_: None, reported.append)  # type: ignore[arg-type]
    broker.handle(h.request(wifi(), pa.WIFI_SECURITY, INTERACTIVE))
    h.asked[0].on_answer(prompt.Answer({"psk": "correct horse"}, remember=True))
    assert reported == ["The password for HomeNet could not be saved: The keyring is locked"]
    secrets, error = h.replies[0]
    assert error is None
    assert secrets is not None
    assert secrets.unpack() == {pa.WIFI_SECURITY: {"psk": "correct horse"}}


def test_vpn_flags_that_are_not_a_number_count_as_none() -> None:
    """Defect fixed: a malformed "-flags" item escaped as ValueError and the request was never answered."""
    keys, _ = pa.needed(vpn({"password-flags": "often"}), NM.SETTING_VPN_SETTING_NAME, ["password"])
    assert keys == ["password"]
    assert pa.needed(vpn({"password-flags": " 4 "}), NM.SETTING_VPN_SETTING_NAME, ["password"])[0] == []


def test_saving_wifi_secrets_keeps_nothing() -> None:
    h = Harness()
    done: list[object] = []
    unregistered_agent(h).do_save_secrets(wifi(), "/c/3", lambda *a: done.append(a))
    assert (h.keyring.saved, len(done)) == ({}, 1)
