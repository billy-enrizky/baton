# OpenCode reasoning variants

## Sub-features

- OpenCode's effort kind is `variant`. `effort_values` is the fallback ladder (`default`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`), and the model catalog (`/config/providers` for v1 and v2, `/api/model` for v2) reports each model's own variants.
- `/switch` walks harness, profile, model, then effort: the effort step offers `default` plus the variants the chosen model reports, falls back to the provider ladder when the model reports none, and passes the request through when the catalog has no entry for the model.
- `/effort` offers the same choices as completions, opens the picker for a bare `/effort`, refuses an unoffered level with `unknown effort <value>; choose <offered>` and the picker, and stores the chosen level on the thread.
- The adapter resolves the thread effort with `opencode_variant`: a cleared value (`default`, `none`, `off`) sends nothing, a listed level is sent, an unlisted level is dropped with `opencode model <model> has no variant <level>; using its default`, and an unlisted model passes the request through.
- A v2 session create and model select carry `model.variant`; after a model select the session is read back and `opencode reports variant <reported> for <model>, not <requested>` appears when the server answered differently. A v1 prompt body and the synchronous fallback carry `variant`.

## How to get to it (user POV)

Open `/switch`, pick `opencode`, accept or pick a profile, pick a model, and the effort step lists the variants that model reports. Pick one and the switch notice names it. `/effort` later lists the same levels, and a model whose variants do not include a level refuses it with the valid choices.

## Driving it with the PTY/CLI harness

```sh
uv run --no-project python .agents/skills/verify-baton/scripts/opencode_effort_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
```

The probe runs a fake `opencode` server that speaks the v2 API: `/config/providers` lists `myprovider/model-a` with the variants `low` and `high`, `/api/session` and `/api/session/{id}/model` record the model reference, `/api/session/{id}` reads it back, and the event stream answers each prompt with `EFFORT_OK <prompt>`. The probe walks `/switch opencode` to the effort step (three rows: `default`, `low`, `high`, no `max`), picks `high`, checks the stored thread, sends a turn and requires `model.variant: high` on the session create and model select with a quiet read-back, then proves `/effort max` names the valid choices, a model with no reported variants accepts `max` through the provider ladder, and moving back to `model-a` drops it on the next turn with the notice and no variant on the model select. The probe writes `summary.json` under `--evidence-dir/opencode-effort-<stamp>` and exits 0 only when all 22 checks pass.

## Gotchas

- The TUI arms a one-second held-key guard after Enter opens a picker; the probe sends Down/Up before Enter to disarm it, as `tui_probe.walk_switch_flow` does.
- The effort step title reads `<position>/<count>`; the reported variants `low` and `high` plus `default` show `1/3` with the cursor on `default`.
- `/effort max` on `model-a` is refused by the TUI because the model lists no `max`; reach the adapter's drop path by setting `max` on a model with no reported variants (the provider ladder) and switching back, or through a persisted thread effort.
