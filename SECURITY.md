# Security policy

## Reporting a vulnerability

Please report vulnerabilities privately through GitHub's **Report a vulnerability** button on the repository's
Security tab (private vulnerability reporting). Do not open a public issue. Include the NeoDesk version, what you
did, what happened and, if possible, a minimal reproduction. You will get a reply when the maintainer has
reviewed it; fixes are released as a new version with a CHANGELOG entry.

## Scope notes

- NeoDesk runs as your user. The only privileged component, `neodesk-helper`, is started through polkit and asks for
  administrator authentication every time; it accepts only a fixed set of actions with validated arguments.
- NeoDesk's sockets live in `$XDG_RUNTIME_DIR` with mode 0600.
- With web suggestions enabled, the launcher sends what you type to Google's suggestion service. Nothing else
  leaves your machine.
