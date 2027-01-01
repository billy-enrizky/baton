---
name: verify-baton-ci-formal
description: "Model-check Baton's CI admission rules. Use when changing ci/classify-paths.sh, ci/check-ci.sh, the workflow gate jobs, or the verify aggregator."
---

# Verify Baton CI admission

The CI gate is a state machine: a path classifier selects gates, each selected gate either runs or is skipped, the workflow guard checks command identity, and `verify` decides whether the run is green. A bug here can merge a broken change while every job reports success.

In the workflow, `changes` is an untrusted fast path that only classifies, and `selection` owns the trusted guard and the recomputation check. Pull requests and merge groups stage base tools; main pushes and dispatches stage head tools as a post-merge proof. The model's gate names and admission rules are unchanged; `selection` is the gate that must succeed for the workflow guard to count.

The model is committed at `ci/formal/ci-admission/`.

## What is verified

- `ci/classify-paths.sh`: selected gates for push, merge group, dispatch, pull request, and unknown paths, and the pull-request path classes: `docs` selects nothing, `extension` selects only the Extension job (`docs_only=false`, Rust gates false), and `code`, `meta`, `unknown`, `empty` select every gate. The classifier module `BatonCiClassifier.tla` checks the decision table.
- `ci/check-ci.sh`: command identity and workflow guard.
- `.github/workflows/ci.yml`: `changes`, `selection`, `check`, `build`, `test`, and `verify` gate names and relationships. `changes` has no checkout and no pass/fail guards; `selection` runs them.

The model covers selection, start, result, skip cause, command identity, a `CommandDriftAllowed` constant, and the `verify` verdict. The real configuration sets `CommandDriftAllowed = FALSE`; there is no label override in the workflow. It does not cover test inventory completeness, shard union, the shallow-fetch implementation, or the shell implementation inside a gate command beyond its identity.

## Properties

- `NoFalseGreen`: a green `verify` requires successful `changes`, `selection`, and `workflow_guard`; every selected gate started and succeeded; every skipped gate was unselected.
- `FullSelection`: push, merge group, and workflow dispatch select every gate.
- `NoRetryMasking`: a failure never becomes a green run.
- `ChangesFailOpen`: an unknown diff selects every gate.
- `CommandsMatch`: with `CommandDriftAllowed = FALSE`, a green run uses the base workflow commands. The one mutation config that sets the constant to TRUE exists only to prove the property depends on it.
- `ExtensionOnlySkipsRust`: a pull-request diff whose class is `extension` selects the Extension job and no Rust gate, including the Windows cross-check (`windows` follows `build` through `WindowsFollowsBuild`).
- `DocsOnlyRunsNothing`: a `docs` pull-request diff selects no gate and reports `docs_only`.
- `StrongerClassesRunRust`: `code`, `meta`, `unknown`, and `empty` pull-request classes select every gate.
- `NonPrRunsEveryGate`: push, merge group, dispatch, and unknown events select every gate.
- `ExtensionRunsUnlessDocs`: the Extension job condition `docs_only == 'false'` selects it exactly when `docs_only` is false.
- `WindowsFollowsBuild`: the Windows cross-check output follows the build output, modeling `event != 'pull_request' || build_needed == 'true'`.

## Run

From the repository root:

```sh
JAVA_HOME="$HOME/.local/lib/jdk-21.0.13.1+2/Contents/Home" \
TLA2TOOLS_JAR="$HOME/Documents/baton/local_docs/verification/turn-state-machine/.tools/tla2tools.jar" \
ci/formal/ci-admission/run.sh
```

If `TLA2TOOLS_JAR` is not set, `run.sh` downloads TLA+ 1.7.4 to `${TMPDIR:-/tmp}`.

Read every failing trace with the pstack `/statechart` skill. It presents the shortest path to the violating state in the gate names used here.

## Mutations that must fail

- `BatonCiAdmissionSkipSelected.cfg`: a selected gate is skipped but counted as success. Catches `NoFalseGreen`.
- `BatonCiAdmissionMergeSelection.cfg`: merge group uses a partial selection. Catches `FullSelection`.
- `BatonCiAdmissionRetryMask.cfg`: failure becomes success. Catches `NoRetryMasking`.
- `BatonCiAdmissionUnknownSelection.cfg`: unknown path selects nothing. Catches `ChangesFailOpen`.
- `BatonCiAdmissionCommandDrift.cfg`: sets `CommandDriftAllowed = TRUE` so changed commands pass. Catches `CommandsMatch`.
- `BatonCiAdmissionReportWithoutStart.cfg`: a gate reports success without starting. Catches `NoFalseGreen`.
- `BatonCiClassifierExtensionSkips.cfg`: the `extension` class reports `docs_only` and skips the Extension job. Catches `ExtensionOnlySkipsRust`.
- `BatonCiClassifierExtensionRust.cfg`: the `extension` class also selects the Rust gates. Catches `ExtensionOnlySkipsRust`.
- `BatonCiClassifierWindowsOnExtension.cfg`: the `extension` class keeps the Windows cross-check. Catches `ExtensionOnlySkipsRust`.
- `BatonCiClassifierDocsRun.cfg`: the `docs` class selects `check`. Catches `DocsOnlyRunsNothing`.
- `BatonCiClassifierUnknownSkips.cfg`: the `unknown` class skips `build`. Catches `StrongerClassesRunRust`.
- `BatonCiClassifierNonPrSkips.cfg`: a non-PR event skips `test`. Catches `NonPrRunsEveryGate`.

## Coverage record

| Covered code | What the model constrains | Invariant |
|---|---|---|
| `ci/classify-paths.sh` | which gates are selected for `pull_request`, `push`, `merge_group`, `workflow_dispatch`, and an unknown event; the pull-request `docs` and `extension` path classes and the `docs_only` condition that selects the Extension job | `FullSelection`, `ChangesFailOpen`, `ExtensionOnlySkipsRust`, `DocsOnlyRunsNothing`, `StrongerClassesRunRust`, `NonPrRunsEveryGate`, `ExtensionRunsUnlessDocs`, `WindowsFollowsBuild` |
| `ci/check-ci.sh` | the command identity the workflow guard compares, and the `CommandDriftAllowed` constant | `CommandsMatch` |
| `.github/workflows/ci.yml` | the `changes`, `selection`, `check`, `build`, `test`, and `verify` gates, their skip causes, and when `verify` may turn green | `NoFalseGreen`, `NoRetryMasking` |

Sync commit: `68d4c27e5`, confirmed 2027-01-01 by running
`bash ci/formal/ci-admission/run.sh` with JDK 21 and TLA+ 1.7.4. The admission
module passed and its six mutants were caught (`NoFalseGreen`, `FullSelection`,
`NoRetryMasking`, `ChangesFailOpen`, `CommandsMatch`, and
`BatonCiAdmissionReportWithoutStart`); the classifier module passed and its six
mutants were caught (`ExtensionOnlySkipsRust` three times,
`DocsOnlyRunsNothing`, `StrongerClassesRunRust`, `NonPrRunsEveryGate`).

Move the sync commit forward only after you have read the covered files and
confirmed the model still describes them at the new commit. If a covered file
changed in a way the model does not capture, update the model and this table
in the same change, then record the new commit.

## When to update

Update the model and this skill together when a gate name, selection output, `verify` rule, or command-identity rule changes. A failing invariant is a finding, not a reason to weaken the model.

The model does not need a new configuration for the fast path: moving the guard from `changes` to `selection` preserves the `NoFalseGreen` requirement that both gate jobs succeed before `verify` can be green. Job-level wiring and Git typechanges are enforced by `CI013` fixtures and the self-test, not by the admission model.
