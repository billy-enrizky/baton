# Grok

Baton runs `grok agent stdio`. With `grok.mode=api`,
`apiKeyEnv=CODEX_ICA_API_KEY`, and
`apiBaseUrl=https://api.servicesessentials.ibm.com/v1`, baton sends
`XAI_API_KEY`, `GROK_XAI_API_BASE_URL`, and `GROK_MODELS_BASE_URL`.
Run `.agents/skills/verify-baton/scripts/grok_probe.py`; it passes on `GROK_OK`.
Model `gemini-3.7-flash` works on the ICA endpoint.

A picked `/effort` value reaches the `thought_level` select Grok advertises. A
value Grok does not list is refused with the listed values, and the turn
continues on the current level.

## Permission modes

Grok 1.0.89 accepts `session/set_mode` with `default` and `plan`. It rejects
`acceptEdits`, `accept-edits`, `auto`, `bypassPermissions`, and `dontAsk` with
`unknown mode id`. Baton therefore sends an explicit supported mode before the
prompt and refuses an explicit mode Grok cannot apply instead of silently
running in default mode. Default is tolerated when no non-default mode is
known; a failed reset from a known non-default mode is refused.
