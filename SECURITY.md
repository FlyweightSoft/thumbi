# Security policy

## Reporting a vulnerability

Please **don't** open a public issue. Report it privately instead: [open a security advisory](https://github.com/flyweightsoft/thumbi/security/advisories/new). Only the maintainers see it.

Include what you found, how to reproduce it, and the Thumbi version. We'll reply within a few days, and we'll credit you in the release notes unless you'd rather we didn't.

## Supported versions

Only the latest version on `main` gets security fixes. Pull and rebuild to get them.

## How Thumbi handles your data

- **Passwords** and SSH passphrases are stored only in your system's credential store, never in files: the macOS Keychain, Windows Credential Manager or the Linux Secret Service (GNOME Keyring, KWallet…).
- **Connection profiles and query history** are stored in `~/Library/Application Support/thumbi/` on macOS, `%APPDATA%\thumbi\` on Windows and `~/.local/share/thumbi/` on Linux.
- **No telemetry.** Thumbi doesn't send data anywhere on its own.
- **The AI assistant** runs through the agent CLI you choose (Claude, Codex, Gemini CLI…), under that tool's own account. Thumbi doesn't let the agent run SQL; it only writes queries into a tab for you to review.
- **No automatic updates.** Thumbi never checks the internet for a new version on its own.
