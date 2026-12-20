# Cursor

Baton runs `cursor-agent acp`. Cursor validates its own keys: the ICA key is
rejected and a custom `apiBaseUrl` is rejected before a turn starts. Use
`cursor-agent login` and subscription auth, or a valid Cursor key with no
`apiBaseUrl`. `baton login cursor` runs `cursor-agent login`.
Run `.agents/skills/verify-baton/scripts/cursor_probe.py` for the exact login
hint and capability rejection.

A picked `/effort` value reaches the `thought_level` select Cursor advertises,
after `session/set_model`. A value Cursor does not list is refused with the
listed values, and the turn continues on the current level.
