"""NetworkManager secret agent: asks for Wi-Fi and VPN passwords in NeoDesk's prompt.

NetworkManager asks its agents first without allowing a prompt (answered from the login keyring only), then with
one. With "Save password" on, the secret is stored in the keyring (Secret Service, the same schema nm-applet uses,
so other tools see it) and the connection marks it agent-owned; with it off the connection asks every time.
Requests are answered asynchronously: the agent never blocks the warm host's main loop.
"""

import importlib
from collections.abc import Callable
from dataclasses import dataclass
from typing import Any

import gi

gi.require_version("NM", "1.0")
gi.require_version("Secret", "1")
from gi.repository import GLib, GObject  # noqa: E402 - must follow gi.require_version

from neodesk.ui import prompt  # noqa: E402

# libnm and libsecret have no type stubs: this module is the typed boundary around them.
NM: Any = importlib.import_module("gi.repository.NM")
Secret: Any = importlib.import_module("gi.repository.Secret")
type NMObject = Any  # an opaque libnm object (connection, client, agent)

IDENTIFIER = "org.neodesk.password-agent"
KEYRING_SCHEMA = "org.freedesktop.NetworkManager.Connection"
WIFI_SECURITY = "802-11-wireless-security"
# Field labels shown in the prompt, by secret key.
LABELS = {  # nosec B105 - on-screen labels, not secrets
    "password": "Password",
    "psk": "Password",
    "cert-pass": "Certificate password",
    "challenge-response": "Code",
}

type Callback = Callable[[Any, Any, GLib.Variant | None, GLib.Error | None], None]


@dataclass
class Request:
    """One GetSecrets call waiting for an answer."""

    agent: NMObject
    connection: NMObject
    path: str
    setting_name: str
    hints: list[str]
    flags: int
    callback: Callback
    question: prompt.Question | None = None
    answered: bool = False

    def reply(self, secrets: GLib.Variant | None, error: GLib.Error | None) -> None:
        """Answer NetworkManager exactly once."""
        if not self.answered:
            self.answered = True
            self.callback(self.agent, self.connection, secrets, error)


def secret_flags(vpn: NMObject, key: str) -> int:
    """A VPN secret's flags; a value that is not a number counts as none.

    It used to escape as an exception, and NetworkManager's request was never answered.
    """
    try:
        return int(vpn.get_data_item(f"{key}-flags") or 0)
    except ValueError:
        return 0


def needed(connection: NMObject, setting_name: str, hints: list[str]) -> tuple[list[str], str]:
    """(secret keys to ask for, message from the VPN plugin); no keys means this agent cannot help."""
    if setting_name == NM.SETTING_VPN_SETTING_NAME:
        vpn = connection.get_setting_vpn()
        message = next((h.split(":", 1)[1] for h in hints if h.startswith("x-vpn-message:")), "")
        keys = [h for h in hints if not h.startswith("x-")]
        if not keys:
            kind = vpn.get_data_item("connection-type") or "password"
            keys = ["password"] if "password" in kind else []
        not_required = int(NM.SettingSecretFlags.NOT_REQUIRED)
        return [k for k in keys if not secret_flags(vpn, k) & not_required], message
    if setting_name == WIFI_SECURITY:
        security = connection.get_setting_wireless_security()
        if security is not None and security.get_key_mgmt() in {"wpa-psk", "sae"}:
            return ["psk"], ""
    return [], ""


def secrets_variant(setting_name: str, values: dict[str, str]) -> GLib.Variant:
    """The a{sa{sv}} NetworkManager expects back."""
    if setting_name == NM.SETTING_VPN_SETTING_NAME:
        inner = {"secrets": GLib.Variant("a{ss}", values)}
    else:
        inner = {k: GLib.Variant("s", v) for k, v in values.items()}
    return GLib.Variant("a{sa{sv}}", {setting_name: inner})


def agent_error(code: NMObject, text: str) -> GLib.Error:
    """A secret-agent error NetworkManager understands."""
    return GLib.Error.new_literal(NM.secret_agent_error_quark(), text, int(code))


class Keyring:
    """Network secrets in the Secret Service (login keyring)."""

    def __init__(self) -> None:
        """Use nm-applet's schema."""
        attrs = Secret.SchemaAttributeType.STRING
        self.schema = Secret.Schema.new(
            KEYRING_SCHEMA,
            Secret.SchemaFlags.DONT_MATCH_NAME,
            {"connection-uuid": attrs, "setting-name": attrs, "setting-key": attrs},
        )

    @staticmethod
    def _attrs(uuid: str, setting: str, key: str) -> dict[str, str]:
        return {"connection-uuid": uuid, "setting-name": setting, "setting-key": key}

    def get(self, uuid: str, setting: str, key: str) -> str | None:
        """A saved secret, or None."""
        try:
            value = Secret.password_lookup_sync(self.schema, self._attrs(uuid, setting, key), None)
        except GLib.Error:
            return None
        return str(value) if value else None

    def put(self, uuid: str, setting: str, key: str, value: str, label: str) -> None:
        """Save a secret."""
        Secret.password_store_sync(
            self.schema, self._attrs(uuid, setting, key), Secret.COLLECTION_DEFAULT, label, value, None
        )

    def clear(self, uuid: str, setting: str | None = None, key: str | None = None) -> None:
        """Forget secrets of a connection (optionally one setting/key)."""
        query = (
            {"connection-uuid": uuid}
            | ({"setting-name": setting} if setting else {})
            | ({"setting-key": key} if key else {})
        )
        try:
            Secret.password_clear_sync(self.schema, query, None)
        except GLib.Error:
            return


class Broker:
    """Decides how to answer each request: from the keyring, by asking, or with an error."""

    def __init__(
        self,
        ask: Callable[[prompt.Question], None],
        withdraw: Callable[[prompt.Question], None],
        keyring: Keyring,
        save_flags: Callable[[Request, list[str], bool], None],
        report: Callable[[str], None] = lambda _m: None,
    ) -> None:
        """``ask``/``withdraw`` show and drop prompts; ``save_flags`` records saved/ask-every-time on the connection.

        ``report`` tells the user what went wrong after the fact (a password the keyring would not keep).
        """
        self.ask, self.withdraw, self.keyring, self.save_flags = ask, withdraw, keyring, save_flags
        self.report = report
        self.pending: list[Request] = []

    def store(self, uuid: str, name: str, setting: str, key: str, value: str) -> None:
        """Save a secret; a keyring that refuses is reported (it used to escape, and the request went unanswered)."""
        try:
            self.keyring.put(uuid, setting, key, value, f"Network secret for {name}/{setting}/{key}")
        except GLib.Error as err:
            self.report(f"The password for {name} could not be saved: {err.message}")

    def handle(self, request: Request) -> None:
        """Answer ``request`` now or after the user answers the prompt."""
        keys, message = needed(request.connection, request.setting_name, request.hints)
        uuid = request.connection.get_uuid()
        interactive = bool(request.flags & int(NM.SecretAgentGetSecretsFlags.ALLOW_INTERACTION))
        request_new = bool(request.flags & int(NM.SecretAgentGetSecretsFlags.REQUEST_NEW))
        if not keys:
            request.reply(None, agent_error(NM.SecretAgentError.NOSECRETS, "nothing this agent can ask"))
            return
        if not request_new:
            saved = {k: self.keyring.get(uuid, request.setting_name, k) for k in keys}
            if all(saved.values()):
                request.reply(secrets_variant(request.setting_name, {k: v or "" for k, v in saved.items()}), None)
                return
        if not interactive:
            request.reply(None, agent_error(NM.SecretAgentError.NOSECRETS, "not saved"))
            return
        kind = "VPN" if request.setting_name == NM.SETTING_VPN_SETTING_NAME else "Wi-Fi"
        detail = "The password was not accepted. " if request_new else ""
        request.question = prompt.Question(
            title=request.connection.get_id(),
            message=f"{detail}{message or f'{kind}: enter the password to connect'}",
            fields=[prompt.Field(k, LABELS.get(k, k)) for k in keys],
            confirm_label="Connect",
            remember_label="Save password",
            on_answer=lambda answer: self._answered(request, keys, answer),
        )
        self.pending.append(request)
        self.ask(request.question)

    def _answered(self, request: Request, keys: list[str], answer: prompt.Answer | None) -> None:
        if request in self.pending:
            self.pending.remove(request)
        if answer is None:
            request.reply(None, agent_error(NM.SecretAgentError.USERCANCELED, "dismissed"))
            return
        uuid, name = request.connection.get_uuid(), request.connection.get_id()
        for key in keys:
            if answer.remember:
                self.store(uuid, name, request.setting_name, key, answer.values[key])
            else:
                self.keyring.clear(uuid, request.setting_name, key)
        self.save_flags(request, keys, answer.remember)
        request.reply(secrets_variant(request.setting_name, {k: answer.values[k] for k in keys}), None)

    def cancel(self, path: str, setting_name: str) -> None:
        """NetworkManager withdrew a request."""
        for request in [r for r in self.pending if r.path == path and r.setting_name == setting_name]:
            self.pending.remove(request)
            if request.question is not None:
                self.withdraw(request.question)
            request.reply(None, agent_error(NM.SecretAgentError.AGENTCANCELED, "cancelled by NetworkManager"))


def save_flags(
    client: NMObject, request: Request, keys: list[str], report: Callable[[str], None], *, saved: bool
) -> None:
    """Record on the connection whether its secrets are saved by this agent or asked every time.

    A failure is reported (the password still works for this connection attempt; NetworkManager asks again).
    """
    remote = client.get_connection_by_path(request.path)
    if remote is None:
        return
    flag = NM.SettingSecretFlags.AGENT_OWNED if saved else NM.SettingSecretFlags.NOT_SAVED
    edited = NM.SimpleConnection.new_clone(remote)
    if request.setting_name == NM.SETTING_VPN_SETTING_NAME:
        vpn = edited.get_setting_vpn()
        for key in keys:
            vpn.add_data_item(f"{key}-flags", str(int(flag)))
    else:
        edited.get_setting_wireless_security().set_property(NM.SETTING_WIRELESS_SECURITY_PSK_FLAGS, flag)

    def done(source: NMObject, result: object, _data: object) -> None:
        try:
            source.update2_finish(result)
        except GLib.Error as err:
            report(f"Could not remember how to keep the password for {remote.get_id()}: {err.message}")

    settings = edited.to_dbus(NM.ConnectionSerializationFlags.NO_SECRETS)
    remote.update2(settings, NM.SettingsUpdate2Flags.TO_DISK, None, None, done, None)


class Agent(NM.SecretAgentOld):  # type: ignore[misc, no-any-unimported]  # libnm's class is untyped
    """The registered agent; NetworkManager calls these virtual functions."""

    broker: Broker
    keyring: Keyring

    def do_get_secrets(  # noqa: PLR0913, PLR0917 - libnm's virtual function signature
        self,
        connection: NMObject,
        path: str,
        setting_name: str,
        hints: list[str] | None,
        flags: int,
        callback: Callback,
        *_data: object,
    ) -> None:
        """Answer (now or after a prompt)."""
        self.broker.handle(Request(self, connection, path, setting_name, list(hints or []), int(flags), callback))

    def do_cancel_get_secrets(self, path: str, setting_name: str) -> None:
        """NetworkManager gave up on a request."""
        self.broker.cancel(path, setting_name)

    def do_save_secrets(self, connection: NMObject, _path: str, callback: Callable[..., None], *_data: object) -> None:
        """Keep agent-owned VPN secrets another tool set."""
        vpn = connection.get_setting_vpn()
        if vpn is not None:
            for key in vpn.get_secret_keys() or []:
                value = vpn.get_secret(key)
                if value and secret_flags(vpn, key) == int(NM.SettingSecretFlags.AGENT_OWNED):
                    self.broker.store(
                        connection.get_uuid(),
                        connection.get_id(),
                        NM.SETTING_VPN_SETTING_NAME,
                        key,
                        value,
                    )
        callback(self, connection, None)

    def do_delete_secrets(
        self, connection: NMObject, _path: str, callback: Callable[..., None], *_data: object
    ) -> None:
        """Forget a deleted connection's secrets."""
        self.keyring.clear(connection.get_uuid())
        callback(self, connection, None)


GObject.type_register(Agent)


def start(client: NMObject, shown_by: prompt.Prompt, report: Callable[[str], None]) -> Agent:
    """Register the agent with NetworkManager; keep the returned object alive. Failures go to ``report``."""
    keyring = Keyring()
    agent = Agent(identifier=IDENTIFIER, capabilities=NM.SecretAgentCapabilities.VPN_HINTS, auto_register=True)
    agent.keyring = keyring
    agent.broker = Broker(
        shown_by.ask,
        shown_by.withdraw,
        keyring,
        lambda request, keys, saved: save_flags(client, request, keys, report, saved=saved),
        report,
    )

    def initialised(source: NMObject, result: object, _data: object) -> None:
        try:
            source.init_finish(result)
        except GLib.Error as err:
            report(f"Wi-Fi and VPN passwords cannot be asked for: {err.message}")

    # Asynchronous: synchronous init waits for NetworkManager to accept the registration, which would stall
    # the warm host's start whenever NetworkManager is slow. auto_register re-registers when NetworkManager
    # restarts.
    agent.init_async(GLib.PRIORITY_DEFAULT, None, initialised, None)
    return agent
