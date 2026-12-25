# Security policy

## Reporting a vulnerability

Please report security issues **privately** — not in a public issue or pull
request, so the problem isn't disclosed before there's a fix.

Use GitHub's private vulnerability reporting: open the repository's **Security**
tab and choose **Report a vulnerability**. That opens a private advisory with
the maintainers. (If the button isn't available, the feature may need enabling
under *Settings → Code security* first.)

Please include:

- what the issue is and the impact you expect,
- how to reproduce it (a request, config snippet, or short script is ideal),
- the version or commit you tested.

You'll get an acknowledgement once a maintainer sees the report, and we'll
coordinate disclosure once a fix is ready.

## Scope

This project runs on the speaker and **trusts the local network** by design:

- the `/stations` and `/status` pages and the preset API are intentionally
  reachable from the LAN without authentication;
- enabling SSH leaves `root` without a password until you set one with
  `lock-ssh` (see [docs/enable-ssh.md](docs/enable-ssh.md)).

Reports about these documented trade-offs are welcome as hardening suggestions,
but they are known and intentional. The Bose cloud-emulation endpoints
(marge / bmx / orion) are already restricted to loopback when the bridge runs on
the speaker.
