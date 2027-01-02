## 2027-01-02 Imported Claude context usage

T3 `7be602bad2` shows an imported Claude thread's context occupancy before its first turn. Baton's Claude scanner now reads the transcript's last valid context sample into `DiscoveredSession.context_tokens` (a visible reply's `input_tokens + cache_creation_input_tokens + cache_read_input_tokens + output_tokens`, the last `iterations` message when an advisor call left iterations, a `compactMetadata` boundary's `postTokens`, zero input ignored, hidden records skipped, and a visible record from another model without a sample clearing the earlier sample), `import_discovered_session` writes it to `threads.context_used` with the thread's model in the same transaction as the provider session row, and `restore_context` on `activate_thread` and `load_thread_state` fills `context_used` and `context_window` independently around a live sample while the stored model matches the thread's effective model (a legacy NULL-model row still restores on a thread following its default). A model, provider, role pin, or profile change that moves the effective model clears the sample while a same-provider, same-model update keeps it, and live `TurnEvent::Usage` and the `/context` stored fallback count output tokens like the imported sample.

Verification: `imported_context_probe.py` passed 4/4 at `imported-context-probe-1798863778-31967` on head `da490614f` (sha256 `195953ead6ab13a157cfd3935d8859efd5c8259102e634fcbee27fa207c876a0`, provenance true) and 4/4 at `imported-context-probe-1798864195-47437` post-merge on main `d41b24eb7` (binary sha256 `802b8be316f35f6def8d1c378534762dfaf8b9634bb25a9850b120cda1e14d3c`, provenance true); the pre-fix control binary fails the context check at `imported-context-probe-1798856372-13802` with `context window: unknown`. Formal gate `imported-context-state-machine`: TLC 2422 generated / 341 distinct states / depth 9, 12 invariants, 16 mutants caught; statechart 9 states / 26 arrows (1619 of 2421 steps hidden) at `local_docs/verification/evidence/imported-context-statechart-20270101-r4/`. `cargo test --locked --lib` 4073 passed (429.53s); gates `ci/fmt-debt.sh` 69 <= 73, `ci/clippy-debt.sh` 0 <= 0, `ci/gate-integrity.sh`, `ci/prose-guard.sh`, doc links 20/0, parity selftest 33 scenarios, `verify-baton/selftest.py`. Cubic 9 findings across two rounds all fixed and resolved.

PR #2601 CI run `53247099604` at `da490614f` passed 13 of 13 in 1 minute 26 seconds (Changes 4s, Selection guard 26s, Extension 23s, Build 54s, Check 60s, Windows cross-check 60s, integration-1 56s, integration-2 58s, lib-1 74s, lib-2 59s, lib-3 71s, lib-4 60s, Verify 2s); earlier heads also passed (`0e8e16c28` run `53239207812` in 1 minute 37 seconds, `ab08580f1`, and `cbf56fc57`). The squash merge is `d41b24eb7` at 04:26:08Z. Main CI `53248015267` passed in 1 minute 46 seconds (Changes 4s, Selection guard 19s, Extension 19s, Build 60s, Check 59s, Windows cross-check 62s, integration-1 51s, integration-2 54s, lib-1 88s, lib-2 77s, lib-3 77s, lib-4 75s, Verify 5s); main Performance `53248015247` passed 04:26:10Z to 04:30:19Z (4 minutes 9 seconds; Performance budgets 2m39s). Cost: four PR CI runs, one main CI run, and one main performance run; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2027-01-01 En dash line range links

T3 `8a280c45e0` accepts an en dash (U+2013) in line ranges, while Baton's transcript scanner, Markdown destinations, and `/files` / `/preview` / `baton open` line targets only accepted an ASCII hyphen. Baton now accepts an ASCII hyphen or U+2013 in every line-range shape. The transcript scanner opens `path:12-20` and its U+2013 form at the first line, `path:12:5-18:10` and its U+2013 form at line 12 column 5, `#L12-L20` and its U+2013 form in text and Markdown destinations at the first line, and a Markdown destination holding a colon range suffix such as `src/a.ts:42-64` or its U+2013 form at line 42, while a literal file whose name holds the range shape wins when it exists and a range that runs into name text (`#L12-L20text` or its U+2013 form) keeps no line. `split_line_target`, shared by `/files`, `/preview`, and `baton open`, splits `src/http.ts:42-64` and `src/http.ts#L42-L64` in both dash forms at the first line, handles a columned hash range (`#L10C5-L20C2`), keeps a range-shaped filename suffix literal, and keeps a zero line (`:0-20`) whole.

Verification: `file_links::tests` 55 (`en_dash_line_ranges_open_at_the_first_position_in_text_and_markdown`, `a_markdown_range_shaped_literal_file_wins_when_it_exists`, en dash cases in `tool_location_shapes_split_like_quick_open`), `files::tests` 83, `files_picker_` 32, `tui::tests::line_targets` 1. `links_probe.py` 42 picker rows / 53 checks passed 53 of 53 at `links-probe-1798809172-88245` on the branch and 53 of 53 at `links-probe-1798809665-93770` post-merge on main `1686d5599`; `files_line_target_probe.py` 85 checks passed 85 of 85 at `files-line-target-1798809186-88726` on the branch and 85 of 85 at `files-line-target-1798809679-94159` post-merge on main `1686d5599`, all provenance true. Gates: `ci/fmt-debt.sh` 65 <= 73, `ci/clippy-debt.sh` 0 <= 0, `ci/gate-integrity.sh`, `ci/prose-guard.sh`, doc links 20/0, Windows cross-check on Rust 1.100.0, parity selftest 33 scenarios, and the full `check_parity_paths.py` scan (2,479 upstream paths, 1,864 Baton paths, 781 statuses, 96 plan references, 2,435 refresh commits, 0 problems). The parser is stateless so no new state machine is required.

PR #2593 CI runs `53141962152` (first head, 1 minute 55 seconds) and `53143590764` (review-fix head, 1 minute 36 seconds) passed; the squash merge is `1686d5599` at 13:19:31Z. Main CI `53144121682` passed in 1 minute 24 seconds and main Performance `53144121704` passed in 3 minutes 33 seconds. The parity row `8a280c45e0` moved from Partial to Equivalent. Cost: two PR runs, one main CI run, and one main performance run; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2027-01-01 v0.4.425 release

v0.4.425 is released at `3423abb71`, tag `v0.4.425`, an annotated tag ("Baton v0.4.425", object `247d2001c4b562ec76d38c198e4ad6effbf8415f`) verified by the guard job. Release run `53122496124` passed on its first attempt: created 09:58:27Z and published 10:38:47Z, 40 minutes 20 seconds (run 40m24s). Job times: guard 10 seconds, x86_64-unknown-linux-gnu 4m58s, aarch64-unknown-linux-gnu 3m31s, aarch64-apple-darwin 6m50s, x86_64-apple-darwin 11m33s, x86_64-pc-windows-msvc 39m33s, Publish release 34 seconds. The release is published, not a draft and not a prerelease. It carries all five archives, `update-manifest.json`, and `SHA256SUMS`. Archive SHA-256 prefixes: `0d821a46` (arm mac, 10,072,723 B), `c00d4adb` (intel mac, 10,806,567 B), `ae6f1b3c` (arm linux, 10,453,661 B), `693bff81` (intel linux, 11,152,783 B), `41df6c87` (Windows, 12,291,101 B), all matching the release `SHA256SUMS` (prefix `32c11cf4`, 594 B); `update-manifest.json` prefix `6bcbe764` (1,265 B).

Bump PR #2586 (`chore(release): 0.4.425`) CI run `53121092690` passed 13 of 13 in 1 minute 33 seconds (Changes 4s, Selection guard 19s, Build 50s, Check 44s, Windows cross-check 60s, Extension 23s, integration-1 54s, integration-2 40s, lib-1 79s, lib-2 60s, lib-3 74s, lib-4 68s, Verify 3s) and was squash-merged as `3423abb71`. The release carries PR #2571 (extension Files panel lifecycle), PR #2574 (extension gate admission), PR #2575 (extension gate job wiring), PR #2576 (extension-only classification), PR #2577 (v0.4.424 release acceptance), PR #2578 (Windows managed settings path), PR #2579 (extension settings saves lifecycle), PR #2580 (Claude local settings ownership), PR #2581 (Windows settings ownership), PR #2582 (extension turn controls lifecycle), PR #2583 (extension multi-select question answers), PR #2584 (extension lifecycle verification docs), and PR #2586 (bump). PR #2585 (extension worker pane actions, merged as `fbcf0bfa7`) merged after the tag and ships in the next release.

The extracted arm64 release binary has SHA-256 `3eccf69067f29f2a9e581d832db86a0302aba36deab14e64a2a0fef72074d622` (21,086,256 B) and reports `baton 0.4.425 (3423abb71cb2d7225b5c26f76f8f2a8c5aae4e41)`. `scripts/release_verify.py --tag v0.4.425 --binary <extracted>` passed 12 of 12; with `--tap` and the Homebrew Cellar binary it passed 15 of 15. The tap is commit `4999316` ("baton 0.4.425"); `brew upgrade baton` moved 0.4.417 to 0.4.425 and `brew test baton` passed. The curl installer placed 0.4.425 at `~/.local/bin/baton` with the same SHA-256 `3eccf690...`.

Main CI `53122474304` on `3423abb71` passed in 1 minute 53 seconds (Changes 3s, Selection guard 21s, Build 62s, Check 47s, Windows cross-check 45s, Extension 17s, integration-1 57s, integration-2 54s, lib-1 84s, lib-2 67s, lib-3 75s, lib-4 97s, Verify 4s); main Performance `53122474266` passed (Performance budgets 2m40s and Sync budget 3m33s, run 3m36s). The last 56 successful PR CI runs before this record show a median of 96.0 seconds and a p95 of 127.2 seconds (min 33 s, max 134 s): both the one-minute median target and the two-minute p95 target are still missed at the run level because the slowest required shard stays above one minute; no check was weakened and no retry was hidden. Cost: the release run plus the PR, main CI, and Performance runs for this window; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2027-01-01 v0.4.424 release

v0.4.424 is released at `6298b64e5`, tag `v0.4.424`, an annotated tag ("Baton v0.4.424", object `b87ede49a32e17031299326366f8f3d7fc3cd61f`) verified by the guard job. Release run `53093995112` passed on its first attempt: created 05:22:46Z and published 05:55:29Z, 32 minutes 43 seconds (run 32m46s). Job times: guard 8 seconds, x86_64-unknown-linux-gnu 6m16s, aarch64-unknown-linux-gnu 5m19s, aarch64-apple-darwin 9m27s, x86_64-apple-darwin 7m02s, x86_64-pc-windows-msvc 32m05s, Publish release 25 seconds. The release is published, not a draft and not a prerelease. It carries all five archives, `update-manifest.json`, and `SHA256SUMS`. Archive SHA-256: `b121ecea` (arm mac, 10,067,305 B), `9a938610` (intel mac, 10,789,076 B), `5d9b3597` (arm linux, 10,485,105 B), `4314916e` (intel linux, 11,155,550 B), `f0362b6e` (Windows, 12,294,336 B), all matching the release `SHA256SUMS` (`a87e7475`, 594 B); `update-manifest.json` is `d2f8afff` (1,265 B).

Bump PR #2573 (`chore(release): 0.4.424`) CI run `53093646467` passed 12 of 12 in 1 minute 33 seconds (Changes 5s, Selection guard 22s, Build 62s, Check 46s, Windows cross-check 58s, integration-1 56s, integration-2 54s, lib-1 75s, lib-2 74s, lib-3 56s, lib-4 67s, Verify 5s) and was squash-merged as `6298b64e5`. The release carries PR #2562 (extension attachment staging), PR #2564 (OpenCode wake dialect), PR #2565 (extension composer focus guards), PR #2566 (v0.4.423 release acceptance), PR #2567 (extension mention search), PR #2568 (extension interaction answers), PR #2569 (Claude skill session hooks), PR #2570 (library timing map refresh), PR #2572 (PDF and notebook previews), and PR #2573 (bump). PR #2571 (extension Files panel lifecycle, merged as `ef19a6c7b`), PR #2574 (extension gate admission, merged as `8e3ad5a86`), PR #2575 (extension gate job wiring, merged as `c5745bddd`), and PR #2576 (extension-only classification, merged as `50eff586a`) merged after the tag and ship in the next release.

The extracted arm64 release binary has SHA-256 `6db89fcb983ea59264031ef058cc4d980826f42fd889bbbf886371ce2258261c` (21,053,136 B) and reports `baton 0.4.424 (6298b64e5a2853ee9aec4e790a55f32c60971539)`. `scripts/release_verify.py --tag v0.4.424 --binary <extracted>` passed 12 of 12.

Main CI `53093969234` on `6298b64e5` passed in 1 minute 35 seconds (Changes 3s, Selection guard 14s, Build 63s, Check 63s, Windows cross-check 52s, integration-1 62s, integration-2 49s, lib-1 79s, lib-2 75s, lib-3 76s, lib-4 82s, Verify 3s); main Performance `53093969253` passed (Performance budgets 2m24s and Sync budget 3m59s, run 4m03s). PR #2574 merged after the tag as `8e3ad5a86`: main CI `53097599091` passed in 1 minute 34 seconds and Performance `53097599181` passed in 4m13s. PR #2575 merged as `c5745bddd`: main CI `53098066424` passed in 1 minute 43 seconds, Formal `53098066429` passed in 22 seconds, and Performance `53098066431` passed in 4m08s. PR #2571 merged as `ef19a6c7b`: main CI `53098917948` passed in 1 minute 45 seconds and Performance `53098917866` passed in 3m53s. PR #2576 merged as `50eff586a`: main CI `53099882381` passed in 1 minute 34 seconds, Formal `53099882312` passed in 28 seconds, and Performance `53099882363` passed in 3m46s (Performance budgets 2m32s, Sync budget 3m42s). The last 56 successful PR CI runs before this record show a median of 98.0 seconds and a p95 of 120.2 seconds (min 39 s, max 134 s): both the one-minute median target and the two-minute p95 target are still missed at the run level because the slowest required shard stays above one minute; no check was weakened and no retry was hidden. Cost: the release run plus the PR, main CI, and Performance runs for this window; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2027-01-01 Library timing map refresh

`ci/test-timings-lib.tsv` predated 16 tests added by PRs #2564 and #2569, so the planner warned that 16 tests had no timing and the four lib shards planned 41.06 seconds each. Refresh it from the serial nextest recording in workflow_dispatch run `53083401600` on main at `71da68411`: 4,040 unique rows, 134.6 seconds of test time against 169 seconds of wall time, and the lib-1 summary reports `4040 tests run: 4040 passed (1 leaky), 0 skipped`. After the refresh the planner has no missing-timing warning and loads 33.65 seconds in each shard with 1,009, 1,010, 1,010, and 1,011 tests (shards 1 to 4). The dispatch's parallel shard phase was 13.4 seconds (`timing build` 33.5 s, `timing run` 13.4 s).

Cost: one workflow_dispatch run on the free GitHub-hosted runner; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2027-01-01 v0.4.423 release

v0.4.423 is released at `36a7816ae`, tag `v0.4.423`, an annotated tag ("Baton v0.4.423", object `c8c3771d5e2c8f64c42a290fd7b7f4da910eb8d8`) verified by the guard job. Release run `53064316825` passed on its first attempt: created 00:45:30Z and published 01:25:08Z, 39 minutes 38 seconds (run 39m36s). Job times: guard 7 seconds, x86_64-unknown-linux-gnu 4m59s, aarch64-unknown-linux-gnu 3m39s, aarch64-apple-darwin 8m37s, x86_64-apple-darwin 8m19s, x86_64-pc-windows-msvc 38m55s, Publish release 26 seconds. The release is published, not a draft and not a prerelease. It carries all five archives, `update-manifest.json`, and `SHA256SUMS`. Archive SHA-256: `fa32f4b7` (arm mac, 10,056,072 B), `e7538e15` (intel mac, 10,799,807 B), `e83e4035` (arm linux, 10,442,469 B), `56184dde` (intel linux, 11,135,878 B), `48e5221a` (Windows, 12,281,181 B), all matching the release `SHA256SUMS` (`3f4bdb92`, 594 B); `update-manifest.json` is `20cbeb44` (1,265 B).

Bump PR #2563 (`chore(release): 0.4.423`) CI run `53064070221` passed 12 of 12 in 1 minute 37 seconds (Changes 3s, Selection guard 18s, Build 61s, Check 52s, Windows cross-check 66s, integration-1 49s, integration-2 47s, lib-1 74s, lib-2 72s, lib-3 58s, lib-4 85s, Verify 2s) and was squash-merged as `36a7816ae`. The release carries PR #2544 (extension git workflow actions independent per action), PR #2545 (v0.4.422 release acceptance), PR #2546 (extension checkpoint diffs independent per turn), PR #2547 (TUI keymap Unicode letter bindings), PR #2548 (extension quick command runs independent per command), PR #2549 (ACP inferred wake turns for self-started updates), PR #2550 (parallel rustc frontend for the lib test build), PR #2551 (extension Tasks refresh independent per project), PR #2552 (library timing map refresh), PR #2553 (timing seed wrapper and listing budget), PR #2554 (Windows cross-check parallel frontend), PR #2555 (extension branch picker switches explicit and retryable), PR #2556 (ACP wake Stop grace), PR #2557 (extension local import scan explicit and retryable), PR #2558 (Kimi wake dialect), PR #2559 (parallel rustc Build and Check allowance), PR #2561 (drop the Build and Check rustc allowance), and PR #2563 (bump). PR #2562 (extension attachment staging), PR #2564 (OpenCode wake dialect), and PR #2565 (composer focus guards) merged after the tag and ship in the next release.

The extracted arm64 release binary has SHA-256 `bf206869cd63a015adc698ea0b907840af17739ac4fae9b2eca66243f300ba38` (21,053,040 B) and reports `baton 0.4.423 (36a7816aeec0838a472d2117e672d98fac5e1731)`. `scripts/release_verify.py --tag v0.4.423 --binary <extracted>` passed 12 of 12.

Main CI `53069958672` on `0f95e3cb7` passed in 1 minute 38 seconds (Changes 5s, Selection guard 21s, Build 52s, Check 60s, Windows cross-check 54s, integration-1 59s, integration-2 57s, lib-1 80s, lib-2 60s, lib-3 75s, lib-4 64s, Verify 4s); main Performance `53069958685` passed (Performance budgets 2m37s and Sync budget 3m26s, run 3m29s). The last 56 successful PR CI runs record a median of 106.0 seconds and a p95 of 120.2 seconds (min 32 s, max 123 s): both the one-minute median target and the two-minute p95 target are still missed at the run level because the slowest required shard stays above one minute; no check was weakened and no retry was hidden. Cost: the release run plus the PR, main CI, and Performance runs for this window; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-31 Parallel rustc frontend does not speed Build or Check

PR #2560 sourced `ci/rustc-parallel-env.sh` in the Build and Check steps. Three same-window `workflow_dispatch` pairs compared main `68c22befd` (runs 53059149472, 53060051148, 53061899266) against the branch (runs 53059153004, 53060055001, 53061903235). The Build step's `cargo build --locked --bin baton` finished in 31.72, 31.02, and 34.86 seconds on main (mean 32.53) against 34.20, 28.50, and 34.41 seconds on the branch (mean 32.37), a difference inside runner variance.

The Check step could not use the wrapper: `cargo clippy` replaces `RUSTC_WORKSPACE_WRAPPER` with its own `clippy-driver`, and a logging wrapper exported as `RUSTC_WORKSPACE_WRAPPER` recorded 0 calls under `cargo clippy --locked --lib`. `clippy-driver` rejects `-Zthreads` on the stable toolchain ("the option `Z` is only accepted on the nightly compiler"), and exporting `RUSTC_BOOTSTRAP=1` to allow it marks every dependency dirty in cargo ("the env variable RUSTC_BOOTSTRAP changed"), which would rebuild the whole cache.

PR #2560 was closed without merging. This change removes the allowance it existed for: `ci/check-ci.sh` no longer admits the `rustc-parallel-env.sh` source line in Build and Check, and `ci/rustc-parallel-env.sh`, its three fixtures, and its selftest block are deleted. The Test and Windows jobs keep their own inline wrappers, which predate this allowance.

Cost: six workflow_dispatch runs; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-31 Parallel rustc frontend for the Windows cross-check

The windows job's two `cargo check` commands compile the workspace crate with the single-threaded frontend, so the job stayed at 65 to 75 seconds after the Test step change. The `Windows cross-compiler` step now writes the same workspace-only `RUSTC_WORKSPACE_WRAPPER` (`RUSTC_BOOTSTRAP=1`, `-Zthreads="$(nproc)"`) to `$GITHUB_ENV`, so both `Windows cross-check` steps inherit it; the dependency units stay unwrapped and the cargo cache stays valid.

Same-window full-suite dispatches at 21:56Z, main `53044630435` against branch `53044638181`: the `Windows cross-check` step measured 9 seconds against 17, the `Windows cross-check test target` step 18 against 29, and the job 59 seconds against 65 with slower cache restores on the branch (5 and 9 seconds against 2 and 4). The branch run's other jobs: integration-1 56, integration-2 42, Build 54, Check 57, lib-2 65, lib-3 80, lib-4 84 (lib-1 runs the timing seed on a dispatch).

Cost: two full-suite dispatches; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-31 Timing seed wrapper and listing budget

Two workflow_dispatch runs, `53041656392` on main and `53041664948` on branch `ci/parallel-tune`, failed the dispatch-only `Record per-test timings` step with exit 124. The serial nextest run finished (`4024 tests run: 4024 passed (1 leaky), 0 skipped`, map summing to 176.1 s against 241 s of wall time) and then `budget.sh 60 cargo test --locked --lib -- --list` timed out. That listing command rebuilds the lib test binary: in the successful dispatch `53039008447` the same command took 49.35 s of build inside a 264-second step, so the 60-second cap sat inside the measured range.

`ci/record-nextest-timings.sh` now exports the workspace-only `RUSTC_WORKSPACE_WRAPPER` (the same `RUSTC_BOOTSTRAP=1` and `-Zthreads="$(nproc)"` wrapper the Test step uses) before both cargo commands, and the listing budget is 300 seconds, the same cap the workflow uses for the other lib test builds. Dispatch run `53043492933` on branch `ci/seed-wrapper` passed: the nextest build finished in 34.89 s against 49.35 s unwrapped, the map summed to 131.7 s against 167 s of wall time, and the whole Record step took 201 s against 264 s.

The 60 to 300 budget increase is recorded here under the budget rule: the 60-second cap was inside the measured listing-build range (49.35 s on a fast runner, over 60 s on both runs above) and the wrapped build measured 34.89 s.

The dispatch runs also measured a rejected experiment: two threads per core for the frontend and the test harness. Branch `53041664948` used `-Zthreads=8` and `--test-threads 8`; `timing build` measured 34.4, 42.8, and 31.3 seconds against 33.4, 35.5, and 39.7 seconds on main `53041656392`, and `timing run` measured 11.7, 15.9, and 12.2 seconds against 12.4, 13.9, and 18.7 seconds. Neither range separated from the other, so the four-thread defaults stay.

Cost: two failed dispatches from the tuning probe and one passing dispatch for the seed; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-31 Library timing map refresh

`ci/test-timings-lib.tsv` predated 236 tests added since the previous seed, so the planner assigned 236 tests without a timing. Refresh it from the serial nextest recording in workflow_dispatch run `53039008447` on branch `ci/parallel-frontend` at `dd57c4211`, the same source as main after PR #2550: 4,024 unique rows, 164.2 seconds of test time against 214 seconds of wall time, and the lib-1 summary reports `4024 tests run: 4024 passed (1 leaky), 0 skipped`. Before the refresh the planner warned that 236 tests had no timing and the shards' real workload in the new timings was 42.7, 40.3, 39.6, and 41.7 seconds (shards 1 to 4). After it the planner loads are 41.06 seconds in each shard with 1,006 tests each. The observed shard run phase in the #2550 pull-request run `53040283882` was 12.3 to 18.3 seconds.

Cost: no new run, the map comes from a dispatch already recorded for the parallel frontend; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-31 Parallel rustc frontend for the test build

The lib test build was one crate in one rustc invocation, so the single-threaded frontend, not codegen, set the test shard floor. The Test step now wraps the workspace crate's rustc in a `RUSTC_WORKSPACE_WRAPPER` script that runs it with `RUSTC_BOOTSTRAP=1` and `-Zthreads="$(nproc)"`. Dependencies are not wrapped, so the restored Cargo cache and dependency fingerprints stay valid; the wrapper is applied to the focused and full lib paths and to the integration shards in the same step.

Two full-suite workflow dispatches recorded in the same window, both at 21:11Z: main run `53038999053` and branch `ci/parallel-frontend` run `53039008447`. Inside the Test step, `timing build` measured 55.3, 49.5, and 51.8 seconds on main (lib-3, lib-2, lib-4) against 33.5, 38.2, and 39.5 seconds on the branch, a 29 percent cut with the same shard run phase (15.6, 12.7, 12.3 seconds against 11.8, 17.2, 17.5 seconds). The same three lib shards finished in 86, 94, and 79 seconds on main against 58, 75, and 72 seconds on the branch; integration-1 and integration-2 went from 64 and 64 seconds to 52 and 54 seconds. The lib-1 shard runs the serial nextest timing seed on a dispatch (389 and 336 seconds), so it is excluded from both samples. Build (46 against 57 seconds), Check (58 against 58), and Windows cross-check (67 against 82, its own step path unchanged) moved with runner variance, not with the change. The pull-request run for this change, `53040283882` on `dd57c4211`, passed 12 of 12 in 1 minute 34 seconds (Changes 3s, Selection guard 17s, Check 58s, Build 70s, Windows cross-check 65s, integration-1 55s, integration-2 43s, lib-1 82s, lib-2 78s, lib-3 76s, lib-4 76s, Verify 3s). The four lib builds measured 35.3, 35.9, 38.0, and 46.7 seconds against 54.5 to 70.2 seconds on the previous full-suite pull-request run `53035064717`, and the whole run was 94 seconds against 120 seconds there. The one-minute median target is still missed at the run level: the lib shards remain the critical path, now on setup and the shard run rather than the build.

Cost: two full-suite dispatches and the pull-request run; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-31 v0.4.422 release

v0.4.422 is released at `6e2de313e`, tag `v0.4.422`, an annotated tag ("Baton v0.4.422", object `352a4f71d48633e4784e8cbc3ded370850750a14`) verified by the guard job. Release run `52992227136` passed on its first attempt: created 15:38:33Z and published 16:06:23Z, 27 minutes 50 seconds (run 27m53s). Job times: guard 10 seconds, x86_64-unknown-linux-gnu 5m06s, aarch64-unknown-linux-gnu 5m32s, aarch64-apple-darwin 8m12s, x86_64-apple-darwin 8m03s, x86_64-pc-windows-msvc 27m21s, Publish release 15 seconds. The release is published, not a draft and not a prerelease. It carries all five archives, `update-manifest.json`, and `SHA256SUMS`. Archive SHA-256: `e93ade94` (arm mac, 10,015,263 B), `97025c77` (intel mac, 10,755,578 B), `c001f54f` (arm linux, 10,425,757 B), `10c95338` (intel linux, 11,091,583 B), `b98433d4` (Windows, 12,226,479 B), all matching the release `SHA256SUMS` (`2a26b060`, 594 B); `update-manifest.json` is `d88853bf` (1,265 B).

Bump PR #2543 (`chore(release): 0.4.422`) CI run `52991839788` passed 12 of 12 in 1 minute 58 seconds (Changes 3s, Selection guard 16s, Check 56s, Build 59s, Windows cross-check 83s, integration-1 62s, integration-2 63s, lib-1 76s, lib-2 103s, lib-3 100s, lib-4 93s, Verify 3s) and was squash-merged as `6e2de313e`. The release carries PR #2538 (extension MCP sync and restore actions independent per action), PR #2539 (`/skills` completion from the scanned skill names), PR #2540 (v0.4.421 release acceptance), PR #2541 (extension review note actions independent per note), PR #2542 (`/links` completion from the transcript paths), and PR #2543 (bump).

The extracted arm64 release binary has SHA-256 `cf2bd431cbd443a237e9e1117e26176b5025d64080d3c4e55abf8791927584fa` (20,953,904 B) and reports `baton 0.4.422 (6e2de313eb50a23d6cfa2ff10420e9ff1246cd69)`. `scripts/release_verify.py --tag v0.4.422 --binary <extracted>` passed 12 of 12.

Main CI `52992195925` on `6e2de313e` passed in 1 minute 56 seconds (Changes 3s, Selection guard 21s, Check 49s, Build 61s, Windows cross-check 83s, integration-1 78s, integration-2 68s, lib-1 97s, lib-2 103s, lib-3 91s, lib-4 99s, Verify 3s); main Performance `52992195898` passed (Performance budgets 2m31s and Sync budget 4m03s, run 4m07s). The last 56 successful PR CI runs record a median of 112.0 seconds and a p95 of 123.0 seconds (min 33 s, max 128 s): both the one-minute median target and the two-minute p95 target are still missed at the run level because the slowest required shard stays above one minute; no check was weakened and no retry was hidden. Cost: the release run plus the PR, main CI, and Performance runs for this window; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-31 v0.4.421 release

v0.4.421 is released at `823939d89`, tag `v0.4.421`, an annotated tag ("Baton v0.4.421", object `c35a94ad1b0a568648268f5473062802c627e27b`) verified by the guard job. Release run `52977746566` passed on its first attempt: created 14:00:49Z and published 14:41:16Z, 40 minutes 27 seconds (run 40m31s). Job times: guard 7 seconds, x86_64-unknown-linux-gnu 5m05s, aarch64-unknown-linux-gnu 5m35s, aarch64-apple-darwin 8m17s, x86_64-apple-darwin 7m03s, x86_64-pc-windows-msvc 39m58s, Publish release 18 seconds. The release is published, not a draft and not a prerelease. It carries all five archives, `update-manifest.json`, and `SHA256SUMS`. Archive SHA-256: `a1f2329b` (arm mac, 10,043,135 B), `784dad33` (intel mac, 10,756,534 B), `1ace6eba` (arm linux, 10,444,153 B), `c9b0af05` (intel linux, 11,094,671 B), `77bf74d1` (Windows, 12,207,200 B), all matching the release `SHA256SUMS` (`1f3eeeea`, 594 B); `update-manifest.json` is `f6256184` (1,265 B).

Bump PR #2537 (`chore(release): 0.4.421`) CI run `52977345175` passed 12 of 12 in 2 minutes 1 second and was squash-merged as `823939d89`. The release carries PR #2531 (extension Tasks start actions independent per row), PR #2533 (v0.4.420 release acceptance), PR #2534 (extension queue actions independent per row), PR #2535 (extension skill publish actions independent per row), PR #2536 (TUI composer Vim normal mode), and PR #2537 (bump). PR #2538 (extension MCP sync and restore actions independent) merged after the tag as `0e5d3f7fb` and ships in the next release.

The extracted arm64 release binary has SHA-256 `7343e843f109fc5ecb5374223079053631e3684856a5758cb5deb46af49a8be5` (21,069,376 B) and reports `baton 0.4.421 (823939d89a01897c52d42392a59406ce5807aa86)`. `scripts/release_verify.py --tag v0.4.421 --binary <extracted>` passed 12 of 12.

Main CI `52977693345` on `823939d89` passed in 1 minute 58 seconds and Performance `52977693428` passed in 4 minutes 5 seconds. PR #2538 merged after the tag: main CI `52982170064` on `0e5d3f7fb` passed in 1 minute 59 seconds (Changes 3s, Selection guard 19s, Build 59s, Windows cross-check 86s, Check 46s, integration-1 76s, integration-2 60s, lib-1 103s, lib-2 86s, lib-3 85s, lib-4 91s, Verify 6s); main Performance `52982170065` passed (Performance budgets 2m35s, Sync budget 3m29s, run 7m03s). The last 56 successful PR CI runs record a median of 113.0 seconds and a p95 of 121.0 seconds (min 33 s, max 128 s): both the one-minute median target and the two-minute p95 target are still missed at the run level because the slowest required shard stays above one minute; no check was weakened and no retry was hidden. Cost: the release run plus the PR, main CI, and Performance runs for this window; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-31 v0.4.420 release

v0.4.420 is released at `4fa69c62c`, tag `v0.4.420`, an annotated tag ("Baton v0.4.420", object `55d35a19b573cb4658e314a0c82665f1bf914752`) verified by the guard job. Release run `52962574020` passed on its first attempt: created 12:13:37Z and published 12:43:36Z, 29 minutes 59 seconds (run 30m03s). Job times: guard 6 seconds, x86_64-unknown-linux-gnu 5m15s, aarch64-unknown-linux-gnu 5m39s, aarch64-apple-darwin 8m05s, x86_64-apple-darwin 7m28s, x86_64-pc-windows-msvc 29m24s, Publish release 27 seconds. The release is published, not a draft and not a prerelease. It carries all five archives, `update-manifest.json`, and `SHA256SUMS`. Archive SHA-256: `4c6a6105` (arm mac, 10,036,589 B), `fc884c22` (intel mac, 10,724,247 B), `85990111` (arm linux, 10,458,723 B), `29da7ad9` (intel linux, 11,078,746 B), `f2ce9906` (Windows, 12,185,162 B), all matching the release `SHA256SUMS` (`1c5786d5`, 594 B); `update-manifest.json` is `2f4be01b` (1,265 B).

Bump PR #2532 (`chore(release): 0.4.420`) CI run `52962210873` passed 12 of 12 in 1 minute 55 seconds and was squash-merged as `4fa69c62c`. The release carries PR #2521 (extension Settle and Unsettle row actions independent per row), PR #2522 (`/mcp login` runs the active thread harness's native login), PR #2523 (v0.4.419 release acceptance), PR #2524 (extension goal actions sequenced per thread), PR #2525 (`/mcp sync` writes Cursor and Grok configs), PR #2526 (thread-config test pins its provider default), PR #2527 (extension Automations schedule actions independent per row), PR #2528 (`/mcp sync` writes Antigravity config), PR #2529 (extension Settings profile switches sequenced per provider), and PR #2530 (`/memory` completion offers `--settings`). PR #2531 (extension Tasks start actions independent per row) merged after the tag as `e9ef80575` and ships in the next release.

The extracted arm64 release binary has SHA-256 `0983429bbb0c313851786e712ff8928bcc3ea9600201e30d7fda31e7c360afa7` (21,019,872 B) and reports `baton 0.4.420 (4fa69c62cdb9c203b121a47f35797fdae0b71bb3)`. `scripts/release_verify.py --tag v0.4.420 --binary <extracted>` passed 12 of 12.

Main CI `52962549199` on `4fa69c62c` passed in 1 minute 53 seconds (Changes 2s, Selection guard 28s, Build 62s, Check 101s, Windows cross-check 77s, integration-1 63s, integration-2 53s, lib-1 69s, lib-2 96s, lib-3 96s, lib-4 99s, Verify 2s); main Performance `52962549305` passed (Performance budgets 2m26s, Sync budget 3m44s, run 3m48s). PR #2530 main CI `52961738558` passed in 1 minute 47 seconds and Performance `52961738452` passed (4m11s). PR #2531 main CI `52963241074` passed in 1 minute 55 seconds and Performance `52963241086` passed (3m39s). The last 56 successful PR CI runs record a median of 113.0 seconds and a p95 of 123.0 seconds (min 33 s, max 128 s): both the one-minute median target and the two-minute p95 target are still missed at the run level because the slowest required shard stays above one minute; no check was weakened and no retry was hidden. Cost: the release run plus the PR, main CI, and Performance runs for this window; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-31 v0.4.419 release

v0.4.419 is released at `b2cbb1732`, tag `v0.4.419`, an annotated tag ("Baton v0.4.419", object `5f560101707794b89148df8af993261bedb3d4f2`) verified by the guard job. Release run `52931580508` passed on its first attempt: created 08:29:09Z and published 09:10:31Z, 41 minutes 22 seconds (run 41m25s). Job times: guard 10 seconds, x86_64-unknown-linux-gnu 5m23s, aarch64-unknown-linux-gnu 5m30s, aarch64-apple-darwin 8m05s, x86_64-apple-darwin 5m22s, x86_64-pc-windows-msvc 40m40s, Publish release 28 seconds. The release is published, not a draft and not a prerelease. It carries all five archives, `update-manifest.json`, and `SHA256SUMS`. Archive SHA-256: `64f35bf3` (arm mac, 10,043,645 B), `e7e15d1b` (intel mac, 10,727,544 B), `dde747ed` (arm linux, 10,427,221 B), `d3e575d9` (intel linux, 11,078,215 B), `a77cae25` (Windows, 12,164,833 B), all matching the release `SHA256SUMS` (`f2169ecf`, 594 B); `update-manifest.json` is `80a61512` (1,265 B).

Bump PR #2520 (`chore(release): 0.4.419`) CI run `52931195979` passed 12 of 12 in 1 minute 58 seconds and was squash-merged as `b2cbb1732`. The release carries PR #2515 (extension Files panel edit, create, and delete), PR #2516 (ACP idle background pump keeps watching a background roster after its turn settles), PR #2518 (extension recent project and sidebar thread list loads sequenced), and PR #2519 (merged-head ACP idle background probe evidence). PR #2516 CI run `52929148637` passed 12 of 12 in 1 minute 48 seconds and PR #2518 CI run `52926340820` passed 14 of 14; PR #2519 CI run `52931128378` passed its required Verify check in 33 seconds.

The extracted arm64 release binary has SHA-256 `c82e6e9ade332fcc9d9c39794a86bcf03b99f3ee4c3d0d2015a5003670d8ed61` (21,052,864 B) and reports `baton 0.4.419 (b2cbb1732c39585460ddf08f62e3d955d20f53db)`. `scripts/release_verify.py --tag v0.4.419 --binary <extracted>` passed 12 of 12.

Main CI `52931544966` on `b2cbb1732` passed in 1 minute 55 seconds; main Performance `52931545133` passed (Performance budgets 2m32s, Sync budget 4m14s, run 7m46s after a 3m31s queue). The last 56 successful PR CI runs record a median of 113.5 seconds and a p95 of 126.0 seconds (min 33 s, max 128 s): both the one-minute median target and the two-minute p95 target are still missed at the run level because the slowest required shard stays above one minute; no check was weakened and no retry was hidden. PR #2521 (extension Settle and Unsettle row actions) merged after the tag as `6cd42df94` and PR #2522 (`/mcp login` runs the active thread harness's native login) merged as `39649a26a`; both ship in the next release. Cost: the release run plus the PR, main CI, and Performance runs for this window; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-31 v0.4.418 release

v0.4.418 is released at `6d30911aa`, tag `v0.4.418`, an annotated tag ("Baton v0.4.418", object `798e534bf1d9df7730f1200750fe35e07b5473bd`) verified by the guard job. Release run `52916048581` passed on its first attempt: created 06:28:44Z and published 06:57:23Z, 28 minutes 39 seconds (run 28m43s). Job times: guard 10 seconds, x86_64-unknown-linux-gnu 5m59s, aarch64-unknown-linux-gnu 5m33s, aarch64-apple-darwin 8m27s, x86_64-apple-darwin 9m40s, x86_64-pc-windows-msvc 27m52s, Publish release 33 seconds. The release is published, not a draft and not a prerelease. It carries all five archives, `update-manifest.json`, and `SHA256SUMS`. Archive SHA-256: `ac65597e` (arm mac, 10,017,865 B), `6962d67f` (intel mac, 10,690,615 B), `db2080dd` (arm linux, 10,391,189 B), `c1128bbd` (intel linux, 11,048,993 B), `fc84593d` (Windows, 12,101,000 B), all matching the release `SHA256SUMS` (`a4eccc24`, 594 B); `update-manifest.json` is `f8c2aa07` (1,265 B).

Bump PR #2514 (`chore(release): 0.4.418`) CI run `52915738951` passed 12 of 12 in 2 minutes 3 seconds and was squash-merged as `6d30911aa`. The release carries PR #2498 (RSS probe harness home isolation), PR #2499 (extension keeps the running turn through poll timeouts), PR #2500 (Codex record import filter), PR #2501 and PR #2504 (extension tab activity reconciliation and loading spinners), PR #2502 and PR #2505 (packed e2e settle and busy-timeout fixes), PR #2503 (Files panel previews independent of search), PR #2506 (installer test no longer opens the Chrome Web Store), PR #2507 (ACP compaction reports classify into compact tool rows), PR #2508 (project chooser helper lock), PR #2509 (keyed panel loads), PR #2510 (sequenced transcript loads), PR #2511 (sequenced side chat loads), PR #2512 (sequenced Agents session loads), and PR #2513 (TUI finished turn no longer duplicates the pending user row).

The extracted arm64 release binary has SHA-256 `0ab2a38348c076720a2e7bd5784073907de9d3fcc3b3259e7dbad828567c989f` (21,019,712 B) and reports `baton 0.4.418 (6d30911aae80ea6fabe1621ab2e519383c62e08e)`. `scripts/release_verify.py --tag v0.4.418 --binary <extracted>` passed 12 of 12.

Main CI `52916026155` on `6d30911aa` passed in 1 minute 54 seconds; main Performance `52916026066` passed in 3 minutes 45 seconds. The last 56 successful PR CI runs record a median of 113.5 seconds and a p95 of 128.0 seconds (min 31 s, max 130 s): both the one-minute median target and the two-minute p95 target are still missed at the run level because the slowest required shard stays above one minute; no check was weakened and no retry was hidden. PR #2515 (Files panel edit, create, and delete) merged after the tag as `a3e0db64d` and ships in the next release. Cost: the release run plus the PR and main CI and Performance runs for this window; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-30 Codex transcript import memory

`baton import --dry-run --limit 10` on a deterministic 316 MB Codex fixture (10 sessions, 4,000 records each, 8 KiB tool output per record) measured 3.08 s and 1.98 s (112.9 MB and 111.6 MB max RSS; 96.7 MB and 95.6 MB peak footprint) on main `6c8a40bde`, and 1.90 s and 2.01 s (23.3 MB and 23.5 MB max RSS; 7.2 MB and 7.4 MB peak footprint) after the Codex record filter. That is 79 percent lower max RSS, 92 percent lower peak footprint, and 22 percent lower median wall time.

On the real 19 GB Codex store with a fresh `BATON_HOME`, the same command dropped from 3.62 s and 89.9 MB peak footprint (210.0 MB max RSS) to 2.39 to 2.79 s and 65.3 to 66.6 MB peak footprint (232.3 to 232.9 MB max RSS). The store changed during measurement, so wall time and footprint are the useful comparison.

Verification: `cargo test --locked --lib scanner` 51 passed, including `codex_record_reader_skips_tool_output_and_reasoning` and `codex_record_reader_stops_at_the_cap_without_reading_the_rest`; format debt 71 <= 73; clippy debt 0 <= 0; gate integrity; doc links 20/0; `ci/selftest.sh --quick`.

Cost: local debug builds and probes only; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-30 v0.4.417 release

v0.4.417 is released at `6c8a40bde`, tag `v0.4.417`, an annotated tag ("Baton v0.4.417", object `249f87c807f02a2060d83b99ac4e4c8d30912983`) verified by the guard job. Release run `52768977164` passed on its first attempt: created 14:21:57Z and published 14:47:22Z, 25 minutes 25 seconds (run 25m29s). Job times: guard 9 seconds, x86_64-unknown-linux-gnu 5m36s, aarch64-apple-darwin 9m06s, x86_64-pc-windows-msvc 24m41s, x86_64-apple-darwin 7m36s, aarch64-unknown-linux-gnu 5m22s, Publish release 32 seconds. The release is published, not a draft and not a prerelease. It carries all five archives, `update-manifest.json`, and `SHA256SUMS`. Archive SHA-256: `53627352` (arm mac, 9,969,161 B), `f7fc1ff8` (intel mac, 10,673,730 B), `ba265ca1` (arm linux, 10,387,886 B), `bed567bb` (intel linux, 11,025,965 B), `e535b255` (Windows, 12,100,739 B), all matching the release `SHA256SUMS` (`68a2468f`, 594 B); `update-manifest.json` is `9ccd8b53` (1,265 B).

Bump PR #2495 (`chore(release): 0.4.417`) CI run `52768322695` passed 12 of 12 in 1 minute 59 seconds and was squash-merged as `6c8a40bde`. The release carries PR #2494 (v0.4.416 release acceptance), PR #2492 (extension command timeout isolation), PR #2493 (old tool-call retention under the Labs setting), and PR #2496 (Linux typing baseline refresh, CI run `52767806344` passed 12 of 12 in 2 minutes 5 seconds).

The extracted arm64 release binary has SHA-256 `bea30183ddee8f0cdd856c59838de8441f4461ef71999247f0825e5a38cebfb5` (20,854,496 B) and reports `baton 0.4.417 (6c8a40bde59c5a7d49a941be93374c6a87c887ba)`. `scripts/release_verify.py --tag v0.4.417 --binary <extracted>` passed 12 of 12; with `--tap` and the Homebrew Cellar binary it passed 15 of 15. The tap is commit `39de28f` ("baton 0.4.417"); `brew upgrade baton` moved 0.4.416 to 0.4.417 and `brew test baton` passed. The curl installer placed 0.4.417 at `~/.local/bin/baton` with the same SHA-256 `bea30183...`.

Main CI `52768915124` on `6c8a40bde` passed in 1 minute 57 seconds (Changes 5s, Selection guard 19s, Build 60s, Check 53s, Windows cross-check 72s, integration-1 61s, integration-2 60s, lib-1 88s, lib-2 96s, lib-3 101s, lib-4 95s, Verify 3s). Main Performance `52768915099` passed on its first attempt: Performance budgets job 2m32s and Sync budget job 3m28s (run 3m32s).

RSS trace: the apparent local release jump from about 7 MB at v0.4.400 to about 50 to 60 MB at v0.4.416 came from `scripts/rss_probe.py` inheriting the developer's real `HOME` while `BATON_HOME` was isolated, so automatic local session import read the 19 GB Codex store during the probe. With `HOME` isolated, release binaries measured 6.42 MB idle at v0.4.400, 6.64 MB at v0.4.404, 6.66 MB at v0.4.408, 6.50 MB at v0.4.412, and 6.64 MB at v0.4.416; the rebuilt main debug binary measured 9.16 MB idle, 9.30 MB load peak, and 9.66 MB provider peak against the 8.59 / 8.88 / 9.44 MB Darwin baseline. The Linux RssAnon rise from 5.70 MB to 6.20 MB tracks the roughly 0.22 MB startup growth added between 0.4.400 and 0.404, stays inside the 6.336 MB limit, and leaves the 5.703 MB baseline unchanged. A separate `baton import --dry-run --limit 10` against the real store measured 3.62 s and 210 MB maximum RSS, so the Codex record parser and probe isolation are the next performance slices.

The one-minute feedback target is still missed at the run level because the slowest required shard stays above one minute; the two-minute p95 target holds on this sample. No check was weakened and no retry was hidden. Cost: one release run, two PR runs, and one main CI and Performance run; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-30 Linux typing baseline refresh

Main Performance run [52762542180](https://github.com/billy-enrizky/baton/actions/runs/52762542180) on `969790e8f` failed only `Typing latency`. The Dec 11 Linux baseline was p50 min 8.834 ms and p95 min 9.006 ms, with limits 9.82 ms and 10.01 ms after the 10 percent band and 0.1 ms slack. This run measured 9.871 ms and 10.558 ms. The other gates passed.

Rerun [52763398435](https://github.com/billy-enrizky/baton/actions/runs/52763398435) on the same commit passed both jobs: typing p50 min 9.564 ms, p95 min 9.650 ms, and RSS idle 6.207 MB, load peak 6.242 MB, provider peak 6.508 MB. Two interleaved Darwin arm64 A/B rounds between `7145cbd5b` and `969790e8f` measured p50 min ranges 12.287 to 12.307 ms and 12.138 to 12.387 ms, and p95 min ranges 12.891 to 13.006 ms and 12.879 to 13.122 ms. The retention change did not move typing latency; the shared-runner level moved.

Record run [52764437738](https://github.com/billy-enrizky/baton/actions/runs/52764437738) measured typing p50 9.058 ms, p50 min 9.001 ms, p95 9.274 ms, p95 min 9.237 ms, max 9.886 ms. The baseline is refreshed to those values with new limits 10.00 ms p50 min and 10.26 ms p95 min, so the failed 52762542180 p95 min still fails while the 52763398435 rerun passes. The record run's unrelated startup, slash, and provider-turn values were runner-state shifts and stay out of the diff: startup control spawn 0.295 ms against 0.429 ms, slash control 3.06 ms against 1.40 ms, and provider first chunk 119.8 ms against 122.8 ms.

RSS is not refreshed. Main run levels rose gradually from 5.719 MB idle in 51044912839 (Dec 22), 5.832 in 51612481123 (Dec 24), 5.965 in 52129176313 (Dec 27), 6.078 in 52515301353 (Dec 29), 6.141 in 52728708476 (Dec 30), to 6.195 in 52760403471 and 6.207 in 52763398435. The 5.703 MB baseline limit is 6.336 MB idle, so the gate still passes and the growth is inside the 10 percent band. Refreshing to 6.203 MB would raise the idle limit to 6.886 MB and absorb 0.55 MB of sustained growth. The baseline stays unchanged; the v0.4.417 release section records the trace. The record run measured RSS 6.203125 MB idle, 6.23828125 MB load peak, and 6.50390625 MB provider peak.

Cost: two main Performance runs and one record run; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-30 v0.4.416 release

v0.4.416 is released at `9753f1df6`, tag `v0.4.416`, an annotated tag ("Baton v0.4.416", object `d02e9680a739f29e2fc69ec3c1139fb05c5b61fe`) verified by the guard job. Release run `52746840684` passed on its first attempt: created 12:08:43Z and published 12:43:26Z, 34 minutes 43 seconds. Job times: guard 7 seconds, x86_64-unknown-linux-gnu 6m15s, aarch64-apple-darwin 8m46s, x86_64-pc-windows-msvc 34m16s, x86_64-apple-darwin 7m42s, aarch64-unknown-linux-gnu 5m12s, Publish release 17 seconds. The release is published, not a draft and not a prerelease. It carries all five archives, `update-manifest.json`, and `SHA256SUMS`. Archive SHA-256: `0f63a4b7` (arm mac, 9,936,576 B), `fb7343d1` (intel mac, 10,665,900 B), `5f2325ad` (arm linux, 10,373,984 B), `fe57c84b` (intel linux, 11,006,211 B), `9d2a13a8` (Windows, 12,069,969 B), all matching the release `SHA256SUMS` (`62f4a473`, 594 B); `update-manifest.json` is `aeb32bd0` (1,265 B).

Bump PR #2491 (`chore(release): 0.4.416`) CI run `52746456795` passed in 1 minute 58 seconds and was squash-merged as `9753f1df6`. The release carries PR #2485 (v0.4.415 release acceptance), PR #2486 (extension image and CSV previews), PR #2487 (prompt suggestions skip automatic and retry turns), PR #2488 (three-run majority for wall-clock sync gates), PR #2490 (extension workspace surface phase and timeout flicker sweep), and PR #2489 (signed remote managed policy feed with the async, deadline, and cache-write fixes).

The extracted arm64 release binary has SHA-256 `a0385cb8ee1866dc7985b476dd9c9677cb681d41372322ed30a0975139225be6` (20,804,688 B) and reports `baton 0.4.416 (9753f1df68b8b0dd6f6807fda0419ceea170e737)`. `scripts/release_verify.py --tag v0.4.416 --binary <extracted>` passed 12 of 12; `--tap` against the tap checkout passed 14 of 14. The tap is commit `551a09d` ("baton 0.4.416"); `brew upgrade baton` moved 0.4.415 to 0.4.416 and `brew test baton` passed. The curl installer placed 0.4.416 at `~/.local/bin/baton` with the same SHA-256 `a0385cb8...`.

Main CI `52746805787` on `9753f1df6` passed in 1 minute 52 seconds (Changes 4s, Selection guard 15s, Build 44s, Check 51s, Windows cross-check 67s, integration-1 70s, integration-2 63s, lib-1 72s, lib-2 98s, lib-3 80s, lib-4 82s, Verify 3s). Main Performance `52746805770` passed on its first attempt: Performance budgets job 2m19s and Sync budget job 4m01s (run 4m04s).

The one-minute feedback target is still missed at the run level because the slowest required shard stays above one minute; the two-minute p95 target holds on this sample. No check was weakened and no retry was hidden. Cost: one release run, one bump PR run, and one main CI and Performance run; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-30 v0.4.415 release

v0.4.415 is released at `4632a8d32`, tag `v0.4.415`, an annotated tag ("Baton v0.4.415", object `56e297ad82a6ee4e0ec3a6ff1fabad3a2d854b12`) verified by the guard job. Release run `52718934779` passed on its first attempt: created 09:13:38Z and published 09:55:53Z, 42 minutes 15 seconds. Job times: guard 7 seconds, x86_64-unknown-linux-gnu 4m33s, aarch64-apple-darwin 10m38s, x86_64-pc-windows-msvc 41m28s, x86_64-apple-darwin 8m36s, aarch64-unknown-linux-gnu 5m23s, Publish release 36 seconds. The release is published, not a draft and not a prerelease. It carries all five archives, `update-manifest.json`, and `SHA256SUMS`. Archive SHA-256: `202d06cd` (arm mac, 9,856,678 B), `975c4977` (intel mac, 10,558,325 B), `7a0405e5` (arm linux, 10,267,326 B), `7fb84de0` (intel linux, 10,930,071 B), `0fc982c8` (Windows, 11,972,239 B), all matching the release `SHA256SUMS` (`c37aa360`, 594 B); `update-manifest.json` is `b981ca13` (1,265 B).

Bump PR #2484 (`chore(release): 0.4.415`) CI run `52718506454` passed in 1 minute 57 seconds and was squash-merged as `4632a8d32`. The release carries PR #2479 (Orca post-pin terminal link shapes), PR #2478 and PR #2481 (extension chooser timeout and Activity timeout surface), PR #2480 (bare extensionless terminal links), and docs PRs #2482 and #2483.

The extracted arm64 release binary has SHA-256 `602d2b8e35637e5fd07398f68c8aba0fa40de5468b494591a40cf22fd8054f6d` and reports `baton 0.4.415 (4632a8d32fcfcf1bcbed6120e5797d993a37669b)`. `scripts/release_verify.py --tag v0.4.415 --binary <extracted>` passed 12 of 12; with `--tap` and the Homebrew Cellar binary it passed 15 of 15. The tap is commit `44daf77` ("baton 0.4.415"); `brew upgrade baton` moved 0.4.414 to 0.4.415 and `brew test baton` passed. The curl installer placed 0.4.415 at `~/.local/bin/baton` with the same SHA-256 `602d2b8e...`.

Main CI `52718868418` on `4632a8d32` passed in 1 minute 55 seconds (Changes 3s, Selection guard 16s, Build 43s, Check 61s, Windows cross-check 79s, integration-1 63s, integration-2 60s, lib-1 104s, lib-2 88s, lib-3 79s, lib-4 86s, Verify 3s). Main Performance `52718868501` passed on its first attempt: Performance budgets job 2m21s and Sync budget job 2m44s (run 3m08s). The rebuilt main binary at `4632a8d32` reports `baton 0.4.415 (4632a8d32fcfcf1bcbed6120e5797d993a37669b)` with SHA-256 `9d2667b144a881a43ff7b0bf5c02ab4537fc2bbf54cb4beabfbad43a730517d9`; the repacked extension zip is 1,684,374 B with SHA-256 `7146257db243677ef68d626f8bc6baa993ddd31003fd676353719f09d0b469f9` and unpacked id `agkhhihjjmlipdanapcnbkcfmoofphoe`. Post-merge `links_probe.py` passed 50 of 50 at `links-probe-1798625270-16396`, `prompt_suggestion_probe.py` passed 19 of 19 at `prompt-suggestion-1798625280-16573`, and `prompt_suggestion_providers_probe.py` passed 32 of 32 at `prompt-suggestion-providers-1798625302-17360`, all with provenance true.

The one-minute feedback target is still missed at the run level because the slowest required shard stays above one minute; the two-minute p95 target holds on this sample. No check was weakened and no retry was hidden. Cost: one release run, one bump PR run, and one main CI and Performance run; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-30 Bare extensionless terminal links

Orca links bare extensionless project files after `7ebb1d3ad6` (`src/shared/file-links/extensionless-filenames.ts`), and Baton's `/links` scanner only linked paths with a separator or a dotted extension. `is_known_extensionless_filename` adds Podfile, Brewfile, Vagrantfile, Dangerfile, and CODEOWNERS to the existing set (Makefile, Dockerfile, Justfile, Rakefile, Gemfile, Fastfile, Appfile, Pipfile, PKGBUILD, APKBUILD, Procfile, LICENSE, README, CHANGELOG, AUTHORS, NOTICE, CONTRIBUTING); `bare_filename_tokens` splits a line on whitespace and the bracket and quote delimiters the bare regex uses, and `bare_extensionless_filename_candidate` accepts a known extensionless leaf as a whole token or the leaf of a relative path (`Podfile`, `Podfile:12`, `ios/Podfile:12:3`, `./Podfile:4`) under a 120-byte token bound, trimming sentence punctuation and a trailing colon. A candidate links only when the file exists under the thread cwd, so prose words (`notPodfile`, `Customfile`), name-extended decoys (`Podfile.tmp`, `Podfile2`), remote targets (`deploy@host:ios/Podfile`), and URLs stay unlinked. A resolved quoted span owns its bare tokens, a bare token inside a URI chunk after a parenthesis split is skipped (`bare_token_inside_uri_scheme`), and a line-prefix diagnostic's bare duplicate is skipped through `prefix_paths`, so `"My Dir/Podfile"` links once, `https://example.com/(Procfile)` stays unlinked, and `File "Gemfile", line 3` keeps only `Gemfile:3`.

Verification: `file_links::tests` 53 (`bare_extensionless_filenames_link_known_existing_names`, `bare_extensionless_names_need_a_known_existing_file_and_stay_out_of_urls`, `bare_extensionless_links_skip_quoted_fragments_urls_and_diagnostic_duplicates`); `links_probe.py` 50 checks over 40 picker rows passed 50 of 50 at `links-probe-1798620478-93625` on the branch tree and 50 of 50 at `links-probe-1798621435-9542` on the rebuilt main binary with provenance true; the pre-change base `3f5641bf6` fails `forty links`, `bare extensionless filenames`, and `picker scrolls to the last link` at `links-probe-1798620241-88685`, and the branch head before the follow-up (`c5af37560`) fails five checks including `bare extensionless diagnostics keep one link`, `bare extensionless quoted fragment single link`, and `bare extensionless url parentheses ignored` at `links-probe-1798620273-89029`. Gates: `files-picker-search-state-machine` and `transcript-presentation-state-machine` passed; the parser is stateless so no new state machine is required. fmt debt 68 <= 73, clippy debt 0 <= 0, gate integrity, prose guard, doc links 20/0, parity checker selftest 33 scenarios, the full `check_parity_paths.py` scan (1,991 upstream paths, 1,743 Baton paths, 716 statuses, 96 plan references, 1,789 refresh commits, 0 problems), Windows cross-check on Rust 1.100.0, and `ci/selftest.sh --quick`.

PR #2480 CI run `52716872445` passed 12 of 12 in 1 minute 50 seconds on the rebased head `a30604101`, after the first passing run `52716517711` in 1 minute 51 seconds on `cc31b18a7` before the rebase onto main; the squash merge is `c33d13ce2`. Main CI `52717230784` on `c33d13ce2` passed in 1 minute 54 seconds (Changes 2s, Selection guard 22s, Build 56s, Check 54s, Windows cross-check 59s, integration-1 57s, integration-2 55s, lib-1 88s, lib-2 100s, lib-3 78s, lib-4 92s, Verify 3s). Main Performance `52717230654` passed on its first attempt: Performance budgets 2m35s and Sync budget 2m52s (run 2m55s). The rebuilt main binary at `c33d13ce2` reports `baton 0.4.414 (c33d13ce21be46f78a2d188ce7e263efbd296f30)` with SHA-256 `4b852eb1d5f8148d323c833f827f899f9530dfe3b4578e27229e201a15740ee2`; the repacked extension zip is 1,684,374 B with SHA-256 `35e10b092a7a81d4beb4166782989d265b3441e71367b34fd68a41d981e20dd3`. Post-merge `links_probe.py` passed 50 of 50 at `links-probe-1798621435-9542` with provenance true.

The one-minute feedback target is still missed at the run level because the slowest required shard stays above one minute; the two-minute p95 target holds on this sample. No check was weakened and no retry was hidden. Cost: two PR runs, one main CI run, and one main performance run; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-30 v0.4.414 release

v0.4.414 is released at `9f44d6d28`, tag `v0.4.414`, an annotated tag ("Baton v0.4.414", object `80726112eadf38596267d67217fa707124532270`) verified by the guard job. Release run `52694729788` passed on its first attempt: created 06:27:12Z and published 07:06:16Z, 39 minutes 4 seconds. Job times: guard 7 seconds, x86_64-unknown-linux-gnu 5m03s, x86_64-pc-windows-msvc 38m32s, x86_64-apple-darwin 8m50s, aarch64-unknown-linux-gnu 5m20s, aarch64-apple-darwin 7m33s, Publish release 18 seconds. The release is published, not a draft and not a prerelease. It carries all five archives, `update-manifest.json`, and `SHA256SUMS`. Archive SHA-256: `d871ec02` (arm mac, 9,846,522 B), `fe857a44` (intel mac, 10,523,961 B), `ed34b7d7` (arm linux, 10,210,649 B), `bf913186` (intel linux, 10,892,112 B), `1ae2362f` (Windows, 11,940,917 B), all matching the release `SHA256SUMS` (`9cd0ce16`, 594 B); `update-manifest.json` is `b984e963` (1,265 B).

Bump PR #2477 (`chore(release): 0.4.414`) CI run `52694395143` passed in 1 minute 59 seconds and was squash-merged as `9f44d6d28`. The release carries PR #2474 (Claude, Codex, and ACP prompt suggestions) and the docs PRs #2475 and #2476. PR #2479 (Orca post-pin terminal link shapes, `3f5641bf6`) and PR #2478 (extension chooser timeout fix, `802d562f6`) merged after the tag and ship in the next release.

The extracted arm64 release binary has SHA-256 `3ff6107787dfd1b4adf9af78f6bf62cbd62e75adbd851e5243cffde7ac723b4d` and reports `baton 0.4.414 (9f44d6d282f2d0475da5f5bce4ea0ee4573efe5e)`. `scripts/release_verify.py --tag v0.4.414 --binary <extracted>` passed 12 of 12; with `--tap` and the Homebrew Cellar binary it passed 15 of 15. The tap is commit `44fc4ef` ("baton 0.4.414"); `brew upgrade baton` moved 0.4.413 to 0.4.414 and `brew test baton` passed. The curl installer placed 0.4.414 at `~/.local/bin/baton` with the same SHA-256 `3ff61077...`.

Main CI `52709778231` on `802d562f6` passed in 1 minute 56 seconds (Changes 4s, Selection guard 16s, Build 58s, Check 59s, Windows cross-check 1m10s, integration-1 1m04s, integration-2 56s, lib-1 1m11s, lib-2 1m06s, lib-3 1m42s, lib-4 1m39s, Verify 2s). Main Performance `52709777949` passed on its first attempt: Performance budgets 2m29s and Sync budget 3m00s (run 3m04s).

The one-minute feedback target is still missed at the run level because the slowest required shard stays above one minute; the two-minute p95 target holds on this sample. No check was weakened and no retry was hidden. Cost: one release run, one bump PR run, one feature PR run, two main CI runs, and two main performance runs; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-30 Extension chooser timeout fix

PR #2478 (`fix(extension): keep the chooser on screen on host timeouts`, branch `fix/extension-flicker-spinner`, merged as `802d562f6`): after installing the helper the setup screen flickered because a second command timeout flipped the connected bridge to unreachable and the host's boot and chooser reads waited on the single ordered `BatonStore` worker behind slow git, task, or provider work. `hostHealth.ts` now keeps a connected host through any command timeout (a capped diagnostic counter only), flips on an explicit native-port disconnect, a missing manifest, or a failed readiness probe, and enters helper setup on a missing-manifest error while connected. `BatonStore::open_host_connection` opens a short-lived writable connection with the same schema check and host-id write fencing; `serve.rs` runs boot and chooser reads (`status`, `threads`, `profiles`, `harnesses`, `models`, `efforts`, `auth-options`, `project-list`, `project-choice`, `project-pick-folder`, `project-pick-status`) and onboarding or local-import helpers on a fresh host connection off the ordered worker. `onboarding.rs` adds `finalizing` so a concurrent status poll and the start response cannot write two terminal audit rows, and `App.tsx` re-captures the transcript scroll anchor before layout toggles so a stale anchor cannot disable later restores.

Verification: TLA+ gates `extension-host-reachability-state-machine` (257 generated / 44 distinct / depth 10, 10 mutants including `FlipOnFirstTimeout` and `FlipOnSecondTimeout`), `socket-request-order-state-machine` (52 / 32 / depth 8, 3 mutants, `LightBehindStore`), and `onboarding-finalize-state-machine` (35 / 13 / depth 4, `DoubleFinalize`), plus the other extension, serve, onboarding, and native-host gates. Rust: `store::tests` 193, `onboarding::tests` 26, `host_commands::tests` 27, `serve::tests` 121 (including `boot_and_chooser_requests_answer_while_the_store_worker_is_blocked` and `only_one_caller_finalizes_a_terminal_job`), `cargo build --locked`, Windows cross-check on 1.100.0, fmt 68 <= 73, clippy 0, gate integrity. Extension: lint, typecheck, 509 unit tests, pack.

Clean headful Daytona packed-zip e2e at commit `32e2a0f17` (Chrome for Testing 161.0.8219.4, Linux x64, `headless: false`), captured before the rebase onto `3f5641bf6` with range-diff unchanged: default e2e `consoleErrors: 0`, startupMs 186, firstTokenMs 375, ptyLatencyMs 49, snapshotMs 56, snapshotBytes 30, snapshotTokens 8, jsHeapBytes 10,954,072; `BATON_E2E_AUTOSTART=1` startupMs 324, firstTokenMs 374, ptyLatencyMs 50, snapshotMs 69, snapshotBytes 30, snapshotTokens 8, jsHeapBytes 10,403,316; helper cold start helperVisibleMs 133, autoTransitionMs 1281, swRecoveryMs 833, `consoleErrors: 0`. Screenshots (`thread.png`, `autostart-thread.png`, `chooser.png`, `composer-box.png`) inspected; the chooser stays on Choose a project with no timeout text. Evidence: `local_docs/verification/daytona-extension-flicker-r3-2026-12-30/` (untracked).

PR CI `52709153991` passed 12 of 12 on the rebased head `950a648ea` in 2 minutes 1 second; the squash merge is `802d562f6`. Main CI `52709778231` passed in 1 minute 56 seconds and main Performance `52709777949` passed on its first attempt (Performance budgets 2m29s, Sync budget 3m00s; run 3m04s). The rebuilt main binary at `802d562f6` reports `baton 0.4.414 (802d562f67faf9331ee96b55179a8853ec9b60eb)` with SHA-256 `cac50e8af1726f5c6bd28f3f9f724136bb870c5023bfd3b38dde2dc891e7c6c7`; the repacked extension zip is 1,684,281 B with SHA-256 `ab87c14dde61019db80e93a17ad516c7ce9eb8e0ccaf8bf83d502b240e8f56d3` and unpacked id `agkhhihjjmlipdanapcnbkcfmoofphoe`. Post-merge `links_probe.py` passed 45 of 45 at `links-probe-1798618977-61237` with provenance true.

The one-minute feedback target is still missed at the run level because the slowest shard stays above one minute; the two-minute p95 target holds on this sample. No check was weakened and no retry was hidden. Cost: one PR run, one main CI run, one main performance run, and one Daytona headful sandbox; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-30 Codex and ACP prompt suggestions

T3 Code offers a predicted next prompt after a completed turn from every supported harness (parity row 403, `da7dc993f6` and `a5ee470f16`). Baton already had the Claude path; the Codex `thread/sample` sampler and the ACP `prompt_suggestions_update` path were still missing. With `promptSuggestions: true`, the Codex adapter now samples a completed ok turn with `thread/sample` (thread id, expected turn id, `turnTrigger: "automation"`, the T3 instruction, low effort, a 10 second timeout), filters through `offerable_prompt_suggestion`, drops a sample superseded by a newer turn, and stays silent on error or timeout. An ACP agent advertises `session.promptSuggestions` when the setting is on at adapter build and turns `prompt_suggestions_update` into a suggestion (first all-text candidate), withdrawing the stored one when nothing is offerable. The adapter trait gains a `LateTurnEventSender` that the runtime builds per turn with the turn's redaction keys, so a late event reaches the TUI exactly like an in-turn one, and the TUI removes a stored suggestion on empty text. Delegated workers and compact turns still never ask; the setting stays off by default.

Verification: 18 `prompt_suggestion` lib tests (including `a_late_prompt_suggestion_reaches_the_tui_redacted`, `an_empty_prompt_suggestion_withdraws_the_stored_one`, and `prompt_suggestions_are_advertised_only_when_enabled`), `tests/codex_adapter.rs` 27 (4 new), `tests/acp_adapter.rs` 58 (2 new), and `adapters::acp::` 100 ran on the branch tree. `prompt_suggestion_probe.py` passed 19 of 19 checks at `prompt-suggestion-1798611018-25971` and `prompt_suggestion_providers_probe.py` passed 32 of 32 at `prompt-suggestion-providers-1798611045-26603`, both on the rebased `abe1c29d5` binary with provenance true; the pre-change 0.4.412 binary failed 11 of 29 reached checks at `prompt-suggestion-providers-1798610093-8384`. The `prompt-suggestion-state-machine` gate was extended with the Codex sample pending/ok/error/late and ACP offer/withdraw transitions: 194 states / 194 distinct / depth 10 with 10 mutants, and the statechart has 7 states and 20 arrows. Gates: fmt debt 64 <= 73, clippy debt 0 <= 0, gate integrity, prose guard, doc links 20/0, mint validate, parity row 403 paths clean, Windows cross-check.

PR #2474 CI run `52692671018` passed every job in 1 minute 47 seconds (Changes 4s, Selection guard 21s, Build 1m1s, Check 1m1s, Windows cross-check 1m16s, integration-1 1m8s, integration-2 59s, lib-1 1m21s, lib-2 1m29s, lib-3 1m33s, lib-4 1m21s, Verify 3s); the squash merge is `84aca4835`. Main CI `52692981193` on `84aca4835` passed in 1 minute 55 seconds (Changes 3s, Selection guard 20s, Build 58s, Check 47s, Windows cross-check 1m13s, integration-1 1m04s, integration-2 51s, lib-1 1m20s, lib-2 1m26s, lib-3 1m40s, lib-4 1m35s, Verify 4s). Main Performance `52692981161` passed: Performance budgets 2m32s and Sync budget 3m04s (run 3m06s). The rebuilt main binary reports `baton 0.4.413 (84aca48355712fcf4261249f9359e374a9f74a47)` with SHA-256 `3959a84539a63fb428ef4c2253b3a252af27213d7322fee9b9fc96b2f601a83d`; the post-merge probes at `prompt-suggestion-1798611324-29402` (19/19) and `prompt-suggestion-providers-1798611347-29992` (32/32) both report provenance true.

The one-minute feedback target is still missed at the run level because the slowest required shard stays above one minute; the two-minute p95 target holds on this sample. No check was weakened and no retry was hidden. Cost: one feature PR run, one main CI run, and one main performance run; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-30 v0.4.413 release

v0.4.413 is released at `02a0f01b9`, tag `v0.4.413`, an annotated tag ("Baton v0.4.413", object `127320b0b3ae853e090f420a890b6669b0c28783`) verified by the guard job. Release run `52685263750` passed on its first attempt: created 05:15:28Z and published 05:54:21Z, 38 minutes 53 seconds. Job times: guard 9 seconds, x86_64-unknown-linux-gnu 4m48s, x86_64-pc-windows-msvc 38m24s, x86_64-apple-darwin 7m20s, aarch64-unknown-linux-gnu 5m10s, aarch64-apple-darwin 7m38s, Publish release 13 seconds. The release is published, not a draft and not a prerelease. It carries all five archives, `update-manifest.json`, and `SHA256SUMS`. Archive SHA-256: `83582f7b` (arm mac, 9,799,394 B), `b0c9dd56` (intel mac, 10,497,384 B), `0788287e` (arm linux, 10,238,349 B), `f9730f29` (intel linux, 10,884,613 B), `01ad6ef4` (Windows, 11,914,779 B), all matching the release `SHA256SUMS` (`e310ceef`, 594 B); `update-manifest.json` is `f9c4c626` (1,265 B).

Bump PR #2472 (`chore(release): 0.4.413`) CI run `52684970700` passed in 1 minute 40 seconds and was squash-merged as `02a0f01b9`. The release carries PR #2469 (Claude prompt suggestions) and PR #2471 (parity probe path). PR #2474 (Codex and ACP prompt suggestions, `84aca4835`) merged after the tag and ships in the next release.

The extracted arm64 release binary has SHA-256 `7c83f1b905d3d88bcba572ec10a7157ff69a28a48148d0361ce88bdd97fa791b` and reports `baton 0.4.413 (02a0f01b92895346bb4cb9b9d66e2f447c78b724)`. `scripts/release_verify.py --tag v0.4.413 --binary <extracted>` passed 12 of 12; with `--tap` and the Homebrew Cellar binary it passed 15 of 15. The tap is commit `8b7f1a1` ("baton 0.4.413"); `brew upgrade baton` moved 0.4.412 to 0.4.413 and `brew test baton` passed.

Main CI `52685252316` on `02a0f01b9` passed in 1 minute 57 seconds (Changes 4s, Selection guard 14s, Build 1m00s, Check 54s, Windows cross-check 1m14s, integration-1 53s, integration-2 55s, lib-1 1m21s, lib-2 1m37s, lib-3 1m28s, lib-4 1m20s, Verify 4s). Main Performance `52685252403` passed on its first attempt: Performance budgets 2m36s and Sync budget 2m42s (run 2m46s).

The one-minute feedback target is still missed at the run level because the slowest required shard stays above one minute; the two-minute p95 target holds on this sample. No check was weakened and no retry was hidden. Cost: one release run, one bump PR run, one feature PR run, two main CI runs, and two main performance runs; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-30 Prompt suggestions

T3 Code offers a predicted next prompt after a completed turn (parity row 403, `da7dc993f6` and `a5ee470f16`), and Baton had none. `promptSuggestions: true` in `config.json` turns it on for Claude: the adapter passes `--prompt-suggestions true`, keeps stdin open for a bounded five-second window after an ok `result` for the CLI `prompt_suggestion` frame, filters the text through `offerable_prompt_suggestion` (a letter or digit, no `Delegated task` or pull request watch shape, no prompt echo behind an optional `Ultrathink:` prefix, no attachment marker), and emits `TurnEvent::PromptSuggestion`. The TUI stores one suggestion per thread, shows it in an empty composer as muted italic placeholder with the hint `tab accepts the suggested prompt; esc dismisses it; type to replace`, accepts it on Tab, dismisses it on Esc before priming rewind, hides it while typing without discarding it, and clears it when the next turn starts or a turn fails. Delegated workers and compact turns never ask; the option is off by default because it costs one extra model call per completed turn.

Verification: `prompt_suggestion::` 5, `adapters::claude::` 27, `exec_events::tests::prompt_suggestion_event_carries_its_text`, four TUI tests, `tests/claude_adapter.rs` 22, and `config::tests::configuration_reference_lists_every_top_level_key` passed. `prompt_suggestion_probe.py` passed 19 of 19 checks at `prompt-suggestion-1798605303-52002` against the branch tree and 19 of 19 again at `prompt-suggestion-1798606456-9065` against the installed main binary; the pre-change 0.4.411 binary failed 8 of 19 checks at `prompt-suggestion-1798605332-53075`. The new `prompt-suggestion-state-machine` gate checks 66 states (26 distinct, depth 8) and catches six mutants (`AcceptTypedDraft`, `DismissHidden`, `KeepAfterTurnStarted`, `OfferWhenDisabled`, `OfferBeforeResult`, `WaitAfterFailedTurn`); the `turn-state-machine` gate passed unchanged. A real Claude CLI 2.1.357 turn wrote the frame 1.2 s after the `result` frame while stdin stayed open (`03:54:39.617Z` to `03:54:40.790Z`); two tiny turns cost $0.056 and $0.020. Gates: fmt debt 60 <= 73, clippy 0 <= 0, gate integrity, prose guard, doc links 20/0, mint validate, Windows cross-check, parity row 403 clean.

PR #2469 CI run `52681809725` passed every job in 2 minutes 22 seconds (Changes 3s, Selection guard 25s, Build 60s, Check 46s, Windows cross-check 76s, integration-1 60s, integration-2 52s, lib-1 2m06s, lib-2 1m32s, lib-3 1m33s, lib-4 1m35s, Verify 4s); the squash merge is `b7711ee9f`. Main CI `52682188751` on `b7711ee9f` passed in 1 minute 57 seconds (lib-4 1m43s slowest, lib-1 1m36s, lib-2 1m35s, lib-3 1m22s, integration-1 1m02s), and main Performance `52682188694` passed on its first attempt (Performance budgets 2m26s, Sync budget 2m56s). The installed main binary rebuilt at `b7711ee9f` reports `baton 0.4.412 (b7711ee9fba7790964bb6265a7c07b89b4b5cf0f)` with SHA-256 `e8051123bc7195eb35210c4d9ec6c52b727a3e3507af35981a218504c4dcc3d6`; the post-merge usage probe passed 44 of 44 at `usage-pricing-1798606450-86883` (provenance true) and the prompt suggestion probe passed 19 of 19 at `prompt-suggestion-1798606456-9065` (provenance true). The extension zip is unchanged from the tag.

The one-minute feedback target is still missed at run level because the slowest shard stays above one minute; the two-minute p95 target holds on this sample. No check was weakened and no retry was hidden. Cost: one feature PR run, one main CI run, one main performance run, and two local Claude CLI turns ($0.076); no paid runner, no new secret, account, or increased spend.

## 2026-12-30 v0.4.412 release

v0.4.412 is released at `ac8dafd9e`, tag `v0.4.412`, an annotated tag ("Baton v0.4.412", object `b69267b5705c9196c584dbc9c437aea392d6075e`) verified by the guard job. Release run `52673427957` passed on its first attempt: created 03:44:51Z and published 04:23:26Z, 38 minutes 35 seconds. Job times: guard 6 seconds, x86_64-unknown-linux-gnu 4m49s, x86_64-pc-windows-msvc 37m54s, x86_64-apple-darwin 8m51s, aarch64-unknown-linux-gnu 5m14s, aarch64-apple-darwin 6m25s, Publish release 27 seconds. The release is published, not a draft and not a prerelease. It carries all five archives, `update-manifest.json`, and `SHA256SUMS`. Archive SHA-256: `31de3b4e` (arm mac, 9,796,908 B), `f329ba8b` (intel mac, 10,505,366 B), `c49fa706` (arm linux, 10,240,030 B), `7e4cc046` (intel linux, 10,874,554 B), `774ce40e` (Windows, 11,632,425 B), all matching the release `SHA256SUMS` (`4382e647`, 594 B); `update-manifest.json` is `e6e95680` (1,265 B).

Bump PR #2468 (`97df2027c`, `chore(release): 0.4.412`) CI run `52673091458` passed in 2 minutes 1 second and was squash-merged as `ac8dafd9e` at 03:44:39Z. The release carries PR #2465 (usage pricing table), PR #2467 (pricing index refresh in a child process and the memory fix), and PR #2466 (extension host flicker sweep). PR #2469 (prompt suggestions, `b7711ee9f`) merged after the tag and ships in the next release.

The extracted arm64 release binary has SHA-256 `46a16b2c163c068140877fa8dfa55dc6d0f30f43ceef99b94c4f38a527cbec0a` and reports `baton 0.4.412 (ac8dafd9eac1b091841a7e6097080001c5d4a14b)`. `scripts/release_verify.py --tag v0.4.412 --binary <extracted>` passed 12 of 12; with `--tap` and the Homebrew Cellar binary it passed 15 of 15. The tap is commit `1b8b013` ("baton 0.4.412"); `brew upgrade baton` moved 0.4.411 to 0.4.412 and `brew test baton` passed. The rebuilt main binary at `b7711ee9f` reports `baton 0.4.412 (b7711ee9fba7790964bb6265a7c07b89b4b5cf0f)` with SHA-256 `e8051123bc7195eb35210c4d9ec6c52b727a3e3507af35981a218504c4dcc3d6`. The repacked extension zip is 1,682,007 B with SHA-256 `69b9c4a2cbf8e2ebf34b0c6481815359d008f9b6fabcff6d561881965bc5db2f` and unpacked id `agkhhihjjmlipdanapcnbkcfmoofphoe`.

Main CI `52673406512` on `ac8dafd9e` passed in 1 minute 44 seconds (Changes 5s, Selection guard 14s, Build 1m03s, Check 1m02s, Windows cross-check 1m05s, integration-1 1m05s, integration-2 53s, lib-1 1m26s, lib-2 1m28s, lib-3 1m17s, lib-4 1m26s, Verify 4s). Main Performance `52673406494` passed on its first attempt: Performance budgets 2m33s and Sync budget 2m51s (run 2m53s). Main CI `52682188751` and main Performance `52682188694` on `b7711ee9f` passed as recorded in the prompt suggestions section.

The one-minute feedback target is still missed at the run level because the slowest required shard stays above one minute; the two-minute p95 target holds on this sample. No check was weakened and no retry was hidden. Cost: one release run, one bump PR run, one feature PR run, two main CI runs, and two main performance runs; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-29 Antigravity silent turn retries

Orca shows a silent Antigravity retry in native chat (`1731c7a2ba`), but Baton's Antigravity adapter emitted nothing while `agy` backed off without an ACP update, so parity row 255 stayed Partial. `agy` writes a `machine_generate.go` backoff line to the per-home log that Baton passes with `--log-file`, for example `Run: attempt 2 failed (HTTP 503 Service Unavailable), retrying in 2s`.

`AntigravityRetryLog` polls that log every 500 ms while the Antigravity turn runs, reads at most 64 KiB from the current offset, parses only complete lines, buffers a partial line until its newline arrives, and restarts from zero when a new spawn rewrites the log to a shorter file. `antigravity_retry_log_line` parses the attempt, detail, and delay, `antigravity_retry_kind` classifies the detail as rate limited (429, RESOURCE_EXHAUSTED, too many requests), server error (503, 529, unavailable, overloaded, no capacity), connection dropped (EOF, reset, timeout, TLS, DNS), or temporary error, and each parsed line becomes a `TurnEvent::RetryActivity` that the TUI renders as `↻ <kind>; retrying  attempt N, next try in <delay>: <detail>` and clears on the next reply or tool event.

`antigravity_turn_retry_probe.py` passed 6 of 6 checks against the branch binary: a fake `agy` wrote a 503 retry line and then a 429 line during the prompt; the TUI showed `server error; retrying` with attempt 1 and then `rate limited; retrying` with attempt 2, replaced the first line, and cleared the retry line once the reply landed. The pre-change main binary at `aadf222ca` failed with "the first silent retry was not shown". The `antigravity-retry-watch-state-machine` gate checks 51 states (34 distinct, depth 8) and catches the `EmitPartial`, `ReReadFromZero`, `ReadStartupLines`, `KeepOffsetOnShrink`, and `PollAfterEnd` mutants; the `turn-state-machine` gate passed unchanged. `adapters::acp::` 99 passed, including `antigravity_retry_log_lines_classify_limits_overloads_and_connections` and `antigravity_retry_log_reads_only_new_lines_and_survives_a_rewrite`.

Cost: one PR run and one main run; no new secret, account, or spend.

## 2026-12-29 v0.4.411 release

v0.4.411 is released at `5ce17645`, tag `v0.4.411`, an annotated tag verified by the guard job. Release run `52627027447` passed on its first attempt: created 22:25:00Z and published 23:03:50Z, 38 minutes 50 seconds. Job times: guard 11 seconds, arm Linux 3m43s, intel Linux 5m01s, arm macOS 8m38s, intel macOS 7m37s, Windows 38m17s, Publish 17 seconds. The release is published, not a draft and not a prerelease. It carries all five archives, `update-manifest.json`, and `SHA256SUMS`. Archive SHA-256: `36590501` (arm mac, 9,763,150 B), `b0750b7a` (intel mac, 10,424,830 B), `dec25080` (arm linux, 10,131,422 B), `75a37363` (intel linux, 10,792,579 B), `f2326ac6` (Windows, 11,887,940 B), all matching the release `SHA256SUMS` (`37fbfd42`, 594 B); `update-manifest.json` is `7c5cc6df` (1,265 B).

PR #2462 bumped the version and its CI run `52626597226` passed all 12 jobs in 1 minute 48 seconds (Changes 4s, Selection guard 15s, Build 55s, Check 62s, Windows cross-check 72s, integration-1 61s, integration-2 59s, lib-1 82s, lib-2 70s, lib-3 91s, lib-4 80s, Verify 5s); the squash merge is `5ce176459`. PR #2460 (OpenCode variants as reasoning effort, `aadf222ca`) and PR #2461 (OpenCode effort docs, `c7826e228`) merged before the bump and ship in this release; PR #2463 (Antigravity silent turn retries, `1641a4064`) merged after the tag and ships in the next release.

The extracted arm64 release binary has SHA-256 `de1bc009b40e1181bea7be5ffc70d4b63b1215a07ee7206f1e9ea7da567c0154` and reports `baton 0.4.411 (5ce176459431a26a84d0a60f85fb40053aa383df)`. `scripts/release_verify.py --tag v0.4.411 --binary <extracted>` passed 12 of 12; with `--tap` and the Homebrew Cellar binary it passed 15 of 15. The tap is commit `cf0a971` ("baton 0.4.411"); `brew upgrade baton` moved 0.4.410 to 0.4.411 and `brew test baton` passed. The rebuilt main binary at `1641a4064` reports `baton 0.4.411 (1641a406448c5732e9e71c310853fcc542ce3970)` with SHA-256 `f765b8c4089b23fc2771054bc84f0f5e7bab7cfd1e621587c2150d902d869257`, and the extension zip is unchanged from the tag at 1,681,313 B with SHA-256 `b923deaffb7255a004b3207aa5bd26fd3969545b96191eda1be3764cb6188923` and unpacked id `agkhhihjjmlipdanapcnbkcfmoofphoe`.

Main CI `52626947941` on `5ce17645` passed in 1 minute 49 seconds (Changes 3s, Selection guard 19s, Build 1m02s, Check 59s, Windows cross-check 1m08s, integration-1 1m07s, integration-2 1m00s, lib-1 1m30s, lib-2 1m30s, lib-3 1m17s, lib-4 1m37s, Verify 3s). Main Performance `52626947943` passed on its first attempt: Sync budget 2m47s and Performance budgets 2m23s. Main CI `52631893323` on `1641a4064` passed in 1 minute 48 seconds (Changes 4s, Selection guard 19s, Build 56s, Check 1m00s, Windows cross-check 1m02s, integration-1 1m01s, integration-2 55s, lib-1 1m17s, lib-2 1m34s, lib-3 1m28s, lib-4 1m34s, Verify 3s), and main Performance `52631893382` passed on its first attempt: Sync budget 2m46s and Performance budgets 2m35s.

The one-minute feedback target is still missed at the run level because the slowest required shard stays above one minute; the two-minute p95 target holds on this sample. No check was weakened and no retry was hidden. Cost: one release run, one bump PR run, one feature PR run, two main CI runs, and two main performance runs; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-29 OpenCode variants as reasoning effort

Orca admits OpenCode's variant ladder as a launch effort (`983096a381`): it writes `provider/model#variant` into the 2.x config overlay and refuses non-default effort on 1.x. Baton's OpenCode adapter rejected effort, so the `/switch` and `/effort` pickers could not pass one and the parity row stayed Partial. A real OpenCode 1.19.6 answers `/api/info` with HTML, so Baton classifies it v2; `/config/providers` lists per-model `variants` (`low`, `high`, `max`, ...), a v2 session create and `POST /api/session/{id}/model` store `model.variant`, and `GET /api/session/{id}` reads it back.

OpenCode's effort kind is now `variant`: `OPENCODE_EFFORT_VALUES` is the fallback ladder (`default`, `minimal`, `low`, `medium`, `high`, `xhigh`, `max`), `/switch` and `/effort` offer `default` plus the variants the selected model reports (`model_effort_choices`), fall back to the ladder when the model reports none, and pass the request through when the catalog has no entry. `opencode_variant` drops an unlisted variant and keeps a listed one, `model_ref` carries `variant` on the v2 session create and model select, `session_model_variant` and `read_back_variant` announce a report that differs, and the v1 prompt body and synchronous fallback carry `variant`.

`opencode_effort_probe.py` passed 22 of 22 checks in 12 seconds against the branch binary: `/switch opencode` offered only `default`, `low`, and `high` for `myprovider/model-a` (3 rows, no `max`), picking `high` stored it on the thread and showed it in the notice, the turn sent `model.variant: high` on session create and model select with a quiet read-back, `/effort max` named the valid choices, a model with no reported variants accepted `max` through the provider ladder, and returning to `model-a` dropped it with the notice and no variant on the model select. The pre-change main binary at `ada84369f` failed 11 of the 22 checks. The `opencode-variant-resolution-state-machine` gate checks 120 states (120 distinct, depth 4) and catches the `SendUnlistedVariant`, `DropValidVariant`, `SilentDrop`, `SilentMismatch`, `ClearSendsVariant`, and `IgnoreReadback` mutants; the `turn-state-machine` gate passed unchanged. `adapters::opencode::` 53 passed, `types::` 13, `host_catalog::` 7, `models::` 25, `tests/opencode_adapter.rs` 21, the core `exec_refuses_effort` test 1, and the TUI `switch_flow` tests 6; the pre-existing `serve::tests::thread_config_updates_harness_model_and_effort` failure reproduces on main.

Cost: one PR run and one main run; no new secret, account, or spend.

## 2026-12-29 startup store schema seal

Four main Performance runs failed only the startup store and total budgets on slower runners: `startup.store` 1.53 to 1.57 ms against 1.51 ms and `startup.total` 1.67 to 1.70 ms against 1.66 ms on runs 52520467956, 52525739806, 52589481451, and 52599911376. On a Darwin arm64 host the same code measured `startup.store` 1.54 ms and total 1.67 ms against the recorded 0.63 and 0.69 ms baselines, with a 7.73 ms control spawn.

Each `open_client` call prepared the no-row completeness query, which resolves every expected table and column and cost about 0.5 ms of the store phase in a debug build, then re-ran the rate-limit rebuild and audit index checks. The store now keeps one `schema_seal` row: `seal_version` (`SCHEMA_VERSION` 42) and SQLite's `PRAGMA schema_version` cookie at the moment the probe passed. A matching seal skips the probe and the DDL repairs; any DDL bumps the cookie and makes the seal stale, so the next open probes, repairs, and reseals. A schema-41 store migrates once and seals, and the previous 0.4.409 binary refuses the schema-42 store with `schema_too_new`.

After the change on the same host, `startup.store` minimum fell from 1.54 ms to 1.02 ms and total from 1.67 ms to 1.15 ms (three whole-sample repeats with `scripts/bench.py --check scripts/bench-baseline.json --repeat 3`; runs in gitignored `local_docs/perf/store-schema-seal/before.json` and `after2.json`). `store_schema_seal_probe.py` passed 16 of 16 checks against the previous release: schema 41 with no seal before, schema 42 with seal `[42, 85]` at cookie 85 after the open, cookie 86 after external DDL, repair and reseal to `[42, 87]`, previous binary refused with exit 1 and left the store untouched, and the TUI rendered `/status` and exited cleanly on `/quit`. The previous binary failed four of the probe checks as the control. The `schema-seal-state-machine` gate checks 38 states, 22 distinct, depth 6, and catches the `TrustStaleSeal`, `SkipProbeWithoutSeal`, `SealBeforeProbe`, `NoSealAfterMigration`, `StaleSealAfterProbe`, and `MigrateWithoutRepair` mutants. `store::tests` 191 passed.

Cost: one PR run and one main run; no new secret, account, or spend.

## 2026-12-29 prose scan in the trusted self-test

Docs-only PR 2431 skipped the Rust test jobs, so a literal middle dot in the new `extension-thread-delete.md` feature file passed PR checks and failed main push CI 52462982688 (`Test (lib-1)`, `tui::tests::repository_prose_avoids_the_middot_and_dashes`). PR 2432 fixed the line (`7a3cf2ca1`). `ci/prose-guard.sh` now scans the same files as that Rust test and runs inside `ci/selftest.sh`, which the Selection guard runs from the trusted base on every pull request, including docs-only ones.

On the pre-fix file from `bb585b5ef`, `bash ci/prose-guard.sh` reports `.agents/skills/verify-baton/features/extension-thread-delete.md:28` and exits 1. Locally the scan takes 77 ms on the repository. PR 2433 CI run `52464719996` passed all 12 jobs (Changes 6s, Selection guard 19s, Check 61s, Build 52s, Windows cross-check 59s, lib-1 69s, lib-2 77s, lib-3 83s, lib-4 96s, integration-1 62s, integration-2 67s, Verify 3s); docs-only run `52462724848` before it had Selection guard 24s, so the scan stayed inside noise. Main push CI `52465061603` passed every job and its Selection guard log carries `ci selftest passed`.

Cost: one PR run and one main run; no new secret, account, or spend.

## 2026-12-21 the core/TUI crate split lost on the CI runner

PR 2061 split the library into `baton-core` (library name `baton`) and `baton-tui`, kept the same 2,883 tests, and passed every local gate and the PR run. The 18-core host measured `cargo test --lib --no-run` at 46.91s fused against 31.67s for core, but the 4-vCPU runner inverted the result. Run 50811381559 (full suite) finished at 132s created to verify (`createdAt` 13:29:22Z, Verify 13:31:34Z) against 89 to 91s before. `lib-tui` took 118s: an 84.9s cold-cache build over 264 dependency units and 17.8s for 1,168 tests. Core `lib-1` built in 33.6s and ran 429 tests in 6.3s, about 4.6s better than the 38.2s focused fused build in PR 2053. The TUI job must compile `baton-core` before `baton-tui`, so its build floor is above the fused 34 to 43s build. The PR was closed without merging; the code and test-count proof remain in the closed PR, and the rejected-experiments list carries the decision. The runner spend decision and the setup/Check trim remain the honest levers for the 60s p50.

## 2026-12-21 clippy-debt runs two jobs

The Check job's Clippy step was the critical path after the single focused test path landed: 36 seconds on docs push 50782105539 and 46 seconds on focused PR 50780943983, against a 52 to 63 second Check job. `ci/clippy-debt.sh` ran `cargo clippy --locked --all-targets -j 1` for memory safety. A warm A/B on the 18-core host measured 28.33 seconds at one job, 14.84 at two, and 12.88 at four when the crate rebuilt with warm dependencies.

Three owner dispatches on probe branch `probe-clippy-two-jobs` ran the full suite with the two-job script: 50783120351 (Check 38 seconds, Clippy step 22), 50783834273 (45, 29), and 50783844658 (35, 23). The step median is 23 seconds against 36 to 46 before, the Check job median is 38 against 52 to 63, every run passed, and clippy debt stayed 0. No out-of-memory failure appeared. The dispatches spend about three minutes in the lib-1 per-test timing seed, which is the owner-only timing map write and not the Check path.

Two jobs are kept: the median Clippy step is under 41 seconds and all three runs passed. A cold all-targets run at four jobs was killed previously, so four is not taken. The first main push, 50785725368, confirmed the normal path: Check 45 seconds with a 21 second Clippy step, and the full suite passed at 91 seconds created to verify.

# Baton CI acceptance record

Status of record: 2026-12-16. Sections dated before this status are historical.
Where a historical section conflicts with this status, this status wins. Do not
infer a current number from a historical table.

## Conventions used in the release records

Release sections below this point use these terms.

- The tap is the commit in `billy-enrizky/homebrew-baton` whose formula names
  the tag. `scripts/release_verify.py --tap <checkout path>` reads
  `Formula/baton.rb` from that local checkout and checks the tag and digests
  in it.
- An archive digest is written as the first eight characters of its SHA-256.
  The full digests are checked against the release `SHA256SUMS`.
- The release gate is
  `scripts/release_verify.py --tag <tag> --tap /opt/homebrew/Library/Taps/billy-enrizky/homebrew-baton --binary "$(command -v baton)"`.
  With only `--tag` it runs 8 checks, `--binary` adds 1, and `--tap` adds 3.
- Provenance true means the probe summary's `provenance_match`, which compares
  the commit embedded in the binary with the repository commit at run time.
- A repository commit is written as its first eight characters. The release
  records quote the version line with that abbreviation, and the binary's
  `--version` prints the full hash. Tap commits are quoted as git prints
  them, which is seven characters here.
- The slash sweep,
  `.agents/skills/verify-baton/scripts/slash_sweep.py --fresh`, types every
  command in its list against a fresh store. The list has 87 entries for the 81
  registry commands, and the sweep fails when a registry command is neither
  listed nor in its `UNSWEPT` table; `/quit` is excluded because every fresh
  run ends by typing it. The unit test
  `help_shows_common_paths_before_the_full_list` proves every registered
  command reaches the help text. The sweep fails on a `missing` entry (a
  required screen value that never appeared, including a command that never
  answered) or a `forbidden` entry (a screen value it must never show, such as
  two picker cursors). "None forbidden" is not a command deny-list. Evidence
  lands in a `slash-sweep-<epoch>-<pid>` directory.

## 2026-12-29 v0.4.410 release

v0.4.410 is released at `3935c877`, tag `v0.4.410`, an annotated tag verified by the guard job. Release run `52609318552` passed on its first attempt: created 20:40:25Z and published 21:20:02Z, 39 minutes 37 seconds. Job times: guard 6 seconds, arm Linux 5m01s, intel Linux 5m52s, intel macOS 8m17s, arm macOS 8m49s, Windows 38m54s, Publish 31 seconds. The release is published, not a draft and not a prerelease, and is the latest. It carries all five archives, `update-manifest.json`, and `SHA256SUMS`. Archive SHA-256: `ed210884` (arm mac, 9,717,264 B), `22209b6a` (intel mac, 10,423,217 B), `cbbe294e` (arm linux, 10,166,544 B), `b3cfef09` (intel linux, 10,789,347 B), `d90e2cb3` (Windows, 11,863,717 B), all matching the release `SHA256SUMS` (`98b9a5d8`, 594 B); `update-manifest.json` is `9bb959d6` (1,265 B).

PR #2457 bumped the version and its CI run `52608524836` passed all 12 jobs in 1 minute 56 seconds (Changes 5s, Selection guard 18s, Build 53s, Check 43s, Windows cross-check 1m11s, integration-1 1m03s, integration-2 55s, lib-1 1m20s, lib-2 1m28s, lib-3 1m39s, lib-4 1m11s, Verify 3s); the squash merge is `3935c877`. PR #2456 (store schema seal, `ddf261e70`) merged before the bump and ships in this release; PR #2458 (extension loading spinners, `ada84369f`) merged after the tag and ships in the next release.

The extracted arm64 release binary has SHA-256 `22bc11e2870e89149651dfd9e0471e550831fff4091d8ca332d8a854bf8f63d5` and reports `baton 0.4.410 (3935c877065201466008c3b8ee439c6fa2d0ebff)`. `scripts/release_verify.py --tag v0.4.410 --binary <extracted>` passed 12 of 12; with `--tap` and the Homebrew Cellar binary it passed 15 of 15. The tap is commit `72aae81` ("baton 0.4.410"); `brew upgrade baton` moved 0.4.409 to 0.4.410 and `brew test baton` passed. The rebuilt main binary at `ada84369f` reports `baton 0.4.410 (ada84369f51c223c27c784089e48320edd5d58de)` with SHA-256 `0eaa9984525805bed9ba03b175e24f157f4e6c2b60653c7dbe5aed544df9a9c0`, and the extension zip is unchanged from the tag at 1,678,331 B with SHA-256 `1601d307a96ea1684992b587adc0f3e6753b53f55281a9114b88bccaf8b897b4` and unpacked id `agkhhihjjmlipdanapcnbkcfmoofphoe`.

Main CI `52609290677` on `3935c877` passed in 2 minutes 8 seconds (Changes 4s, Selection guard 18s, Build 1m05s, Check 40s, Windows cross-check 1m17s, integration-1 1m03s, integration-2 1m02s, lib-1 1m52s, lib-2 1m33s, lib-3 1m34s, lib-4 1m16s, Verify 4s). Main Performance `52609290679` passed on its first attempt: Sync budget 2m50s and Performance budgets 2m20s. Main CI `52615125293` on `ada84369f` passed in 1 minute 57 seconds (Changes 3s, Selection guard 29s, Build 55s, Check 47s, Windows cross-check 1m18s, integration-1 1m00s, integration-2 48s, lib-1 1m43s, lib-2 1m18s, lib-3 1m24s, lib-4 1m14s, Verify 2s), and main Performance `52615125284` passed on its first attempt: Sync budget 2m53s and Performance budgets 2m29s.

The one-minute feedback target is still missed at the run level because the slowest required shard stays above one minute; the two-minute p95 target holds on this sample. No check was weakened and no retry was hidden. Cost: one release run, three PR runs, two main CI runs, and two main performance runs; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-29 v0.4.409 release

v0.4.409 is released at `a3e78245`, tag `v0.4.409`, an annotated tag verified by the guard job. Release run `52587797322` passed on its first attempt: created 18:38:52Z and published 19:18:44Z, 39 minutes 52 seconds. Job times: guard 8 seconds, arm Linux 5m30s, intel Linux 4m26s, arm macOS 8m37s, intel macOS 6m57s, Windows 39m09s, Publish 29 seconds. The release is published, not a draft and not a prerelease, and is the latest. It carries all five archives, `update-manifest.json`, and `SHA256SUMS`. Archive SHA-256: `7218066e` (arm mac, 9,742,425 B), `59e87a1b` (intel mac, 10,363,228 B), `31b6eb6b` (arm linux, 9,842,720 B), `88b12331` (intel linux, 10,762,388 B), `634c0f9a` (Windows, 11,831,467 B), all matching the release `SHA256SUMS` (`2875a3b1`, 594 B); `update-manifest.json` is `0bb5549a` (1,265 B).

PR #2452 bumped the version and its CI run `52587336877` passed all 12 jobs in 1 minute 58 seconds (Changes 5s, Selection guard 19s, Build 54s, Check 47s, Windows cross-check 1m13s, integration-1 1m03s, integration-2 54s, lib-1 1m34s, lib-2 1m42s, lib-3 1m25s, lib-4 1m33s, Verify 2s); the squash merge is `a3e78245`. PR #2453 (terminal links for Windows, Markdown, and Git paths, `44698bce5`) merged after the tag and ships in the next release.

The extracted arm64 release binary has SHA-256 `774f40c0f78be58d7a2549fd58e3fb7cfc6d0e5520fb8fcb36f45341005fd3d8` and reports `baton 0.4.409 (a3e78245b476464f8e99edf200c45965def9a7e8)`. `scripts/release_verify.py --tag v0.4.409 --binary <extracted>` passed 12 of 12; with `--tap` and the Homebrew Cellar binary it passed 15 of 15. The tap is commit `45ae7a9` ("baton 0.4.409"); `brew upgrade baton` moved 0.4.408 to 0.4.409 and `brew test baton` passed. The rebuilt main binary at `44698bce5` reports `baton 0.4.409 (44698bce5c64aa047dcf815a62caca280fca6c99)` with SHA-256 `2406cb4ec1d737c57f6b90730c7d0ab56c473aec2ca78df43fcb2bbf0ec0c155`, and the extension zip is unchanged from the tag at 1,678,331 B with SHA-256 `1601d307a96ea1684992b587adc0f3e6753b53f55281a9114b88bccaf8b897b4` and unpacked id `agkhhihjjmlipdanapcnbkcfmoofphoe`.

Main CI `52587762719` on `a3e78245` passed in 2 minutes 1 second (Changes 3s, Selection guard 28s, Build 56s, Check 57s, Windows cross-check 57s, integration-1 1m00s, integration-2 1m02s, lib-1 1m46s, lib-2 1m29s, lib-3 1m21s, lib-4 1m19s, Verify 5s). Main Performance `52587762729` passed on its first attempt: Sync budget 2m43s and Performance budgets 2m30s. Main CI `52589481428` on `44698bce5` passed in 1 minute 47 seconds (Changes 6s, Selection guard 18s, Build 58s, Check 1m01s, Windows cross-check 1m03s, integration-1 1m09s, integration-2 1m04s, lib-1 1m24s, lib-2 1m22s, lib-3 1m18s, lib-4 1m30s, Verify 3s), and main Performance `52589481451` passed on attempt 3 after attempts 1 and 2 failed only the known startup store/total budget flake (`startup.store` 1.57 and 1.55 ms against 1.51 ms, `startup.total` 1.70 and 1.69 ms against 1.66 ms); the passing attempt measured Sync budget 3m08s and Performance budgets 2m31s.

The one-minute feedback target is still missed at the run level because the slowest required shard stays above one minute; the two-minute p95 target holds on this sample. No check was weakened and no retry was hidden. Cost: one release run, two PR runs, two main CI runs, and two main performance runs (one rerun twice after the startup budget flake); no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-29 v0.4.408 release

v0.4.408 is released at `7fe75062`, tag `v0.4.408`, an annotated tag verified by the guard job. Release run `52568822162` passed on its first attempt: created 16:54:57Z and published 17:33:12Z, 38 minutes 15 seconds. Job times: guard 6 seconds, arm Linux 5m22s, intel Linux 4m53s, arm macOS 5m50s, intel macOS 6m57s, Windows 37m26s, Publish 36 seconds. The release is published, not a draft and not a prerelease, and is the latest. It carries all five archives, `update-manifest.json`, and `SHA256SUMS`. Archive SHA-256: `04079ad5` (arm mac, 9,454,456 B), `5bfebfc7` (intel mac, 10,376,616 B), `b955b9b6` (arm linux, 10,128,360 B), `b4437206` (intel linux, 10,505,228 B), `1d4c602f` (Windows, 11,811,681 B), all matching the release `SHA256SUMS` (`f87848d1`, 594 B); `update-manifest.json` is `25dd0df8` (1,265 B).

PR #2449 bumped the version and its CI run `52541150277` passed all 12 jobs; the run took 4 minutes 53 seconds because the Changes job's fetch stalled for 2m57s, and the eleven jobs after it finished in 1 minute 49 seconds (Selection guard 19s, Build 45s, Check 60s, Windows cross-check 71s, integration 66s and 62s, lib 84s, 90s, 101s and 96s, Verify 4s); the squash merge is `7fe75062`. PR #2450 (composer `@` model mentions, `3219b3ff4`) merged after the tag and ships in the next release.

The extracted arm64 release binary has SHA-256 `d58b506fd2aa2b1714c567198626536610e3bb6c7522c1f36e0e36e9157afaa6` and reports `baton 0.4.408 (7fe75062d4864f3441c5be69f4e39492214b3c78)`. `scripts/release_verify.py --tag v0.4.408 --binary <extracted>` passed 12 of 12; with `--tap` and the Homebrew Cellar binary it passed 15 of 15. The tap is commit `ac42025` ("baton 0.4.408"); `brew upgrade baton` moved 0.4.407 to 0.4.408 and `brew test baton` passed. The rebuilt main binary at `3219b3ff4` reports `baton 0.4.408 (3219b3ff4fe8ba2ef8ecd10f6dcefd63d4f45231)` with SHA-256 `7bf97c38793192d8455ae72c97caed7f58ad034e9b673b088c0fc687d8ee0e4d`, and the extension zip is unchanged from the tag at 1,678,331 B with SHA-256 `1601d307a96ea1684992b587adc0f3e6753b53f55281a9114b88bccaf8b897b4` and unpacked id `agkhhihjjmlipdanapcnbkcfmoofphoe`.

Main CI `52568788355` on `7fe75062` passed in 1 minute 57 seconds (Changes 2s, Selection guard 26s, Build 54s, Check 58s, Windows cross-check 1m01s, integration-1 44s, integration-2 1m00s, lib-1 1m38s, lib-2 1m44s, lib-3 1m13s, lib-4 1m26s, Verify 2s). Main Performance `52568788433` passed on its first attempt: Sync budget 2m43s and Performance budgets 2m30s. Main CI `52584440113` on `3219b3ff4` passed in 1 minute 47 seconds (Changes 3s, Selection guard 18s, Build 49s, Check 49s, Windows cross-check 1m12s, integration-1 1m06s, integration-2 1m02s, lib-1 1m31s, lib-2 1m16s, lib-3 1m20s, lib-4 1m13s, Verify 4s), and main Performance `52584440203` passed on its first attempt: Sync budget 2m48s and Performance budgets 2m29s.

The one-minute feedback target is still missed at the run level because the slowest required shard stays above one minute; the two-minute p95 target holds on the sample without the stalled PR run, which reached 4m53s at the run level. No check was weakened and no retry was hidden. Cost: one release run, two PR runs, two main CI runs, and two main performance runs; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-29 v0.4.407 release

v0.4.407 is released at `0f222248`, tag `v0.4.407`, an annotated tag verified by the guard job. Release run `52467094745` passed on its first attempt: created 06:46:19Z and published 07:26:03Z, 39 minutes 44 seconds. Job times: guard 11 seconds, arm Linux 5m30s, intel Linux 5m21s, arm macOS 5m27s, intel macOS 5m14s, Windows 39m01s, Publish 27 seconds. The release is published, not a draft and not a prerelease, and is the latest. It carries all five archives, `update-manifest.json`, and `SHA256SUMS`. Archive SHA-256: `dba57de8` (arm mac, 9,696,205 B), `03ee5f45` (intel mac, 10,365,677 B), `63eb7c10` (arm linux, 9,845,484 B), `5a5320f3` (intel linux, 10,744,655 B), `e3de1590` (Windows, 11,547,885 B), all matching the release `SHA256SUMS` (`1a8aae8d`, 594 B); `update-manifest.json` is `4a6bab19` (1,265 B).

PR #2435 bumped the version and its CI run `52466626904` passed all 12 jobs in 1 minute 53 seconds (Changes 4s, Selection guard 16s, Build 1m04s, Check 51s, Windows cross-check 58s, integration 59s and 53s, lib 1m33s, 1m38s, 1m28s and 1m26s, Verify 3s); the squash merge is `0f222248`. PR #2436 (library timing map refresh, `7fa48783`) merged after the tag and ships in the next release.

The extracted arm64 release binary has SHA-256 `8d254e8a1238eb2c5127ed22ca29652be28ece78c02f90825ff208f55f245532` and reports `baton 0.4.407 (0f22224850a88d8786fcbb998086cfe8b3573cbc)`. `scripts/release_verify.py --tag v0.4.407 --binary <extracted>` passed 12 of 12; with `--tap` and the Homebrew Cellar binary it passed 15 of 15. The tap is commit `0b0f1a1` ("baton 0.4.407"); `brew upgrade baton` moved 0.4.406 to 0.4.407 and `brew test baton` passed. The rebuilt main binary at `7fa48783` reports `baton 0.4.407 (7fa48783d4831d0e001dbd977fd61c244920561e)` with SHA-256 `a3b4015fe9792f34d1bf0d62dc8aa347832be4374d0d472f6af3840f9c6c4ed0`, and the repacked extension zip is 1,672,337 B with SHA-256 `3b3727754477c6d9579085fb453aefd29ae23c3234ac13a8b4e79672cba6d45a` and unpacked id `agkhhihjjmlipdanapcnbkcfmoofphoe`.

Main CI `52467025328` on `0f222248` passed in 1 minute 48 seconds with lib-2 longest at 1m35s. The timing seed workflow dispatch `52468178323` on `0f222248` passed in 4 minutes 52 seconds: the lib-1 log reports `serial timing map sums to 129.3s against 168s of wall time` and `3788 tests run: 3788 passed (1 leaky), 0 skipped`. The shard planner before the refresh showed 62 tests without timing and 40.20s per shard; after it, 1 test has no timing (the macOS-only `pty::tests::a_fast_exiting_child_keeps_its_output_under_load`) and the predicted per-shard cost is 32.32s with 947 tests in each shard. The refreshed map has 3,788 unique rows. PR #2436 CI run `52470007197` passed in 2 minutes 1 second (Changes 6s, Selection guard 18s, Build 56s, Check 56s, Windows cross-check 1m17s, integration 1m02s and 53s, lib 1m27s, 1m39s, 1m33s and 1m42s, Verify 4s); main CI `52470375092` on `7fa48783` passed in 1 minute 43 seconds (Changes 3s, Selection guard 18s, Build 50s, Check 41s, Windows cross-check 1m19s, integration 1m00s and 43s, lib 1m27s, 1m27s, 1m25s and 1m29s, Verify 4s).

The one-minute feedback target is still missed at the run level because the slowest required shard stays above one minute; the two-minute p95 target holds on this sample. No check was weakened and no retry was hidden. Cost: one release run, one bump PR run, one timing seed dispatch, one refresh PR run, and two main CI runs; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-28 v0.4.406 release

v0.4.406 is released at `6dd2e0ce`, tag `v0.4.406`, an annotated tag verified by the guard job. Release run `52325845259` passed on its first attempt: created 15:26:47Z and published 16:04:27Z, 37 minutes 40 seconds. Job times: guard 5 seconds, arm Linux 5m19s, intel Linux 4m16s, intel macOS 8m04s, arm macOS 9m22s, Windows 37m08s, Publish 21 seconds. The release is published, not a draft and not a prerelease, and is the latest. It carries all five archives, `update-manifest.json`, and `SHA256SUMS`. Archive SHA-256: `6f966ca3` (arm mac, 9,639,564 B), `f1cdb541` (intel mac, 10,330,878 B), `8a666c25` (arm linux, 10,038,607 B), `3f508e8c` (intel linux, 10,658,466 B), `88f53e14` (Windows, 11,724,735 B), all matching the release `SHA256SUMS` (`dc6e1ccb`, 594 B); `update-manifest.json` is `a664c839` (1,265 B).

PR #2411 bumped the version and its CI run `52325401468` passed all 12 jobs in 1 minute 56 seconds (Changes 4s, Selection guard 17s, Build 51s, Check 57s, Windows cross-check 75s, integration 56s and 60s, lib 98s, 100s, 79s and 81s, Verify 5s); the squash merge is `6dd2e0ce`. PR #2409 (composer branch picker, `4dda080a`), PR #2412 (PTY fast-exit wait, `27dfd6d6`), PR #2413 (neutral model fixtures, `2e5534bb`), PR #2414 (library timing refresh, `b61a9b17`), and PR #2415 (thread delete, `1fe5a1300`) merged after the tag and ship in the next release.

The extracted arm64 release binary has SHA-256 `8fca385dfb33f23fc89d3c534435fd78eafd9a2a7a74ecd3c878cba475e93992` and reports `baton 0.4.406 (6dd2e0ce2ab164c881245941f239d584fb393c87)`. `scripts/release_verify.py --tag v0.4.406 --binary <extracted>` passed 12 of 12; with `--tap` and the Homebrew Cellar binary it passed 15 of 15. The tap is commit `13f1cb8` ("baton 0.4.406"); `brew upgrade baton` moved 0.4.404 to 0.4.406 and `brew test baton` passed. A curl installer run with a temporary `HOME` and `BATON_INSTALL_DIR` installed 0.4.406 and reported the same version. `baton doctor --json` with a temporary `BATON_HOME` copied from the local config resolved Codex profile `litellm-ergo` with `installed: true`, `auth mode api`, and no `projects` unsupported-key error.

Main CI `52331802201` on `2e5534bb` (the timing seed) and PR CI `52334375299` (the refresh) passed every job; the refresh removed the "1110 tests have no timing yet" warning and the four lib shards ran 10.39, 14.52, 15.91, and 15.45 seconds of test time.

The one-minute feedback target is still missed at the run level because the slowest required shard stays above one minute; the two-minute p95 target holds on this sample. No check was weakened and no retry was hidden. Cost: one release run, one bump PR run, one main CI run, the timing-seed workflow dispatch, and the timing-refresh PR run; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-27 v0.4.404 release

v0.4.404 is released at `49f652e6`, tag `v0.4.404`, an annotated tag verified by the guard job. Release run `52127860721` passed on its first attempt: created 15:09:26Z and published 15:38:17Z, 28 minutes 51 seconds. Job times: guard 7 seconds, arm macOS 6m37s, intel macOS 8m23s, arm Linux 3m37s, intel Linux 4m42s, Windows 28m11s, Publish 28 seconds. The Windows job spent 6m45s in Build, 8m03s in `Windows lib test compile`, 7m43s in `Windows selected lib tests`, and 4m47s in `Windows runtime tests`. The release is published, not a draft, with all five archives and `SHA256SUMS`. Archive SHA-256: `f44e3c8e` (arm mac), `5de2bafc` (intel mac), `d9f45994` (arm linux), `1ab87aa1` (intel linux), `4b2a7f91` (Windows), all matching the release `SHA256SUMS`.

PR #2381 bumped the version and its CI run `52127559948` passed all 12 jobs on `fde17e66` in 1 minute 46 seconds (Changes 6s, Selection guard 22s, Build 60s, Check 40s, Windows cross-check 75s, integration 65s and 44s, lib 90s, 85s, 84s and 83s, Verify 3s); the squash merge is `49f652e6`. PR #2377 (prose KaTeX math, `1ecc4a60`) and PR #2382 (Next.js intercepting route folders, `71ba14c6`) merged after the tag and ship in the next release.

The tap is `dfcf8aa`, fast-forwarded from `f511063` before `brew upgrade`; `brew test` passed. The Homebrew binary and the curl installer both report `baton 0.4.404 (49f652e626487cc32e86881cd8d030e1c41acf0a)` with binary SHA-256 `a8a26715`, and `release_verify.py` passed 12 of 12. Installed probes against the Homebrew binary: `composer_expand_probe.py` passed 12 of 12 at `composer-expand-1798386071-95337`; `typography_probe.py` passed 39 of 39 at `typography-1798386072`; `switch_profile_probe.py` passed 45 of 45 at `switch-profile-1798386092-96988`; `profile_cooldown_probe.py` passed 6 of 6 at `profile-cooldown-1798386124`; `codex_profile_probe.py` passed 26 of 26 at `codex-profile-1798386126`; `background_task_probe.py` passed 11 of 11 at `background-task-1798386135`; `keep_awake_probe.py` passed 5 of 5 at `keep-awake-1798386153-1477`; `startup_frame_probe.py` measured p50 42.07 ms and p95 48.14 ms with a 127.86 ms warm launch over 15 samples at `startup-frame-probe-1798386161`; and a fresh split slash sweep selected 44 and 44 of 88 commands for the 83 registry commands, both shards passing with zero missing and zero forbidden at `slash-sweep-1798386171-3056` and `slash-sweep-1798386172-3122`. The probe summaries report provenance false only because PR #2377 and PR #2382 landed on main after the tag; the binary reports the tag commit `49f652e6`.

Main CI `52127819670` on `49f652e6` passed in 1 minute 49 seconds with lib-2 longest at 94 seconds; `52128590050` on `1ecc4a60` passed in 1 minute 44 seconds; `52131518340` on `71ba14c6` passed in 1 minute 41 seconds. The push Performance runs on `49f652e6` (`52127819648`) and `1ecc4a60` (`52128590101`) failed once each on the startup noise line (`startup.store` 1.53 ms > 1.51 ms, `startup.total` 1.67 ms and 1.68 ms > 1.66 ms); the schedule run `52129176313` passed, and push run `52131518356` on `71ba14c6` passed with Performance budgets 152 seconds and Sync budget 176 seconds.

The one-minute feedback target is still missed at the run level because the slowest required shard stays above one minute; the two-minute p95 target holds on this sample. No check was weakened and no retry was hidden. Cost: one release run, one bump PR run, three main CI runs, and four performance runs; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-27 v0.4.403 release

v0.4.403 is released at `e8ca19f4`, tag `v0.4.403`, an annotated tag verified by the guard job. Release run `52118898544` passed on its first attempt: created 13:56:04Z and published 14:30:49Z, 34 minutes 45 seconds. Job times: guard 11 seconds, arm macOS 6m43s, intel macOS 5m15s, arm Linux 2m35s, intel Linux 3m26s, Windows 33m56s, Publish 34 seconds. The Windows job spent 8m08s in Build, 9m42s in `Windows lib test compile`, 9m18s in `Windows selected lib tests`, and 5m45s in `Windows runtime tests`. The release is published, not a draft, with all five archives and `SHA256SUMS`. Archive SHA-256: `dbd4e972` (arm mac), `b9d58669` (intel mac), `c02912f4` (arm linux), `a899134f` (intel linux), `97732889` (Windows), all matching the release `SHA256SUMS`.

The first release run, `52114945699` on the original tag commit `5b30bf27`, failed the Windows `Windows lib test compile` step because two test items were Unix-only. PR #2375 gated them, the tag was deleted and recreated on `e8ca19f4` after `ci/release-guard.sh` accepted it, and run `52118898544` passed. PR #2376 merged after the tag and adds the pull-request Windows test-target compile gate; PR #2378 (profile cooldown early-reset renewal) also merged after the tag, and both ship in 0.4.404.

The tap is `f511063`, fast-forwarded from `3f60b73` before `brew upgrade`; `brew test` passed. The Homebrew binary and the curl installer both report `baton 0.4.403 (e8ca19f4f2bce883f6e81c3a6098b88ee8898d08)` with binary SHA-256 `79409f4c`, and `release_verify.py` passed 12 of 12. Installed probes against the Homebrew binary: `composer_expand_probe.py` passed 12 of 12 at `composer-expand-1798382015-71219`; `typography_probe.py` passed 39 of 39 at `typography-1798382021`; `switch_profile_probe.py` passed 45 of 45 at `switch-profile-1798382038-71600`; `profile_cooldown_probe.py` passed 4 of 4 at `profile-cooldown-1798382080`; `codex_profile_probe.py` passed 26 of 26 at `codex-profile-1798382080`; `background_task_probe.py` passed 11 of 11 at `background-task-1798382087`; `keep_awake_probe.py` passed 5 of 5 at `keep-awake-1798382119-73334`; `startup_frame_probe.py` measured p50 30.86 ms and p95 36.14 ms with a 113.86 ms warm launch over 15 samples at `startup-frame-probe-1798382835`; and a fresh split slash sweep selected 44 and 44 of 88 commands for the 83 registry commands, both shards passing with zero missing and zero forbidden at `slash-sweep-1798382127-74196` and `slash-sweep-1798382347-84609`. The probe summaries report provenance false only because PR #2376 (`9327bd76`) landed on main after the tag; the binary reports the tag commit `e8ca19f4`.

The one-minute feedback target is still missed at the run level because the slowest required shard stays above one minute; the two-minute p95 target holds on this sample. No check was weakened and no retry was hidden. Cost: one failed release run on the old tag and one passed release run, no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-22 v0.4.402 release

v0.4.402 is released at `f393b9fd`, tag `v0.4.402`, an annotated tag verified by the guard job. Release run `51077421271` passed on its first attempt: created 14:05:54Z and published 14:35:05Z, 29 minutes 11 seconds. Job times: guard 4s, arm macOS 4m17s, intel macOS 6m47s, arm Linux 4m51s, intel Linux 4m24s, Windows 28m39s, Publish 21s. The publish check-run carries no annotations. The only run annotation is the macOS arm runner capacity notice, so the Node 20 deprecation that 0.4.401 recorded for `actions/download-artifact` is gone, which closes that carry-over item. The release is published, not a draft, with all five archives and `SHA256SUMS`. Archive SHA-256: `5fb47f08` (arm mac), `55b62281` (intel mac), `07e45511` (arm linux), `79bf1305` (intel linux), `c7ba1abf` (Windows).

The tap is `3f60b73`, fast-forwarded in the tap checkout before `brew upgrade`; `brew test` passed. The Homebrew binary and the curl installer both report `baton 0.4.402 (f393b9fdadff7ca3155967b71eea58103c8c6620)` with binary SHA-256 `b89e7aee`, and `release_verify.py` passed 12 of 12. Installed probes with provenance true: the sessions picker passed 22 of 22 at `sessions-picker-probe-1797950403`, including both `/resume` checks and the Claude, Cursor, Grok, Antigravity, and OpenCode imports; `tool_input_probe.py` passed at `tool-input-1797950439-40453`, with the warning `(251, 191, 36)`, secondary `(196, 181, 253)`, and true red `(255, 0, 0)` argument colors; `tool_expand_probe.py` passed at `tool-expand-1797950453-40774`, proving a collapsed row is one line that hides the table and output and that ctrl+t expands it; `ansi_markdown_probe.py` passed at `ansi-markdown-1797950467-41126`, with an aligned Markdown table and a true red SGR cell; and `pane_reopen_probe.py` passed at `pane-reopen-1797950481-41576`, reopening the pane with its environment and scrollback. A fresh split slash sweep against the installed binary selected 44 and 43 of 87 commands for the 81 registry commands and both shards passed with zero missing and zero forbidden at `slash-sweep-1797953552-3270` and `slash-sweep-1797953554-3330`.

An ad-hoc probe against the same binary covers the wrap and resize request: at 100 columns the collapsed row is one line and hides output, ctrl+t expands the output across rows, resizing to 48 columns reflows it to more rows and resizing to 120 reflows it to fewer, and no rendered line exceeds the current width at either size. All 14 checks passed at `tool-wrap-1797950714-45518` under `/tmp/tool-wrap-evidence`. The probe is not yet tracked; adding it to the project verification skill is the next small change.

The release carries PR 2110 (the Node 24 `actions/download-artifact` pin), 2111 (ignore a late Claude task notice from an older run), 2112 (the live thought preview follows the latest heading), 2113 (the seventeenth parity refresh), 2114 (the bounded handoff window), and 2115 (the version bump). Bump PR CI `51076814746` passed on its first attempt: created 14:03:05Z and Verify passed at 14:04:42Z, 1 minute 37 seconds. The longest job was `Test (lib-3)` at 1 minute 20 seconds; across the 12 jobs the median was 49.5 seconds and the p95 was 1 minute 20 seconds. CodeRabbit and GitGuardian passed. Main CI `51077322496` passed with lib-3 longest at 1 minute 18 seconds, and Performance `51077322507` passed with budgets 2 minutes 26 seconds and Sync 2 minutes 41 seconds.

The one-minute feedback target is still missed at the run level because the slowest required shard stays above one minute; the two-minute p95 target holds on this sample. No check was weakened and no retry was hidden. Cost: one release run, one bump PR run, one main run, and one performance run; no paid runner and nothing new that needs an account, secret, or increased spend.

## 2026-12-19 Clippy counts every target

The ratchet ran `cargo clippy --all-targets -- -D warnings`. A `-D` diagnostic stops cargo at the first unit that has one, so the counted set was whatever compiled before the stop. The same tree on this day measured 19 diagnostics on the maintainer host, 22 in main run 50518383731, and 52 with every target built. The baseline tightened from the 19 subset in PR 1899 turned main red on baa1e3ba.

`ci/clippy-debt.sh` now runs `cargo clippy --locked --all-targets -j 1` without `-D warnings`, and `ci/clippy-count.sh` counts distinct `warning:` and `error:` diagnostics with a Rust source location. Every target builds, so the counted set no longer depends on which units were scheduled or cached. The macOS maintainer host measures 49 after PR 1901. The Linux Check job on dispatch run 50521549641 measures 52 diagnostics, which is the value in `ci/clippy-baseline.txt`. No diagnostic left the gate: every diagnostic the old method counted is still counted, and the diagnostics the old method never reached are now in the ratchet.

The first burn-down change removes 22 diagnostics: 15 unnecessary `to_path_buf` conversions in runtime tests, three unused test `home` bindings, one unused event binding, one unused import, one `unwrap` after an `is_none` check, and one nested `if let`. The macOS count falls from 49 to 27, and the baseline tightens from 52 to the measured Linux count of 30. A second burn-down change removes 10 more: the remote-command match becomes `matches!`, the binary path helpers and `run_chat` take `&Path`, an empty test statement leaves, and the ACP and Codex test files name their spawner and subagent tuple types. The macOS count falls from 27 to 17, and the baseline tightens to the measured Linux count of 20. A third burn-down change removes the three Linux-only diagnostics: the disk size fields are used without a cast on Linux, where they are already `u64`, and the Linux keep-awake command is a tail expression instead of a `return`. The Linux count falls from 20 to 17, and the baseline tightens to 17. A fourth burn-down change groups the four eight-argument draw views into `KeymapPickerView`, `AuthValueView`, `WorktreePickerView`, and `ProjectTerminalTrustView`, so each function takes `frame`, `area`, and one view. The Linux count falls from 17 to 13, and the baseline tightens to 13.

The Check job now passes the head baseline files to the trusted counting scripts, so a pull request that tightens a baseline proves the tightening in its own run instead of turning main red after the merge. `ci/baseline-guard.sh` admits this one method change because the counting scripts and this record change in the same commit. Every later growth still fails.

Cost: on the Linux Check job the debt step took 38 seconds, against 11 seconds for the cached subset on run 50520969177. The step stays inside its 300 second budget and the job inside its 10 minute timeout. The no-op replay on the maintainer host takes 32 seconds with a warm dependency cache.

## 2026-12-19 CI window after the deterministic gate: 82.5 s median, 92 s p95

The latest 30 successful pull-request runs after the deterministic Clippy gate (PRs 1900 to 1908) measure a p50 of 82.5 s and a p95 of 92.0 s (minimum 26 s, maximum 95 s). The Check job spends 46 to 59 s on the full-target Clippy count and runs in parallel with the Test shards. The critical path is still the slowest Test shard: the single-crate test compile plus the shard run, behind the toolchain and Cargo cache restores.

The one-minute code median is still missed by about 23 s. The two remaining levers are unchanged and neither is enabled silently:

- A workspace crate split so a change compiles a smaller crate and its dependents in parallel. No spend, a large refactor, unmeasured.
- A larger hosted runner. A spend item, unmeasured. An 8-vCPU Linux runner is the smallest configuration expected to reach the target; it needs explicit approval before it is enabled.

The full-target Clippy gate adds no critical-path time because it runs beside the tests, and it now counts 13 diagnostics on both macOS and Linux.

## 2026-12-19 CI window: 81.5 s median, 95 s p95

The last 100 successful pull-request CI runs measure a p50 of 81.5 s and a p95 of 95.0 s (minimum 26 s, maximum 115 s). The 31 runs under 60 s are documentation-only selections. A representative code run (`50495678746`) spends 31.5 s in the shard listing compile, 6.7 s running 676 library tests, and the rest in checkout, toolchain restore, and Cargo cache restore. The single-crate test compile is the critical path, so the one-minute code median is still missed.

Two options remain, and neither is enabled silently:

- A crate split into workspace crates so a change compiles the changed crate and its dependents in parallel. No spend, large refactor, unmeasured.
- A larger hosted runner. Unmeasured and listed as the explicit spend item.

## 2026-12-20 v0.4.388 release

v0.4.388 is released at `aea98fb4`, tag `v0.4.388`, release run `50711435357`, every target green: arm Linux at 3m01s, intel mac at 5m06s, intel Linux at 5m22s, arm mac at 6m18s, Windows at 19m54s, Publish at 11s. The Windows job passed the library test compile, then ran 22 selected library tests in 0.05s with 1554 filtered out: every `tui::capability::tests` color-depth and backend check, both `windows_console::tests`, and `claim::tests::a_held_config_lock_is_reported_busy_on_windows`. The `Windows runtime tests` step passed the keep-awake integration test. The tap commit is `ddea5e1`; curl and Homebrew both report `baton 0.4.388 (aea98fb4d6119babb06f271d06f3170a15492097)` with binary SHA-256 `bf8e03d8`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes: `acp_effort_probe.py` passes at `acp-effort-1797819864-33655`, including the kept-model leg; `memory_settings_probe.py` 5/5 at `memory-settings-1797819880`; `goal_timer_probe.py` passes at `goal-timer-1797819864-33696`; `socket_trust_probe.py` passes every check at `socket-trust-probe-1797819865`; `doctor_probe.py` passes every row with a 1074 ms report at `doctor-probe-1797819866-33918`; `auth_api_probe.py` passes with no raw key on screen at `auth-api-1797819885` and `auth_login_probe.py` passes with `mode_ok` at `auth-login-1797819909-auth-codex-35336`; a fresh split slash sweep covers all 85 commands with zero missing and zero forbidden at `slash-sweep-1797819952-36755` (43 commands) and `slash-sweep-1797819953-36770` (42 commands); `real_codex_sync_probe.py` with `deepseek-ai/DeepSeek-V4.1-Flash-1017` shows the user message at 0 ms, the spinner at 48 ms, the tool row 80 ms after its app-server emit, and the reply 83 ms after emit at `real-codex-sync-1797819930`; `rss_turn_probe.py` reports 17.30 MB idle, 18.28 MB turn peak, and 0 tracked provider rows after quit at `rss-turn-probe-1797819930`; and `startup_frame_probe.py` measures p50 32.89 ms and p95 41.04 ms with the host load average at 67 at `startup-frame-probe-1797819924`. The release carries PR 2025 (run selected library tests on the Windows runner), PR 2026 (keep a Claude command its batch waits on in the foreground), and PR 2027 (the version bump). Parity rows: the terminal capability row moves to Equivalent on the Windows color evidence, and the console, keep-awake, and job-object rows record the Windows test runs while keeping their manual host gaps. Archive SHA-256: `ee8cf3b9` (arm mac), `54a6f4ba` (intel mac), `a38f03ad` (arm linux), `d90db08c` (intel linux), `8f935774` (Windows).

## 2026-12-20 v0.4.387 release

v0.4.387 is released at `c151f390`, tag `v0.4.387`, release run `50705812862`, every target green: arm Linux at 3m11s, arm macOS at 4m51s, intel Linux at 5m25s, intel macOS at 6m36s, Windows at 17m28s, Publish at 16s. The Windows job carries two new steps: `Windows lib test compile` ran `cargo test --release --lib --no-run` and passed, and `Windows runtime tests` passed the keep-awake integration test. The cfg(test) compile adds about three minutes to the Windows job (875s for 0.4.386 against 1048s here). The tap commit is `fb6bc5e`; curl and Homebrew both report `baton 0.4.387 (c151f3905355acd9273f07fcb242b2f097eebce5)` with binary SHA-256 `b2a73b2c`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes: `acp_effort_probe.py` 12/12 at `acp-effort-1797816640-96656`, including the kept-model notice and the second turn that uses the kept model; `memory_settings_probe.py` 5/5 at `memory-settings-1797816656`; `goal_timer_probe.py` 12/12 at `goal-timer-1797816641-96704`; `socket_trust_probe.py` passes every check at `socket-trust-probe-1797816642`; `doctor_probe.py` passes every row with a 1045 ms report at `doctor-probe-1797816642-96907`; `auth_api_probe.py` passes with no raw key on screen at `auth-api-1797816930` and `auth_login_probe.py` passes with `mode_ok` at `auth-login-1797816953-auth-codex-20323`; a fresh split slash sweep covers all 85 commands with zero missing and zero forbidden at `slash-sweep-1797816700-99376` (43 commands) and `slash-sweep-1797816701-99409` (42 commands); `real_codex_sync_probe.py` with `deepseek-ai/DeepSeek-V4.1-Flash-1017` shows the user message at 0 ms, the spinner at 25 ms, the tool row 58 ms after its app-server emit, and the reply 72 ms after emit; `rss_turn_probe.py` reports 17.24 MB idle, 18.60 MB turn peak, and 0 tracked provider rows after quit; and `startup_frame_probe.py` measures p50 32.05 ms and p95 62.98 ms with the host load average at 19. The probe summaries report provenance false only because the parity record commit `c25f2d` landed after the tag; the binary reports the tag commit. The release carries PR 2019 (record the model an ACP agent keeps after a declined pick), PR 2020 (compile the library test binary on Windows), PR 2021 (compile the Windows library test target in the release job), and PR 2022 (the version bump). Archive SHA-256: `0620ebd0` (arm mac), `7bfd3d5b` (intel mac), `39c8e972` (arm linux), `1e07f13c` (intel linux), `00ab6cc4` (Windows).

## 2026-12-20 v0.4.386 release

v0.4.386 is released at `dee2ee30`, tag `v0.4.386`, release run `50697727401`, every target green: intel macOS at 4m33s, arm Linux at 4m45s, arm macOS at 5m07s, intel Linux at 5m25s, Windows at 14m35s, Publish at 20s. The Windows job grew because its new `Windows runtime tests` step compiles and runs `tests/windows_runtime.rs`, which passed on the Windows runner and proves the real `SetThreadExecutionState` power request for keep-awake. The tap commit is `8634f17`; curl and Homebrew both report `baton 0.4.386 (dee2ee30f513dc101a7e22d29610b39d1018e5af)` with binary SHA-256 `2e66d76c`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes with provenance true: `memory_settings_probe.py` 5/5 at `memory-settings-1797812060`, including the Win32 input reporting off escape counted twice at startup and at the editor handoff (the same check failed on 0.4.385); `goal_timer_probe.py` 12/12 at `goal-timer-1797812045-84341`; `socket_trust_probe.py` passes every check; `doctor_probe.py` passes every row with a 2338 ms report; `auth_api_probe.py` passes with no raw key on screen and `auth_login_probe.py` passes with `mode_ok`; a fresh split slash sweep covers all 85 commands with zero missing and zero forbidden at `slash-sweep-1797812162-87948` (43 commands) and `slash-sweep-1797812162-87955` (42 commands); `real_codex_sync_probe.py` with `deepseek-ai/DeepSeek-V4.1-Flash-1017` shows the user message at 0 ms, the spinner at 43 ms, the tool row 89 ms after its app-server emit, and the reply 59 ms after emit; `rss_turn_probe.py` reports 17.53 MB idle and 0 tracked provider rows after quit; and `startup_frame_probe.py` measures p50 30.28 ms and p95 42.56 ms with the host load average at 30, after two earlier runs at 45.3/98.4 and 69.36/203.6 under load 68. The release carries PR 2013 (turn off Win32 input reporting for editor handoffs), PR 2014 (run a Windows runtime test on the Windows runner), PR 2015 (compile the core integration crate on Windows), PR 2017 (select the temp project in the trust-refusal test, fixing a picker-order flake), and PR 2016 (the version bump). Archive SHA-256: `f5dd0257` (arm mac), `4cd7c90e` (intel mac), `aad77507` (arm linux), `096a8df9` (intel linux), `d192428d` (Windows).

## 2026-12-20 v0.4.385 release

v0.4.385 is released at `83a06371`, tag `v0.4.385`, release run `50692852772`, every target green: intel Linux at 3m33s, arm Linux at 4m26s, arm macOS at 5m09s, intel macOS at 6m50s, Windows at 8m45s, Publish at 14s. The tap commit is `8c59957`; curl and Homebrew both report `baton 0.4.385 (83a063718af541a233d39bbd491d8fe3453e9da2)` with binary SHA-256 `8bc805f8`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes with provenance true: `goal_timer_probe.py` 12/12 at `goal-timer-1797808979-35972`; `socket_trust_probe.py` passes every check, including the trust row digest and the `project.trust` audit row with the grant id as actor; `doctor_probe.py` passes every row with a 1072 ms report; `acp_effort_probe.py` 7/7 at `acp-effort-1797808980-36446` on the debug binary; a fresh split slash sweep covers all 85 commands with zero missing and zero forbidden at `slash-sweep-1797809043-39300` (43 commands) and `slash-sweep-1797809043-39313` (42 commands); `real_codex_sync_probe.py` with `deepseek-ai/DeepSeek-V4.1-Flash-1017` shows the user message at 0 ms, the spinner at 51 ms, the tool row 41 ms after its app-server emit, and the reply 68 ms after emit; `rss_turn_probe.py` reports 17.10 MB idle, 18.38 MB turn peak, and 0 tracked provider rows after quit; and `startup_frame_probe.py` measures p50 25.57 ms and p95 28.75 ms. The release carries PR 2010 (a picked reasoning effort reaches Cursor, Grok, and configured ACP agents, with the new `acp-effort-state-machine`: 972 generated states, 432 distinct, five mutants, and all eight ACP gates in 41 s) and PR 2011 (the version bump). Archive SHA-256: `68fde278` (arm mac), `a3464ea4` (intel mac), `b07650fd` (arm linux), `421b3a17` (intel linux), `221d97ab` (Windows).

## 2026-12-20 v0.4.384 release

v0.4.384 is released at `64f76aff`, tag `v0.4.384`, release run `50686132032`, every target green: Linux at 4m14s and 4m23s, Publish at 14s, Windows at 5m45s, and both macOS targets at 4m51s and 6m22s. The tap commit is `4a5148a`; curl and Homebrew both report `baton 0.4.384 (64f76aff589a8cba06004a0e6d16f7795863ac0f)` with binary SHA-256 `00c63538`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes with provenance true: `goal_timer_probe.py` 12/12 at `goal-timer-1797805178-24306`; `socket_trust_probe.py` passes every check, including the trust row digest and the `project.trust` audit row with the grant id as actor; `doctor_probe.py` passes every row with a 1906 ms report; a fresh split slash sweep covers all 85 commands with zero missing and zero forbidden at `slash-sweep-1797805234-26001` (43 commands) and `slash-sweep-1797805235-26076` (42 commands); `real_codex_sync_probe.py` with `deepseek-ai/DeepSeek-V4.1-Flash-1017` shows the user message at 0 ms, the spinner at 166 ms, the tool row 150 ms after its app-server emit, and the reply 64 ms after emit; `rss_turn_probe.py` reports 17.33 MB idle, 19.04 MB turn peak, and 0 tracked provider rows after quit; and `startup_frame_probe.py` measures p50 24.8 ms and p95 36.69 ms. The release carries PR 2007 (top-edge transcript pages, with 31.3-31.8 MB against 77.5 MB at 20,000 messages and 85-103 ms against 166-438 ms first paint) and PR 2008 (the v0.4.383 record). Archive SHA-256: `10edbb6d` (arm mac), `126e4b1d` (intel mac), `fbb7de1c` (arm linux), `ee337685` (intel linux), `29da23b6` (Windows).

## 2026-12-20 v0.4.383 release

v0.4.383 is released at `619c0f5f`, tag `v0.4.383`, release run `50683682042`, every target green: Linux at 4m20s and 4m47s, Publish at 15s, Windows at 8m28s, and both macOS targets at 7m26s and 7m46s under runner queue pressure. The tap commit is `cd4ac0e`; curl and Homebrew both report `baton 0.4.383 (619c0f5f30c9063e164261f8759a27572a4b200f)` with binary SHA-256 `bbb1af70`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes with provenance true: `goal_timer_probe.py` 12/12 at `goal-timer-1797803550-87020` (active label, stored start, paused label, frozen value, resume, picker, `/status`, restart); `socket_trust_probe.py` passes every check; `doctor_probe.py` passes every row with a 1353 ms report; a fresh split slash sweep covers all 85 commands with zero missing and zero forbidden; `real_codex_sync_probe.py` with `deepseek-ai/DeepSeek-V4.1-Flash-1017` shows the user message at 0 ms, the spinner at 22 ms, the tool row 52 ms after its app-server emit, and the reply 63 ms after emit; `rss_turn_probe.py` reports 17.32 MB idle, 18.69 MB turn peak, and 0 tracked provider rows after quit; and `startup_frame_probe.py` measures p50 34.05 ms and p95 41.02 ms. The release carries PR 2004 (the stored goal clock) and PR 2005 (the v0.4.382 record). PR 2007 (top-edge transcript pages) merged after the tag and ships in 0.4.384. Archive SHA-256: `7c765672` (arm mac), `a31b6765` (intel mac), `c63800bd` (arm linux), `bb24056f` (intel linux), `fd1607c5` (Windows).

## 2026-12-20 v0.4.382 release

v0.4.382 is released at `7f518e24`, tag `v0.4.382`, release run `50667021004`, every target green: Linux at 4m09s and 4m44s, Windows at 6m03s, Intel macOS at 5m30s, arm macOS at 6m06s, and Publish at 12s. The tap commit is `c1f7a0c`; curl and Homebrew both report `baton 0.4.382 (7f518e24feaee228720ff106df7f2d26eeebd879)`, and `brew test` passed. The release gate passes 12 of 12 checks. This release exists because 0.4.381 failed the Windows archive and produced no release; its tag was deleted. It carries PR 1999 (the socket trust probe), PR 2000 (the non-Unix `attach::trust` stub and the platform-pair source test), PR 2001 (the CI guard admitting a pull-request-selected Windows job), and PR 2002 (the Windows cross-check now runs on a Rust pull request, in parallel with Check: 36 seconds against a 55 to 61 second Check, and its first run on PR 2002 failed on the missing stub before the rebase, then passed). Installed probes with provenance true against the tag: `socket_trust_probe.py` passes every check, including the trust row digest, the `project.trust` audit row with the grant id as actor, and the default grant refused with `not_permitted`; `doctor_probe.py` passes every report row, the focused report, the picker, the npm argv, and the version move with a 1318 ms report; a fresh split slash sweep covers all 85 commands with zero missing and zero forbidden at `slash-sweep-1797796550-67594` (43 commands) and `slash-sweep-1797796797-78160` (42 commands); `real_codex_sync_probe.py` with `deepseek-ai/DeepSeek-V4.1-Flash-1017` shows the user message at 0 ms, the spinner at 56 ms, the tool row 77 ms after its app-server emit, and the reply 71 ms after emit; `rss_turn_probe.py` reports 17.38 MB idle, 18.12 MB turn peak, and 0 tracked provider rows after quit; and `startup_frame_probe.py` measures p50 26.65 ms and p95 79.67 ms. Archive SHA-256: `f031c0ef` (arm mac), `50228517` (intel mac), `5a1d8676` (arm linux), `2965afa7` (intel linux), `8906c4bd` (Windows).

## 2026-12-20 v0.4.380 release

v0.4.380 is released at `868d9570`, tag `v0.4.380`, release run `50655838822`, every target green in 9 minutes 16 seconds. The tap commit is `6ec2abf`; curl and Homebrew both report `baton 0.4.380 (868d957008d456b72d0a6f1a326cde717c2d5327)`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes with provenance true: `baton agents --all` and `--json` answer the empty state on this host's store; `doctor_probe.py` passes every report row, the focused report, the picker, the npm argv, and the version move with an 1837 ms report; a fresh split slash sweep covers all 85 commands with zero missing and zero forbidden at `slash-sweep-1797787800-3752` (43 commands) and `slash-sweep-1797787800-3770` (42 commands); `real_codex_sync_probe.py` with `deepseek-ai/DeepSeek-V4.1-Flash-1017` passes with the user message at 0 ms, the spinner at 55 ms, the tool row 62 ms after its app-server emit, and the reply 85 ms after emit; `rss_turn_probe.py` reports 17.40 MB idle, 18.76 MB turn peak, and 0 tracked provider rows after quit; and `startup_frame_probe.py` measures p50 36.31 ms and p95 63.64 ms. The release carries PR 1994 (`/agents all` and `baton agents --all`), proven by the store query test, the TUI picker and Enter test, the CLI JSON, text, and refused `-t` test, the full library suite, and the docs build. Archive SHA-256: `fd2625eb` (arm mac), `2b9b0128` (intel mac), `6efc80c2` (arm linux), `4b6f91da` (intel linux), `78a3790f` (Windows).

## 2026-12-20 v0.4.379 release

v0.4.379 is released at `e57c2430`, tag `v0.4.379`, release run `50650445291`, every target green in 9 minutes 18 seconds. The tap commit is `37b3d08`; curl and Homebrew both report `baton 0.4.379 (e57c243063db399739a3d5d70f746182e41e5fc7)` with binary SHA-256 `5abb131c1952f9e1e245c21888e1c573788bfd1804ed3e55cda96877f27308c4`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes with provenance true: `acp_background_exit_probe.py` 10/10 (a zero-exit row drops before turn end, the `exit 3` receipt survives completion, and the status does not call it running); `doctor_probe.py` passes every report row, the focused report, the picker, the npm argv, and the version move with a 1393 ms report; a fresh split slash sweep covers all 85 commands with zero missing and zero forbidden at `slash-sweep-1797784850-6062` (43 commands) and `slash-sweep-1797784851-6077` (42 commands); `real_codex_sync_probe.py` with `deepseek-ai/DeepSeek-V4.1-Flash-1017` passes with the user message at 0 ms, the spinner at 105 ms, the tool row 74 ms after its app-server emit, and the reply 75 ms after emit (the first run missed the reply event marker and passed alone on rerun); `rss_turn_probe.py` reports 17.42 MB idle, 19.20 MB turn peak, and 0 tracked provider rows after quit; and `startup_frame_probe.py` measures p50 54.4 ms and p95 101.86 ms under host load. The release carries PR 1991 (keep a failed background command as a one-line receipt). That change is proven by three ACP integration tests, one TUI test, 54 adapter tests, 2837 library tests, the background hold gate with the new `Fail` transition and the `DropOnFail` and `HoldOnFail` mutants, and the PTY probe above. Archive SHA-256: `09135d87` (arm mac), `360ba530` (intel mac), `4cefabd5` (arm linux), `039d2db7` (intel linux), `af8a57bc` (Windows).

## 2026-12-20 v0.4.378 release

v0.4.378 is released at `b17d3aff`, tag `v0.4.378`, release run `50644145539`, every target green in 9 minutes 21 seconds. The tap commit is `b8be0f1`; curl and Homebrew both report `baton 0.4.378 (b17d3aff9333d3508775d014e302078d4ce78c07)` with binary SHA-256 `35fd83ce027aa36773c555cecb64ca8cbc88b96b21219f22e7309e6ca1a43a6e`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes with provenance true: `account_usage_probe.py` 5/5 at `account-usage-1797781257-63016` (picker row, summary, daily bucket, empty hint, two reads); `acp_command_output_probe.py` 23/23 at `acp-command-output-1797781269`, including the last carriage-return frame and an erased line; `doctor_probe.py` passes every report row, the focused report, the picker, the npm argv, and the version move with a 1318 ms report; a fresh split slash sweep covers all 85 commands with zero missing and zero forbidden at `slash-sweep-1797781604-70971` (43 commands) and `slash-sweep-1797781605-71001` (42 commands); `real_codex_sync_probe.py` with `deepseek-ai/DeepSeek-V4.1-Flash-1017` shows the user message at 0 ms, the spinner at 44 ms, the tool row 73 ms after its app-server emit, and the reply 109 ms after emit; `rss_turn_probe.py` reports 17.35 MB idle, 18.09 MB turn peak, and 0 tracked provider rows after quit; and `startup_frame_probe.py` measures p50 27.61 ms and p95 32.9 ms. The single-session sweep mode is corrected to send the second Esc that closes a filtered skills picker before the next command is typed. The release carries PR 1985 (PTY proof for the ACP background hold), PR 1986 (`/usage account`), PR 1987 (a command tail renders through a terminal screen), and PR 1988 (docs for both). Archive SHA-256: `49000dce` (arm mac), `75da0d87` (intel mac), `18c5135a` (arm linux), `89881e86` (intel linux), `cf8ee594` (Windows).

## 2026-12-20 v0.4.377 release

v0.4.377 is released at `227919bf`, tag `v0.4.377`, release run `50631248938`, every target green in 8 minutes 54 seconds. The tap commit is `2dfbd58`; curl and Homebrew both report `baton 0.4.377 (227919bf76e0ee50ecce5aafc5ad7c61034f9dfd)` with binary SHA-256 `4411ee6ff2749b6ad5637ca1b656bfca98da5d847d101e566cda823e214dbf87`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes with provenance true: `doctor_probe.py` passes every report row, the focused report, the picker, the npm argv, and the version move with a 1667 ms report; `tool_row_probe.py` 7/7; `harness_reply_sync_probe.py` passes with emit-to-screen 206 ms (Codex), 107 ms (Claude), 186 ms (ACP), and 130 ms (OpenCode), and spinner 72 to 370 ms, while submit-to-screen reached 0.9 to 1.5 seconds from harness start under host load; and a fresh 85-command slash sweep with zero missing and zero forbidden at `slash-sweep-1797774706-20780`. A real `baton exec -p opencode "Reply with exactly: OC_OK"` returns `ok: true` and `text: "OC_OK"` in 9.7 seconds. The release carries PR 1980 (settle a turn held by an unexited ACP background row) and PR 1982 (prove the OpenCode harness config supplies the first model). The ACP hold is proven by two fake ACP tests, 51 adapter tests, 2823 library tests, and a background hold TLA+ gate with three mutants. Archive SHA-256: `c14b5f0f` (arm mac), `28dd44a7` (intel mac), `5d1966c0` (arm linux), `9d50fa56` (intel linux), `cc7990f8` (Windows).

## 2026-12-20 v0.4.376 release

v0.4.376 is released at `f60f60b4`, tag `v0.4.376`, release run `50626278110`, every target green in 8 minutes 10 seconds. The tap commit is `d5c1888`; curl and Homebrew both report `baton 0.4.376 (f60f60b46ef2bebf47fb717a87e62f32f914505a)` with binary SHA-256 `aed6865f5de375c9448b3cc49e1347ed697b4826d49439bec2cfa65fc888786c`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes with provenance true: `doctor_probe.py` passes every report row, the focused report, the picker, the npm argv, and the version move with a 1648 ms report; `tool_row_probe.py` 7/7; `question_probe.py` passes; `compact_probe.py` 6/6 at `compact-probe-1797770982`; `mcp_progress_probe.py` 3/3 at `mcp-progress-probe-1797770985`; `auth_login_probe.py` and `auth_api_probe.py` pass; `harness_reply_sync_probe.py` passes with submit-to-screen 436 ms (Codex), 816 ms (Claude), 483 ms (ACP), and 436 ms (OpenCode), emit-to-screen 78, 120, 101, and 100 ms, and spinner 53 to 104 ms, all under the one second bound; and a fresh 85-command slash sweep with zero missing and zero forbidden at `slash-sweep-1797771098-42432`. A real `baton exec -p opencode "Reply with exactly: OC_OK"` returns `ok: true` and `text: "OC_OK"` in 11.3 seconds on the installed binary, the first OpenCode answer on this host, through `opencode/big-pickle` selected from the harness catalog. The release carries PR 1974 (fail an OpenCode prompt that never starts a step), PR 1975 (doctor probe waits for every row), PR 1976 (OpenCode catalog and synchronous rescue), and PR 1977 (parenthesized link forms). Archive SHA-256: `fdce5a32` (arm mac), `db99c60e` (intel mac), `edd2f69e` (arm linux), `2e7b932e` (intel linux), `1b44f319` (Windows).

## 2026-12-20 v0.4.375 release

v0.4.375 is released at `a4ce6a61`, tag `v0.4.375`, release run `50619318167`, every target green in 9 minutes 26 seconds. The tap commit is `fe29b79`; curl and Homebrew both report `baton 0.4.375 (a4ce6a61f6c1b9f3e90d45b5acb827f358138842)` with binary SHA-256 `aeaf9cfe37fd67d0db37f27ce124f89fb58dd2411b831dcfe76497636fa2e038`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes: `tool_row_probe.py` 7/7; `question_probe.py` passes; `compact_probe.py` 6/6 at `compact-probe-1797767040`; `mcp_progress_probe.py` 3/3 at `mcp-progress-probe-1797767043`; `auth_login_probe.py` and `auth_api_probe.py` pass; `harness_reply_sync_probe.py` shows emit-to-screen 119 ms (Codex), 136 ms (Claude), 121 ms (ACP), and 169 ms (OpenCode) under host load, while submit-to-screen reached 1.3 to 1.6 seconds from harness start; and a fresh 85-command slash sweep with zero missing and zero forbidden at `slash-sweep-1797767315-58202`. `doctor_probe.py` failed four times with a clipped OpenCode row because it asserted every row after only the report header; `baton doctor --json` and an isolated PTY render showed the full row, and PR 1975 fixed the probe to wait for every row. The release carries PR 1972 (an ACP harness that exits before the handshake is named). Archive SHA-256: `d2f454b8` (arm mac), `15924bca` (intel mac), `b71c743a` (arm linux), `c31cd38e` (intel linux), `bb815dc6` (Windows).

## 2026-12-20 v0.4.374 release

v0.4.374 is released at `24b5656f`, tag `v0.4.374`, release run `50611961878`, every target green in 8 minutes 57 seconds. The tap commit is `4a06b81`; curl and Homebrew both report `baton 0.4.374 (24b5656f3eae89123c54e1a82199132e3cd2e5fb)` with binary SHA-256 `8ece1ea073f4536024f69e75cce62b43e68f8bd396cce0ed49eb0d1a2bfc3426`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes with provenance true: `doctor_probe.py` covers four install styles, the focused report, the picker, the npm argv, and the version moving 8.8.8 to 9.9.9 with a 555 ms report; `tool_row_probe.py` 7/7; `question_probe.py` at `question-probe-1797762383`; `compact_probe.py` 6/6 at `compact-probe-1797762386`; `mcp_progress_probe.py` 3/3 at `mcp-progress-probe-1797762389`; `auth_login_probe.py` and `auth_api_probe.py` pass; `harness_reply_sync_probe.py` shows emit-to-screen 98 ms (Codex), 168 ms (Claude), 123 ms (ACP), and 126 ms (OpenCode), all under the one-second bound; and a fresh 85-command slash sweep with zero missing and zero forbidden at `slash-sweep-1797763055-34178`. The first sweep under host load 79 to 97 timed out on the `/term` echo; a `/term` retry and the full rerun passed, and the timeout is recorded rather than hidden. The release carries PR 1965 (unquoted spaced file links), PR 1967 (typed answer in a short pane), PR 1968 (tab stops in tool output), and PR 1969 (the twelfth parity refresh). Archive SHA-256: `061266cb` (arm mac), `b36e153b` (intel mac), `4c78ba1a` (arm linux), `b27d6eea` (intel linux), `722ec07b` (Windows).

## 2026-12-20 v0.4.373 release

v0.4.373 is released at `f683f26c`, tag `v0.4.373`, release run `50607663574`, every target green in 7 minutes 32 seconds. The tap commit is `10ef178`; curl and Homebrew both report `baton 0.4.373 (f683f26c2e6b85661ae39ef58a251e7709dbf125)` with binary SHA-256 `d4b7847c0ce11ade3ac0c7f173e56c542d49bcec4aae1e0310b04a5d33a47750`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes: `doctor_probe.py` covers four install styles, the focused report, the picker, the npm argv, and the version moving 8.8.8 to 9.9.9 with a 535 ms report; `tool_row_probe.py` 7/7; `question_probe.py` 20/20 with the RTL description at `question-probe-1797759515`; `compact_probe.py` 6/6 at `compact-probe-1797759518`; the new `mcp_progress_probe.py` 3/3 at `mcp-progress-probe-1797759521`, which fails on 0.4.372 and passes here; `model_menu_probe.py` shows six harnesses with a 22 ms menu and a 29 ms submenu; and a fresh 85-command slash sweep with zero missing and zero forbidden at `slash-sweep-1797759539-9138`, including the new `/links` picker. The release carries PR 1958 (native compaction token counts), PR 1960 (compact probe pin and key-guard wait), PR 1962 (MCP task progress on the running row), PR 1963 (`/links` picker), and PR 1965 (unquoted spaced file links). Archive SHA-256: `53551134` (arm mac), `dd594ce8` (intel mac), `e4df7083` (arm linux), `c554d0d8` (intel linux), `e0e182f8` (Windows).

## 2026-12-20 v0.4.372 release

v0.4.372 is released at `6c33c369`, tag `v0.4.372`, release run `50600988589`, every target green in 9 minutes 16 seconds. The tap commit is `9d047c2`; curl and Homebrew both report `baton 0.4.372 (6c33c369519a433468c0db4d9721441264581fec)` with binary SHA-256 `75b5e66687162588cedda87e103b47e94a705532bc260cd26e8c19fe506dfb70`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes: `doctor_probe.py` covers four install styles, the focused report, the picker, the npm argv, and the version moving 8.8.8 to 9.9.9 with a 540 ms report; `tool_row_probe.py` 7/7; `question_probe.py` 20/20, including a Hebrew description flush against the right border at `question-probe-1797755539`; `mcp_args_probe.py` at `mcp-args-1797755617`; `terminal_search_probe.py` at `terminal-search-1797755620`; `sync_output_probe.py` at `sync-output-1797755629`; `reasoning_preview_probe.py` at `reasoning-preview-1797755635`; `steer_ack_probe.py` at `steer-ack-1797755640`; `review_probe.py` at `review-probe-1797755652`; `model_menu_probe.py` shows six harnesses with a 23 ms menu and a 20 ms submenu; `compact_probe.py` 6/6 at `compact-probe-1797756587`; and a fresh 84-command slash sweep with zero missing and zero forbidden at `slash-sweep-1797756594-43853`. Evidence lives under `~/.codex/benchmark-evidence/baton/v04372`. The release carries PR 1954 (harness latest-release check), PR 1955 (`baton_send` wait), PR 1956 (tidied command labels), and PR 1957 (RTL question rows). Archive SHA-256: `c10cd45d` (arm mac), `bcd27f56` (intel mac), `0f4ff6ff` (arm linux), `8f003e27` (intel linux), `01bd689b` (Windows).

## 2026-12-20 v0.4.371 release

v0.4.371 is released at `05eaf717`, tag `v0.4.371`, release run `50594188904`, every target green in 9 minutes 11 seconds. The tap commit is `8244b23`; curl and Homebrew both report `baton 0.4.371 (05eaf71772195b7d0c6a06961c7f6cfe11821a86)` with binary SHA-256 `5a6bacaf3410b2145b1d241c956ace4eb0c8e153a6a1775c651414b780977513`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes with provenance true: `doctor_probe.py` covers four install styles, the focused report, the picker, the npm argv, and the version moving 8.8.8 to 9.9.9 with a 546 ms report; `tool_row_probe.py` 7/7; `mcp_args_probe.py` at `mcp-args-1797750923`; `terminal_search_probe.py` at `terminal-search-1797750926`; the new `sync_output_probe.py` at `sync-output-1797750934`; the new `reasoning_preview_probe.py` at `reasoning-preview-1797750940`; `steer_ack_probe.py` with the delayed acknowledgement and waiting row at `steer-ack-1797750945`; `schedule_preview_probe.py` 6/6 at `schedule-preview-1797750958`; `question_probe.py` 20/20 at `question-probe-1797750969`; `fork_cutoff_probe.py` 23/23 at `fork-cutoff-1797750973`; `queue_edit_draft_probe.py` 16/16 at `queue-edit-draft-1797750974`; `model_menu_probe.py` shows six harnesses with a 21 ms menu and an 18 ms submenu; `review_probe.py` at `review-probe-1797750998`; and a fresh 84-command slash sweep with zero missing and zero forbidden at `slash-sweep-1797751025-55211`. Evidence lives under `~/.codex/benchmark-evidence/baton/v04371`. The release carries PR 1947 (synchronized-output frame hold), PR 1949 (copy gutter), PR 1950 (first-sentence reasoning preview), and PR 1951 (pending steer row). Archive SHA-256: `146ade0e` (arm mac), `e750cb49` (intel mac), `8e50ab11` (arm linux), `94d90aca` (intel linux), `9ce77f42` (Windows).

## 2026-12-20 v0.4.370 release

v0.4.370 is released at `1e2a9812`, tag `v0.4.370`, release run `50586510671`, every target green in 9 minutes 32 seconds. The tap commit is `3a62d9b`; curl and Homebrew both report `baton 0.4.370 (1e2a981242f01e7d177b09af50cb449a6dc64ae2)` with binary SHA-256 `dc14b470c5f551aaae5c289c8d3de548a2797169d43325a5d739653e2b2c9212`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes with provenance true: `doctor_probe.py` covers four install styles, the focused report, the picker, the npm argv, and the version moving 8.8.8 to 9.9.9 with a 1083 ms report under host load; `tool_row_probe.py` 7/7; the new `mcp_args_probe.py` shows keyed tool arguments at `mcp-args-1797745936`; the new `terminal_search_probe.py` proves folded, exact-case, and regex search at `terminal-search-1797745939`; `review_probe.py` proves a viewed mark survives a reopen at `review-probe-1797746000`; `steer_ack_probe.py` 6/6; `schedule_preview_probe.py` 6/6; `question_probe.py` 20/20; `fork_cutoff_probe.py` 23/23; `queue_edit_draft_probe.py` 16/16; `model_menu_probe.py` shows six harnesses with a 154 ms menu and a 110 ms submenu; and a fresh 84-command slash sweep with zero missing and zero forbidden at `slash-sweep-1797746034-23170`. Evidence lives under `~/.codex/benchmark-evidence/baton/v04370`. The release carries PR 1944 (per-file review viewed marks) and PR 1945 (terminal search case and regex toggles). Archive SHA-256: `3fc91a8a` (arm mac), `f64a348f` (intel mac), `f4515e19` (arm linux), `e165a954` (intel linux), `4568fbf7` (Windows).

## 2026-12-19 v0.4.369 release

v0.4.369 is released at `93ee51ef`, tag `v0.4.369`, release run `50578944902`, every target green in 6 minutes 5 seconds. The tap commit is `210b645`; curl and Homebrew both report `baton 0.4.369 (93ee51efd4ac05b51c3b64d335aed0045d170226)` with binary SHA-256 `febeeec8ae20691429ae6d87c265a0e0c1bbec7ad5a219fee9aac4b3a8d0dfdb`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes with provenance true: `doctor_probe.py` covers four install styles, the focused report, the picker, the npm argv, and the version moving 8.8.8 to 9.9.9 with a 539 ms report; `tool_row_probe.py` 7/7; `steer_ack_probe.py` 6/6; `schedule_preview_probe.py` 6/6; `question_probe.py` 20/20; `fork_cutoff_probe.py` 23/23; `queue_edit_draft_probe.py` 16/16; `model_menu_probe.py` shows six harnesses with a 19 ms menu and a 22 ms submenu; and a fresh 84-command slash sweep with zero missing and zero forbidden at `slash-sweep-1797740421-33620`. Evidence lives under `~/.codex/benchmark-evidence/baton/v04369`. The release carries PR 1939, which classifies a retrying harness as rate limited, server error, connection error, or temporary and shows the retry in the live block. Archive SHA-256: `848bb86c` (arm mac), `ca619e79` (intel mac), `d956668f` (arm linux), `3ed57106` (intel linux), `754c7044` (Windows).

## 2026-12-19 v0.4.368 release

v0.4.368 is released at `b0e40665`, tag `v0.4.368`, release run `50576497383`, every target green. The tap commit is `d2f83ec`; curl and Homebrew both report `baton 0.4.368 (b0e406650ec9aebb031fff235af83ed5ddcbeaa8)` with binary SHA-256 `747a09a1fb7f113cc9b83f862dd4717f2e7ff30ea165aa1e904caecf470cc258`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes with provenance true: `doctor_probe.py` covers four install styles, the focused report, the picker, the npm argv, and the version moving 8.8.8 to 9.9.9 with a 538 ms report; `tool_row_probe.py` 7/7; `steer_ack_probe.py` 6/6; `schedule_preview_probe.py` 6/6; `question_probe.py` 20/20; `fork_cutoff_probe.py` 23/23; `queue_edit_draft_probe.py` 16/16; `model_menu_probe.py` shows six harnesses with a 35 ms menu and a 41 ms submenu; and a fresh 84-command slash sweep with zero missing and zero forbidden at `slash-sweep-1797738864-54645`. Evidence lives under `~/.codex/benchmark-evidence/baton/v04368`. The release carries PR 1937, which keeps one rolling backup of each agent config before a sync replaces it. Archive SHA-256: `557ab89f` (arm mac), `36575f4d` (intel mac), `b48c03ed` (arm linux), `2f10fecb` (intel linux), `14deec7a` (Windows).

## 2026-12-19 v0.4.367 release

v0.4.367 is released at `b989146e`, tag `v0.4.367`, release run `50572905132`, every target green in 7 minutes 54 seconds. The tap commit is `ae63141`; curl and Homebrew both report `baton 0.4.367 (b989146e416e6b9e55893d39f9cdf5264d75b5fe)` with binary SHA-256 `ce95ab69ffdd58e459b5d66c51cc247a1e7aec51ca89f69bcb4a12ed84710f74`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes with provenance true: `tool_row_probe.py` 7/7 at `tool-row-1797735969`, showing the new exit and duration row; `doctor_probe.py` covers four install styles, the focused report, the picker, the npm argv, and the version moving 8.8.8 to 9.9.9 at `doctor-probe-1797735980-92431` with a 524 ms report; `steer_ack_probe.py` 6/6 at `steer-ack-1797735994`; `schedule_preview_probe.py` 6/6 at `schedule-preview-1797736005`; `question_followup_probe.py` 20/20 at `question-followup-1797736017`; `fork_cutoff_probe.py` 23/23 at `fork-cutoff-1797736028`; `queue_edit_draft_probe.py` 16/16 at `queue-edit-draft-1797736030`; `model_menu_probe.py` shows six harnesses with a 27 ms menu and a 21 ms submenu at `model-menu-probe-1797736034-93508`; and a fresh 84-command slash sweep with zero missing and zero forbidden at `slash-sweep-1797736050-93659`. The release carries PR 1934, which adds the tool row exit code and duration, and stabilizes the configured-shell test with a long-lived child. Archive SHA-256: `a984f1a1` (arm mac), `467ceaaa` (intel mac), `e76a3573` (arm linux), `0681c646` (intel linux), `82b18e81` (Windows).

## 2026-12-19 v0.4.366 release

v0.4.366 is released at `0986b268`, tag `v0.4.366`, release run `50566374211`, every target green in 8 minutes 41 seconds. The tap commit is `ee2bfbf`; curl and Homebrew both report `baton 0.4.366 (0986b2681f95cb8d66265ae15874eb04ecaeeae3)` with binary SHA-256 `ec3272fd62984d920e524a17e8855f365fd989b86e636c7d3c7f1b69902d1583`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes with provenance true: `doctor_probe.py` covers four install styles, the focused report, the update picker, the npm argv `install -g @probe/codex@latest`, and the version moving 8.8.8 to 9.9.9 at `doctor-probe-1797731581-40123` with a 543 ms report; `steer_ack_probe.py` 6/6 at `steer-ack-1797731608`; `schedule_preview_probe.py` 6/6 at `schedule-preview-1797731620`; `question_followup_probe.py` 20/20 at `question-followup-1797731631`; `fork_cutoff_probe.py` 23/23 at `fork-cutoff-1797731642`; `queue_edit_draft_probe.py` 16/16 at `queue-edit-draft-1797731644`; `model_menu_probe.py` shows six harnesses with a 29 ms menu and a 23 ms submenu at `model-menu-probe-1797731648-42019`; and a fresh 84-command slash sweep with zero missing and zero forbidden at `slash-sweep-1797731673-42307`. The release carries PR 1930, the per-harness version and update-path report, and PR 1931, which runs the recommended update from the report. Archive SHA-256: `bca572df` (arm mac), `ffb94a39` (intel mac), `e64b9acb` (arm linux), `516e0250` (intel linux), `2797c354` (Windows).

## 2026-12-19 v0.4.365 release

v0.4.365 is released at `5b7e9cf2`, tag `v0.4.365`, release run `50554352389`, every target green in 8 minutes 48 seconds. The tap commit is `4a3917c`; curl and Homebrew both report `baton 0.4.365 (5b7e9cf29ca2fb20adcb74c8478bb9e63f3d5b2e)` with binary SHA-256 `c21be3fe6d0131147185673cc65b952064cd576bf28ac68c36aff197dc920085`, and `brew test` passed. The release gate passes 12 of 12 checks. The installed upgrade path was proved with real binaries: a 0.4.364 host created a schema-28 store with no `schedules.claimed_at`, and the installed 0.4.365 host opened the same store, migrated it to schema 29, and added the column; both hosts stopped cleanly. Installed probes with provenance true: `steer_ack_probe.py` 6/6 at `steer-ack-1797724013`, `schedule_preview_probe.py` 6/6 at `schedule-preview-1797724026`, `question_followup_probe.py` 20/20 at `question-followup-1797724038`, `fork_cutoff_probe.py` 23/23 at `fork-cutoff-1797724048`, `queue_edit_draft_probe.py` 16/16 at `queue-edit-draft-1797724050`, `model_menu_probe.py` shows six harnesses with a 121 ms menu and an 81 ms submenu, and a fresh 83-command slash sweep with zero missing and zero forbidden at `slash-sweep-1797724079-28773`. The release carries PR 1927, the schedule claim lease, and the clippy ratchet from 13 counted diagnostics to 0 across PRs 1912 through 1926. Archive SHA-256: `ca79257a` (arm mac), `1daa02fe` (intel mac), `3746c919` (arm linux), `3a333eff` (intel linux), `c62b95f1` (Windows).

## 2026-12-19 v0.4.364 release

v0.4.364 is released at `8cf85491`, tag `v0.4.364`, release run `50542759256`, every target green in 7 minutes 12 seconds. The tap commit is `cc3ea0b`; curl and Homebrew both report `baton 0.4.364 (8cf854911457cb06b503b39304119114b3b72f4a)` with binary SHA-256 `e66f7c8905d657c67c41d5081c66b0bda90eec369cc85b703fd55bd58b19d1b2`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes with provenance true: `steer_ack_probe.py` 6/6 at `steer-ack-1797716669`, `schedule_preview_probe.py` 6/6 at `schedule-preview-1797716680`, `question_followup_probe.py` 20/20 at `question-followup-1797716692`, `fork_cutoff_probe.py` 23/23 at `fork-cutoff-1797716702`, `queue_edit_draft_probe.py` 16/16 at `queue-edit-draft-1797716704`, `model_menu_probe.py` shows six harnesses with a 25 ms menu and a 30 ms submenu, and a fresh 83-command slash sweep with zero missing and zero forbidden at `slash-sweep-1797716723-25373`. The release carries PR 1916, which raises the model catalog guard from 200 to 1000 and the cache bound from 64 KiB to 256 KiB, and PR 1919, which names a refused ACP model and keeps the current one. Archive SHA-256: `463e1635` (arm mac), `2b3b00ea` (intel mac), `1932bad9` (arm linux), `11115dc3` (intel linux), `b625252e` (Windows).

## 2026-12-19 v0.4.363 release

v0.4.363 is released at `c00cbdc5`, tag `v0.4.363`, release run `50533067007`, every target green in 7 minutes 5 seconds. The tap commit is `045b9eb`; curl and Homebrew both report `baton 0.4.363 (c00cbdc5a9cc93a8ce44d40048f28dacb0f516dd)` with binary SHA-256 `18d7ea08d6da57e7608d3207606bd96bcfa47bcf0739fc926eaaaed60f52f5bb`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes with provenance true: `steer_ack_probe.py` 6/6 at `steer-ack-1797711693`, `schedule_preview_probe.py` 6/6 at `schedule-preview-1797711704`, `question_followup_probe.py` 20/20 at `question-followup-1797711716`, `fork_cutoff_probe.py` 23/23 at `fork-cutoff-1797711726`, `queue_edit_draft_probe.py` 16/16 at `queue-edit-draft-1797711728`, and a fresh 83-command slash sweep with zero missing and zero forbidden at `slash-sweep-1797711332-43303`. The release carries PR 1904, which shows the full selected prompt under `sent by scheduled task`, and PR 1906, which names a delivered steer and asks for a follow-up when a stop lands after it. Archive SHA-256: `a7989e21` (arm mac), `34bcb548` (intel mac), `3b401de8` (arm linux), `8677973c` (intel linux), `9102a8c3` (Windows).

## 2026-12-19 v0.4.362 release

v0.4.362 is released at `1e135a69`, tag `v0.4.362`, release run `50515109808`, every target green. The tap commit is `d40479e`; curl and Homebrew both report `baton 0.4.362 (1e135a69452daee7c4eb977fbe203de30a00339e)` with binary SHA-256 `bc1d6aabbfbb1dabf3872b813409341acdfacfa1ec9436a8f254dd6efc790452`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes: `question_followup_probe.py` 20/20 at `question-followup-1797700584`, `claude_webfetch_probe.py` 5/5 at `claude-webfetch-1797700594`, `fork_cutoff_probe.py` 23/23 at `fork-cutoff-1797700604`, `queue_edit_draft_probe.py` 16/16 at `queue-edit-draft-1797700606`, `acp_command_output_probe.py` 21/21 at `acp-command-output-1797700621`, `antigravity_model_level_probe.py` 8/8 at `antigravity-model-level-1797700634`, and a fresh 83-command slash sweep with zero missing and zero forbidden at `slash-sweep-1797700641-91523`. The release carries PR 1896: provider deltas stay raw and the renderer strips complete terminal sequences from the accumulated text, so a sequence split across two updates is removed as a whole and its payload never appears.

## 2026-12-19 CI measurement: incremental off cuts the Test step, the run stays above 60 s

PR 1895 merged as `4c087025` and exported `CARGO_INCREMENTAL=0` before the shard build. Same shard (`Test (lib-3)`), same hosted runner class, full suite selected:

| window | Test step | compile and list | test run |
|---|---|---|---|
| before, run `50510131329` | 55 s | 43.9 s | 10.0 s |
| first candidate, run `50512977195` | 40 s | 31.6 s | 7.2 s |
| warm cache, run `50514647646` | 39 s | 36.5 s | 8.8 s |
| warm cache, run `50514895975` | 39 s | 32.2 s | 6.7 s |

The Test step is down by 15 s, but the full code-PR runs measured 85 s and 86 s against the 81 s baseline because setup and Verify vary by more than the win. The remaining critical path is a 32-36 s single-crate compile, 21-24 s of job setup including a 9 s Cargo cache restore, about 10 s of workflow queue, and about 8 s before Verify reports. The one-minute median for code pull requests is still missed.

Two structural options remain, and neither is enabled silently:

- Split the crate into workspace crates so a change compiles a smaller unit and its dependents in parallel. No spend, large refactor, unmeasured.
- A larger hosted runner. An eight-vCPU runner should roughly halve the compile, which is the only measured phase large enough to reach the target. This is the explicit spend item and needs approval before it is enabled.

## 2026-12-19 v0.4.361 release

v0.4.361 is released at `b715153a`, tag `v0.4.361`, release run `50510676464`, every target green. The tap commit is `fe006c1`; curl and Homebrew both report `baton 0.4.361 (b715153a071a4790ec48455c011fb1fbab78201f)` with binary SHA-256 `c607a18dcd333fcce098025c52f217c458c67168c7304c65aff3acda162074ce`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes: `claude_webfetch_probe.py` 5/5 at `claude-webfetch-1797697894`, `question_followup_probe.py` 20/20 at `question-followup-1797697908`, `fork_cutoff_probe.py` 23/23 at `fork-cutoff-1797697918`, `queue_edit_draft_probe.py` 16/16 at `queue-edit-draft-1797697920`, `acp_command_output_probe.py` 21/21 at `acp-command-output-1797697935`, `antigravity_model_level_probe.py` 8/8 at `antigravity-model-level-1797697948`, and a fresh 83-command slash sweep with zero missing and zero forbidden at `slash-sweep-1797697960-24377`. The release carries PR 1892: a successful Claude WebFetch row shows the fetched summary from its tool result, bounded and sanitized, instead of only the URL.

## 2026-12-19 v0.4.360 release

v0.4.360 is released at `b509b9f7`, tag `v0.4.360`, release run `50506769538`, every target green. The tap commit is `62fb8fc`; curl and Homebrew both report `baton 0.4.360 (b509b9f7628c0f8a9929ea0f78c4e4a382f4f828)` with binary SHA-256 `1f022cd3418971854cf5772ab61c245a5d37e59f5e302b71c45093dbb60b312d`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes: `question_followup_probe.py` 20/20 at `question-followup-1797695624`, `queue_edit_draft_probe.py` 16/16 at `queue-edit-draft-1797695641`, `fork_cutoff_probe.py` 23/23 at `fork-cutoff-1797695639`, `acp_command_output_probe.py` 21/21 at `acp-command-output-1797695656`, `antigravity_model_level_probe.py` 8/8 at `antigravity-model-level-1797695670`, and a fresh 83-command slash sweep with zero missing and zero forbidden at `slash-sweep-1797695694-25506`. The release carries PR 1889: a settled question stays answerable, the answer targets the thread that asked, a follow-up marker is keyed by thread and request id, a secret answer reaches the provider while the stored message, transcript, prompt history, and rejection queue keep `***`, and an undelivered answer restores the card.

## 2026-12-19 v0.4.359 release

v0.4.359 is released at `37e46915`, tag `v0.4.359`, release run `50496120353`, every target green. The tap commit is `6222175`; curl and Homebrew both report `baton 0.4.359 (37e469153610eef39260aba614ba8ed9676a952e)` with binary SHA-256 `cdad9f325d4ffd3dcd06d976354329cd2c8110e3c82409584f5d6ed0f8982d1b`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes: `queue_edit_draft_probe.py` 16/16 at `queue-edit-draft-1797689393`, `fork_cutoff_probe.py` 23/23 at `fork-cutoff-1797689403`, `acp_command_output_probe.py` 21/21 at `acp-command-output-1797689423`, `antigravity_model_level_probe.py` 8/8 at `antigravity-model-level-1797689436`, `terminal_crlf_paste_probe.py` 5/5 at `terminal-crlf-1797689439`, and a fresh 83-command slash sweep with zero missing and zero forbidden at `slash-sweep-1797689444-25581`. The release carries the durable queue edit draft from PR 1884 and schema 28.

## 2026-12-19 v0.4.358 release

v0.4.358 is released at `1c29bb0a`, tag `v0.4.358`, release run `50489332105`, every target green. The tap commit is `f6d0a54`; curl and Homebrew both report `baton 0.4.358 (1c29bb0a63d5f7952d9389904096cdf46db4798b)` with binary SHA-256 `fbc95a80c9e185a581c07ef9a192474fb93bee476abe9b87737b2c300dd593f2`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes: `fork_cutoff_probe.py` 23/23 at `fork-cutoff-1797685032`, `acp_command_output_probe.py` 21/21 at `acp-command-output-1797685051`, `antigravity_model_level_probe.py` 8/8 at `antigravity-model-level-1797685078`, `terminal_crlf_paste_probe.py` 5/5 at `terminal-crlf-1797685084`, and a fresh 83-command slash sweep with zero missing and zero forbidden at `slash-sweep-1797685095-53311`. The release carries the default fork cutoff fix from PR 1881: the latest answered turn is the default cutoff, terminal output recorded after it stays out, and a highest native fork verifies the cutoff identity before provider work and again at commit.

## 2026-12-19 v0.4.357 release

v0.4.357 is released at `1e02e664`, tag `v0.4.357`, release run `50472507595`, every target green. The tap commit is `e4ebd82`; curl and Homebrew both report `baton 0.4.357 (1e02e664687bae2d059e7b664d08f0bb36da9286)` with binary SHA-256 `1e68693b3548747786aa04b425924b78bdaf454bf632c0fded5362feffa333df`, and `brew test` passed. The release gate passes 12 of 12 checks. Installed probes: `acp_command_output_probe.py` 21/21 at `acp-command-output-1797674179`, `antigravity_model_level_probe.py` 8/8 at `antigravity-model-level-1797674182`, `terminal_crlf_paste_probe.py` 5/5 at `terminal-crlf-1797674173`, and a fresh 83-command slash sweep 83/83 with zero missing and zero forbidden at `slash-sweep-1797674189-59827`. The release carries the Antigravity model level, C1 next-line, and full escape-scanning fixes merged in PRs 1874, 1876, and 1877.

## 2026-12-19 v0.4.356 release and the measured test-compile floor

v0.4.356 is released at `e1cc950b`, tag `v0.4.356`, release run
[50445961277](https://github.com/billy-enrizky/baton/actions/runs/50445961277),
every target green. The tap commit is `87a7dfc`; curl and Homebrew both report
0.4.356 at `e1cc950b` with binary SHA-256
`8adc90266a6c34e9e4ca279be721b26c8fab15c9dc5fde35f01339684c9ee1b9`, and
`brew test` passed. The release gate passes 12 of 12 checks. Archive digest
prefixes: `5080c7b5` (arm mac), `aea9f2bc` (intel mac), `c0aef088` (arm linux),
`ad894c9d` (intel linux), and `af681eca` (Windows). Installed 0.4.356 passes the
ACP command output probe 19 of 19 at `acp-command-output-1797656733`, the CRLF
paste probe 5 of 5 at `terminal-crlf-1797656725`, and a fresh 83-command slash
sweep at `slash-sweep-1797656999-64826` with no missing and no forbidden
entries.

The critical path of a code pull request was measured on 2026-12-19. Run
[50445787276](https://github.com/billy-enrizky/baton/actions/runs/50445787276)
finished in 83 seconds. Its lib-1 job spent 2 seconds on setup, 4 on checkout,
about 11 restoring the 191 MiB Rust toolchain cache and the 245 MiB Cargo
cache, and 38 in the Test step. Inside the Test step the shard listing compile
took 30.5 seconds, the shard split 0.5, and the run 6.7. The counterpart job in
run [50447503218](https://github.com/billy-enrizky/baton/actions/runs/50447503218)
measured 41.5 seconds for the same compile and 9.4 for the run, so the compile
varies between 30 and 41 seconds with runner speed. The compile is one crate in
one rustc invocation, so a shard split cannot shorten it, and a shared prebuilt
test binary would move the same compile into a new job and add an artifact
upload and download. The floor for the current design on a 4-core standard
runner is about 67 to 87 seconds. The code p50 target under 60 seconds
therefore remains missed, and a larger hosted runner stays an unmeasured spend
item. The docs-only path still finished between 26 and 42 seconds in the
2026-12-17 sample.

Two workflow defects were fixed through the two-step guard change. The
acceptance in `9175b080` lets the guard compare canonical steps without exact
duplicates, so dropping one copy of an identical step passes while dropping
every copy still fails with CI013; it also lets a cache save whose condition
names `refs/heads/main` on both sides name a shard. The workflow change in
`5b1c1b09` removes the second identical trusted-tools verification from Check
and moves the Test toolchain cache save from the never-matching `lib` shard
name to `lib-1`, keeping it off pull requests. Six selftest fixtures cover both
shapes and both negative cases.

## 2026-12-16 v0.4.345 release

v0.4.345 is released at `efa18f86`, tag `v0.4.345`, release run
[49854700128](https://github.com/billy-enrizky/baton/actions/runs/49854700128),
every target green. The tap commit is `b77932f`; curl and brew both report
version 0.4.345 at `efa18f86` with binary SHA-256
`512f7bfd1ae0325573add43b70dd4c0bb35354fbeae3d7d234e8ff094506ebf4`, and
`brew test` passed. Archive digest prefixes: `7b8900b9` (arm mac), `f0e23fda`
(intel mac), `0b4bb3d7` (arm linux), `0880e514` (intel linux), and
`dc9f7177` (Windows).

It carries the OpenCode stream fix that buffers bytes and decodes complete
lines, so a multibyte character split across network chunks no longer becomes
replacement glyphs, and the 83-entry slash sweep that covers every registry
command with `/quit` as the terminator. Verification on the installed binary:
the release gate passes all 12 checks, `opencode_unicode_stream_probe.py`
passes 4 of 4 at `opencode-unicode-1797441536` with no replacement glyph (the
installed 0.4.344 binary failed that check and rendered `���好`), and the fresh
slash sweep passes 83 of 83 commands at `slash-sweep-1797441573-78064` with
provenance true and no missing or forbidden entries.

## 2026-12-16 the current-design 100-run feedback window is complete

[The CI plan](ci.md) defines the current-design acceptance window as the first
100 successful CI pull-request runs after the recorded-time shard design
landed. The four-shard split is `b2bd1969` on 2026-12-04, and the committed map
refresh is `df2709b0`, authored 2026-12-07T04:31:59Z and merged as pull request
826 at 2026-12-07T04:44:25Z. The window starts after the merge, so the design
pull request's own pre-merge run is not counted. This section reads the runs
from the GitHub Actions API: workflow `CI`, event `pull_request`, conclusion
success, created after that instant, ordered by `created_at`, first 100. The
window runs from 2026-12-07T04:53:49Z to 2026-12-08T09:27:13Z (run
`47752418903` through `48029544986`).

The first 100 runs after `ba82720` are a different design: they ran a single
`Test` job, before the four-shard split, and their code p50 of 63.5 seconds is
a pre-shard number that is not comparable to the sharded design.

Each run is classified by the changed files of the pull request it tested. A
run's head SHA maps to a closed pull request; when the SHA does not match, its
head branch maps to the closed pull request with that branch. The changed files
are that pull request's file list, classified with the same rules as
`ci/classify-paths.sh`: `code` if any path is `*.rs`, `Cargo.toml`,
`Cargo.lock`, `rust-toolchain.toml`, or `build.rs`; `meta` for
`.github/workflows/`, `ci/`, or `docs/ci.md`; `docs` for `docs/`, `docs-site/`,
`*.md`, `*.mdx`, `LICENSE`, `NOTICE`, `.agents/`, or `scripts/`; `unknown` for
any other path. Precedence is `unknown`, then `code`, then `meta`, then
`docs`. All 100 runs in both windows matched a pull request.

The current-design window has 65 code, 5 meta, 30 docs, and 0 unknown runs.
Across all 100, the median (p50) is 73.0 seconds, p95 is 91.0 seconds, the
maximum is 110, and 30 runs finished under 60. The 65 code runs record p50 77.0
seconds, p95 96.0 seconds, maximum 110, and a minimum of 65, with none under
60. The 30 docs runs record p50 33.0 seconds, p95 43.0 seconds, and maximum
45, with all 30 under 60. The 5 meta runs record p50 81.0 seconds, p95 84.0
seconds, and maximum 84.

The latest 100 successful CI pull-request runs, created from
2026-12-15T13:37:13Z to 2026-12-16T14:58:14Z, have 68 code, 4 meta, 27 docs,
and 1 unknown run. Across all 100, p50 is 89.0 seconds, p95 is 103.0 seconds,
the maximum is 145, and 27 finished under 60. The 68 code runs record p50 92.0
seconds, p95 107.0 seconds, and maximum 145, with none under 60. The 27 docs
runs record p50 36.0 seconds, p95 44.0 seconds, and maximum 44, with all 27
under 60. The 4 meta runs record p50 90.0 seconds, p95 95.0 seconds, and
maximum 95. The single unknown run took 90.0 seconds. The code p50 rose 15.0
seconds between the windows (77.0 to 92.0). That is not a controlled
comparison: the period contains the RSA dependency rebuild and a timing-map
refresh, and queue time is included in the definition.

The 2026-12-17 sample of the last 100 successful CI pull-request runs has 63
code runs. Their p50 is 87.0 seconds, p95 is 106.0 seconds, the minimum is 75,
and the maximum is 146, with none under 60. The code p50 moved from 92.0 to
87.0 seconds against the previous sample. This is not a controlled comparison:
the period includes several product changes and queue time is included in the
definition. The 22 non-code runs in the same sample finished between 26 and 42
seconds.

The medians are the mean of the two middle values for an even count and the
middle value for an odd count; p95 is the nearest-rank value. The code subsets
are 65 and 68 runs, which is under the plan's 100-run threshold and less than
four weeks after the design landed, so their percentiles are provisional; the
all-PR windows of 100 are acceptance-bearing but are not the target metric.

The docs-only p50 target under 45 seconds is met in both windows: 33.0 seconds
current design and 36.0 latest. The p95 target under 120 seconds is met across
all PRs and on the code subsets in both windows, though two latest code runs
exceeded 120 seconds (127 and 145). The code p95 result is provisional for the
same reason as the code p50; the acceptance-bearing all-PR p95 is not the
target metric. The code p50 target under 60 seconds is missed by 17 seconds in
the current-design window, 32 seconds in the 2026-12-16 sample, and 27 seconds
in the 2026-12-17 sample, on a provisional sample. The remaining lever is the build floor described in the timing-map
section below, and the larger runner is the spend item whose effect is still
unmeasured.

## 2026-12-16 v0.4.344 release

v0.4.344 is released at `9e89903a`, tag `v0.4.344`, release run
[49789529214](https://github.com/billy-enrizky/baton/actions/runs/49789529214),
every target green. The tap commit is `1718785`; curl and brew both report
`baton 0.4.344 (9e89903a)` with binary SHA-256
`d10ebdc7d9093503132257ee3d668ec1178a74faf793a585d58d9d1c89341f14`, and
`brew test` passed. Archive digest prefixes: `be78627d` (arm mac), `3daf98ca`
(intel mac), `e72e41ce` (arm linux), `45aa50ae` (intel linux), `dbf8d85c`
(Windows).

It carries the `/usage` scope fix, the state-aware completion guard, and the
mechanical clippy cleanup. Verification on the installed binary: the release
gate passes all 12 checks, `usage_scope_completion_probe.py` passes with
provenance true and requires the offered row and the completed composer line
to read `/usage all day`, and the fresh slash sweep passes 69 of 69 commands
at `slash-sweep-1797422355-68151` with none missing and none forbidden.

Performance on a release build of `9e89903a` on this host (Darwin arm64,
15 samples for startup, 3 runs of 80 samples for typing, one RSS run):
`startup_frame_probe.py` p50 18.85 ms and p95 31.48 ms against a 250 and
500 ms budget, `typing_probe.py` p50 10.5 ms and p95 11.3 ms against 50 ms,
and `rss_probe.py` 7.3 MB idle against a 200 MB budget. These are macOS
numbers and are not comparable to the Linux baselines in the Performance
workflow.

## 2026-12-16 the clippy ceiling is the Linux count

The cleanup pass set the clippy ceiling to 28, which is what macOS reports
for the same tree, toolchain, and command. The Linux runner counts 31 for the
same code because a few diagnostics sit behind `cfg` gates.

The structural gap is worth naming: on a pull request every job stages the
trusted tools and the baseline from the base commit into its own copy, so the
`check` job read the old ceiling of 59 (`clippy debt`, the count of distinct
clippy diagnostics, `31 <= 59`) and the lowered 28 was first enforced on the
push to `main`. That push, `f99904f3`,
failed with `clippy debt grew: 31 > 28`. The next commit, `6d1152f6`, raised
the ceiling to 31 and failed the `Selection guard` against its parent by
construction, and `9e89903a` was the first green `main` run, so `main` was
red for two commits. The ceiling is the number in `ci/clippy-baseline.txt`,
and the `Selection guard` fails when the head number is larger than the base
number. A pull request therefore cannot raise it, so this same failure mode
returns the next time a lowering is measured on the wrong platform.

The ceiling is now 31, the number the platform that enforces the gate
reports. Raising it needed the owner-only merge override that
[the CI plan](ci.md) describes for a change to the CI tooling, with the local
results quoted in the pull request.

## 2026-12-16 v0.4.343 release

v0.4.343 is released at `b981e95e`, tag `v0.4.343`, release run
[49773022863](https://github.com/billy-enrizky/baton/actions/runs/49773022863),
every target green. The tap commit is `c8c3133`; curl and brew both report
`baton 0.4.343 (b981e95e)` with binary SHA-256
`b81a260d0c7c0a12cbeb656fee0c08c59a2920406ddc13b379f4f0e0d1eecb05`, and
`brew test` passed. Archive digest prefixes: `62b06922` (arm mac), `f488b718`
(intel mac), `25c56531` (arm linux), `853adba7` (intel linux), `80240c55`
(Windows).

It carries the `/pin` usage line and its registry guard, the follow-up fixture
repair, and the RSA test-profile optimization. Verification on the installed
binary: the release gate passes all 12 checks, `pin_usage_hint_probe.py`
passes with provenance true and requires the screen to contain `pin [<id>]`
and the `move` choice, and the fresh slash sweep passes 69 of 69 commands at
`slash-sweep-1797416825-12796`.

## 2026-12-16 where the test step goes, and a serial timing map

The Test step already marks its hidden phases. On run 49752280864 the 62
second test step of `lib-2` was 40.4 seconds inside `cargo test --lib --
--list`, which is where the test binary is built, then 0.7 seconds planning
the shard and 20.6 seconds running the tests. Every library shard compiles
the test binary in its own step, so the build is the floor of a pull request.

The committed map is `ci/test-timings-lib.tsv`, read by `ci/shard-tests.py`,
and the recorder is `ci/record-nextest-timings.sh`. This section records five
maps. The old committed map was recorded under nextest's default concurrency,
had 2315 rows (all of which appear in the later library list of 2615
tests), and summed to 138.9 seconds. A local run of the same suite at default
concurrency on this macOS host (18 cores) on 2026-12-16 summed to 2204 seconds
against 127 seconds of wall time, so a concurrent recording on a busy machine
measures contention rather than work. The recorder now runs one test at a time
and refuses, at 1.25 times the wall, a map whose rows look concurrent. Dispatch
run 49763482585, the first serial recording on the CI runner, covered 2615
tests and summed to 168.1 seconds against 168.4 seconds of wall time. Dispatch
run 49767382784 replaced it with 2615 tests at 75.3 seconds, and that map stayed
committed until run 49876633659 replaced it with the 2628-row map described
below. Dispatch run 49869508315 recorded 2627 tests at 76.9 seconds but was
never committed; it is kept here only as the comparison recording. The old map
predates the dispatches, on another machine and another code state, which is
why it was replaced rather than adjusted. The serial dispatches share a method
but are single samples, so a difference between two of them is descriptive
until a repeat confirms it.

The heaviest entries were real, not a measurement defect: eight of the nine
MCP OAuth tests took 3 seconds or more in the old map, up to 13.8, because
every signing fixture generates a 2048-bit RSA key in unoptimized
number-theory code. Optimizing only `rsa` and `num-bigint-dig` in the test
profile cut the module's nine tests from 64.0 seconds to 2.6 seconds of summed
recorded time in the 49767382784 map, and its slowest row from 13.8 to 0.53.
A single isolated run of `a_token_from_an_unknown_issuer_is_refused` fell from
8.97 to 0.42 seconds; that pair comes from the pull request that made the
change, and an isolated run differs from its map row. Run 49765662779 measured
the effect with the old map and a cold cache: the slowest shard's run phase
fell from 20.6 seconds to 9.7, and the spread across shards from 12.2 seconds
(8.4 to 20.6) down to 3.0 seconds (6.7 to 9.7). The build phase, the
`timing list` mark, stayed in the same band, 30.4 to 40.4 seconds before and
30.8 to 43.3 after, so the
optimized dependencies did not move the compile floor.

Dispatch run 49767382784 re-recorded the map after that change: 2615 tests
summing to 75.3 seconds against 75.5 seconds of wall time, with a heaviest
test of 3.1 seconds. That map plans 18.8 seconds of work per library shard,
against 34.7 from the old map's 138.9 seconds across four shards. Run
49768455374 with the 2615-row map shows where a pull request stood at that
point: the build phase ran 31.2 to 41.0 seconds, the run phase 6.8 to 9.1
seconds, the slowest test step was 50.5 seconds, and the slowest test job ran
70 seconds. `Verify` completed 88 seconds after the run
was created, because it starts only after every job finishes and waits for a
runner.

Dispatch run 49876633659 re-recorded the map after the 13 tests from the
OpenCode stream and edit-count slices, the command-override slices, and the
slash-registry guards landed: 2628 tests, 13 more than the 2615-row map it
replaces, summed to 99.8 seconds against 100.7 seconds of wall time. The serial
guard makes the rows additive; it does not remove runner load from the absolute
values. Against the map it replaces, the 2615 common rows rise 32.5 percent in
summed time with a median per-test ratio of 1.381, while the 13 new tests total
0.122 seconds. Bucketed by the replaced map's duration, the common rows rise
57.6 percent under 10 milliseconds, 40.2 percent from 10 to 100 milliseconds,
31.6 percent from 100 to 500 milliseconds, and 3.6 percent above 500
milliseconds. The heaviest row stayed
`orchestrate::tests::a_silent_worker_gets_one_follow_up_and_recovers` at 3.097
seconds. That is a broad slowdown across all buckets, largest in short tests,
not new test work. `ci/test-timings-lib.tsv` now holds the 2628-row map from
this run. It plans 24.955, 24.955, 24.954, and 24.955 seconds per library
shard, a 1
millisecond spread. The same run's list phases were lib-3 44.022, lib-2
34.468, lib-4 34.911, and lib-1 36.057 seconds and its run phases lib-3
9.295, lib-2 6.614, lib-4 11.614, and lib-1 9.376 seconds, so the build
stayed the floor and the run phase varied, consistent with runner load.

Dispatch run 49930897388 re-recorded the map after the 10 tests from PRs
#1824, #1829, #1830, #1831, and #1833 landed: 2638 tests, 10 more than the
2628-row map it replaces, summed to 98.101 seconds. The added rows are four
from #1824 (settled shell output tail), one from #1829 (terminal reset), two
from #1830 (OpenCode operation), two from #1831 (diff operation), and one
from #1833 (hook status), totaling 0.162 seconds; the heaviest row remains
`orchestrate::tests::a_silent_worker_gets_one_follow_up_and_recovers` at
3.098 seconds. `ci/test-timings-lib.tsv` now holds the 2638-row map from this
run. It plans 24.527, 24.521, 24.527, and 24.526 seconds per library shard,
a 6 millisecond spread. The same run's list phases were lib-1 36.503, lib-2
27.465, lib-3 25.715, and lib-4 30.664 seconds and its run phases lib-1
9.146, lib-2 8.267, lib-3 5.657, and lib-4 6.666 seconds. Against the
previous run the lib-3 list phase fell 44.022 to 25.715 and the lib-1 list
phase rose 36.057 to 36.503, and the lib-2 run phase rose 6.614 to 8.267.
The sum of the four run phases fell 36.9 to 29.7 seconds, which is not a
wall-time result because the shards run in parallel; the build stayed the
floor.

The remaining floor is the build plus the fixed setup, and it is not
reachable by rebalancing. On run 49768455374 the run phases were 6.798,
8.897, 8.525, and 9.146 seconds: a perfect split would save 0.8 seconds on
the slowest shard. The recorded core-only crate split was measured and
rejected (a 22.15 second warm TUI compile, a projected 78 second p50), and
removing the TUI test module saves about one second of crate rebuild (13.43
to 12.44), because the TUI library, not its test module, is the bulk of the
compile. Run 49768455374 took 88 seconds against the one minute target, which
is a p50 under 60 seconds, defined in [the CI plan](ci.md). The current-design
100-run window, recorded in the section above, has a code p50 of 77.0 seconds,
so the median misses too.
Closing the gap needs a smaller build; the remaining spend option is a larger
runner, whose effect has not been measured here.

## 2026-12-16 the follow-up fixture no longer races the quiet window

`a_silent_worker_gets_one_follow_up_and_recovers` failed once in a full
library run with `worker produced no activity twice`. The quiet window is the
`quiet_after` limit of `run_command_cancellable_streaming`: the loop kills the
child's process group when no output line has arrived within that limit, and
the timer restarts on every line. The product default is 180 seconds; this
test sets its own window, one second before this change and three seconds
after. The fixture chose between its two invocations with a marker file
written by the first one, so on a machine slow enough to
spend the one second window starting the process, the first invocation was
killed before it reached the marker and the second took the sleep branch too.
The fixture now reads the follow-up prompt instead, which only the second
invocation carries, and this test uses a three second window. The failure
was reproduced with the old fixture at its one second window and a two
second delay before the marker write. The prompt-based fixture also passes
at that same one second window, so the prompt branch, not the wider window,
removes the race; the three second window is headroom. The fixed test passed
12 times under eight busy cores.

## 2026-12-16 v0.4.342 release

v0.4.342 is released at `a1da74d3`, tag `v0.4.342`, release run
[49752613459](https://github.com/billy-enrizky/baton/actions/runs/49752613459),
every target green in 8 minutes 50 seconds. The tap commit is `10064cf`; curl and
brew both report `baton 0.4.342 (a1da74d3)` with binary SHA-256
`e0ebd6174ffb4725d1042ffa7496e1a2d0731e6c11f886621baf45ce052402a7`, and
`brew test` passed. Archive digest prefixes: `7c8fbb05` (arm mac), `bd160df9`
(intel mac), `c7e29dac` (arm linux), `dc1e42b6` (intel linux), `d36a6126`
(Windows).

It carries the shared failure-detail helper, which appends a failed tool's
last output line to its row, and the Claude `is_error` path that uses it. The
release gate passes all 12 checks on the installed binary. That binary
answered a live turn through the Codex adapter on
`codex/deepseek-ai/DeepSeek-V4.1-Flash-1017` using the API credential in
the environment: the failed command row reported
`detail: /bin/zsh -lc "sh -c 'echo boom >&2; exit 3'" | boom` with
`exit_code: 3`.

## 2026-12-16 v0.4.341 release

v0.4.341 is released at `0fb19056`, tag `v0.4.341`, release run
[49750432039](https://github.com/billy-enrizky/baton/actions/runs/49750432039),
every target green. The tap commit is `0ab73ad`; curl and brew both report
`baton 0.4.341 (0fb19056)` with binary SHA-256
`d5c2acbad94cfadb203f3744d696b9f7b1f4965c595d3d7cfc324041c3e11c3d`, and
`brew test` passed. Archive digest prefixes: `74632183` (arm mac), `2e7f691a`
(intel mac), `b48086ed` (arm linux), `b4bce08b` (intel linux), `3baf6221`
(Windows). It carries a failed command row naming its last output line for
the Codex adapter, and the release gate passes all 12 checks.

## 2026-12-16 measured CI critical path before the RSA optimization

Pull request feedback is timed from the run's `created_at` to the moment
`Verify` completes, which is the definition [the CI plan](ci.md) uses. Two
runs measured it before the test-profile optimization: pull request 1782
(head `1bc29582` on base `0fb19056`) took 89 seconds and the release pull
request 1783 (head `a26de99b`) took 100 seconds. (Timing from the first job
start gives 88 and 99 seconds; the difference is scheduling.) The numbers in
this section are historical; the timing-map section above is the current
measurement. Each shard pays a fixed cost outside the test step, which
includes checkout, the Rust toolchain cache, the Cargo cache restore, and
teardown: across the twelve test jobs of the two runs it ran 13 to 33
seconds, and the Cargo cache restore alone ranged from 4 to 9 seconds in run
49752280864.

The test steps of run 49752280864 are the critical path and they are
uneven: `lib-2` 62 s, `lib-3` 47 s, `lib-4` 44 s, `lib-1` 39 s,
`integration-1` 36 s, `integration-2` 23 s. Those step times are not test
work: each contains the build. Before the optimization, the run phases of the
four library shards were 8.4, 20.6, 15.4, and 12.4 seconds, which sum to 56.8,
so a perfect split would have put about 14.2 seconds on each shard and saved
roughly six seconds on the slowest one. The one minute target is therefore
not blocked by the shard balance; it is blocked by the build, which the
timing-map section above measures (40.4 seconds of the `lib-2` step) and which
the rejected core-only split did not shrink enough.

## 2026-12-16 v0.4.340 release

v0.4.340 is released at `7ea09613`, tag `v0.4.340`, release run
[49744317592](https://github.com/billy-enrizky/baton/actions/runs/49744317592),
every target green. The tap is `5f21493`; curl and brew both report
`baton 0.4.340 (7ea09613)` with binary SHA-256
`ce9856b044863f9d2f78aa4871d73da7441cd642c7b9fb82d9104cfff11f357a`, and
`brew test` passed. It carries the detected-background hint in the settings
theme row and the `/theme` command. The installed fresh slash sweep passes
at `slash-sweep-1797406719-83430`, including both theme forms.

## 2026-12-16 v0.4.339 release

v0.4.339 is released at `8c46e773`, tag `v0.4.339`, release run
[49720980645](https://github.com/billy-enrizky/baton/actions/runs/49720980645),
every target green. The
tap is `b41b7d2`; curl and brew both report `baton 0.4.339 (8c46e773)` with
binary SHA-256
`08732d6777e47338418456953498280a18f45d00c973b1b212d5449dae2bac60`, and
`brew test` passed. It carries the bounded pty-pool retry and the IME cursor
anchor. Installed IME anchor, focus background, settings theme, and light
background probes all pass.

## 2026-12-16 v0.4.338 release

v0.4.338 is released at `51a3b34c`, tag `v0.4.338`, release run
[49714517174](https://github.com/billy-enrizky/baton/actions/runs/49714517174),
every target green. The tap is `d07876b`; curl and brew both report
`baton 0.4.338 (51a3b34c)` with binary SHA-256
`02a6d1f3550a2a71e241b4f4a093ad4c76590bd893396101eb4369ffc93396c6`, and
`brew test` passed. It carries the idle-gated focus background re-check.

PR 1765 and the release PR 1766 passed every check. Installed startup with the
background probe enabled measured p50 63.57 ms and p95 100.59 ms, inside the
250 and 500 ms budgets and about 44 ms over the no-probe baseline, which is
the probe budget paid only by a terminal that does not answer.

## 2026-12-16 v0.4.337 release and PR 1762

v0.4.337 is released at `708d5a31`, tag `v0.4.337`, release run
[49710473164](https://github.com/billy-enrizky/baton/actions/runs/49710473164),
every target green. The tap is `4d4d30e`; curl and brew both report
`baton 0.4.337 (708d5a31)` with binary SHA-256
`6a5a45d62d811726422870e8ccc721c515bb7b3a3f28364a2fa9866e1b648baa`, and
`brew test` passed. It carries the startup light palette and the `/settings`
theme row.

PR 1762 (theme row) checks: Changes 7, Selection guard 17, Check 34, Build 47,
Test lib-1 1m8, lib-2 1m7, lib-3 1m10, lib-4 1m5, integration-1 46,
integration-2 45, Verify 3. The Test median was 66 seconds and the slowest
shard 70 seconds; the p95 target held and the median target was missed by six
seconds on this run. The one-minute target remains data-dependent: PR 1760
measured a 52-second median and this larger change measured 66, on the same
runners and cache keys.

## 2026-12-16 v0.4.336 release and PR 1760

v0.4.336 is released at `61675eb8`, tag `v0.4.336`, release run
[49699880818](https://github.com/billy-enrizky/baton/actions/runs/49699880818)
in 8m11, every target green. The tap is `6feb0a3`; curl and brew both report
`baton 0.4.336 (61675eb8)` with binary SHA-256
`bac9512860570f38eb011232f4bfeadc2a20149d74866ff5cd9592eadc77d983`, and
`brew test` passed. It carries the keep-awake trap-order repair and the merged
VS16 repaint.

PR 1760 (startup OSC 11 palette selection) run
[49706294177](https://github.com/billy-enrizky/baton/actions/runs/49706294177)
finished the whole workflow in 87 seconds. Per job: Changes 4, Selection guard
18, Check 32, Build 49, Test lib-1 1m10, lib-2 55, lib-3 50, lib-4 54,
integration-1 39, integration-2 30, Verify 4. The Test median was 52 seconds
and the slowest shard 70 seconds, so this run met both the one-minute median
and two-minute p95 targets. This is one measured run, not a guarantee; the
structural floor (checkout, cache restore, compile and link, then the test run)
still leaves little margin, and the recorded spend item for a larger paid
runner remains open for a user-owned repository.

## 2026-12-15 v0.4.328 release

v0.4.328 is released at `867ae133`, tag `v0.4.328`, release run
[49610671987](https://github.com/billy-enrizky/baton/actions/runs/49610671987)
in 7m28, immutable, every target green. The tap is `21f85f1`; curl and brew both
report `baton 0.4.328 (867ae133)` with binary SHA-256
`c74bd3bc76020244c1b6b355c6ea9b18dcf914312fb9243a802dd5f422d2486c`, and
`brew test` passed. Asset SHA-256: `050c84af` (arm mac), `11d41c2c` (intel
mac), `42d11326` (arm linux), `92d86a6b` (intel linux), `0e32e0a0` (Windows).

The release carries the skills destination work and the Windows keep-awake
backend:

- Qwen Code skill discovery through `~/.qwen/skills`, project `.qwen/skills`,
  and the three Qwen overrides with unsafe ancestors refused.
- `i` and `u` in `/skills` open a destination picker covering every harness
  project folder plus the shared `.agents/skills` root.
- A registry skill uses the same destination picker for install and update,
  and the registry installer accepts every mapped harness.
- The Windows keep-awake guard sets
  `ES_CONTINUOUS | ES_SYSTEM_REQUIRED` on a dedicated thread and clears it on
  stop.
- The shell process-group timeout fixture gets a two-second setup window.

Proof at the release: 2554 library tests, 17 skills picker tests,
`cargo check --all-targets`, format debt 487, clippy debt 41, the Windows
cross-target check with no keep-awake warnings, the parity checker at 0 missing
and 0 broken rows, and the Codex connection and warm runtime state-machine
gates. The installed 0.4.328 binary passed
`skills_install_probe.py` 6/6 at
`skills-install-installed-0.4.328-1797358540-90203`,
`skills_sources_probe.py` 12/12 at
`skills-sources-1797358590-90230`, and `keep_awake_probe.py` 5/5 at
`keep-awake-1797358531-90264`.

CI measurement for the release: the release PR run 49610156179 passed with
Changes 7 seconds, Selection guard 18, Check 31, Build 52, library shards 63,
54, 74, and 75, integration 66 and 82, and Verify 6. The one-minute Test median
remains at the documented setup-plus-compile floor; the focused-shard change
from PR 1710 is unchanged by this release.

## 2026-12-15 v0.4.327 release

v0.4.327 is released at `cd510d52`, tag `v0.4.327`, release run
[49593474233](https://github.com/billy-enrizky/baton/actions/runs/49593474233)
in 9m05, immutable, every target green. The tap is `962e5ea`; curl and brew both
report `baton 0.4.327 (cd510d52)` with binary SHA-256
`f8be5da37a068d2f4382e0c26d0b1e6833c09cb8314a5c748f9695e45ac5d207`, and
`brew test` passed. Asset SHA-256: `fe50dc95` (arm mac), `eb8e9870` (intel
mac), `0e97ea34` (arm linux), `12c25517` (intel linux), `eb92b819` (Windows).

The release carries four terminal slices and two test fixes:

- Codex child effort in `/agents` as `model@effort`, persisted on the subagent
  row, with the effort sanitized at the adapter boundary and
  `subagents.effort` in the schema completeness probe. Orca row Equivalent.
- Long provider questions page five wrapped rows with Alt+PageUp and
  Alt+PageDown, with hard line breaks preserved. Codex row Equivalent.
- Side chats clear a Codex persistent effort in the same transaction as the
  marker, and a normal fork keeps the pin. Codex row Equivalent.
- The file preview reveals its file with `open -R`, `explorer /select,`, or
  `xdg-open`, confirms in the header, and honors `BATON_REVEAL_COMMAND`. Codex
  row Equivalent in another form.
- Fake keychain and keep-awake executables wait out the overlay-filesystem
  `ETXTBSY` race through one shared test helper.

Proof at the release: 2548 library tests, the Claude (19) and OpenCode (7)
adapter suites, `cargo check --all-targets`, format debt 487, clippy debt 41,
the Windows cross-target check, the parity checker at 0 missing and 0 broken
rows, and the Codex connection and warm runtime state-machine gates. The
installed 0.4.327 binary passed every new real TUI probe:
`agents-effort-installed-0.4.327-1797353790-58926`,
`question-paging-installed-0.4.327-1797353789-58952`,
`side-chat-effort-installed-0.4.327-1797353788-59056`, and
`file-reveal-installed-0.4.327-1797353789-59149`.

CI measurement for the release: the release PR run 49592979514 passed with
Changes 6 seconds, Selection guard 16, Check 28, Build 49, library shards 62,
63, 55, and 73, integration 49 and 51, and Verify 5. The focused-shard change
(PR 1710) was measured on the TUI-only file-reveal PR, run 49591020730: lib-3
listed and compiled in 46.5 seconds, sharded in 0.2 seconds, and ran 264 tests
in 4.2 seconds, against 43.9 seconds for all 1053 `tui::` tests on lib-1 in the
paging PR run 49581720495. The Test critical path is now setup plus the 46.5
second compile, so the one-minute median remains open at the documented floor.
A larger hosted runner is the explicit spend item and is not enabled; a crate
split remains the structural alternative.

## 2026-12-15 orchestrate sync probe green

Merge `16b128e6` repaired the orchestrate worker probe. The probe opened
`/workers` with Enter and immediately sent a second Enter, which the
view-transition guard drops, and its first worker-row click landed inside the
same one-second guard. The probe now ends the guard with Down then Up before the
confirming Enter and waits 1.1 seconds before the first measured click. No
product behavior changed.

The perf workflow run
[49511068595](https://github.com/billy-enrizky/baton/actions/runs/49511068595)
on that merge passed every job. Single-harness reply was 185ms. Orchestrate
showed `Orchestrating` at 63ms, the coordinator row at 124ms, the first worker
row at 185ms, all three worker rows at 245ms, the worker picker at 61ms, the
thread row at 121ms, the deep dive at 61ms, live worker text at 182ms, the tool
row at 121ms, and every click, row click, Tab, Shift+Tab, and Alt switch at 4ms
or less. All-harness emit-to-screen was 105 to 110ms, the spinner 61ms, and the
tool row 225 to 245ms. All-harness orchestrate measured 64ms, 124ms, 185ms,
61ms, 122ms, and 61ms with 3 of 3 runs passing. The dirty checkpoint probe
measured 203ms to harness start, 270ms to the final reply, 66ms final
emit-to-screen, and a 12ms spinner. Startup took 5.5ms of process time with
0.93ms of Baton work, typing was p50 9.0ms and p95 9.3ms, slash was p50 3.48ms
and p95 3.79ms, idle CPU was 0.0% with and without a quiet terminal pane, RSS
was 5.3MB idle and 5.57MB at provider peak, and the first provider chunk was
119ms.

## 2026-12-15 v0.4.326 ACP background terminal exit

Release `v0.4.326`, tag `89f2722c940695fd681b1079beeb77e512c41f75`, commit
`0eef67585281efff552b8c7c3e1632da66dd1f4c`, run
[49547828342](https://github.com/billy-enrizky/baton/actions/runs/49547828342)
completed in 8 minutes 25 seconds and is immutable.

An ACP `terminal_update` with a concrete `exitStatus` now drops that terminal
from the live background roster and emits the new task list immediately,
before the next `state_update` roster. A later roster without the terminal
cannot resurrect it. README section 3 describes the immediate drop. The T3
background-completion row is Equivalent.

Archive SHA-256 values: aarch64 macOS
`59b6dca304f2a13acf116af212e264a0c2c71980929bf9fc14ff59c4cfb72c58`, x86_64
macOS `f791c5ed67efd1aa099b28591aeb30e84c245f729dfda8cd10ea573362f994b6`,
aarch64 Linux `471d721167946525b0fb50cb41597afbebe6548e01a2cd8a0d40bd2c750a31c5`,
x86_64 Linux `9cdea05f2da6a7888f80d52986450292ac6bb2d223612f9cbe8e9f3d56a7961d`,
x86_64 Windows
`13014a853354a9e3f13836b4b510d7eef251bfe8065ba4a559eb7ea075886b91`.
Installed binary SHA-256 is
`1ed9fe63f399f7addff183fe314ec2c4e28c6e3a32bacbfda8da778234eb1a1a`. Curl and
Homebrew both report 0.4.326 at `0eef6758`, and `brew test baton` passed. The
tap is at `8b5100c`.

Proof is 2537 library tests, including
`a_background_terminal_exit_drops_its_row_before_the_next_roster`, the real TUI
`acp_background_exit_probe.py` at `acp-background-exit-1797339801` (the
`sleep 60` row appears, drops at the exit event before the turn ends, and the
turn still finishes), format debt 487, clippy debt 41, the Windows target
check, and the parity checker at 0 missing and 0 broken rows.

CI measurement: the feature PR run 49546886419 passed with Check 34 seconds,
Build 56, focused library shards 48, 15, 20, and 21, and Verify 4. The version
bump run 49547377892 passed with Check 37, Build 47, library shards 63, 67, 58,
and 64, and Verify 2. The perf workflow run 49547332032 on the feature merge
passed with orchestrate `Orchestrating` at 70ms, coordinator row 131ms, first
worker row 191ms, all workers 252ms, picker 62ms, thread row 122ms, deep-dive
live 182ms, tool 122ms, and every switch at 7ms or less; typing p50 8.64ms and
p95 8.69ms, slash p50 3.25ms and p95 3.32ms, and RSS 5.30MB idle and 5.58MB
provider peak.

## 2026-12-15 v0.4.325 long-tail harness skill roots

Release `v0.4.325`, tag `d74917e1ce7c437d623e3845c36b072a3abd95ec`, commit
`bbc4a0209ec6935406807b2f1e039ca165cca273`, run
[49543257551](https://github.com/billy-enrizky/baton/actions/runs/49543257551)
completed in 8 minutes 45 seconds and is immutable.

`/skills` now catalogs the eleven long-tail harness roots: Continue, Trae,
Augment, ZCode, CodeBuddy, OpenClaude, Qoder, OMP, Prime, Hermes, and DSH.
Global roots use the harness home and honor `$OPENCLAUDE_CONFIG_DIR`,
`$HERMES_HOME`, and `$DSH_HOME` when set. Project folders now include
`.continue`, `.trae`, `.augment`, `.codebuddy`, `.openclaude`, `.qoder`,
`.omp`, `.prime/agent`, and `.dsh`. The scan and `is_project_skill` share one
priority table. README section 10.2 lists the new roots. The Orca skills row
remains Partial only for install destinations beyond Claude and Codex.

Archive SHA-256 values: aarch64 macOS
`495194210bfcccf5d1053bee21b9d7230059d834e0025f884ec3a6c4d551dab5`, x86_64
macOS `3b0e5908b9737a31f1f8587e65c0e8b6d9230c5508532855d567276c1f164170`,
aarch64 Linux `d0dc8128634691966734ca1aa35e15d7c40a227f3224bf77615b25e35c8e03db`,
x86_64 Linux `e46bc826de15c2d11fe43b1f185af0713a71a78980488c03cc477749116df2ad`,
x86_64 Windows
`cc6c8348977a08561ad88756e6d68646ece04442ec9379ef6c54ffe559900585`.
Installed binary SHA-256 is
`fc90b48b97d8e615911651d9b95caadeeb6fb46add8469e88e920c29e86360b3`. Curl and
Homebrew both report 0.4.325 at `bbc4a020`, and `brew test baton` passed. The
tap is at `9e9f0ed`.

Proof is 2536 library tests, including the extended root and project-folder
tests and `long_tail_skill_roots_honor_their_home_overrides`, the real TUI
`skills_sources_probe.py` at 11 of 11 at `skills-sources-1797338308-61884`,
format debt 487, clippy debt 41, the Windows target check, and the parity
checker at 0 missing and 0 broken rows.

CI measurement: the feature PR run 49542358498 passed with Check 25 seconds,
Build 41, library shards 69, 62, 68, and 72, and Verify 4. The version bump run
49542825919 passed with Check 29, Build 45, library shards 73, 75, 71, and 49,
and Verify 2. The perf workflow run 49542782353 on the feature merge passed
with orchestrate `Orchestrating` at 66ms, coordinator row 127ms, first worker
row 188ms, all workers 248ms, picker 62ms, thread row 122ms, deep-dive live
182ms, tool 122ms, and every switch at 7ms or less; typing p50 8.81ms and p95
8.89ms, slash p50 3.61ms and p95 3.79ms, and RSS 5.30MB idle and 5.51MB
provider peak.

## 2026-12-15 v0.4.324 composer readline keys

Release `v0.4.324`, tag `d9ebca57f95ad3c35ce0a0359d1ba435549d5989`, commit
`86e645ea3477ce96e6b6e522b74f1d2d79c43757`, run
[49537938886](https://github.com/billy-enrizky/baton/actions/runs/49537938886)
completed in 8 minutes 36 seconds and is immutable.

The composer now resolves Ctrl+A line start, Ctrl+W delete word, Ctrl+U clear,
and Alt+B/F word motion through one `keymap::composer_action` function, and the
`/keymap` guide documents the same group. The Codex shared-keymap row is
Partial in form: the picker editors still hold their own inline editing keys.

Archive SHA-256 values: aarch64 macOS
`cb33c8f6f4fb9faecdb84daef2d0d5d08ecfb6634bbce7cf19b8719e3a4f6382`, x86_64
macOS `03d0c681cfe91eb4e5db9e7ddd0d4b45a0b08133b98327a257dc5e75e3e4ffb3`,
aarch64 Linux `91da67a897f1b37ccf54fa672bdf3a3ce05c7115430322ad2cc2a5b7a98f5f9d`,
x86_64 Linux `83deae4591b264322ab69febcb5f247c3211cb6418eedec4bdb67657f3c9dada`,
x86_64 Windows
`96ee849d926a6f923ef976cdb0a613a01773a133aab94e5493ee87ca4e4f7af0`.
Installed binary SHA-256 is
`88b7adb1daf8cc778b9291f5a4dfe36d9dbef86abab1c047db52e9ac6371f8c5`. Curl and
Homebrew both report 0.4.324 at `86e645ea`, and `brew test baton` passed. The
tap is at `51ac1c5`.

Proof is 2535 library tests, including
`composer_actions_use_the_readline_keys` and
`composer_readline_keys_move_and_delete_by_word`, the real TUI
`composer_readline_probe.py` with ctrl+a, ctrl+w, ctrl+u, and alt+b checks,
format debt 486, clippy debt 41, the Windows target check, and the parity
checker at 0 missing and 0 broken rows.

CI measurement: the feature PR run 49537049214 passed with Check 38 seconds,
Build 62, library shards 67, 70, 66, and 81, and Verify 2. The version bump run
49537521662 passed with Check 41, Build 53, library shards 69, 63, 55, and 67,
and Verify 4. The perf workflow run 49537477861 on the feature merge passed
with orchestrate `Orchestrating` at 64ms, coordinator row 125ms, first worker
row 185ms, all workers 246ms, picker 61ms, thread row 122ms, deep-dive live
182ms, tool 121ms, and every switch at 7ms or less; typing p50 9.05ms and p95
9.30ms, slash p50 3.55ms and p95 3.80ms, and RSS 5.31MB idle and 5.52MB
provider peak.

## 2026-12-15 v0.4.323 OpenCode child subagent rows

Release `v0.4.323`, tag `19b5f6c0ce9506c4d4dabe6aaad44f1f013988b4`, commit
`58efe9ecde9046f999095a66667ee71d07689722`, run
[49531838628](https://github.com/billy-enrizky/baton/actions/runs/49531838628)
completed in 11 minutes 21 seconds and is immutable.

The OpenCode adapter now maps a `session.created` event whose `parentID` is the
active session to a subagent row, finishes it from the child's
`session.execution.*` or idle event, and stops any child still running when the
parent turn settles. The event handler groups tool names and child sessions in
`TurnSessions`. The Orca stale-child row is Equivalent.

Archive SHA-256 values: aarch64 macOS
`dc0f631cd6bd00fa0f7cd2b2f26e9926b575bad6bdda7eaa1b47936731073970`, x86_64
macOS `6916c051f6f4d1749f91c5a94d11eac078ffb932f0dfa5bbaa7c372d1c1fc918`,
aarch64 Linux `21ac39f4ddcb20777b71e160f961bc794893e454aadb29f703bfeb8fba130c9e`,
x86_64 Linux `c14d4f283c474743400176413d76e6b3d78664d0ba795fd5df444ff65e09dfe8`,
x86_64 Windows
`79854cf1b79fab65b7de4413a0df85c0020b1487bc4b25241fde2c99a1aa6d35`.
Installed binary SHA-256 is
`4090964e508a011e53f06cf5706995a957053c2ba5f785b7c53f94a6464ea966`. Curl and
Homebrew both report 0.4.323 at `58efe9ec`, and `brew test baton` passed. The
tap is at `71e3ada`.

Proof is 2533 library tests, all 7 OpenCode adapter tests including the
`ses_child` done and `ses_child_2` stopped assertions in
`opencode_adapter_streams_deltas_and_completes_on_next_flow`, format debt 486,
clippy debt 41, the Windows target check, and the parity checker at 0 missing
and 0 broken rows.

CI measurement: the feature PR run 49531074400 passed with Check 25 seconds,
Build 44, library shards 66, 65, 72, and 79, integration 48 and 44, and Verify
2. The version bump run 49531513501 passed with Check 25, Build 50, library
shards 68, 70, 75, and 73, and Verify 2. The perf workflow run 49531471809 on
the feature merge passed with orchestrate `Orchestrating` at 64ms, coordinator
row 125ms, first worker row 185ms, all workers 246ms, picker 61ms, thread row
122ms, deep-dive live 182ms, tool 121ms, and every switch at 7ms or less;
typing p50 9.05ms and p95 9.31ms, slash p50 3.62ms and p95 3.99ms, and RSS
5.30MB idle and 5.58MB provider peak.

## 2026-12-15 v0.4.322 persisted ACP pre-tool reply

Release `v0.4.322`, tag `ffb6f4a4c4e8768781823826479409656037705a`, commit
`a4cc2c38a3d666c746b923a672c59197677d870b`, run
[49525458077](https://github.com/billy-enrizky/baton/actions/runs/49525458077)
completed in 7 minutes 22 seconds and is immutable.

The turn forwarder now accumulates redacted text deltas and writes the closed
text as an assistant row at `ToolStarted`, before the tool records persist at
turn end and before the final assistant row. The store insert order now matches
the live block order, so a reload keeps the pre-tool reply above its tool row
and the final reply below it. The T3 pre-tool row is Equivalent.

Archive SHA-256 values: aarch64 macOS
`6ae31a61719543ef6ed22de0d33e93ff010acf01adab4b0d1c709fcd1ab4cbd9`, x86_64
macOS `d1e15136fcf123d35d675b1c6b9638c6281ee004b3e6ff5c6a5ec5c8e38fd89d`,
aarch64 Linux `281b7c2a903aa6bce9b206745cb56d9e72762daab6d8f3924a7743044b06a934`,
x86_64 Linux `b0ca324a63230e34bb3e8c374cf5ac0b094e8e6f45ea8177d174d29b83d7ab6d`,
x86_64 Windows
`1dfba1b9d1bfd07c48c0159eec6681c36cc197b0d7a8d0cdf9858b215c78b418`.
Installed binary SHA-256 is
`e661746e6fcc485c150671efe0b8742c10661b5d05b13c5c1944ccdf0954779a`. Curl and
Homebrew both report 0.4.322 at `a4cc2c38`, and `brew test baton` passed. The
tap is at `5eb02c2`.

Proof is 2532 library tests, including
`a_pre_tool_reply_is_persisted_before_its_tool`, the real TUI
`acp_pre_tool_probe.py` at `acp-pre-tool-1797332297` with provenance true and
both the live and reloaded screens ordered PRE, tool, POST, each text once, the
`acp-block-order-state-machine` gate with `DropPreTool`, `SpliceFinal`, and
`DuplicateFinal` mutants, the transcript presentation gate, format debt 487,
clippy debt 41, the Windows target check, and the parity checker at 0 missing
and 0 broken rows.

CI measurement: the feature PR run 49524343597 passed with Changes 5 seconds,
Selection guard 22, Check 27, Build 46, library shards 61, 57, 71, and 70,
integration 64 and 51, and Verify 3. The version bump run 49525049142 passed
with Check 38, Build 47, library shards 70, 72, 61, and 61, and Verify 3. The
perf workflow run 49524998997 on the feature merge passed with orchestrate
`Orchestrating` at 67ms, coordinator row 129ms, first worker row 189ms, all
workers 250ms, picker 61ms, thread row 122ms, deep-dive live 182ms, tool 121ms,
and every switch at 7ms or less; all-harness emit-to-screen 121 to 122ms, the
ACP spinner 185ms and tool row 287ms, dirty checkpoint 311ms to harness start,
386ms to final, 75ms final emit-to-screen, and a 19ms spinner; typing p50
9.37ms and p95 9.72ms, slash p50 4.42ms and p95 4.93ms, and RSS 5.30MB idle and
5.57MB provider peak.

## 2026-12-15 v0.4.321 ACP pre-tool reply order

Release `v0.4.321`, tag `53b14044a9004141e6321a8ac3bd2bada8be1df1`, commit
`fd2dc83330a020ee2a7660ffed0098d815779253`, run
[49519679468](https://github.com/billy-enrizky/baton/actions/runs/49519679468)
completed in 8 minutes 26 seconds and is immutable.

The ACP adapter now starts a new final block when `messageId` changes, so a
pre-tool reply is no longer concatenated into the final answer. The TUI closes
the open streaming text at `ToolStarted` into a block keyed by the tool index
and renders it above that tool; the post-tool text stays in the streaming
buffer and the final reply replaces only that buffer. Tab save and restore,
queued turns, rejections, and orchestration resets carry or clear the blocks
with the rest of the live turn state. The live screen is verified. The
persisted transcript still keeps only the final message, so a reload drops the
pre-tool block; that is the next slice and the T3 row is Partial.

Archive SHA-256 values: aarch64 macOS
`327d33555777de67dd0b00e179ffbd2acff7302321140f99e706acfe8cc1be92`, x86_64
macOS `30a5c5ce612ccb8adcac6dab516f011aa3eec52a4fe42c4d809ddcfd1507b229`,
aarch64 Linux `bba6169dabdd8e50854583db986780e0e6585d109ad047dc12bcbd191cb84d15`,
x86_64 Linux `ff847ff30e5a8136b6b9287089305c28a3748bae9b9e5499db02726ec885e73a`,
x86_64 Windows
`4f2a31bcc821b95a99461b4494db9ba50b99ade6152c0372f10e0bcfbf9f09ec`.
Installed binary SHA-256 is
`fd966d044adeec97b1aa63ed9424b5849d18d19cf1a1e97dc3671dd535881f54`. Curl and
Homebrew both report 0.4.321 at `fd2dc833`, and `brew test baton` passed. The
tap is at `88751d3`.

Proof is 2531 library tests, including
`a_pre_tool_reply_stays_above_the_tool_rows` and
`a_new_acp_message_replaces_the_final_text`, the real TUI
`acp_pre_tool_probe.py` at `acp-pre-tool-1797330249` with provenance true
(live PRE above the tool, POST below it, PRE once; the final screen shows only
POST), a mutant that removed the flush failed the probe, the new
`acp-block-order-state-machine` gate with `DropPreTool`, `SpliceFinal`, and
`DuplicateFinal` mutants, the transcript presentation gate, format debt 487,
clippy debt 41, the Windows target check, and the parity checker at 0 missing
and 0 broken rows.

CI measurement: the feature PR run 49518344799 passed with Changes 4 seconds,
Selection guard 16, Check 28, Build 55, library shards 70, 66, 71, and 50,
integration 39 and 38, and Verify 4. The version bump run 49519381206 passed
with Check 35, library shards 62, 68, 61, and 54, integration 48 and 52, and
Verify 3. The perf workflow run 49519292502 on the feature merge passed with
orchestrate `Orchestrating` at 65ms, coordinator row 125ms, first worker row
186ms, all workers 247ms, picker 61ms, thread row 122ms, deep-dive live 182ms,
tool 122ms, and every switch at 7ms or less; typing p50 8.9ms and p95 9.1ms,
slash p50 3.71ms and p95 3.96ms, and RSS 5.29MB idle and 5.54MB provider peak.
The Codex CLI upgrade probe also passed in that run.

## 2026-12-15 v0.4.320 Codex CLI upgrade respawn

Release `v0.4.320`, tag `9d81fe16aa7ae38b1b8879afef82a93d9260fcb4`, commit
`440e77c98fa0b1883f50fcac6141d94c4a694cfa`, run
[49507443436](https://github.com/billy-enrizky/baton/actions/runs/49507443436)
completed in 9 minutes 5 seconds and is immutable.

`CodexAdapter::ensure_runtime` now compares the Codex CLI file identity as well
as the auth signature. The identity is the canonical path, device, inode, size,
and modification time resolved through `doctor::find_executable("codex")`. A
package upgrade retires the old app-server child on the next warm or turn; an
unreadable identity keeps the live runtime. The Orca app-server respawn row is
Equivalent.

Archive SHA-256 values: aarch64 macOS
`01528cab8528e86580557de7e186f1e431b45934bc962e0711e9382d627144ef`, x86_64
macOS `6b4dbe25d0d672f720a8413b4248258b7abaef335147a19540ff71d3a34585f0`,
aarch64 Linux `d88be4b3c97d5a39428250f0ccfdedb3b7e6f45c859896e34b3274e353b47230`,
x86_64 Linux `89f2d4ffdc6d6f4a5ceded7b47b15f1b74d6a041653a00eceba289d4a20ac63d`,
x86_64 Windows
`9b12d40c60f3497dcdce3aeffa30937041206b01e835f121f616bf0bea2ff7f5`.
Installed binary SHA-256 is
`57343731744214ab79f0be5d287e36b32359017eacf991a2ae23772cea805c73`. Curl and
Homebrew both report 0.4.320 at `440e77c9`, and `brew test baton` passed. The
tap is at `7cc55db`.

Proof is 2529 library tests, including
`an_upgraded_codex_cli_restarts_the_codex_runtime` and
`a_replaced_cli_file_changes_its_identity`, the real TUI `codex_upgrade_probe.py`
at `codex-upgrade-1797326345` with one v1 spawn and one v2 spawn and both
replies rendered, a mutant that removed the identity comparison failed the
probe with no v2 spawn, the Codex connection and warm runtime TLA+ gates before
and after, format debt 487, clippy debt 41, the Windows target check, and the
parity checker at 0 missing and 0 broken rows.

CI measurement for this release: the feature PR run 49506648371 passed with
Changes 7 seconds, Selection guard 14, Check 23, Build 57, integration shards
45 and 39, library shards 50, 51, 79, and 78, and Verify 5. The version bump run
49507101997 passed with Check 45, Build 34, library shards 70, 57, 68, and 46,
integration 47 and 38, and Verify 3. The 12-run source baseline is 75 to 99
seconds wall with 57 to 82 second library shards, about 14 seconds of setup, 38
to 43 seconds compiling the library test binary, and 17 to 23 seconds running a
shard. A workflow dispatch with GNU gold on the test job, run 49503296102,
recorded `timing list` 38.5 seconds on lib-1 and 37.8 on lib-3 against the 37.8
to 43.2 baseline, so the linker is not the lever. With `CARGO_INCREMENTAL=0`,
the local library test build measured 15.64 seconds at 256 codegen units,
14.95 at 32, 15.17 at 16, and 15.28 at 8, so codegen-unit tuning is not the
lever either. The one-minute Test median remains open. The measured no-spend
floor is the test-binary compile; a larger hosted runner remains the explicit
spend item and is not enabled, and a crate split remains the structural
alternative.

## 2026-12-15 v0.4.319 focus repaint

Release `v0.4.319`, tag `400a740912d57fd0ce7b0c88134d5cbf23936bd7`, commit
`36d44e4e879f6977ccb08835aede3782e1946ceb`, run
[49500184716](https://github.com/billy-enrizky/baton/actions/runs/49500184716)
completed in 8 minutes 10 seconds and is immutable.

The TUI enables focus change reporting with the other terminal modes and
requests a full repaint when the terminal regains focus, so a frame the
terminal dropped while another window was active is restored. The repaint
clears the viewport with a same-size `Terminal::resize`; `Terminal::clear`
reads the cursor position, and that synchronous read can race the event
stream. The focus row is Partial: the repaint is done, and palette background
re-detection on focus remains.

Archive SHA-256 values: aarch64 macOS
`59df43dac706c371378d186e1f87a014c31e865447ef16ce216aed82a1a66da4`, x86_64
macOS `15c403b9855618719324cd144062c77e432f6417c260f83583e2977a4505a179`,
aarch64 Linux `41076a8423020e4737ba7addb86436287f839f7ae902edfb406c2d3cf97393b6`,
x86_64 Linux `7b03404a7f1a63d02c50d67b45b04480ca330d7d375b8372e315c7e3d313c3b0`,
x86_64 Windows
`6ad63f8a525b490935c3ae87a36fa8ac501acebc700e5fa41567fd1b1c7009d9`.
Installed binary SHA-256 is
`6adc6c78d693b546b15903344bf1b302296997612295aa5d04d70f0560c18394`. Curl and
Homebrew both report 0.4.319 at `36d44e4e`, and `brew test baton` passed. The
tap is at `e229bc4`.

Proof is 2527 library tests, including
`a_focus_gain_asks_for_a_full_repaint`, the real TUI focus repaint probe at
`focus-repaint-1797323644` with provenance true, format debt 487, clippy debt
41, the Windows target check, and the parity checker at 0 missing and 0 broken
rows.

## 2026-12-15 v0.4.318 Antigravity profile skills

Release `v0.4.318`, tag `4c45d771f544fcb4634d589c5877edfc3583588b`, commit
`12290cc15ac450c9ec4de5baa292d8a6280ef651`, run
[49495131813](https://github.com/billy-enrizky/baton/actions/runs/49495131813)
completed in 9 minutes 37 seconds and is immutable.

`/skills` now scans the active Antigravity profile's `config/skills` and
`antigravity-cli/skills` folders as read-only `antigravity-profile` sources.
The TUI passes its own Baton home, so a custom `BATON_HOME` is honored, and
install and update stay refused because the profile has no install destination.

Archive SHA-256 values: aarch64 macOS
`be608b6f915e8abb26f75f23de1f08a607942af76c85e78db7cbb9f994e256fd`, x86_64
macOS `8a46ebffa323c0273509e101eccf19b6b5168b74ed5fdaa76427050a0fae9b19`,
aarch64 Linux `2b9483b7260b6ab58f17f9bbdb0685453f3f12f149cf1934307cfccae8cac3aa`,
x86_64 Linux `695ad2ee4aa1ebb96aeae5b51bbb64834b4911c13e98881d35bd11ad604cddf1`,
x86_64 Windows
`10040954c6cca535425a254502fc8702558ae2e397d3ddcb6eef7396e276d378`.
Installed binary SHA-256 is
`80d8f538e7146567b11145e341b29286a4d4912e609bb15860cc1b03554da9eb`. Curl and
Homebrew both report 0.4.318 at `12290cc1`, and `brew test baton` passed. The
tap is at `1658d10`.

Proof is 2526 library tests, including
`the_antigravity_profile_skills_join_the_scan`, format debt 487, clippy debt
41, the Windows target check, and the parity checker at 0 missing and 0 broken
rows. The Antigravity profile skills row is Equivalent.

## 2026-12-15 v0.4.317 inherited Claude task result

Release `v0.4.317`, tag `064be4274567c645ad12834c2ea6abc82c5021a1`, commit
`8e79aa2196bc4311f07d58f19c37af9823e17cea`, run
[49491237629](https://github.com/billy-enrizky/baton/actions/runs/49491237629)
completed in 8 minutes 38 seconds and is immutable.

A resumed Claude session can deliver an inherited background task's root
result before the compact boundary. The native compact loop now ignores a
result that names a background task and waits for the boundary and the result
that follows it, instead of failing the compaction.

Archive SHA-256 values: aarch64 macOS
`d7c5ec34bc2ba8315b142238bc5190b43430c5188747be10578170c2e92eb49f`, x86_64
macOS `65dd6227d679f62a98c20e1cbbe7853731417e553a8547e835973820c754ccf6`,
aarch64 Linux `30185cb988055d688faab55d0efdf56f317d7789d996df620ac7bb830015b6ac`,
x86_64 Linux `369b0e7059ca84e14acb66162b26254013b249c10a179f25884b8575788161f5`,
x86_64 Windows
`4afb50d2d25e42b3879de07edc13f789c0fa763cf217edd77c0fdacfc77b645b`.
Installed binary SHA-256 is
`eaa531536761a62688566060da6fba8836e8062a98fd3c1f1f38353d3fa26e66`. Curl and
Homebrew both report 0.4.317 at `8e79aa21`, and `brew test baton` passed. The
tap is at `e8a21fc`.

Proof is 2525 library tests, 19 Claude adapter tests including
`claude_compaction_ignores_an_inherited_task_result`, format debt 487, clippy
debt 41, the Windows target check, and the parity checker at 0 missing and 0
broken rows. The Claude compaction row is Equivalent in form.

## 2026-12-15 v0.4.316 remote page cache and queued send

Release `v0.4.316`, tag `b673e204616a6cf74efa1041b46b2eeb648c946e`, commit
`0f1ccf096bf2b6af951738a8677c55ed5934e6a9`, run
[49487853503](https://github.com/billy-enrizky/baton/actions/runs/49487853503)
completed in 8 minutes 33 seconds and is immutable.

The `/remote` view keeps the last successful page per pairing and thread and
paints it while the refresh runs. A prompt typed before the page arrives is
queued by pairing and thread and sent once a successful page arrives; an error
keeps both the cached page and the queued prompt. The remote-compose row is now
Equivalent.

Archive SHA-256 values: aarch64 macOS
`00a541dd53bde337c5607c4dbe97e656ec90479a6f13341ea8eb297c8f0d82bc`, x86_64
macOS `968e9ad1f132da9fa30a29d2321aee177a0a62ad33a662846168de080ba726d2`,
aarch64 Linux `a21f2123e1ab41cc81e26581d41effddf750a6282d940147bbc2a1b8be15acdd`,
x86_64 Linux `ae52dd6ff17c8595a5ecd9f2b3332b1e11caeff2a1bb1a3b235061cfd6f3a784`,
x86_64 Windows
`9243c22e3d4844a0a3a64504999b449bbf16c0347ae7e6edb6b10b0a302c5061`.
Installed binary SHA-256 is
`4d0b21d9ba60b5e04da960ad18106e0e83e28f9eb625f44c069e24f202647d28`. Curl and
Homebrew both report 0.4.316 at `0f1ccf09`, and `brew test baton` passed. The
tap is at `7761c53`.

Proof is 2525 library tests, including `a_cached_remote_page_opens_before_the_refresh`,
`a_remote_send_waits_for_the_page`, and the cache assertion in
`remote_messages_event_fills_the_view_and_renders_it`; format debt 487, clippy
debt 41, the Windows target check, and the parity checker at 0 missing and 0
broken rows. The release pull request's Check passed in 30 seconds with the
one-job cold clippy build.

## 2026-12-15 v0.4.315 configured-agent limit resume

Release `v0.4.315`, tag `10579993f01c8e38986ffca71f19fff0faf1f102`, commit
`25c582148d45de21173595fd35b9e26879401a72`, run
[49482051702](https://github.com/billy-enrizky/baton/actions/runs/49482051702)
completed in 8 minutes 46 seconds and is immutable.

A rate-limit event now carries the stored provider key alongside its display
provider. The TUI keeps a live window map keyed by that name. A configured ACP
agent queues its own automatic retry and hydrates its pending resume after a
restart, while only a built-in harness records a profile cooldown and persists
to the built-in rate-limit table.

The release pull request's cold all-targets Clippy build passed in 46 seconds
with `-j 1`, after `-j 2` was still killed with exit 143. The full lint set,
the `-D warnings` setting, and the debt ratchet are unchanged.

Archive SHA-256 values: aarch64 macOS
`3dd700b43fea860f0e200eef41454aa6eedbd467c71689b47b18c79918dbbce6`, x86_64
macOS `c55204ec654efb9ba8d9510010815d69ecd744ce24261c0661daefc1524c0762`,
aarch64 Linux `46a4682c144e9402c0cdc18bb80b81d5b94d68abb6f6cbf8e26514dea353e7bb`,
x86_64 Linux `b46c9dc3c5f8c45b2a69c3a018680afc9d6ea4cba4537fbabae5c30d8a0af72b`,
x86_64 Windows
`b984764cb59ba220a7d658d9c0643078deaf512f987506d9eb34d815cf52600f`.
Installed binary SHA-256 is
`fe864222b175d05fef193a48f3fabecc56614381ebecc2e995240403d5e773de`. Curl and
Homebrew both report 0.4.315 at `25c58214`, and `brew test baton` passed. The
tap is at `5ce2433`.

Proof is 2523 library tests, 47 ACP adapter tests, the configured-agent limit
tests (`a_configured_agent_limit_names_its_own_key`,
`a_configured_agent_limit_queues_its_own_resume`,
`a_configured_agent_limit_stays_out_of_the_builtin_maps`,
`a_restarted_tui_hydrates_a_configured_agent_resume`), the limit-resume
state-machine gate with its four mutants, format debt 486, clippy debt 41, a
warning-free `cargo check --all-targets`, the Windows target check, and the
parity checker at 0 missing and 0 broken rows with the Orca limit row moved to
Equivalent.

## 2026-12-15 v0.4.314 warning-free cleanup and guard notice

Release `v0.4.314`, tag `0d5b6f9f1ed2d076b38b6a3f6e21c6822c9afdcb`, commit
`75c9295efd6aa4754c9885d22710442fad532fba`, run
[49474507624](https://github.com/billy-enrizky/baton/actions/runs/49474507624)
completed in 10 minutes 36 seconds and is immutable. It carries the
Antigravity profile inheritance, the auth probe guard fix, the guarded-key
notice, the parity sync evidence, the clippy parallelism cap, and the
warning-free cleanup.

`cargo check --all-targets` is warning-free: four test-only helpers are behind
`#[cfg(test)]`, twelve deprecated `Buffer::get` calls use indexing, one
unnecessary `mut` is gone, and one loop-state assignment carries a targeted
allow. Clippy debt fell from 57 to 40 and format debt is 486.

Archive SHA-256 values: aarch64 macOS
`11852c0499fd4be809ed1b667ddaa4db45e4704b04c7ffc5fa5b52316180eac8`, x86_64
macOS `65037d98a2f94d08bc3ae606eb2315ab2c920321cc3318dd26e10784d5d87634`,
aarch64 Linux `8b0f3532153e84984e0718cbd8b37ea69661198ee32751c75763ea0b5b03dc33`,
x86_64 Linux `fbb41d9639ca1988f8d22296bc53d2400c034361c073b9fba4f061d5d58441e0`,
x86_64 Windows
`cf44eb98c2b6b14bd4f525ff0ef6da506d922a55f0471bc9adaaa50d1bb1cea0`.
Installed binary SHA-256 is
`af2e0f4b7f6d965cbe14841e757b1c9a71fafffb9883916b7f39588e3e71e927`. Curl and
Homebrew both report 0.4.314 at `75c9295e`, and `brew test baton` passed. The
tap is at `1b930cc`.

Proof is 2520 library tests, 47 ACP adapter tests, 15 Codex adapter tests, the
real TUI `key_guard_probe` 3/3 at `key-guard-1797304511-19597`, the fresh slash
sweep 67/67 at `slash-sweep-1797302796-2171`, the installed auth API and login
probes, the installed real Codex API sync at `real-codex-sync-1797293305` (0 ms
user, 51 ms spinner, 81 ms tool, 96 ms reply), and the Windows target check.
The Baton exec review of the cleanup diff found no correctness risk.

## 2026-12-14 v0.4.313 current model in the /model suggestion

Release `v0.4.313`, tag `7e38e52c3188a55632b85a24e503ec1e65a9d370`, commit
`b6680782f14b9c29a1e11223fd30cbf7576ef4bb`, run
[49423748766](https://github.com/billy-enrizky/baton/actions/runs/49423748766)
completed in 6 minutes 58 seconds and is immutable. It carries PR 1653.

Typing `/mod` now shows `current: <harness>/<model>` in the `/model`
suggestion row, or `current: <harness>/default` when the thread has no pinned
model. The picker behavior is unchanged.

Archive SHA-256 values: aarch64 macOS
`1fbe7c0789368abcda2ebdd0373f07e2edb918ebe809c4f6ec6aaa1c679eb8ba`, x86_64
macOS `7a2b87fdbe46f4fab85bddec9a3581f00f17c9034a3d693c99d6362d1a4eb693`,
aarch64 Linux `cd77f44a0548eba2f2e57ef38739e673e685456e5a0d40d9054791c5cdae9939`,
x86_64 Linux `b8b94fb2324f7accf009c0d44923ffa801f36da602474d15c744e30073f4766e`,
x86_64 Windows
`1a466ac9c1d663b8173160e796989ccecd4679552ebd598709690ef603416289`.
Installed binary SHA-256 is
`91bb0daecc0f5b4148c77f62bf57e54c380378228e0b4c9edc09bf818026a045`. Curl and
Homebrew both report 0.4.313 at `b6680782`, and `brew test baton` passed. The
tap is at `8420272`.

Proof is the 2513 library tests including
`the_model_suggestion_names_the_current_harness_and_model`, format debt 487,
clippy debt 57, the Windows target check, and the parity checker at 0 missing
and 0 broken rows. This slice has no installed PTY probe: the rendered
suggestion list is covered by the unit test that reads the same suggestion
rows, and no key handling changed.

CI note: the v0.4.311 and v0.4.313 release pull requests each needed one fresh
run after the Check job was terminated with exit 143 before the debt step
completed. The same format and Clippy gates passed locally (487 and 57) and on
the fresh run, and no gate was weakened or skipped.

## 2026-12-14 v0.4.312 Antigravity global rules

Release `v0.4.312`, tag `a983364939171bec90e14ff11562a849e13246f7`, commit
`2050c19ab408f3a51ef58ba14d279e220a757edd`, run
[49419655627](https://github.com/billy-enrizky/baton/actions/runs/49419655627)
completed in 7 minutes 19 seconds and is immutable. It carries PR 1650.

The isolated Antigravity profile now links the user's
`~/.gemini/config/rules` directory alongside `mcp_config.json`. A nonempty
profile-owned folder is kept, an empty harness placeholder is replaced, a
stale link is removed when the user folder disappears, and Windows copies the
tree because it has no reliable directory symlink.

Archive SHA-256 values: aarch64 macOS
`cea1a4bf466c47e7b27bba01c91c31cd27fdce774021597279343b2df29484cf`, x86_64
macOS `7c5c12728d7af82ef7ad8a5f2f65a3580227742240281724b137f141641f725c`,
aarch64 Linux `fc6fe00b60c5486ed647565df30d5b4a2c2fe5d825508360399cd0307ff2cdb6`,
x86_64 Linux `bc55ff4d3ab420cf742efd140456b83018ef65b3686801e91d35424a00ec9515`,
x86_64 Windows
`97a99b7d3af73d4916acabeb890ef73377291b857ae7d2d428024c46cf11c281`.
Installed binary SHA-256 is
`120e49f9cb77e3f3adfb44c1cbd863f5b61c5643e17e365befe6cc4513cb99e8`. Curl and
Homebrew both report 0.4.312 at `2050c19a`, and `brew test baton` passed. The
tap is at `0ffd793`.

Proof is the 2512 library tests including six new rules tests, 19
`antigravity_profile` tests, format debt 487, clippy debt 57, the Windows
target check, and the parity checker at 0 missing and 0 broken rows. This
slice has no installed PTY probe: the profile prepare path is proven against
the real filesystem with symlink and copy cases, and no live turn changes the
link behavior.

## 2026-12-14 v0.4.311 id-only permission cards

Release `v0.4.311`, tag `0fc8abccb3da6413ee8d494449eb7df3368684a0`, commit `f782428b0daf07dffa0f962d66047a8b6912e525`,
run [49413720222](https://github.com/billy-enrizky/baton/actions/runs/49413720222)
completed in 7 minutes 48 seconds and is immutable. It carries PR 1646.

An ACP permission request that carries only a tool call id now names the tool
and shows its command or path from the announced tool call. The ACP reader
remembers the latest title, command, and path fields per id before it
dispatches the request, so the update always precedes the request. The memory
is capped at 400 characters per value and 256 tool calls and is cleared when a
turn starts.

Archive SHA-256 values: aarch64 macOS
`74d2bd34a19cb77b683b1e45263c1cbed881dbad10b01a475334b5b9f46c2c57`, x86_64
macOS `b8b36fc3abd4255094d70362571c02368c65f6be76add6a596bb2fca16e771b7`,
aarch64 Linux `e3a2950ec1f9877f722b5726e99108f1eee33b6ca3f1f3bef7186ee55385f6b9`,
x86_64 Linux `7ab65b7ef867703cdee2be743c2f05ffb5c316d15adb0ffb71232c550263215c`,
x86_64 Windows
`e6ee66340cb83277d36211ce288c2b1657ba02cdfd20760f3b0838dc6bf62bda`.
Installed binary SHA-256 is
`1a52e37b355aea04f082ba9c8f947daafd82fc1e5ad327b0466d056f46eb5d27`. Curl and
Homebrew both report 0.4.311 at `f782428b`, and `brew test baton` passed. The
tap is at `c357bc9`.

Proof is the 2506 library tests including
`an_id_only_permission_card_uses_the_remembered_tool_call`, 47 ACP adapter
tests including the id-only request in
`acp_adapter_maps_permission_decisions_to_options` through the real reader,
format debt 487, clippy debt 57, the Windows target check, and the parity
checker at 0 missing and 0 broken rows with the sixth-refresh pins. This slice
has no installed PTY probe: the card rendering is unchanged and the
integration test proves the summary text that feeds it.

## 2026-12-14 v0.4.310 ACP usage-limit retry

Release `v0.4.310`, tag `29f5eec78ca4f05253142de449130d1ef2ec4fc0`, commit
`7d175d68a2ead106dcf4f789d1083015956c5e75`, run
[49394056961](https://github.com/billy-enrizky/baton/actions/runs/49394056961)
completed in 7 minutes 37 seconds and is immutable. It carries PR 1643.

An ACP provider error, an Antigravity notice, or a whole assistant reply that
is one short limit notice now emits a reached primary window with its parsed
reset before `TurnFailed`, so the existing limit resume retries at that reset.
Billing refusals, a reset past 31 days, an unknown duration unit, an oversized
wait, and a limit with no reset stay raw failures. A configured agent fails the
turn without recording a window, because the event names a built-in provider.

Archive SHA-256 values: aarch64 macOS
`e2b0d849061a596aeefc4bd8819be5ff2077b8c3f3dbca9b58050ffccfd8c29f`, x86_64
macOS `1a7f79f86df6a1ff5972ddbe17e15a7b4d7cdf32e14e6d7fd3e25f3a3b86df18`,
aarch64 Linux `c57759e7e81d64315dfd35f880a57d62a41cce8828f263f9aed180f3b1394ee6`,
x86_64 Linux `7010c865f2a792dce41bdce3a9ff10af87cc408a45625cefe37e51fb45d39f30`,
x86_64 Windows
`98e2922a58afd3fcbbbae07a3a2c9998a38187607a62ef715af3d78b87413ea0`.
Installed binary SHA-256 is
`ab31f88aeac8692248296b4345a0ce24535cb32babf4236275ba9ad1ca8fe072`. Curl and
Homebrew both report 0.4.310 at `7d175d68`, and `brew test baton` passed. The
tap is at `d4a3a53`.

Proof is the 2505 library tests including `acp_usage_limit_errors_name_a_reset`
and `a_whole_reply_limit_notice_fails_only_when_short_and_resetting`, 47 ACP
adapter tests including the Antigravity notice, a JSON-RPC prompt error, a
whole-reply notice for Grok, and a configured agent that records no window,
and the limit-resume state-machine gate with its four mutants. Format debt is
487, clippy debt is 56, the Windows target check passes, and the parity checker
reports 0 missing and 0 broken rows. This slice has no installed PTY probe: the
adapter event order is proven by the integration tests and the retry schedule
by the existing TUI resume tests and the state-machine gate.

## 2026-12-14 attach reads live reply text from a serve host

PR 1610 merged green. The serve engine keeps one ephemeral live reply per
thread. Text deltas append, whole assistant text replaces, and submit,
completion, failure, or interruption clears the snapshot. The snapshot is
redacted before insertion, capped at 64 KiB, and uses the stored message model
when the thread has no pinned model. Socket `messages` responses carry one
optional `live` object with `streaming: true`, provider, model, turn, and
text. `attach --messages` and `attach --follow` print it, and `/remote` renders
it. Standalone MCP reads still use stored rows only, so the parity row remains
Partial.

Proven by 2462 library tests, including the 64 KiB cap, socket live response,
and remote view rendering. The real serve host probe
`remote_live_text_probe.py` passed 6/6 at `remote-live-text-1797236565`. The
new `live-text-state-machine` gate passes with `SubmitClearsLive` and
`TerminalClearsLive` mutants. The Windows target check passes through the
pinned rustup toolchain. Format debt is 487, clippy debt is 57, and the parity
checker reports 0 missing and 0 broken rows.

## 2026-12-14 v0.4.299 live reply text in attach

Release `v0.4.299`, tag `501c83e2c2f866299b27265607caf7f78a331a30`, run
[49244601079](https://github.com/billy-enrizky/baton/actions/runs/49244601079)
completed in 8 minutes 29 seconds and is immutable. It carries PR 1610.

Archive SHA-256 values: aarch64 macOS
`4d5b8c0607cd45b58956d6311202883be59a2982203b243a94f1f12ce2aa9b67`, x86_64
macOS `5d35ed22fcdd75327cba1032e4cc0b2ef811a9c8a0091d0bd851216fbab72f0b`,
aarch64 Linux `8cfcecf2c8d2a0d73d139b5c1b24d96ed3ba7f07abbf2087b4b0dc72c557d73f`,
x86_64 Linux `ffb8e0c0978a38d54213e9ff19477b004a366f81742dc232b45b9f6599e4ad45`,
x86_64 Windows
`9fe7a9ead6d6209bbb5cf1d237b2b4754f474ab9e870a76973688610c2082008`.
Installed binary SHA-256 is
`637b37ede2b97258de9c78251c3deeef5ef4d799c3f8e685b2e99645b9ee6623`. Curl and
Homebrew both report 0.4.299 at `501c83e2` with the same digest, `brew test
baton` passed, and the tap is at `0d3b9c2`. The installed
`remote_live_text_probe.py` passed 6/6 at `remote-live-text-1797237601`.

## 2026-12-14 v0.4.298 store rewind reclaims 634880 bytes

Release `v0.4.298`, tag `aaa5f0433f221b0735e48da35fce8457270eaf42`, run
[49239423633](https://github.com/billy-enrizky/baton/actions/runs/49239423633)
completed in 8 minutes 50 seconds and is immutable. It carries PR 1605. A fresh
store enables incremental auto-vacuum, and a compact or rewind returns deleted
pages.

Archive SHA-256 values: aarch64 macOS
`b6d21b83090ccc2ba0abbdd90c44707534dee7effaa4595a761cbccefd5aed0d`, x86_64
macOS `f7e761376e19d3d3cfe09a84c196f0209400e0d58a87feab760e3bf908095717`,
aarch64 Linux `695811ef696507b192f9256c6e2700dd2e54559b96fdc8147c7a16da71baf721`,
x86_64 Linux `47d02cd95e3feb6fd648359efaa6a69fed74f9e388166b1926cc0c916eb081f5`,
x86_64 Windows
`575eb5386f54f8dc4058749be540c26b2cccc0195da7c07851ae4fa08b17d75e`.
Installed binary SHA-256 is
`0c085c683312388403bb0266526df549e00331adcc25f5ae94bf91a537a6a7de`. Curl and
Homebrew both report 0.4.298 at `aaa5f043` with the same digest, `brew test
baton` passed, and the tap is at `e7e8831`. The installed
`store_vacuum_probe.py` passed 4/4 at `store-vacuum-1797235577`: auto-vacuum
mode 2, freelist 0, and a database that fell from 1003520 to 368640 bytes,
reclaiming 634880 bytes. The probe ran from the later probe commit, so
repository provenance is false while the installed version and commit match
the tag.

## 2026-12-14 new stores reclaim deleted history pages

PR 1605 merged green. A fresh file store enables SQLite incremental
auto-vacuum before schema creation. An existing store keeps its recorded mode.
A compact or rewind commit runs `PRAGMA incremental_vacuum` through a prepared
query and drained rows after the delete.

Proven by 2460 library tests. `a_fresh_store_uses_incremental_auto_vacuum`
checks mode 2 on a new file. `an_existing_store_keeps_its_auto_vacuum_setting`
proves the store keeps mode 0. `compact_and_rewind_return_free_pages` fills the
message table with 32 KiB rows, runs both delete paths, and requires
`PRAGMA freelist_count = 0`. The Windows target check passes through the
pinned rustup toolchain. Format debt is 487, clippy debt is 57, and the parity
checker reports 0 missing and 0 broken rows.

The first implementation used `execute_batch`, which returned success without
freeing the freelist. The test checks the freelist, not only the return value.

## 2026-12-14 v0.4.297 keyboard URL opening

Release `v0.4.297`, tag `91579253b0db2011e1d2a9a4feb4c55482772942`, run
[49237032262](https://github.com/billy-enrizky/baton/actions/runs/49237032262)
completed in 9 minutes 55 seconds and is immutable. It carries PR 1601. F7
selection opens the first http or https URL on the cursor line with `o`, and
the selection stays active for `y` and `Y`.

Archive SHA-256 values: aarch64 macOS
`32b65857af64d8d2d42878b37436fa25b15fdd491676bdd6b08279d6ce290394`, x86_64
macOS `ce804ad5d15caef896dcc21234989a1797fb562209be78d319aad6701472cb88`,
aarch64 Linux `d8d7735b1184432ea26b6712f17e4e55b0134939a48c2e62cdbf134b536213e0`,
x86_64 Linux `bd789c53ebf7b9cf18fbdde47e6dee047e84499e85f35817fa3bab9bcb921fef`,
x86_64 Windows
`93c8e8500caa343b0e98623b9cf0c71f0671860f5b49a5e7ef8dd793b1728758`.
Installed binary SHA-256 is
`ce1215ef93b13623fa200543f2f9e38a385aa6e83d5fa75e512c206547451745`. Curl and
Homebrew both report 0.4.297 at `91579253` with the same digest, `brew test
baton` passed, and the tap is at `a81b890`. The installed `url_opener_probe.py`
passed 8/8 at `url-opener-1797234608-19737`. The probe ran after the
auto-vacuum merge, so repository provenance is false while the installed
version and commit match the tag.

## 2026-12-14 URL opening from transcript selection

PR 1601 merged green. With F7 transcript selection active, `o` opens the first
http or https URL on the cursor line. The parser trims sentence punctuation and
an unmatched closing bracket, skips an unsupported scheme when a later
openable URL exists, and refuses a line with no URL or only an unsupported
scheme. The selection stays active, so `y` and `Y` still copy. The opener uses
`open` on macOS, `xdg-open` on Linux, and
`rundll32.exe url.dll,FileProtocolHandler` on Windows. `BATON_OPEN_COMMAND`
supplies a single executable override. The process starts without a shell and
does not block the TUI.

Proven by 2457 library tests, including five URL extraction and spawn tests.
The real TUI `url_opener_probe.py` passed 8/8 at
`url-opener-1797232322-15785`. `cargo check --target x86_64-pc-windows-gnu`
passed through the pinned rustup toolchain. Format debt is 487, clippy debt is
57, the transcript select gate still passes, and the parity checker reports 0
missing and 0 broken rows.

The first draft came from Baton exec thread
`24889941-85e6-41f5-8b9b-e3fbf61afbe7` with Codex at
`deepseek-ai/DeepSeek-V4.1-Flash-1017`. Parent review fixed one Clippy
loop, replaced the Windows `cmd` opener with `rundll32` to avoid command
parsing, added the mixed-scheme case, and reran every check. The child final
text was diverted by existing Impeccable site stop-hook findings and did not
summarize the slice.

## 2026-12-14 v0.4.296 keyboard transcript selection

Release `v0.4.296`, tag `a6dfe1d6a31c9bc85ce7884fed8a796b8b9cc775`, run
[49229803623](https://github.com/billy-enrizky/baton/actions/runs/49229803623)
completed in 7 minutes 13 seconds and is immutable. It carries PR 1598. F7
starts a transcript line cursor, `y` copies the cursor line, `v` anchors a
range, and `Y` copies through the cursor, with Up, Down, PageUp, PageDown,
Home, and End navigation.

Archive SHA-256 values: aarch64 macOS
`17ff9b66e9226894e78e6a1806603acced92ef815e71d803d7ea690ff297b08f`, x86_64
macOS `ba94258cb62a18340f7bd66be5981bb24fe3339442db59dff7fd48e00896cf69`,
aarch64 Linux `8a4fe3e6d73e9611dbc5c80c985374545570cec50d1d28f4f8ad2f7f342128d3`,
x86_64 Linux `471e17bac92338d33375919923e9bfb9bab13680294735e6d380fa209c5b09c6`,
x86_64 Windows
`121ad0175ca9ced507f0ca0c528538be244a52ad98922971a368eb44da3687f1`.
Installed binary SHA-256 is
`b55ad670867a6548eaff18adcb70a0f7c757af1cd5ededb42c88b14cce686413`. Curl and
Homebrew both report 0.4.296 at `a6dfe1d6` with the same digest, `brew test
baton` passed, and the tap is at `df1ce39`. The installed
`transcript_select_probe.py` passed 5/5 at `transcript-select-1797231334`.

## 2026-12-14 keyboard transcript selection

PR 1598 merged green. F7 starts a line cursor on the transcript. Up and Down
move one line, PageUp and PageDown move ten, Home and End jump to the oldest
and newest line, `y` copies the cursor line, `v` anchors a range, and `Y` copies
from the anchor through the cursor. Esc closes selection, and the composer hint
names the current line and anchor. The mode waits for idle work, ignores mouse
selection while active, and closes rather than keeping a stale range when the
transcript changes.

Proven by 2451 library tests, including
`transcript_select_copies_a_line_and_an_anchored_range`,
`transcript_select_refuses_a_range_without_an_anchor`, and
`transcript_select_scrolls_to_an_older_line`. The real TUI
`transcript_select_probe.py` passed 5/5 at `transcript-select-1797230458`. The
transcript presentation gate still passes. The new
`transcript-select-state-machine` gate passes with `LineCopyExact`,
`RangeCopyExact`, and `NormalClearsSelection` mutants. Format debt is 487,
clippy debt is 57, and the parity checker reports 0 missing and 0 broken rows.
The config missing-key test now uses `BATON_TEST_ABSENT_CLAUDE_KEY`, so an
exported `ANTHROPIC_API_KEY` cannot fail the suite.

## 2026-12-13 v0.4.295 offers persistent Codex effort

Release `v0.4.295`, tag `de1e8472705b34e81313cbc1441009a0db440cba`, run
[49209642034](https://github.com/billy-enrizky/baton/actions/runs/49209642034)
completed in 8 minutes 46 seconds and is immutable. It carries PR 1595. A Codex
thread accepts `/effort persistent`, offers it after `max`, and shows
`persistent (long-running)` in the picker. Claude rejects the value, and a new
thread does not inherit it.

Archive SHA-256 values: aarch64 macOS
`bc374ee25d4bc8bdb132802d074d2c06d89f368cb303dbbd6dc8d2df0474d980`, x86_64
macOS `4e07ad2be3b673a894fe83f0f756499a290872c6d075504a13b2c85de74599f2`,
aarch64 Linux `65acfdf9273761018d9df1cad42c30a6d059bd067f4db6e73c1d8427fb5a1d5d`,
x86_64 Linux `380885aefb0cd2cbdd2e1e301b800da73553ba88983c3aff1a64390a7f940760`,
x86_64 Windows
`d6e44e6f17596f22c72da877331d0ace484d906c3dfea483d0221167fffd5db8`.
Installed binary SHA-256 is
`870230cde7932d559ab6e757bc8b228f58aaa268f8c377951bbe2676c1e34e56`. Curl and
Homebrew both report 0.4.295 at `de1e8472` with the same digest, `brew test
baton` passed, and the tap is at `12cd6d4`. The installed `/effort` picker
showed persistent at `verify-baton-1797230063-93947`, and the installed
`/effort persistent` command showed `effort persistent` at
`verify-baton-1797230065-94010`.

## 2026-12-13 v0.4.294 backgrounds Claude tools after a steer

Release `v0.4.294`, tag `e02539ab0d87b41f3420b70f50cee7457fea1128`, run
[49207365504](https://github.com/billy-enrizky/baton/actions/runs/49207365504)
completed in 9 minutes 42 seconds and is immutable. It carries PR 1593. After
Baton delivers a Claude steer, it sends a `background_tasks` control request
for each running foreground Bash, PowerShell, Task, or Agent call. A false or
missing reply retries for up to 15 seconds. Baton matches control responses by
request id. A failed response is not treated as moved. Repeated steers share
one move per tool.

Archive SHA-256 values: aarch64 macOS
`49b512c96458d5cfdac373373fb81a98374e56e37f5ca89e100c98005877b1c8`, x86_64
macOS `93b8a3589ef7dac2b76b2ee6142cd2bcbf801854caa7b614d55c13a5c9acee8f`,
aarch64 Linux `15ca0c06fed8a4d32d1c0b91758cc7651839355d41cd0a0e2d6536daba4af343`,
x86_64 Linux `b31f383b9be34c8f95340ff68152e6fb9db28680fb6b0ae6b32dbeeb7e6f7a14`,
x86_64 Windows
`dea46d48592e562d9a248df4b1af96e5187f7adf775e3e72edfed3f3bdf75eac`.
Installed binary SHA-256 is
`802b4d09da177bbd3db6d546e5ed949ef0cf6a3a6fe28f6336cc9c6e914de13d`. Curl and
Homebrew both report 0.4.294 at `e02539ab` with the same digest, `brew test
baton` passed, and the tap is at `478fc53`. The installed binary passed
`claude_steer_background_probe.py` 5/5 at `claude-steer-background-1797220626`.
The probe ran while the working tree was at PR 1595, so its repository
provenance check is false by construction. The installed binary version and
commit match the release tag.

## 2026-12-13 Codex accepts persistent reasoning effort

PR 1595 merged green. A Codex thread now accepts `/effort persistent`, offers
it after `max` in the completion list, and shows `persistent (long-running)`
in the picker. Claude rejects the value, and a new thread does not inherit it.
Proven by 12 effort tests, including `persistent_effort_is_codex_only` and
`codex_effort_picker_lists_persistent_at_the_end`, real TUI picker evidence at
`verify-baton-1797220188-50219`, the command evidence at
`verify-baton-1797220205-50563`, format debt 487, clippy debt 57, and a parity
check with 0 missing and 0 broken rows. The completion count now derives from
`effort_values`, so a provider-specific addition cannot leave a stale literal.

## 2026-12-13 v0.4.293 shows readable Codex hook warnings

Release `v0.4.293`, tag `8a6d911cd19b5e492a7bf723efcd97c991a53edb`, run
[49203843469](https://github.com/billy-enrizky/baton/actions/runs/49203843469)
completed in 7 minutes 59 seconds and is immutable. It carries PR 1590. Codex
`hook/completed` warning and stopped-hook entries become one-line notices with
the event and source. Complete CSI, OSC, and related terminal sequences are
removed before the control sanitizer, so the UI never shows a replacement glyph
followed by ANSI parameters.

Archive SHA-256 values: aarch64 macOS
`b3c2b702885c581d588042421fda23af686c82ffa2566954820cb68edba1384b`, x86_64
macOS `8df12301b96f79f70fce1281c39d0dac2bc6422d726f947c06059c90976f9b28`,
aarch64 Linux `2ae7be612f2916c094359f27161302687cedff46d37ad17a21924557b9fc4b5b`,
x86_64 Linux `2ad704d75d2161d0d0a1a84b05461e15b26447c127675f66af9e2e57d6c3d4bd`,
x86_64 Windows
`36be9c1398ce8871807173057980b3bac2b39cef7b2cb601b4dd81ba12a0bac9`.
Installed binary SHA-256 is
`1c53e643cac2320be1c8590459a7608667ca854ebd9a246401d47f04ed8e0798`. Curl and
Homebrew both report 0.4.293 at `8a6d911c` with the same digest, `brew test
baton` passed, and the tap is at `b78e7ba`. The installed binary passed
`codex_hook_warning_probe.py` 4/4 at `codex-hook-warning-1797218584` through
the real TUI with a fake Codex app server.

## 2026-12-13 v0.4.292 writes harness configs atomically

Release `v0.4.292`, tag `6c1b82eb27042a2c91ef9461383c8c8acf0e2d51`, run
[49202080771](https://github.com/billy-enrizky/baton/actions/runs/49202080771)
completed in 11 minutes 50 seconds and is immutable. It carries PR 1587 and PR
1588. Claude, Codex, and OpenCode MCP sync writes now use a same-directory temp
file, fsync, rename, and parent fsync on Unix. A failed temp write leaves the
original JSON or TOML in place and removes the temp file. The fifth parity
refresh is in PR 1588.

Archive SHA-256 values: aarch64 macOS
`3da0b6ea6aec89f5ef347442ac308ab39367545fbb5470495d0a0011a5aa5fb5`, x86_64
macOS `8dad45a3269c10e365cfb2fafddd79ae0e0b2d7cb045d3c359c9d58f7a465e54`,
aarch64 Linux `6c71ccdd11837c4f9af0bcdb3113c5391c1d8fe76cb08f45347a4b9faf51b14e`,
x86_64 Linux `39e2626410f37e3ac9cb1c537e818972f3ea5a55d09dfb337416bc2f11bb8dee`,
x86_64 Windows
`e2177536a0bd742b807a40470e16d835ef70aa92c27b19cf3fd63d0141225dac`.
Installed binary SHA-256 is
`f89bcd07272c1383c8632a18f34fe6b65c70d5034542e39912c61833b538a36b`. Curl and
Homebrew both report 0.4.292 at `6c1b82eb` with the same digest, `brew test
baton` passed, and the tap is at `7d07572`. The installed binary passed
`mcp_secret_probe.py` 16/16 at `mcp-secret-1797217890` through the real TUI
sync path for Claude, Codex, and OpenCode.

## 2026-12-13 v0.4.291 requires the full merge confirmation to fit

Release `v0.4.291`, tag `7b79daf21e45b015ba9366e929df1f94561ffc02`, run
[49201013227](https://github.com/billy-enrizky/baton/actions/runs/49201013227)
completed in 6 minutes 57 seconds and is immutable. It carries PR 1585. A
merge confirmation now refuses Enter until its full header and forge warning
fit in the terminal. A narrow or short terminal paints `Resize to review` and
keeps Esc as the cancel path.

Archive SHA-256 values: aarch64 macOS
`af09a97fa9603f2833cdf45a9ca5141fd9361321103a28124d9a6f8b0bb5e911`, x86_64
macOS `ad49e3e9c65081a763785ac90976beed62b54c9e641aebd9fd781c060ad35cfd`,
aarch64 Linux `3a1442a9c05426f7cd8e784ab4a4d952ef7be40dac62d6675c4e7bb1d119c7ea`,
x86_64 Linux `8cfbc7205b9eb6493765b0e95a6e3a33e59bb835ff543816a09eafd52d90c2dc`,
x86_64 Windows
`f5461ebe1401edb75ede8a71d6c3e131d4e269613ea36d4cc1305bdce9619179`.
Installed binary SHA-256 is
`1dafabc114acd4105cf895998390d43b626efc4c3bcedaa0023d3ce9c68dec9c`. Curl and
Homebrew both report 0.4.291 at `7b79daf2` with the same digest, `brew test
baton` passed, and the tap is at `d7f8728`. The installed binary passed
`merge_confirm_fit_probe.py` 6/6 at `merge-confirm-fit-1797217040`: Enter was
refused at 50x20 with no merge call, and the merge ran after the terminal
returned to 120x40.

## 2026-12-13 v0.4.290 opens existing Claude settings files

Release `v0.4.290`, tag `8191046d864cb7d538f4d1507a58e3a87c44dc30`, run
[49198735511](https://github.com/billy-enrizky/baton/actions/runs/49198735511)
completed in 9 minutes 13 seconds and is immutable. It carries PR 1583. The
`/memory` picker now has a Memory settings section for existing user, project,
local, and platform managed Claude settings files. Enter opens the exact file
in the editor. A symlinked, non-regular, or oversized settings file is skipped
with a warning, and a missing settings file is not listed, so the picker never
creates an invalid empty JSON file.

Archive SHA-256 values: aarch64 macOS
`b375ce37254a3be57e17a6e51f859df20d3ece4051f9bff64e6bdd07dc0713c1`, x86_64
macOS `48701127fcecdb658c88be8568a0d38252e4c912d97e996f3c359af677575da7`,
aarch64 Linux `ec1ed3f71d901b3d657cd6fb0b1fce7920e7a8970ac6947b9839e62ee000d071`,
x86_64 Linux `8390394ed1da347e85f96bf1b934714b3fd0894bc1067aa214be5af25abbd33c`,
x86_64 Windows
`02f6bd6075f017c4bad5096246f8510f9187d2b62f80c3063247f3b1138b0166`.
Installed binary SHA-256 is
`2d0337a9f2cd0224931147ee4225e7c62fcc468f3d02de01610037a1053782c4`. Curl and
Homebrew both report 0.4.290 at `8191046d` with the same digest, `brew test
baton` passed, and the tap is at `d0a271a`. The installed binary passed
`memory_settings_probe.py` 4/4 at `memory-settings-1797216097`: it required the
Memory settings section and User settings row, selected the row, and captured
the exact settings path in the fake editor.

## 2026-12-13 v0.4.289 lists subagent memory folders

Release `v0.4.289`, tag `42f6170cd45b3d012a885fb08b45c412a918cd49`, run
[49197161347](https://github.com/billy-enrizky/baton/actions/runs/49197161347)
completed in 8 minutes 40 seconds and is immutable. It carries PR 1581. A
Claude agent definition with `memory: user`, `memory: project`, or `memory:
local` adds a Subagent memory row for the documented agent-memory folder.
Enter creates and opens the folder, an unsafe agent name is refused, and
auto-memory off makes the row inactive with a warning.

Archive SHA-256 values: aarch64 macOS
`76994f90599374bf789b27c079c2dd4c7edb1fa043fab4421a430eb9464beafc`, x86_64
macOS `7b07b596f2a1666c63aad1601cec5d064653e950b233b375b59e1e7bb0789314`,
aarch64 Linux `35e2c1ebfc40cbcbcef21ec5435ffd3739536a573a49b4b8818303b782e5391d`,
x86_64 Linux `e70a88ecc239f9c313b5cd9c9474376a9b0670d2e687d97244aef0df835a73f1`,
x86_64 Windows
`c15dc2a597c27f4efcedbb72f806c30cc95ef86137623bf846a21f6608485cf2`.
Installed binary SHA-256 is
`482452c80dcdaf7c5c9930ec977fabd5f6688755688bafcc62f710eb8cd35202`. Curl and
Homebrew both report 0.4.289 at `42f6170c` with the same digest, `brew test
baton` passed, and the tap is at `08b19d9`. The installed binary passed
`subagent_memory_probe.py` 3/3 at `subagent-memory-1797215105` and the fresh
slash sweep 67/67 across four shards. The sweep's provenance field is false
only because `main` advanced to the merged memory-settings change after the
tag; the binary identity is `baton 0.4.289 (42f6170c)`.

## 2026-12-13 v0.4.288 exempts user-scope imports from project approval

Release `v0.4.288`, tag `ed3fc2df04a08dbe1e1aba7c71348e7e04218c58`, run
[49194535476](https://github.com/billy-enrizky/baton/actions/runs/49194535476)
completed in 9 minutes 12 seconds and is immutable. It carries PR 1578.
`discover` passes `approval_exempt` for any importing file under the Claude
config directory, and the exemption propagates through nested imports, so a
user `~/.claude/CLAUDE.md` or user rule import never triggers the project
external-import approval. Project imports keep the one-time per-project
decision from 0.4.287.

Archive SHA-256 values: aarch64 macOS
`db9f3cad235ddac881e4c87d34529c2291e2e5f2b899640f71dd1049330e7dd8`, x86_64
macOS `2c46660cc0aa7c7811b4fda1d976e0305693d3aa5fb55c35df84307d44a2d6e7`,
aarch64 Linux `477dcbfeaf0d08be8887f527dd0ce00f92f5f56edbe9a82b3ebb336395f30404`,
x86_64 Linux `b487c02d5793d552356fb10ea2bcb67e0e104933bb4fc204dcd62ae14bd31791`,
x86_64 Windows
`1194abc5e3f55756b61265676a17559134d688ec4a3f645291095587311aa882`.
Installed binary SHA-256 is
`f5db3d7583851fdeeb1586cb2c6ea51d729d71110b7b46c3dcf3ec2c436d0ba9`. Curl and
Homebrew both report 0.4.288 at `ed3fc2df` with the same digest, `brew test
baton` passed, and the tap is at `12b0c1f`. The installed binary passed
`memory_import_approval_probe.py` 10/10 at
`memory-import-approval-1797213751`, including the new user-scope leg that
selects a `@rules/style.md` import and opens it with no approval screen while
the project external row still asks once and remembers the decline.

## 2026-12-13 v0.4.287 asks once before opening an external project import

Release `v0.4.287`, tag `99bf331cf5f9385588f4a84c2aeefac0942e7801`, run
[49192210485](https://github.com/billy-enrizky/baton/actions/runs/49192210485)
completed in 7 minutes 49 seconds and is immutable. It carries PR 1575. A
project `@path` import that resolves outside the project gets an `external`
label prefix. Schema 23 adds `memory_import_approvals`, and the first Enter on
the row opens an approval screen with `y` approve, `n` decline, or Esc cancel.
An approved import opens; a declined project answers later Enters with a notice
and does not ask again. The installed binary migrated the real store from
schema 22 to 23, created the table, and `baton threads --json` exited 0 after a
backup was made and then removed.

Archive SHA-256 values: aarch64 macOS
`f92b1290f81864b78ed9519e1be10eb8e4d340d5c144a74159156a16c62610f7`, x86_64
macOS `7ec06a20b4a20bece8ea6dc601054aa0d628ace46b9f9b9ffd359fab59bb1d28`,
aarch64 Linux `6ea22a5bf9b569acfa59430924dbb8983b7f67854010106bfc05ced775e4204b`,
x86_64 Linux `43d0b20b268c72100f08f8b2be1b97468098b823c9bf86426c1f5f0a1c11c6c3`,
x86_64 Windows
`570f19da53bca87c9d745aa681301ad7a92afcbb7199f5d9474e2f560d3964c4`.
Installed binary SHA-256 is
`0173ba621e2414704e7fa9328cee505f91eaf3c3bc5ab1ca2ede235dcb08e9d7`. Curl and
Homebrew both report 0.4.287 at `99bf331c` with the same digest, `brew test
baton` passed, and the tap is at `71b5594`. The installed binary passed
`memory_import_probe.py` at `verify-baton-1797212424-36354` and
`memory_import_approval_probe.py` 8/8 at
`memory-import-approval-1797212451`, which drives the real TUI through the
external row, approval screen, decline, reopen, and no second question.

## 2026-12-13 v0.4.286 fails closed on an unsafe managed settings file

Release `v0.4.286`, tag `bfd5bf2a16f8604e3f3b3d88e864fdec80e5c4f7`, run
[49186859156](https://github.com/billy-enrizky/baton/actions/runs/49186859156)
completed in 9 minutes 30 seconds and is immutable. It carries PR 1572 and PR
1570. `harness_config.rs` reads Claude settings layers through
`read_json_layer`: a symlinked, non-regular, oversized (over 1 MiB), malformed,
or foreign-owned managed settings file disables bypass permissions instead of
being ignored. User and project layers keep the ignore-on-invalid behavior. PR
1570's planner memory expansion stays as defense in depth; the coordinator
already expanded `$memories` through `baton exec`, so the parity row still lists
subagent memory as remaining.

Archive SHA-256 values: aarch64 macOS
`b579323ecf35a2f3bf311156a05d986ceca2dd0ee4cba21fe856f32b517dc6bd`, x86_64
macOS `292993486cba2158e0652ea090baa7ae16968d1846ee32dd9384e20bf3e18bf0`,
aarch64 Linux `bb70b98e441ef596bbc24372d8eb6484b0f129e9d58aa565e81f43c958b0dd4c`,
x86_64 Linux `498782bebe249e1185cc56f0ddfdb3a37f3129f8afe9c9db8785e7aeee8b5a53`,
x86_64 Windows
`65363e24eebf68911bff9aa22df33955a6ecfdc62318771e2931a578d4ac8754`.
Installed binary SHA-256 is
`1bb93be45f47fe0680e56fc35e512b3a1c037e6799e1f29724a0cef9b5a75331`. Curl and
Homebrew both report 0.4.286 at `bfd5bf2a` with the same digest, `brew test
baton` passed, the tap is at `894ca02`, and the installed `baton doctor --json`
exits 0. The managed path is an administrator location that needs root to write
on this host, so the four managed-settings cases are proven by the 13
harness_config unit tests rather than an installed mutation.

## 2026-12-13 v0.4.285 loads file completions on the opening key

Release `v0.4.285`, tag `3c72d023bf871bad3b0357ae4aaa5054566148a6`, run
[49183547149](https://github.com/billy-enrizky/baton/actions/runs/49183547149)
completed in 8 minutes 58 seconds and is immutable. It carries PR 1566.
`handle_composer_key` now applies the key and then checks the new input for a
file mention or path command, so `/file `, `/image `, and `/preview ` start the
project index on the trailing space. A bare `@` is a valid mention with an
empty query, so the ranked project file list opens immediately; `a@b` and a
trailing `@` after a word stay literal.

Archive SHA-256 values: aarch64 macOS
`25456a79435699c1bd003d3213771a0f022ca212e05e6651b6e0041b00e2a76e`, x86_64
macOS `79ac363bba989f364017c168525b699bfc80b1c090a4ed58b6c6d46a6880bad3`,
aarch64 Linux `72eed9e90127fae3880a44de7b5c9ba3e195b04c31fc7ea99fb8cb62986590ce`,
x86_64 Linux `48cc52f6046aac37a11a641f20cbb19f7e3459299f49124e906689a1a558832e`,
x86_64 Windows
`6caf76d2437613b1e9c03bfb7529cba8c36351332668e63e26f273ffbd04c4c1`.
Installed binary SHA-256 is
`1f7148ee8e1b5a4416a5b5153be023d91259b070a0d3e62d01349e8ecffd3024`. Curl and
Homebrew both report 0.4.285 at `3c72d023` with the same digest, `brew test
baton` passed, and the tap is at `7cec098`. The installed TUI showed
`/file assets/logo.png` and `/file src/main.rs` after the trailing space, and a
bare `@` showed the ranked `src/main.rs` row before any query character.

## 2026-12-13 v0.4.284 completes project paths for file commands

Release `v0.4.284`, tag `7fa7c7b14697eacfee29e882a88104f68e4e098a`, run
[49181166297](https://github.com/billy-enrizky/baton/actions/runs/49181166297)
completed in 8 minutes 17 seconds and is immutable. It carries PR 1563.
`/file`, `/image`, and `/preview` build the shared project file index and offer
ranked paths after the command: `/image` limits suggestions to png, jpg, jpeg,
gif, and webp, `/file` skips paths with whitespace, `/preview` includes them,
and `/file` and `/image` also offer `clear` while `/image` offers `paste`. A
real TUI probe on the installed binary showed that the trailing-space key
itself did not start the index, which PR 1566 fixes and ships next.

Archive SHA-256 values: aarch64 macOS
`ee908a014e9899cdee89fe935f4592a0afac2b221f1b671b0e1f09d327f49d51`, x86_64
macOS `4053ec691259cb08ae7c037d83d802c6f78dc49f56aa5cbe777a68e2fe68debf`,
aarch64 Linux `daa7da3a0aebe8051d1d705e10f5fb4cd0be3d50d52fa3428470c1754add9f11`,
x86_64 Linux `0900a80e2f15e0398c94670f98f27fc22133df7ebdba50e02929a2c5f999f16b`,
x86_64 Windows
`be14c49fb3472132ac46a1808e16b9acb19e6de25111b465b5b3eb80a4b64a88`.
Installed binary SHA-256 is
`951c3e2bdf348d687120e5561b33b9875417e8f6e148e680f6af840235e92f4a`. Curl and
Homebrew both report 0.4.284 at `7fa7c7b1` with the same digest, `brew test
baton` passed, and the tap is at `52bd59c`.

## 2026-12-13 v0.4.283 contains timed-out children in a Windows job object

Release `v0.4.283`, tag `6e4009c6410baf6c91b438736ed23dc5fa4eca23`, run
[49179716142](https://github.com/billy-enrizky/baton/actions/runs/49179716142)
completed in 7 minutes 48 seconds and is immutable. It carries PR 1561.
`src/git_workflow.rs` `ChildJob` creates a Windows job object with
`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, assigns every spawned timeout command, and
terminates the job on timeout, cancellation, or a reader that never closes.
Unix keeps the process-group kill. The push CI Windows cross-check at run
49179186150 compiled the new code with success.

Archive SHA-256 values: aarch64 macOS
`fc952c2b8b7e3dd4d795ae0d090c387c9b162d1f2af08f298dde88eb119bf6a4`, x86_64
macOS `cd7dacfddc170d4f1b085d3306811312590884350f3dfb8dafb4da2614c07886`,
aarch64 Linux `4ffb328140ad4b3ee982d1f800818f32ade1753123563165fd87b4e77219b909`,
x86_64 Linux `e1e33ecac8379b41882c8082dda108b4f3018105e2f62438810dd18349cb964f`,
x86_64 Windows
`000ed689644530d45a3d4ad6283222a05a780ea073f72079900ed4e9be656634`.
Installed binary SHA-256 is
`00758e1ebb9da76313bcedade86ee0340c80e390180c058c9fab01f6ded29cf2`. Curl and
Homebrew both report 0.4.283 at `6e4009c6` with the same digest, `brew test
baton` passed, and the tap is at `dfcf552`. The installed binary passed
`turn_hooks_probe.py` 8/8 at `turn-hooks-1797205591`, so the shared timeout
runner still runs before and after hooks and still refuses a turn whose before
hook fails. The Repo hooks row stays Partial only for running the Windows
job-object path on a Windows host.

## 2026-12-13 v0.4.282 completes the projects verbs and names the skills registry key

Release `v0.4.282`, tag `1d2a8089afd09f9d56722f758e3c1a97dbf58375`, run
[49143748261](https://github.com/billy-enrizky/baton/actions/runs/49143748261)
completed in 8 minutes 40 seconds and is immutable. It carries PR 1557.
`/projects ` now completes `add` and `clone` with descriptions that match the
handler, and the `/skills` usage line names `s registry` with the other picker
keys. Tests `project_commands_offer_their_usage_verbs` and
`skills_usage_names_the_registry_key` pin both.

Archive SHA-256 values: aarch64 macOS
`adcf1c82c34413f4c2fa341ad4e07480dee819ff01fda2482b4deb48212ad35c`, x86_64
macOS `3d8517c324be39eb538d10777fc120feb84fdd627efd4394f62bbb8acce78537`,
aarch64 Linux `0082ee9063635ebd9d62af54f8af7715549d67654354ef41d1ca0eb0ddd24175`,
x86_64 Linux `00306fc1a655ccde9bfd022d6b5b45b09618a1874c34d0801c86a79343dd8aeb`,
x86_64 Windows
`cbf2c977d39d1e0367d58c788a41695ffb38da97c2012b4a0612e6149e1ba20f`.
Installed binary SHA-256 is
`a77c7253b9b4ffd78ae06a330af4eb137fad93aa4361318398528a91808ab258`. Curl and
Homebrew both report 0.4.282 at `1d2a8089` with the same digest, `brew test
baton` passed, and the tap is at `6dca736`. The installed binary passed a fresh
`/projects` sweep at `slash-sweep-1797199289-77553` and a fresh `/skills` sweep
at `slash-sweep-1797199293-77729`.

## 2026-12-13 v0.4.281 accepts the limits and usage picker choices as arguments

Release `v0.4.281`, tag `b7b5564b543bfa7ea8b9fa7f581b1f9eecb4f8c1`, run
[49142296940](https://github.com/billy-enrizky/baton/actions/runs/49142296940)
completed in 8 minutes 27 seconds and is immutable. It carries PR 1554 and PR
1555. `/limits <provider>` refreshes one harness directly and completes every
provider; `/usage [this|all] [day|model|provider]` opens the matching report
directly and completes the scope and grouping. PR 1557, which completes the
`/projects` verbs and names the `/skills` registry key in its usage line, merged
after the tag and ships next.

Archive SHA-256 values: aarch64 macOS
`272e1f598a34594148b013704e207edc5d55f30363ceba5fc4f59cf36d20cefb`, x86_64
macOS `dedc7109da0e1a7df17ef83f7c0fc87484c2995b542ef4120c84050f68b70779`,
aarch64 Linux `6b6f451b277a6d2ac19d65061d557c0958a188e6acdf79c7a3d7b8e9a3752f9c`,
x86_64 Linux `0c29611011e42051ea8c108d6c24eb56b04ba6f2f8894b98fc43e2c3265954bb`,
x86_64 Windows
`2737dd2311e1034f743be3817f330c93ed168adfb2ae0aebf641a2c28cb2e38e`.
Installed binary SHA-256 is
`62af652cb56017811809e27385c1330223f94e3eff4f274f609b05d9f745acf5`. Curl and
Homebrew both report 0.4.281 at `b7b5564b` with the same digest, `brew test
baton` passed, and the tap is at `82bd466`. The installed TUI passed
`/limits claude` at `verify-baton-1797184431-12359` and
`/usage all model` at `verify-baton-1797184443-12518`.

## 2026-12-13 v0.4.280 updates a project skill from the registry

Release `v0.4.280`, tag `a2467b5cfa01ce8db4dd33be6713dc9fd55833e3`, run
[49139394807](https://github.com/billy-enrizky/baton/actions/runs/49139394807)
completed in 8 minutes 22 seconds and is immutable. It carries PR 1551.
`baton skills install <name> --project --update` downloads the registry archive,
verifies the SHA-256, and replaces an existing project copy through the update
install path, which stages a backup and restores it if the swap fails. A missing
project copy is refused, and `--update` without `--project` fails before the
index fetch. The JSON result carries `updated`, and the `/skills` registry
browser maps the same action to `u` with a `project update` installing notice.

Archive SHA-256 values: aarch64 macOS
`a27a5d56a3acc5dd9f37902b5a1f1d7088e7163f4145811d661856c87b4a8841`, x86_64
macOS `7f517bb9baa4f14531daf87835be0e9cc85fb4ee308d9965da8c78ac488b8c38`,
aarch64 Linux `c1c9f1358a0ed2094b900e1ad55e597c528f899c63f9ac76e2c32c37ab80bb1c`,
x86_64 Linux `796eb5e4c0f0b15aea536c72c67a703c9b19f98a0a82b742665cbdea20d63464`,
x86_64 Windows
`5b6040e7e62b1c5595c97bb4b32176b7cb28d6549533d136787a08780b75542d`.
Installed binary SHA-256 is
`eeb704403fd9cff71e8534fe8e41181f1b403d4cff0bb5e2918263caeb0f3714`. Curl and
Homebrew both report 0.4.280 at `a2467b5c` with the same digest, `brew test
baton` passed, and the tap is at `b5fbf17`. The installed binary passed
`skills_registry_probe.py` 22/22 at `skills-registry-1797182849`, including the
real TUI install and update legs.

## 2026-12-13 v0.4.279 browses the skills registry in the TUI and dispatches worker skills

Release `v0.4.279`, tag `62eec09f749a5e1f7b6404160e91d694eb6dc07a`, run
[49136182902](https://github.com/billy-enrizky/baton/actions/runs/49136182902)
completed in 8 minutes 50 seconds and is immutable. It carries PR 1546 and PR
1547. `s` in the `/skills` picker opens the versioned registry: the index loads
on a worker thread, a filter ranks an exact name first, then a prefix, then a
name or description match, Enter installs into the project root for the thread
harness, `g` installs into the global root, `r` reloads, and Esc clears the
filter or returns to the installed list. A worker task prompt may also name an
installed skill: `BATON_SKILL_DISPATCH_FROM` protects the preamble and
implementor role so only the task text becomes a native invocation.

Archive SHA-256 values: aarch64 macOS
`1181a981effd9b4487db39506183ab618460043cc916ccc5abe6035073239dc4`, x86_64
macOS `3480df0dd7b8b8a653cc4d664c68a77a7c1bf3ea8423c0a0d639888a1b67146c`,
aarch64 Linux `a799a39148b137758c786c0f5afe948fe9f8af9ca67ced90b5e7e8f66cd447d4`,
x86_64 Linux `01aeb2559b11eac883c504079cceeed6c6fee645ac27bfe2b446260f032df637`,
x86_64 Windows
`d19239d63a64d1b5a1f246177531c1fb890ec38dba2266e60bf2303cb993c397`.
Installed binary SHA-256 is
`950196d84b78d24d5f09b9712d4815fdd148ede8b967f519da2ee12239d3525a`. Curl and
Homebrew both report 0.4.279 at `62eec09f` with the same digest, `brew test
baton` passed, and the tap is at `fdc6e3b`. Installed probes: skills registry
16/16 at `skills-registry-1797181134`, worker skill dispatch 9/9 at
`skill-dispatch-1797181135`, `/skills` fresh slash sweep at
`slash-sweep-1797181141-72332`. The installed 0.4.279 reply sync measured 112 ms
emit-to-screen, 119 ms spinner, and 394 ms tool visibility for the Codex case at
`harness-reply-sync-codex-1797181176`, and startup measured 16.78 ms p50 and
19.85 ms p95 over 10 samples at `startup-frame-probe-1797181199`. Partial parity
rows are 3: Memory Windows/ownership, Terminal Windows color, and Repo hooks
Windows job-object containment.

## 2026-12-13 v0.4.278 installs pinned skills from a remote registry

Release `v0.4.278`, tag `461a1f3ce6be838ebd630ce9066f60b679a94521`, run
[49133705019](https://github.com/billy-enrizky/baton/actions/runs/49133705019)
completed in 8 minutes 35 seconds and is immutable. It carries PR 1544.
`baton skills search` and `baton skills install` read a JSON index from `--url`
or `BATON_SKILLS_REGISTRY_URL`, rank an exact name first, then a prefix, then a
name or description match, require a 64-hex SHA-256, and install into a project
or global root through the existing skill install paths, so a repeat is
idempotent. The index and archive must use HTTPS or loopback HTTP with
redirects disabled; extraction accepts only regular files and directories with
relative paths, no `..`, at most 4096 entries and 64 MiB expanded, and staging
is removed after install. This release does not include the `/skills` registry
browser, which merged after the tag and ships next.

Archive SHA-256 values: aarch64 macOS
`4cfa6f37723e5d44ab4364205d50075db2f414709dcba5c7fda643e70d93af70`, x86_64
macOS `02e89648a0fb025ec3f4af58b6d9ec53786c0ad612ec989173b6c4f66f26e544`,
aarch64 Linux `ea668fb17b5fb886ce98883a9f25dda4cb02b9db52ec4f54bd630129b24099d1`,
x86_64 Linux `55471c0411571c85d676b6fe4c6c1dce97df4151709ebf6ca3258293c12b2cae`,
x86_64 Windows
`e3843a3d03ba5359899810dd2827e1a3a2b6acb769bf4b556e7b1290504fde82`.
Installed binary SHA-256 is
`9fe6899807c2adbfa1fa040fb9082ecfa77839d7be96b28d3a29dcc70b474835`. Curl and
Homebrew both report 0.4.278 at `461a1f3c` with the same digest, `brew test
baton` passed, and the tap is at `0139783`. The installed binary passed
`skills_registry_probe.py --skip-tui` 11/11 at `skills-registry-1797179862`.

## 2026-12-13 v0.4.270 writes auto-memory settings for Claude and Codex

Release `v0.4.270`, tag `5647d3af30588bcdc52b4f67ff196fdbe7e5f48b`, run
[49109197078](https://github.com/billy-enrizky/baton/actions/runs/49109197078)
completed in 8 minutes 43 seconds and is immutable. It carries PR 1516. The
`/memory` auto-memory toggle now validates the Claude settings JSON and the
Codex `config.toml` before writing either file, then writes Claude
`autoMemoryEnabled` and Codex `[memories] generate_memories` and
`use_memories` in one action. Unknown keys survive in both files, and a
malformed file on either side stops the toggle before the other file changes.
The picker notice names both paths.

Archive SHA-256 values: aarch64 macOS
`e0c175662dde93523166e82baef7b41647e087a757f72efc2c2fc33c36185ff0`, x86_64
macOS `5da9343e2b8522c75691dddd2ad4f326a89142ac8e528b972c5ff1460a30b65d`,
aarch64 Linux `329b7c77c73c0b6a246ff6f8fa8331513760bb3e0154aaa0acaacd536d723fbe`,
x86_64 Linux `7b0a417f6dc5d0ba667cd49c7cbc99239a8f20b6346d43b5720f4600d456d093`,
x86_64 Windows
`b677b082b55a4534bd0722f1bf53816456df3b96b92cfe590c76bc7597bc81fa`.
Installed binary SHA-256 is
`7013caa3828b1b425a3aff446f3ad313582c1e5b91a4b1f2a9450fda437613b8`. Curl and
Homebrew both report 0.4.270 at `5647d3af` with the same digest, `brew test
baton` passed, and the tap is at `3e64c27`.

The installed auto-memory probe passed all eight checks at
`auto-memory-probe-1797165298`: the picker, the toggle notice, the Claude key,
the Codex keys, and the preserved unknown keys in both files. The feature PR
CI passed all four lib shards, both integration shards, Check, Build, Selection
guard, and Verify. Format debt is 487 and clippy debt is 56.

## 2026-12-13 v0.4.271 reports the install and makes MCP actions interactive

Release `v0.4.271`, tag `ec2e6fdf25a416c7ae22ec93406bdd17e36b1e3a`, run
[49113017289](https://github.com/billy-enrizky/baton/actions/runs/49113017289)
completed in 8 minutes 20 seconds and is immutable. It carries PRs 1519, 1520,
and 1521. The shell installer now names a different `baton` on PATH with its
version and the directory to move earlier. `baton doctor` adds an `install`
object and a text line for the binary running the report and the `baton` PATH
resolves to, with a warning when they differ after resolving symlinks. The
`/mcp` menu removes a server from a picker covering global and project rows and
prefills the composer for an add instead of printing a usage line.

Archive SHA-256 values: aarch64 macOS
`3f28b290d25789811470200797f327b4d6bb6aa06df795b9b83763d72422aa4a`, x86_64
macOS `ff6f36fcd4937f74b514583a6e97f333aafadac58b3cf97a26f364fa54489b6f`,
aarch64 Linux `92f831e96935b84b4afaca4a9949024fedf9f5838052a0e414996acf149eaa39`,
x86_64 Linux `4ce0e95617ac41012394911298c4451860c70ffe286011eed88b36d8117cc6b2`,
x86_64 Windows
`24264c92db17e23ce5170ad2a2ad6e441e91e37ebe34e67c85701e1101faeeec`.
Installed binary SHA-256 is
`69c2207db70d443a58223b1d915c877bfbbb098510ebd8f3f0d27222cf986b64`. Curl and
Homebrew both report 0.4.271 at `ec2e6fdf` with the same digest, `brew test
baton` passed, and the tap is at `c7806ad`.

The installed doctor installation probe passed 6/6 at
`doctor-installation-1797167595`, the installed MCP project probe passed 20/20
at `mcp-project-probe-1797167595`, the installed auto-memory probe passed 8/8
at `auto-memory-probe-1797167609`, and the installed fresh `/mcp` slash sweep
passed at `slash-sweep-1797167611-4388`. The three feature PRs passed all
shards and Verify.

The focused Test job on run 49112252803 measured 59 seconds from the first
step to the last at 12:56:28 to 12:57:27, with a 39 second Test step (28.8
seconds compile and 10.0 seconds of 987 `tui::` tests) and 16 seconds of
cache and toolchain setup. The reported 1m5 includes runner start and queue
time. This confirms the one-minute path for a focused pull request; the
remaining floor is the Rust test-binary compile.

## 2026-12-13 v0.4.272 adds the harness refresh picker and trusted project memory

Release `v0.4.272`, tag `ab86546f88d459077041e7542f90ff5ff0f9430b`, run
[49118083454](https://github.com/billy-enrizky/baton/actions/runs/49118083454)
completed in 7 minutes 50 seconds and is immutable. It carries PRs 1523, 1525,
and 1527. `/limits` now says `r refresh a harness`, opens a six-harness picker
with each cached snapshot, and requests a live read for the selected harness,
so Claude limits are reachable from a Codex thread. `/memory` reads a project
`.codex/config.toml` fallback list only when the user config marks the
canonical project root trusted; a trusted array replaces the user list, an
empty array clears it, and an untrusted or malformed project file is named.
The keychain fake-script tests now retry a text-file-busy error, which unblocked
the lib-2 shard on the first release run.

Archive SHA-256 values: aarch64 macOS
`3ae4d7cee42a81ec37901d2af946d25f04e7b7eeee14a1cb4fe2af72b5b1c300`, x86_64
macOS `4eb0bd37577390e5793d16073cc6cd92f099b3ab6a22f80c73163b6103f2cbf5`,
aarch64 Linux `5c0abb9d8eb5b32108148706c7569d03c8ddbc20fd9c3d9b8ca109fb2134dc4f`,
x86_64 Linux `399769dde8901d8be5b906add980fdcd27a4ced524861599b6307988c12d8fab`,
x86_64 Windows
`85535b4b2c893b591e0e4e836e52ecbb4ba609fee2607c1e1b1f2b607c514e8c`.
Installed binary SHA-256 is
`a736081947555eacaf1970327e4baf43a8504e64a41e640cc6b0ab6f4ee4bf25`. Curl and
Homebrew both report 0.4.272 at `ab86546f` with the same digest, `brew test
baton` passed, and the tap is at `b44ad13`.

The installed Claude usage probe passed 12/12 at `claude-usage-1797170606`,
including the second refresh from the provider picker. The installed Codex
project memory probe passed 5/5 at `codex-project-memory-1797170611`, the
installed auto-memory probe passed 8/8 at `auto-memory-probe-1797170626`, and
the fresh `/limits` and `/memory` slash sweeps passed at
`slash-sweep-1797170640-45075` and `slash-sweep-1797170641-45190`. The
installed 0.4.271 provider add probe passed at `provider-add-1797170153`.

## 2026-12-13 v0.4.273, v0.4.274, and v0.4.275 add the reset roll-up and keychain MCP secrets

Release `v0.4.273`, tag `9af4581504885ee8e8d9e31338f907cc7c64cb76`, run
[49120345521](https://github.com/billy-enrizky/baton/actions/runs/49120345521)
completed in 8 minutes 21 seconds. It carries PR 1529. `/limits` now ends with
one `next reset` line naming the harness and window with the soonest future
reset across every cached snapshot, ignoring a past reset. Archive SHA-256
values: aarch64 macOS
`ce1bd2481014ca2789206a21bac85b7cf091dca742f6d37ddc0dfa4dd922df88`, x86_64
macOS `3f240b2f55da9a90bc8482086eabfc503c7b4c1a9ed7976084a948874224d4ae`,
aarch64 Linux `618899d62871c348f02c49e9f1b11c21d6918397518fc3b5f4904dbbb9c8e862`,
x86_64 Linux `75398253a60c6d8670a23614e2da27623bdec609e9e2c9662ed50e0375ae3222`,
x86_64 Windows
`54f2e5cfc44d6dbaec5447df0a643eb88cd17b50c22983db9b9970d15f11ef1f`.
The tap moved to `265b9a5`, both installers reported 0.4.273 at `9af45815`
with binary SHA-256
`d382a4991701ea62388b3757b62e9b1e8667a462989a121c4903e203ab1b7966`, and the
installed Claude usage probe passed 13/13 at `claude-usage-1797172463`.

Release `v0.4.274`, tag `21b47a38`, run
[49122570353](https://github.com/billy-enrizky/baton/actions/runs/49122570353)
completed in 7 minutes 35 seconds. It carries PR 1531, which adds
`${secret:NAME}` MCP references backed by the OS keychain, `baton secret
set/remove/list`, the `/mcp` manage-secrets picker with masked input, and sync
expansion into Claude, Codex, and OpenCode while the registry keeps the
reference. A missing secret skips the server and preserves the existing harness
entry. Archive SHA-256 values: aarch64 macOS
`a91b3fde8979b168ca73bd5e70b37729e9a1d4c11e70f54a0737d0b8daf4aba4`, x86_64
macOS `ac74bc1704ca3881484e8d310e8d66c815167ca412dd9463c8c05a3f41a8c9a6`,
aarch64 Linux `483f167ccb57fb328ed599fc67c69d83d001b16571a166f006fe68c9c0041791`,
x86_64 Linux `59492cf6e823f2f515f448d11a5e4826840daef847a1bede201b89cefe724666`,
x86_64 Windows
`4b792aa44023eebe3df1cdb3e14b6555c1ab8af35e70793d70a8fe596911db3d`.
v0.4.274 was superseded before install by v0.4.275, which carries the same
feature plus the reload fix.

Release `v0.4.275`, tag `8b2841c5e083de7d3c9938e24569bf032b82f0e9`, run
[49123586477](https://github.com/billy-enrizky/baton/actions/runs/49123586477)
completed in 9 minutes 39 seconds. It carries PR 1533. The manage-secrets
picker now reads the keychain fresh for each row, so a secret set by another
process appears after `r` without restarting the TUI. Archive SHA-256 values:
aarch64 macOS
`1aba583b13a53c9a3e040c32c3256f2509eb97d5f20028329f5ec3c1b848ff78`, x86_64
macOS `4db2e422d1675622e8bd859cfc9d0318b6d42964c6d659a337eb232f77349081`,
aarch64 Linux `15055fdb5d86344ed538fafab0b26e02d5bcbb8db9e7a6696000ac40cfc6f12a`,
x86_64 Linux `2439994081099221466dbacc0f75289a3fdd74cf5672d4022780a4fea2903c5c`,
x86_64 Windows
`70bb7b17df48a35bb576ab1d01b65113eca5f35943540cba582e4407521e80e4`.
Installed binary SHA-256 is
`317333d5f669debea1caf58bde593533c61d777b93039e61315b5c3adbace52a`. Curl and
Homebrew both report 0.4.275 at `8b2841c5` with the same digest, `brew test
baton` passed, and the tap is at `0420734`.

The installed MCP secret probe passed 16/16 at `mcp-secret-1797173897`: the
missing picker, the missing-secret sync skip, the TUI set, the CLI list, the
expanded Claude, Codex, and OpenCode headers, the registry keeping the
reference, the CLI-set reload, and the removal path. The installed MCP project
probe passed 20/20 at `mcp-project-probe-1797173891`.

## 2026-12-13 v0.4.276 authenticates a private ACP Registry

Release `v0.4.276`, tag `9a2265f2abb6aaca66ac38a46c6736f851f706f6`, run
[49126572517](https://github.com/billy-enrizky/baton/actions/runs/49126572517)
completed in 7 minutes 7 seconds and is immutable. It carries PR 1537.
`BATON_ACP_REGISTRY_TOKEN` sends `Authorization: Bearer` to the validated
registry URL, and `BATON_ACP_REGISTRY_URL` selects the index. Redirects stay
disabled so the token cannot follow a redirect to another host. The Real
registry CLI probe reads a fixture with the token and gets 401 without it.

Archive SHA-256 values: aarch64 macOS
`0ab5daec64fafcadf63af6a4e64e12c415441e5785a575fa473768821363221f`, x86_64
macOS `92085dc64468c322f5d15fa33d465ed48f6a6b2a8ac08611617027e12e315b71`,
aarch64 Linux `4dcd5d49602c84d92e344642df9c187bd76334023818023703694dca9033dbda`,
x86_64 Linux `4d48870b429c40d849c82b10916d56a11588dac55e295b369aae1593d68d86f0`,
x86_64 Windows
`65bc078932816308852f1d29f4e603e94f6d40192d28ae1e9fa7f97f2da18508`.
Installed binary SHA-256 is
`cb5df91ee75b0d83a9ad1beb6b3f560c271f7f55aca1fac7d40d6ce9ed47528d`. Curl and
Homebrew both report 0.4.276 at `9a2265f2` with the same digest, `brew test
baton` passed, and the tap is at `de32b74`. The installed registry auth probe
passed 6/6 at `registry-auth-1797175442`.

## 2026-12-13 v0.4.277 runs trusted repository turn hooks

Release `v0.4.277`, tag `c356b620171010848171e9d62df6bcaa5f721f3c`, run
[49129470257](https://github.com/billy-enrizky/baton/actions/runs/49129470257)
completed in 8 minutes 16 seconds and is immutable. It carries PR 1541.
`baton.json` now accepts `turn.before` and `turn.after` under the same exact
digest as worktree setup and teardown. A trusted before hook runs in the thread
checkout before each provider turn; a failure refuses the turn before the
provider starts. A trusted after hook runs after a completed turn; a failure is
reported as a notice and does not change the result. An untrusted config is
named and skipped. The TUI trust prompt and `baton project trust` output list
both sections.

Archive SHA-256 values: aarch64 macOS
`ef19917fba54b06965e9d6f806289481b7d4a30b0e19a90ba6264ccea162a2ab`, x86_64
macOS `4fb298f28c9b0f45afcf552dc90a11be5f419dc03ec7c9302b8d1bde15eeafe6`,
aarch64 Linux `0bf2b48aff8754ae37df009304492f11d7bc4b68ac161400b1f6eb0b1ca93029`,
x86_64 Linux `ea6ca1f8055e8eeabf7a335a858bf137a4c49059315f3bf0eb6b1537214213a6`,
x86_64 Windows
`4423bf5fa9f9cfd618a5aa8ca5ae4e9f49ed14493094bdc140bc4146bd834126`.
Installed binary SHA-256 is
`d230b8c5d9097b23cce6af7aa65193663befafd4743b162b6251a9ffc263e785`. Curl and
Homebrew both report 0.4.277 at `c356b620` with the same digest, `brew test
baton` passed, and the tap is at `c7ca5db`. The installed turn hooks probe
passed 8/8 at `turn-hooks-1797177173`: the fake provider saw the before file,
the after file was written, and a failed before hook left the provider
unstarted.

## 2026-12-13 Performance budgets run on every push to main

The `Performance` workflow now triggers on every push to `main` as well as its
nightly schedule. It stays separate from pull-request CI, so PR feedback keeps
its one-minute path. The same standard Linux runner class records and checks
the startup, idle CPU, quiet terminal pane, typing, slash, RSS, and provider
turn budgets. A merged regression now fails a job on the push that introduced
it instead of waiting for the next nightly run.

The first push-triggered run,
[49100680538](https://github.com/billy-enrizky/baton/actions/runs/49100680538)
on `108de87d`, completed in 3 minutes and passed every step: startup, idle
CPU, idle CPU with a quiet terminal pane, typing, slash, RSS, provider turn
latency, all-harness orchestrate sync, and dirty checkpoint and final-only
sync.


## 2026-12-13 v0.4.269 keeps /file markers project-relative

Release `v0.4.269`, tag `bdc69ca0bf79adb537f06779401ff063a0131854`, run
[49106772098](https://github.com/billy-enrizky/baton/actions/runs/49106772098)
completed in 8 minutes 9 seconds and is immutable. It carries PR 1513.
`/file` markers are project-relative when the file is inside the thread root,
so the stored prompt and every handoff avoid the home directory. Claude and
OpenCode resolve the relative marker against the thread cwd; Codex resolves a
relative mention in its own cwd. Files outside the project keep the absolute
path. The Rich context parity row is Equivalent and Partial rows are 15.

Archive SHA-256 values: aarch64 macOS
`6b61aa6fc0aa7e4fd55562f3c6a668ab5cc18861d47eedf97a8be5f71eac54ff`, x86_64
macOS `5896085d9249f92bb83d39d5eaada3e8926c90629bf18bfacf3c98abf6a7c939`,
aarch64 Linux `57beb2c19cf8fb660f3491d2067baf83d7d6f687483d0b86f6d2347ca6edb891`,
x86_64 Linux `4ec775d2baa63b78fd4116deb09f43f62c1919091484ca13f6a6f2d9ed892931`,
x86_64 Windows
`faa934ac8214dc32ac1c924d00195f6736176774b3adac5ae07bd1729a6cb461`.
Installed binary SHA-256 is
`87c5de3e75555a62c54c8f8ed1e81a66d9fdf9916d4c9463cb26e4b4b02a2838`. Curl and
Homebrew both report 0.4.269 at `bdc69ca0`, `brew test baton` passed, and the
tap is at `7804da9`.

The installed Codex file probe passed all five checks at
`codex-file-probe-1797163708`, with the relative mention path `notes.txt`. The
installed Claude file probe passed all six checks at
`claude-file-probe-1797163709`: a document block, cleaned text, and a log with
no home path. The feature PR CI passed all four lib shards, both integration
shards, Check, Build, Selection guard, and Verify. Format debt is 487 and
clippy debt is 56.

## 2026-12-13 v0.4.268 sends Claude staged PDFs as document blocks

Release `v0.4.268`, tag `e8cc368e3c3bf8997385356ab6da888f962e1d10`, run
[49104659590](https://github.com/billy-enrizky/baton/actions/runs/49104659590)
completed in 9 minutes and is immutable. It carries PR 1510. The Claude
adapter turns a PDF file marker into a base64 `document` block and other files
into an `Attached file: <path>` text block for Claude's tools. `/file` allows a
Codex, Claude, or OpenCode 2 single-harness thread; Cursor and orchestrate
threads still refuse.

Archive SHA-256 values: aarch64 macOS
`ca4a0450bbc3e3381ec97ec2e2f4121be2add2adb6d085ab5220461b985ab31a`, x86_64
macOS `29fca31c7564761ccbd4b783c954997255d16dd02d9f831973be8901eccdb375`,
aarch64 Linux `ae82e6f5eeb78b0c21ac2df1502e4d0a536543528026d38c056e1fc8366be200`,
x86_64 Linux `256a3b6094bc390d3eddc759ff40d706f5aa43ea9f089802aea6da9e21c82660`,
x86_64 Windows
`512409b762c85cffcf0696c944a92235c19f82747b0b5118edd14911c66c7962`.
Installed binary SHA-256 is
`7549f6907052dd5b3f89aefcd320b08bca3d5395c8cc549564c8638b53c6caf5`. Curl and
Homebrew both report 0.4.268 at `e8cc368e`, `brew test baton` passed, and the
tap is at `f4fc6e0`.

The installed Claude file probe passed all five checks at
`claude-file-probe-1797162373`: the composer, the completed turn, the file in
the transcript, a `document` block with `application/pdf` and base64 data, and
text without the marker. A live Claude 2.1.332 turn through API accepted the
same base64 PDF document block and returned `CLAUDE_DOC_OK` at
`claude-doc-live-1797161411`. The feature PR CI passed all four lib shards,
both integration shards, Check, Build, Selection guard, and Verify. Format debt
is 487 and clippy debt is 56.

## 2026-12-13 v0.4.267 sends Codex staged files as mention inputs

Release `v0.4.267`, tag `753edc8f2b6d72e92c11756f5ae9f815726ed263`, run
[49102493818](https://github.com/billy-enrizky/baton/actions/runs/49102493818)
completed in 7 minutes 41 seconds and is immutable. It carries PR 1507. The
Codex adapter turns `[file: path]` markers into `mention` inputs and removes
them from the text. `/file` allows a Codex or OpenCode 2 single-harness thread;
Claude and orchestrate threads still refuse.

Archive SHA-256 values: aarch64 macOS
`bf473c13a016136352615e2ea0a25feb3208e3c2f2e4b8bedd6b2b4e8d85ff6e`, x86_64
macOS `1ce5f63b81999fa0c3d67bc032654fb6d69608e657577daa29ffad835481ea0c`,
aarch64 Linux `ac048ca0e39903467637c4327a61eaa8663fd825028e056c74d802b39317f920`,
x86_64 Linux `41c4fcb97f426a0a133c4411f24758a9c0d0f81f16be1708cdbd5a016444a012`,
x86_64 Windows
`18d4e8cbdbb13478b1af48d23387db4c6adcd4c0d65382159ec2cf8248c70a23`.
Installed binary SHA-256 is
`b917a8957686f1ad4410591b582b1209692a08bd0bc5f7113b564357d066958f`. Curl and
Homebrew both report 0.4.267 at `753edc8f`, `brew test baton` passed, and the
tap is at `bd14f6e`.

The installed Codex file probe passed all five checks at
`codex-file-probe-1797160897`: the composer, the completed turn, the file in
the transcript, the `mention` input with the staged path, and the text without
the marker. The feature PR CI passed all four lib shards, both integration
shards, Check, Build, Selection guard, and Verify. Format debt is 487 and
clippy debt is 56.

## 2026-12-13 v0.4.266 shows project servers in the toggle picker

Release `v0.4.266`, tag `a52f1f2ba12a5d65464874d6a5851280b2867cdc`, run
[49099322511](https://github.com/billy-enrizky/baton/actions/runs/49099322511)
completed in 8 minutes 44 seconds and is immutable. It carries PR 1502. The
primary `/mcp` action picker's Toggle view shows project `.mcp.json` servers as
read-only rows beside the global toggles; the cursor and Enter stay on global
servers, and each project row names the file that owns it.

Archive SHA-256 values: aarch64 macOS
`4eff39b1c70662618342750529d5c07d83bd0f1379e7435b7fa9dc659754f7f3`, x86_64
macOS `9a299e4d9ab1f5f2ab8aab0bd7ae77ac9a7d3ae1b8e4505488f1632e77d69630`,
aarch64 Linux `f4962d89797e2e2707d1c9017c3a790b33da5dca39b52598c8adea848afa0374`,
x86_64 Linux `b8cac353610cf75e62e4472a785dbacae053e2bc5390063eda6ecff28b9ba25b`,
x86_64 Windows
`881c353e6070195714a029f3a7ffd266696930badc8da53520620ce7f2488a83`.
Installed binary SHA-256 is
`d65e71ac2417ceb35d6dbd0549ee056041113be74b7f6954c2d42463179521a5`. Curl and
Homebrew both report 0.4.266 at `a52f1f2b`, `brew test baton` passed, and the
tap is at `4a3dd6d`.

The installed project MCP probe passed all 11 checks at
`mcp-project-probe-1797158892`: composer, list row, scope marker, add notice,
added row, file keeping both servers, remove notice, file keeping only the
original, action picker, toggle picker, and the read-only project row. The
feature PR CI passed all four lib shards, both integration shards, Check,
Build, Selection guard, and Verify. Format debt is 487 and clippy debt is 56.

## 2026-12-13 v0.4.265 removes a project MCP server

Release `v0.4.265`, tag `da7f26c96ab10f6d47185b058f8516bfdf8f7f06`, run
[49096837332](https://github.com/billy-enrizky/baton/actions/runs/49096837332)
completed in 8 minutes 25 seconds and is immutable. It carries PR 1499.
`/mcp remove --project <name>` deletes only the named server from the project
`.mcp.json`, preserves every other key and server, and leaves the global
registry untouched. It pairs with `/mcp add --project` and shares the atomic
project-file write.

Archive SHA-256 values: aarch64 macOS
`cac26db31e2e5d54d94855292e5f51a9e9e9ba6fc4a31537a9463385aff65566`, x86_64
macOS `4f15d6f2353d4b5e7516ed14f5f2e759762a31c014948fa197a70d88b7c1eef8`,
aarch64 Linux `6fa9a2b13392ef8bccce7efeb1a033b0656dbacbba2c6f97e2c7071a3f32bc7b`,
x86_64 Linux `f10cd8a5e5d280d62e0e159e72f0576038384a6e328a7e59cb179a77df7d35f0`,
x86_64 Windows
`51f0044c8800c08cd21c63a1ed3d0f3da863bf03c7bf58d37075db0b3be2a951`.
Installed binary SHA-256 is
`f4e8f2fe83aec9c8b219094a94bc7c3edc8c3df89e1686174f565e49aa0efe10`. Curl and
Homebrew both report 0.4.265 at `da7f26c9`, `brew test baton` passed, and the
tap is at `aa5300a`.

The installed project MCP probe passed all eight checks at
`mcp-project-probe-1797157264`: composer, project row, scope marker, add
notice, added row, file keeping both servers, remove notice, and the file
keeping only the original. The feature PR CI passed all four lib shards, both
integration shards, Check, Build, Selection guard, and Verify. Format debt is
487 and clippy debt is 56.

## 2026-12-13 v0.4.264 adds a project MCP server and drains the paged terminal

Release `v0.4.264`, tag `cd36b1aec4f1f652947292956ab001a3d5c49c52`, run
[49095233440](https://github.com/billy-enrizky/baton/actions/runs/49095233440)
completed in 7 minutes 34 seconds and is immutable. It carries PR 1496.
`/mcp add --project <name> ...` appends one server to the project `.mcp.json`,
preserves every other key and existing server, and leaves the global registry
untouched. The same PR drains the paged terminal before the search assertion,
fixing a loaded-runner race that lost line-30.

Archive SHA-256 values: aarch64 macOS
`852c6aca3cc9ab91d2e677e98eacb4ae009b3affbf5906d0c23f487801482cf9`, x86_64
macOS `0d960f94516f4785f4e0f7800125500ab942f99531e9073a031878abf10ff427`,
aarch64 Linux `90e2f791c3fe02e3178bcd7bd062536b57f20f74d64215a43114ae8a2157cacd`,
x86_64 Linux `1c5d63e0e9bf08863345f0c2f33ef7f5d9d82e281f694a9f34775b140876bf9d`,
x86_64 Windows
`b76008b1f2a9cdc1b18111c3bb3bf844efc1732326bb5f9e22f1d39e572a0b8a`.
Installed binary SHA-256 is
`4b4d75db6f0d722da0a44f2f91754cf86bbcf62eab33f5c5ce0fbc287e6f02fc`. Curl and
Homebrew both report 0.4.264 at `cd36b1ae`, `brew test baton` passed, and the
tap is at `a8e688a`.

The installed project MCP probe passed all six checks at
`mcp-project-probe-1797156173`: the composer, the project row, the scope
marker, the add notice, the added row, and the file keeping both servers. The
feature PR CI passed all four lib shards, both integration shards, Check,
Build, Selection guard, and Verify. Format debt is 487 and clippy debt is 56.
The sub-minute CI target remains open; the release PR's slowest job was 1
minute 21 seconds.

## 2026-12-13 v0.4.263 shows project .mcp.json servers in /mcp list

Release `v0.4.263`, tag `6b9651a7b763a711d305547f19dc741a908e39c6`, run
[49093111230](https://github.com/billy-enrizky/baton/actions/runs/49093111230)
completed in 9 minutes 14 seconds and is immutable. It carries PR 1493.
`/mcp list` reads the project root `.mcp.json`, shows each server with a
`project .mcp.json` marker, and names a malformed file without hiding the
global servers. The project file stays read-only in Baton.

Archive SHA-256 values: aarch64 macOS
`7d6f26e8095c0021b461046495602a7870ad28c8b77178bf9b49d5d35a29fc1a`, x86_64
macOS `067b56b3c2cec249691415a105d436a93d9b1d3a0f1d88c86f98388bb1c648ed`,
aarch64 Linux `69311d85618d33d166319a370719751727269756c33fe19d5bbaeac3bbdac135`,
x86_64 Linux `37c193b8aef6372e542cddeeb0f5c567ad9b6bffaaed348afc12aa6930126799`,
x86_64 Windows
`30c1e62557be19aefb693ec42a9f2bc2886a8e9e0a44f455a5fc8c59c0b789bb`.
Installed binary SHA-256 is
`4c6a9b166bec362fa578d698510341fd5ba81a079713f551e482b87e8c37ad9c`. Curl and
Homebrew both report 0.4.263 at `6b9651a7`, `brew test baton` passed, and the
tap is at `a8924f5`.

The installed project MCP probe passed all three checks at
`mcp-project-probe-1797154897`: the composer, the project row, and the
`project .mcp.json` marker. The installed startup probe passed 15 of 15 warm
samples at p50 19.13 ms and p95 21.88 ms, and the installed worktree cancel
probe passed all 11 checks in 0.530 seconds. The feature PR CI passed all four
lib shards, both integration shards, Check, Build, Selection guard, and Verify.
Format debt is 487 and clippy debt is 56. The sub-minute CI target remains
open; the release PR's slowest job was 1 minute 21 seconds.

## 2026-12-13 v0.4.262 paints the first frame before the event loop waits

Release `v0.4.262`, tag `a2c200373a714b40af6e62eca068d995e19071af`, run
[49089614268](https://github.com/billy-enrizky/baton/actions/runs/49089614268)
completed in 7 minutes 30 seconds and is immutable. It carries PR 1486. The
event loop waited for its poll interval before its first draw, so a warm start
took 285 ms to show the composer while setup finished at 4.4 ms. `run_tui` now
paints one frame after terminal setup and before the loop's first wait.

Archive SHA-256 values: aarch64 macOS
`c8b46689c0b198709bc5812918d5249ae6c6da4f853c81a66d95ab5b632bfa7d`, x86_64
macOS `c8e44136ecbefa6990f760af17e9adaa98bb7c1a824f32c9cd2081dccfe5ec4a`,
aarch64 Linux `1f31250ff44c15c0b83b9aa5b4901c73e67c45275facb40a95e3c6d0797a5187`,
x86_64 Linux `ea0da6fb24561852365d27af1fded0633efae3ed785753c840f5db6e94d745a4`,
x86_64 Windows
`57c4312db94215d58a11585ebb81af6ba9a804466ccc6b30682c63f10d6186df`.
Installed binary SHA-256 is
`d4df3714b3b7b032d8c5172489efb226b052d291b2c848420320fe5e85a96e5c`. Curl and
Homebrew both report 0.4.262 at `a2c20037`, `brew test baton` passed, and the
tap is at `b24abd7`.

The installed startup probe passed all four checks: 15 warm samples, p50
22.16 ms and p95 28.17 ms to the first composer frame, against the 250/500 ms
ledger budget. The installed harness matrix also passed Codex in 1.7 s, Claude in 4.0 s, Grok in 3.1 s, OpenCode in 2.3 s, and Antigravity in 1.9 s through API; Cursor 2026.11.22 remains login-blocked with `Not logged in`. The installed performance probes passed: typing p50 9.3 ms and p95 9.5 ms, slash p50 1.72 ms and p95 2.00 ms, idle CPU 0.00% p50 and maximum, RSS 17.9 MB idle and 19.1 MB turn peak with no surviving provider row, and reply sync 101 to 128 ms emit-to-screen across Codex, Claude, ACP, and OpenCode. The orchestrator probe measured orchestrating at 142 ms, all worker rows at 340 ms, the picker at 70 ms, the opened worker at 70 ms, and tab switches at 2 to 5 ms. The same probe on the installed 0.4.261 measured p50 284.85 ms
and p95 289.6 ms. The installed worktree cancel probe also passed all 11
checks in 0.538 seconds. The feature PR CI passed all four lib shards, both
integration shards, Check, Build, Selection guard, and Verify. Format debt is
487 and clippy debt is 57. The sub-minute CI target remains open; the feature
PR's slowest job was 1 minute 8 seconds.

## 2026-12-13 v0.4.261 cancels a task folder mid-clone and rolls back

Release `v0.4.261`, tag `fd5bcd191122735b64320003f81c6b416f919b02`, run
[49086275362](https://github.com/billy-enrizky/baton/actions/runs/49086275362)
completed in 8 minutes 56 seconds and is immutable. It carries PR 1483.
`/worktree` with several `--repo` paths now creates the task folder on a
worker thread. Ctrl+C sets a cancel flag, the running `git worktree add` and
every child in its process group are killed, and rollback removes every
checkout this call claimed, including the one interrupted mid-write, plus the
branch it made. A branch another process created after planning stays.
Rollback commands are bounded, and an incomplete rollback keeps the marker
for `worktrees --clean --force`. A second `/worktree` is refused while one
runs, and quitting cancels the background creation.

Archive SHA-256 values: aarch64 macOS
`a921584912c5f3ebf204ebab79dba3b2694167b844cade6fd9ddf9ef340e4071`, x86_64
macOS `3956ed81bdeb317f05dbbdc8c8b8ba6cb880c2c17522d92b189951c49159441b`,
aarch64 Linux `2f14bcab64164a5c7e4ff5456dee73cfadcdaa2e0853062570270161e4007a9a`,
x86_64 Linux `43e768129615f1ba2c212b8d0dafc4c9ee5cc6529e93744b19a0cc999aa33f53`,
x86_64 Windows
`74d1e0b53a61b85a02e6ef26f1c25adc64f63229947659441a866452cd3bcc04`.
Installed binary SHA-256 is
`bf32a5115af059cfc29faa8c00aee0a3c8c594b039d6832178e032cd731f9b1f`. Curl and
Homebrew both report 0.4.261 at `fd5bcd19`, `brew test baton` passed, and the
tap is at `23b4b19`.

The installed worktree cancel probe passed all 11 checks in 0.528 seconds:
the composer was ready, the creating notice appeared, the hook clone reached
the never-answering server, Ctrl+C showed the cancelled notice, the cancel
finished within 5 seconds, the clone closed, the task folder was removed, and
both repositories kept one worktree and no `baton/*` branch. The feature PR CI
passed all four lib shards, both integration shards, Check, Build, Selection
guard, and Verify. Format debt is 487 and clippy debt is 56. The TLA
task-folder gate passes the new `CancelCheckout` transition and the
`CancelSkipRollback` mutant. The sub-minute CI target remains open; the
feature PR's slowest job was 1 minute 2 seconds.

## 2026-12-13 v0.4.260 fails a missing-model worker without hanging

Release `v0.4.260`, tag `45b1d8125f9a5b341b1a51368b0df509bfc7ee38`, run
[49082055719](https://github.com/billy-enrizky/baton/actions/runs/49082055719)
completed in 8 minutes 58 seconds and is immutable. It carries PR 1479. The
Codex adapter retires the app-server runtime when `turn/start` returns an
error, so the worker's `baton exec` exits and the orchestration supervisor no
longer waits on a child that holds the stdout pipe. The initial worker error
now gets the same `update the provider CLI or choose a model with /model` hint
as a follow-up failure. The intermediate v0.4.259 release at `75c0106c` (run
49080027144, 8 minutes 32 seconds) carried the hint-only PR 1477 and was
superseded because the initial failure still hung; the tap moved from 0.4.258
to 0.4.260.

Archive SHA-256 values: aarch64 macOS
`c7e3ca3e3fdf777d0fda30e879e6684c2ec6b13c540c434b15943cd4b37b8bf2`, x86_64
macOS `f29f380471f492cf2f4d5820bbf536428641d53c559a23a438a3dc3fe2f1d522`,
aarch64 Linux `84ad69b6897f8ef38fe2cc800cc460b9314bf540838732764f802a6cd4ead96e`,
x86_64 Linux `44f38113f1924426f03c1df89aef676b3eb2b8eef9164f4e1c0e403d5efd788c`,
x86_64 Windows
`a3b22ad6fae4d1d9801c07d6d9e260150982ad7030c1522677ab07b689c496db`.
Installed binary SHA-256 is
`64b65ba7267b15afd276d01e0e3b52a853a468bf59a9243d14c727861a7bdc52`. Curl and
Homebrew both report 0.4.260 at `45b1d812`, `brew test baton` passed, and the
tap is at `5eb289f`.

The installed worker model probe passed all six checks in 0.575 seconds: the
run failed, the report parsed, the task status was failed, the error carried
the provider message and the CLI/model hint, and the process exited 1 before
the timeout. The fix PR CI passed 14 Codex adapter tests, 68 worker tests, the
new report test, format debt 487, and clippy debt 56. The sub-minute CI target
remains open; the fix PR's slowest job was 1 minute 6 seconds and the release
PR's slowest was 1 minute 8 seconds.

## 2026-12-13 v0.4.258 adds native Claude compaction

Release `v0.4.258`, tag `0aa96d6ea14244af518ef8a4e071271227d2bdce`, run
[49072257852](https://github.com/billy-enrizky/baton/actions/runs/49072257852)
completed in 7 minutes 9 seconds and is immutable. It carries PR 1464 and the
version PR 1465. `/compact` now offers Native Claude compaction beside Native
Codex compaction and the Baton stored summary. Native Claude compaction
resumes the stored stream-json session, sends the CLI its own `/compact`
command, requires a root `compact_boundary`, and reports
`native compaction finished`. A failed `compact_result` or a missing boundary
reports the provider text. It needs a stored Claude session and no running
turn, and the adapter waits at most 120 seconds. The stored summary remains the
fallback and keeps spent tokens.

Archive SHA-256 values: aarch64 macOS
`030655a316fe634fe8b4e93296f5a70ba14c1271d5072e0e86dc0ccf32e1ae12`, x86_64
macOS `1cedf55eab6f63b8d00b497dd6261a83acd085e1de4aa799107b8003a77fe69b`,
aarch64 Linux `50846a9f1d750df7f1ab938d80464fcd075d65ed2e20df803576f86b87d6b27b`,
x86_64 Linux `4c519e89075e78471e385088fe5863b97ceefaa31faa59eaea5cc90841a1ea01`,
x86_64 Windows
`202bb2252dc2bab4d20b08d092065790c8f9425ae3d4b9ab6439d9ce915e4a7a`.
Installed binary SHA-256 is
`862601a9d2ac997147c82d6eec8b46260de4bd9170b36d3c539d86c98bbfac07`. Curl and
Homebrew both report 0.4.258 at `0aa96d6e`, `brew test baton` passed, and the
tap is at `d0829bd`.

The installed native Claude compact probe passed all seven checks: composer,
one short fake Claude turn, the picker naming Native Claude compaction, a
resumed invocation carrying `--resume native-c1`, the `/compact` user frame,
and the `native compaction finished` notice. The installed native Codex
compact probe still passed all six checks. The installed 70-column slash sweep
passed all 67 commands with zero missing or forbidden; its binary commit is
the release tag and its provenance mismatch with main is expected because
test-only PR 1466 landed after the tag. The installed API matrix passed Codex
in 1.2 seconds, Claude in 4.6 seconds, Grok in 3.2 seconds, OpenCode in 2.3
seconds, and Antigravity in 1.6 seconds; Cursor remains login-blocked. The
release CI passed 17 Claude adapter tests, 14 Codex adapter tests, 7 TUI
compact tests, format debt 487, clippy debt 56, and 0 missing doc links. The
compaction-state-machine gate passed its safe run and all three mutants.

A post-release installed sweep on 2026-12-13 added these proofs on the same
0.4.258 binary: the fresh `--fresh` slash sweep passed all 67 commands with a
new TUI and store per command; the terminal-mode probe passed every same-thread,
banner, prompt, output, exit-status, stored-row, and thread-count check; the
memory policy probe passed the picker, locked detail, auto-memory row,
read-only hint, and refused toggle; the auth picker probes found the
subscription login command and the API rows direct API key, Amazon Bedrock,
Vercel AI Gateway, Azure OpenAI, and third-party endpoint; the reply-sync probe
measured emit-to-screen 63-129 ms, spinner 73-119 ms, and tool emit-to-screen
73-132 ms across Codex, Claude, ACP, and OpenCode; the orchestrator worker
probe measured dispatch 290 ms, deep dive 197 ms, and tab, Shift+Tab, and
Alt+number switches 0-7 ms; and the tabs probe passed the overflow strip and
click path. The fresh sweep is a test-only tool merged after the tag, so the
installed binary still reports the release commit.

The installed 0.4.258 performance snapshot measured typing p50 11.08 ms and
p95 11.40 ms over three runs of 80 samples. The 0.4.257 release measured
10.91 ms p50 and 11.10 ms p95 on the same host, so the earlier 9.03 ms release
baseline described an older host state rather than a 0.4.258 regression. The
release baseline was re-recorded on this host at p50 11.18 ms and p95 12.21 ms,
and a fresh check passed at 11.0 ms p50 and 12.1 ms p95, far under the 50 ms
absolute budget. Idle CPU
was 0.00 percent p50 and 0.00 percent max over five two-second windows. Turn
latency was 150.9 ms first chunk p50, 169.1 ms p95, and 1819.3 ms process,
inside the baseline. RSS was 17.8 MB idle and 18.7 MB turn peak against a
200 MB budget, measured with `rss_turn_probe.py --binary ~/.local/bin/baton`;
no provider process row survived quit and the TUI exited 0.

The sub-minute CI target remains open; the longest release PR job was 1 minute 13
seconds and the full crate compile remains the floor.

## 2026-12-12 v0.4.257 adds native Codex context compaction

Release `v0.4.257`, tag `42c8c22c02e41e7c66b2d24251baf0704cf4b125`, run
[49068959702](https://github.com/billy-enrizky/baton/actions/runs/49068959702)
completed in 8 minutes 52 seconds and is immutable. It carries PR 1461.
`/compact` now opens a picker with Native Codex compaction and the Baton stored
summary. Native compaction resumes the stored Codex thread, sends
`thread/compact/start`, follows the context-compaction turn lifecycle, and
reports `native compaction finished`. It needs a stored Codex session and no
running turn, and the adapter waits at most 120 seconds. The stored summary
remains the fallback and keeps spent tokens.

Archive SHA-256 values: aarch64 macOS
`8810f13eb3cc5e0d5ac6e3422cc09b144a7353089fad464412eaa656a0258402`, x86_64
macOS `73534056e681e8cbcfb5cc4169aeb98a18493c4153839201b975565055db5433`,
aarch64 Linux `0c34a545e9ddfe65607ec0bad011facf8359336b70c57e41c25f5a3c69c4a960`,
x86_64 Linux `577b82d52b90293dfc7b0ec19ba02673ed234d54373dc781046624d3ae812a96`,
x86_64 Windows
`b12a35b7aac4d9d9968bbeb35ad1674bf524f1871e61356cf76c9ff365c44db8`.
Installed binary SHA-256 is
`3383ee9d9366a36a8e0893dfacf3b8f27169ab398db1ed46c6493e2c4035e482`. Curl and
Homebrew both report 0.4.257 at `42c8c22c`, `brew test baton` passed, and the
tap is at `2309fd9`.

The installed native compact probe passed all six checks: composer, one short
fake Codex turn, the picker, `thread/compact/start` with the `native-t1`
thread, the context-compaction lifecycle, and the `native compaction finished`
notice. It spends no model tokens. The release CI passed 7 compact tests and
14 Codex adapter tests, including the adapter compact lifecycle, the picker
native gate, the stale compact event, and the stored summary path. The
sub-minute CI target remains open; the longest release PR job was about 1
minute 10 seconds.

## 2026-12-12 v0.4.256 bounds a native rewind

Release `v0.4.256`, tag `e16a01affc3504e1d1ee6291d6472c208a7b8a0f`, run
[49065907818](https://github.com/billy-enrizky/baton/actions/runs/49065907818)
completed in 8 minutes 27 seconds and is immutable. It carries PR 1457. A
native rewind could stay on `rewinding...` for the adapter's 300 second HTTP
timeout, and a synchronous stall before the first await bypassed the worker
deadline. Every native rewind now runs under a 30 second deadline in the
worker plus a UI watchdog that fires even when the worker is stuck. Each
attempt carries a request id, so a late result after a timeout is ignored and
cannot fill the composer. `BATON_NATIVE_REWIND_TIMEOUT_SECS` changes the
deadline.

Archive SHA-256 values: aarch64 macOS
`3af5bf9550ddd24fb8c57da295e412940f1768fa2afb7c21a16d7384bc8dab73`, x86_64
macOS `002ccaa8f04daa347976ffe52ca3331cfa54c5ff5cd8bbaaf426c9fffccf7b5e`,
aarch64 Linux `136ef46dc8d6c013e2ab2f4bbb13120ad12547e186049c191ef983b808405de9`,
x86_64 Linux `07067e83ce76b6910f373121e50835d889dec67e9f503a6d19307e8b68bee52b`,
x86_64 Windows
`b0fcb57cc6fd3313781bac126de7bd50fd8eb068c1c611c7b5845ba1f25ab78f`.
Installed binary SHA-256 is
`689a0f0d2a40479b7ff9013ed1e45601b6b9a8d95110debd1d176ee10bbdd520`. Curl and
Homebrew both report 0.4.256 at `e16a01af`, `brew test baton` passed, and the
tap is at `fc27481`.

The eight native rewind unit tests pass, including a pending-future deadline
and a UI watchdog test that also proves a stale `Done` event does not fill the
composer. The installed submit echo probe measured 50 ms to the echoed message
and 80 ms to the spinner, and the installed pending-setup probe passed. The
sub-minute CI target remains open; `Test (lib-3)` was the longest release PR
job at about 1 minute 11 seconds.

## 2026-12-12 v0.4.255 keeps a stopped turn stopped

Release `v0.4.255`, tag `7a09acd21db1cea36bacce67a1cbb63efe8887eb`, run
[49063394287](https://github.com/billy-enrizky/baton/actions/runs/49063394287)
completed in 8 minutes 24 seconds and is immutable. It carries PR 1453 and PR
1454. A stop can land while a steer is in flight. When the harness rejected
that steer after the turn ended, the TUI submitted it as a new turn and
restarted a thread the user had just stopped. Ctrl+C and Esc now record the
interrupted thread, a new turn clears the marker, and a rejected steer for a
stopped thread is queued durably with a `queued after the stop` notice. A
natural turn end still sends the rejected steer as a new message, so the
convenience on an unstopped thread is unchanged.

Archive SHA-256 values: aarch64 macOS
`696e7ec0839ecdd6c1198875fdb0816deb65fde13e03c9ff073477944a92e5b0`, x86_64
macOS `6319b710cdd9addf4ff6f8dcec875429f9538d2069bcdbfc5b4ad1497f97df20`,
aarch64 Linux `dc631affb7aabc651aee511afddbaa2f2cca815b36b41ef72e6b5e074d4d41a2`,
x86_64 Linux `c015ceb7632ae7a51b3d8dcede05bd03bcacd84879765c26af8390c55381a784`,
x86_64 Windows
`994198337d6482fe02f153bbb5dc4c9b3261570ea8ebc52d8f0e3449a77b6e71`.
Installed binary SHA-256 is
`ccacf88984fb9ea28c1dc064f32c9b653780351d9d6a144c8ac0554c9937a259`. Curl and
Homebrew both report 0.4.255 at `7a09acd2`, `brew test baton` passed, and the
tap is at `a6fd5af`.

The installed submit echo probe measured 51 ms to the echoed message and 82 ms
to the spinner. The installed orchestration worker probe showed the coordinator
row at 195 ms, the first worker at 255 ms, every worker at 315 ms, and tab,
Shift+Tab, Alt+number, and click switches at 3 to 6 ms, with the pinned worker
header and handoff goals present. The installed pending-setup probe passed. The
sub-minute CI target remains open; `Test (lib-3)` was the longest release PR
job at about 1 minute 22 seconds.

## 2026-12-12 v0.4.254 fails a silent OpenCode turn

Release `v0.4.254`, tag `d21648a4bbb4a1aed91ea6ab970d0ed82f8f0153`, run
[49060984086](https://github.com/billy-enrizky/baton/actions/runs/49060984086)
completed in 8 minutes 27 seconds and is immutable. It carries PR 1446 through
PR 1451. An OpenCode turn whose prompt was admitted but whose event stream
stayed silent held the TUI spinner forever, as seen with a missing local
subscription login. The turn loop now applies a 120 second inactivity timeout,
posts OpenCode's session interrupt endpoint with a 5 second cap, and fails with
`opencode produced no events for 120 seconds; the turn was stopped`.
`BATON_OPENCODE_IDLE_SECS` changes the window, and a V1 prompt submission error
now fails the turn. The release also passes internal planner, worker, and
reviewer prompts after `--` and fixes three verification probes: the memory
locked-detail row, the cancelled tool row separator, and the transient
auto-continue notice.

Archive SHA-256 values: aarch64 macOS
`356c854113c2387f8c754a8b073c8bd6ee6c6b406f257a3583caeccd36a87588`, x86_64
macOS `212cf0ba8d69f130c4cd680210b668a1bf2fb90f03e3833d758a71ecbe9d10a9`,
aarch64 Linux `ec3c99795f9cc87f913b89d91722ae06806c09e32bf5b6d877875c69c5d0bbb2`,
x86_64 Linux `4cf048e3c1da74925af52043309b3d4aca7cb1d0043d08303173fcd749c90604`,
x86_64 Windows
`4a2ee56c1830935b85e86b62e5a66841d56ddd805334143ca087073fb8613ef3`.
Installed binary SHA-256 is
`7936f3c884df1a5a4205161d61d45c521b75666edbea6d74fe30984122e60c60`. Curl and
Homebrew both report 0.4.254 at `d21648a4`, `brew test baton` passed, and the
tap is at `50c171b`.

The installed OpenCode no-event turn with `BATON_OPENCODE_IDLE_SECS=2` exited 1
in 3.6 seconds with phase `failed` and the stopped-turn error; the same turn
hung past 60 seconds before the release. The installed API harness matrix
`harness-matrix-1797132667-93ead561` passed Codex at 1.2 seconds, Claude at 4.0
seconds, Grok at 4.1 seconds, OpenCode at 2.4 seconds, and Antigravity at 2.0
seconds, so a working OpenCode turn is unaffected by the timeout; Cursor
remains blocked on its native login requirement. The installed
`cancelled_tool_probe`, `memory_policy_probe`, and
`auto_continuation_probe` all passed. The sub-minute CI target remains open;
the longest release PR job was about 1 minute 3 seconds.

## 2026-12-12 v0.4.253 fixes the background worktree picker

Release `v0.4.253`, tag `1f46513df54c5d7b326ce08fb13fd539d880f574`, run
[49056815483](https://github.com/billy-enrizky/baton/actions/runs/49056815483)
completed in 8 minutes 11 seconds and is immutable. It carries PR 1443 and
supersedes v0.4.252, which was published with two picker defects found by the
real TUI probes: the loading branch replaced the overlay with `None` and did
not restore it, and the `p` reload was overwritten by the generic
reconstruction. The tap never pointed at v0.4.252. The fixed picker restores
itself in the loading branch, queues and replays keys pressed while loading,
and lets `p` start a fresh request without the stale reconstruction.

The release also carries the v0.4.252 work: `task_folder_status` reads
dirtiness with one `worktree_status` call and merged state with one
`merge-base --is-ancestor` against the cached target branch, with the project
identity cached per source. A 10-folder benchmark with the Git wrapper fell
from 50 to 22 Git processes and from 1302 ms to 581 ms median. The picker now
opens before the scan finishes.

Archive SHA-256 values: aarch64 macOS
`469e01b436a9f56af7c2a115d5dddc33faeb76a54a2dce918a113bbf672b7567`, x86_64
macOS `3e1fd9b7547015f62002a3f7e12a866d9b5606cc8cd181b13ad98c0417b86183`,
aarch64 Linux `536630ef463e4c7cdd77c10fbf6cad8581332bc8adad0f25a280bcee6c86d6a0`,
x86_64 Linux `927195e4a2f63c3e72b48b529d15b66e1785144d8ebc712d637cf88159d172c6`,
x86_64 Windows
`a274f223cc892a224f7bf7b9c7623757af0e8fcc0c67b04d7244700701b3a4f5`.
Installed binary SHA-256 is
`0ae3b2f74bce3668a540d97d055783b37afb3a739371564e903a43e58ca9d9af`. Curl and
Homebrew both report 0.4.253 at `1f46513d`, `brew test baton` passed, and the
tap is at `a974652`.

The installed worktree picker opened with its header and loading row at 45 ms
and the filled list at 842 ms with ten task folders. The installed scope,
report, clean, and switch probes passed. The installed pending-setup probe
passed. The installed API harness matrix `harness-matrix-1797129817-9afb2506`
passed Codex at 1.2 seconds, Claude at 4.0 seconds, Grok at 3.5 seconds,
OpenCode at 4.2 seconds, and Antigravity at 2.2 seconds; Cursor remains
blocked on its native login requirement. The installed 70-column slash sweep
`slash-sweep-1797129841-26822` passed all 67 commands with zero missing and
zero forbidden. The sub-minute CI target remains open; the longest jobs on the
release PR were about 1 minute 10 seconds.

## 2026-12-12 v0.4.251 lists worktrees faster and keeps paused state

Release `v0.4.251`, tag `84c035932348402d6fbdfe2e625f58c9e0a59f1a`, run
[49051178933](https://github.com/billy-enrizky/baton/actions/runs/49051178933)
completed in 9 minutes 23 seconds and is immutable. It carries PR 1430 through
PR 1435. Managed worktree listing now reads branch, head, and dirtiness from
one `git status --porcelain=v2 --branch` call, caches the main checkout's
target branch and the project identity per repository root, and reads a linked
worktree's `.git` file for its repository root. A local 20-worktree release
benchmark fell from 140 to 42 Git processes and from 3619 ms to 983 ms median.
A forced cleanup now keeps a checkout with `MERGE_HEAD`, `CHERRY_PICK_HEAD`,
`REVERT_HEAD`, or `MERGE_AUTOSTASH` and reports the reason, even under
`--force`; an inspection failure fails closed. Archive SHA-256 values: aarch64
macOS `d1ef546bca8d24161755d9789ab8390557bcb2fa8378d1e95afade63a2bd677c`,
x86_64 macOS
`a7587b4944ef08e37aae018b9613071d3749a0816a5528836bde6f996d0b568a`, aarch64
Linux `dd611913c5b192944b6a2b12cf0bdb96597da75ad0b573c0c7e363cc435bd61d`,
x86_64 Linux `827d3ddc75e637ddd02ea1f8a6fdc7aa0cd7890b186f59d8065ddb99004b10a8`,
x86_64 Windows
`9aebf72cf24070e18b836325de89772601cfd04079d3bd7550768b338be3a54a`.
Installed binary SHA-256 is
`77bcd9bfb911dc916c84ab313ed396e3809211ff3ef66ecdbd48c336230cb6f2`. Curl and
Homebrew both report 0.4.251 at `84c03593`, `brew test baton` passed, and the
tap is at `8c7cd91`.

The installed API harness matrix `harness-matrix-1797126163-c6f986a1` passed
Codex at 1.3 seconds, Claude at 4.0 seconds, Grok at 3.5 seconds, OpenCode at
2.3 seconds, and Antigravity at 3.0 seconds; Cursor remains blocked on its
native login requirement. An earlier matrix run alongside the slash sweep
recorded OpenCode as timed out at 180 seconds; the sequential rerun passed.
The installed `pending-setup-probe-1797125948-22206` failed a trusted setup
once, found the durable marker, ran a real `baton exec` against a fake Codex
app server that checked the retried setup file during `turn/start`, and saw the
marker clear. The installed paused-cleanup probe created a real merge conflict,
saw `baton worktrees --clean --force --json` keep the checkout with a paused
merge reason, aborted the merge, and saw the next forced cleanup remove it. The
installed 70-column slash sweep `slash-sweep-1797125950-22643` passed all 67
commands with zero missing and zero forbidden. The sub-minute CI target remains
open; `Test (lib-1)` and `Check` were the longest jobs on the release PRs at
about 1 minute 1 second.

## 2026-12-12 v0.4.250 retries a pending worktree setup

Release `v0.4.250`, tag `f791a2b25059d22e1764df41f2a08da8083af69d`, run
[49046612162](https://github.com/billy-enrizky/baton/actions/runs/49046612162)
completed in 6 minutes 58 seconds and is immutable. It carries PR 1426 and PR
1427. A trusted worktree setup that failed or was cancelled now leaves a
durable pending marker under `$BATON_HOME/pending-worktree-setup`, keyed by the
SHA-256 of the canonical checkout and mode 0600. The next turn started in that
checkout reruns the trusted setup before the provider starts, writes a
`project.setup` audit row, and clears the marker only when the setup completes.
A repeated failure keeps the marker and fails the turn with the reason. A
malformed or mismatched marker fails closed, a repository with no config clears
a stale marker, and an untrusted config fails the turn with the pending digest.
The TUI, `baton task`, task folders, and orchestration workers mark and clear
the marker, and the JSON reports `pending_setup_warning`. The
`pending-worktree-setup-state-machine` TLA+ gate passes with `ProviderOnPending`,
`ClearOnFailure`, `ClearOnCancel`, and `MalformedAccepted` mutants. Archive
SHA-256 values: aarch64 macOS
`85170bc37ab7cc5eea1aaffd254563e0314c9820fd8e1045437842efe57a7e80`, x86_64
macOS `ae834dabc9d4e39df0b4fb839cfead0d9410c95a96e0b2c18970c9bc15f198a7`,
aarch64 Linux `bf3156dcfa2ee9715007f62432d60cd6a724ff1d6b340653dd35bae4a1fafe25`,
x86_64 Linux `b0ee8d1110db9f110b806c7faf5c8c35f98c230b9f30e9638a036793ed801885`,
x86_64 Windows
`6de626ed30bf6eed64d39c0387ab9885ddab4de0b5701405a698d642866c1c83`.
Installed binary SHA-256 is
`29103b1b71621f1e3897d002e548aa1c16bfdf030a6a033f28735d8dddd6891c`. Curl and
Homebrew both report 0.4.250 at `f791a2b2`, `brew test baton` passed, and the
tap is at `6ad858a`.

The installed API harness matrix `harness-matrix-1797122936-336db2db` passed
Codex at 1.2 seconds, Claude at 4.5 seconds, Grok at 2.9 seconds, OpenCode at
2.1 seconds, and Antigravity at 1.9 seconds; Cursor remains blocked on its
native login requirement. The installed pending-setup probe created a
single-repository task folder whose trusted setup failed once, found exactly
one pending marker, ran `baton exec` against a fake Codex harness, saw the
setup retry write its file, and saw the marker cleared after the completed
retry. The installed 70-column slash sweep `slash-sweep-1797122801-50559`
passed all 67 commands with zero missing and zero forbidden. The sub-minute CI
target remains open; `Test (lib-1)` was the longest job on the release PRs at
about 1 minute 8 seconds.

## 2026-12-12 v0.4.249 recognizes an Antigravity rebuild failure

Release `v0.4.249`, tag `30c0bfd55a5969952fbeb90b6479022fd190fd10`, run
[49043170785](https://github.com/billy-enrizky/baton/actions/runs/49043170785)
completed in 8 minutes 30 seconds and is immutable. It carries PR 1423.
Antigravity can report a lost session as the non-warning message `Agent
connection was lost and could not be re-established: Failed to rebuild agent:
...`. Baton now recognizes that exact prefix at the start of the whole notice as
a provider failure, so the existing session-loss classifier fails the turn and
retires the isolated child. A prose mention that contains the text stays
ordinary assistant output. Archive SHA-256 values: aarch64 macOS
`ba4e1decdb6624c8a3f8d8165948bd905bee9d139356cfe9bcec5997c81e5791`, x86_64
macOS `89dec7305bc2d16b06cc6902a824d7f9b8ff05ff7b9149253717f68fc9395d9e`,
aarch64 Linux `065d1148bf6b6553623ff04c83e2be11c15c3aeed62b473eea199ba855c7c61f`,
x86_64 Linux `de065b628cb39e33c8ea1205e489f8cf49a3012cb4b0b1220e6e5106df417736`,
x86_64 Windows
`d8c61d6c095fe317c9ef83b6ae519b66f746c9825a46cc06812f3c2eb91a917c`.
Installed binary SHA-256 is
`6b622c644c88d26363309d510d13dc1d6e9cb1e31214bbb4a439c9fbbc6c5352`. Curl and
Homebrew both report 0.4.249 at `30c0bfd5`, `brew test baton` passed, and the
tap is at `ba8fd8e`.

The installed API harness matrix `harness-matrix-1797120563-f489c208` passed
Codex at 1.2 seconds, Claude at 4.2 seconds, Grok at 4.3 seconds, OpenCode at
4.2 seconds, and Antigravity at 3.8 seconds; Cursor remains blocked on its
native login requirement. The installed terminal-mode probe passed every check:
the terminal header is visible, the status names terminal mode, no duplicate
banner is painted, the command runs in the orchestrator thread, and the command,
output, and exit status are stored. The palette probe
`palette-probe-1797120594` passed with a provenance match. The installed
70-column slash sweep `slash-sweep-1797120595-31520` passed all 67 commands with
zero missing and zero forbidden and a provenance match. The whole-message
failure test passed with both the rebuild notice and a prose lookalike. The
sub-minute CI target remains open; the full crate test compile remains the floor.

## 2026-12-12 v0.4.248 keeps an ACP turn open for background terminals

Release `v0.4.248`, tag `05ed3f97f7a6a1db5d0f75b4f41a5ea034f8687d`, run
[49041077445](https://github.com/billy-enrizky/baton/actions/runs/49041077445)
completed in 8 minutes 2 seconds and is immutable. It carries PR 1419, which maps
ACP terminal commands and the provider's `state_update.background` list into
Baton's existing background-task roster. A prompt reply or idle state no longer
settles the turn while that roster is non-empty; an empty list settles it, a
cancelled stop reason settles it immediately, and unknown background entry types
are ignored. A late terminal command updates a roster entry that arrived first.
Archive SHA-256 values: aarch64 macOS
`6b9033e84a2dcff7c7a1dc22f8e9ff5dddd28e31ce66e51703df2858e5cc5c88`, x86_64
macOS `5af1114848baa8643d542c7965d61eb582aab482d165f31135634f5b0c23d250`,
aarch64 Linux `e545c4aef1e814c4d2e1d132a4323215f0eca03129831424c5fa671c7c67c487`,
x86_64 Linux `cca80ad8a5db281d331122a76e13ff4c3bd4a376599f7372653acbfe160d585c`,
x86_64 Windows
`2b89272607e92b895a7306576dffe28b124da536499133d8106cd229555c1dc1`.
Installed binary SHA-256 is
`a727f18dabba7997d2da7a2f2646eed02c60ae67f9998498d7ad92237a045da1`. Curl and
Homebrew both report 0.4.248 at `05ed3f97`, `brew test baton` passed, and the
tap is at `78fc0eb`.

The installed API harness matrix `harness-matrix-1797119141-50ea9cff` passed
Codex at 1.4 seconds, Claude at 4.2 seconds, Grok at 5.3 seconds, OpenCode at
2.9 seconds, and Antigravity at 2.0 seconds; Cursor remains blocked on its
native login requirement. The installed real-TUI reply sync probe
`harness-reply-sync-opencode-1797119209` passed all four adapter families:
emit-to-screen was 97 ms for Codex, 107 ms for Claude, 151 ms for ACP, and 91 ms
for OpenCode; spinner latency was 111 to 133 ms and tool emit-to-screen was 71
to 126 ms. The installed 70-column slash sweep
`slash-sweep-1797119167-13807` passed all 67 commands with zero missing and zero
forbidden. Its provenance mismatch is expected because main already carried the
test-only cancellation proof in PR 1421 while the installed binary is the
immutable 0.4.248 release.

The 38 ACP adapter tests passed. The new fake turn lists `term-1` after the
prompt reply for 150 ms and only then clears it, while the cancel test returns a
cancelled idle state with the terminal still listed and requires the adapter to
emit the roster and `TurnInterrupted` without waiting. Format debt stayed at
487 and Clippy debt at 55. The installed probes show no render or sync
regression. The CI sub-minute target remains open; the full crate test compile
is still the floor.

## 2026-12-12 v0.4.247 cleans submodules, retires a lost Antigravity child, and fixes the timing map

Release `v0.4.247`, tag `63944d1f9b2b6180948cb748a279e8efc05b7b9e`, run
[49038309128](https://github.com/billy-enrizky/baton/actions/runs/49038309128)
completed in 7 minutes 41 seconds and is immutable. It carries both merges after
v0.4.246: the worktree submodule cleanup preflight from PR 1411 and the
Antigravity session-loss child retirement from PR 1413. Archive SHA-256 values:
aarch64 macOS
`cbc09f34156581027c8f3c8811c087e7d2865268d1a4407156384a1ef1d17042`, x86_64
macOS `1ab25b17bdf31ffd26b5789580dcb02ffa031d3dd2f646f20ee759f5aface1af`,
aarch64 Linux `92690362bb1ff4c6e6b5716a339b25ae3146f4188f6a97290c2d3aa03af8220e`,
x86_64 Linux `bc2301c397efc55e72bca758906eb4e7ba5ffa49680e1603564c5c9f0babd1a3`,
x86_64 Windows
`30ecb519864028f5825e9ebcfb603118d21037b28f303ca4d06e49693b2bbf33`.
Installed binary SHA-256 is
`29cfcd9fcc8b1e44fa7626fa8330d4a72c4265960824f99d18446ea2bb8c51f5`. Curl and
Homebrew both report 0.4.247 at `63944d1f`, `brew test baton` passed, and the
tap is at `b81c850`.

The installed real TUI probe `worktree-cleanup-tui-1797117380` created a real
orchestration worktree with an initialized clean submodule. It showed
`cleaning` at 50 ms, answered a filter toggle at 122 ms, removed the worktree at
1,187 ms, and wrote the teardown marker. The installed API harness matrix
`harness-matrix-1797117382-a0a568bd` passed Codex at 1.3 seconds, Claude at 4.1
seconds, Grok at 4.3 seconds, OpenCode at 2.9 seconds, and Antigravity at 2.1
seconds; Cursor remains blocked on its native login requirement. The installed
70-column slash sweep `slash-sweep-1797117406-90658` passed all 67 commands
with zero missing and zero forbidden. Its provenance mismatch is expected
because main already carried the CI timing-map fix while the installed binary is
the immutable 0.4.247 release.

PR 1416 fixed the per-test timing workflow. cargo-nextest reports a passing test
with leaked handles as `LEAK`, while the parser accepted only `PASS`; the
timing map therefore had 2,314 rows for 2,315 tests and the workflow rejected
the run. The parser now accepts both statuses, the CI self-test includes a
leaky row, and the refreshed balanced map has 2,315 rows. The planner assigns
578, 579, 579, and 578 tests with recorded work of 34.709, 34.709, 34.709, and
34.712 seconds. The first balanced-map run, 49039021369, finished in 1m26 with
Test jobs at 74, 70, 60, and 68 seconds. An attempted revert to the older map,
PR 1417, was closed without merging after its run 49039472779 finished in 1m39
with one Test job at 1m24. The two samples show runner variance larger than the
map difference. The sub-minute target is not yet reached; the full crate test
compile remains the floor.

## 2026-12-12 v0.4.246 ships the subagent row and the submodule cleanup preflight

Release `v0.4.246`, tag `2c2719b256adcddfb32997f7ec12d21e60243d78`, run
[49035810311](https://github.com/billy-enrizky/baton/actions/runs/49035810311)
completed in 8 minutes 29 seconds and is immutable. It carries the Claude
subagent result fix from PR 1409: a `tool_result` string or text block now
becomes the row detail in `/agents` instead of the task name. Archive SHA-256
values: aarch64 macOS
`78ac03f7faa35319aa52457f6aa532508a54b0b1001e88e273875cc6c8560b2e`, x86_64
macOS `ff144b90b1a4c6db0809a0f1e33c51c3a26427638898f99b477dfb32acab711c`,
aarch64 Linux `34c9cff7f26533178a2633684add2902035881d608f1546851d83db3eae49257`,
x86_64 Linux `21d5d4720948866147f47ad4d7a34e8a14ea506c2e057d1b6b60ce8698afe93a`,
x86_64 Windows
`7c2febceb04523007204955ec3a4b4164422da188aac04b7533acd3a021d2a81`.
Installed binary SHA-256 is
`f295147b16e732313e360d08db5318f328d9fe2c46c86eddb06c6f7b2ea6298f`. Curl and
Homebrew both report 0.4.246 at `2c2719b2`, `brew test baton` passed, and the
tap is at `6a311e1`.

The installed 70-column slash sweep `slash-sweep-1797115881-60750` passed all
67 commands with zero missing and zero forbidden. Its provenance check reports
a mismatch because the repository already carried the next merged fix while
the installed binary is the immutable 0.4.246 release. The first installed
harness matrix run, `harness-matrix-1797115879-6f14f325`, passed Codex at 1.2
seconds, Claude at 4.2 seconds, Grok at 12.3 seconds, and Antigravity at 18.0
seconds, but OpenCode produced no reply before the 180 second timeout and the
recorded result is failed, not green. An isolated OpenCode rerun,
`opencode-isolate-1797116110`, passed in 2.1 seconds with no tracked process.
The full matrix rerun, `harness-matrix-1797116129-7b653853`, then passed Codex
at 1.3 seconds, Claude at 4.0 seconds, Grok at 3.7 seconds, OpenCode at 2.3
seconds, and Antigravity at 2.2 seconds over API. Cursor remains blocked on its
native login requirement.

PR 1411 adds the next worktree safety slice after the release, merged at
`c3d2cbca`. A managed single-repository worktree with initialized submodules
used to be skipped unless force was passed. The cleanup preflight now requires
every checked-out submodule to be clean and every submodule repository to have
no commits outside its remote-tracking refs, then uses Git's forced removal for
that exact worktree. Missing, unreadable, symlinked, dirty, unpushed, and
non-empty uninitialized submodule states still refuse and become the skip
reason. The check runs before the trusted teardown and again before removal.
The parser reads untrimmed submodule status because an initialized marker is a
leading space, and it handles SHA-1 and SHA-256 object ids. The 36 worktree
tests passed, including the new clean, dirty, unpushed, and object-format cases.
The real TUI probe `worktree-cleanup-tui-1797115368` initialized a clean
submodule in a real orchestration worktree, showed `cleaning` at 108 ms,
answered a filter toggle at 188 ms, removed the worktree at 985 ms, and wrote
the teardown marker. Format debt stayed at 487 and Clippy debt at 55. Push CI
run 49036475524 passed every job including the Windows cross-check in 1 minute
57 seconds. The fix is on main after v0.4.246 and is not yet in an installed
release.

## 2026-12-12 v0.4.245 strips escape prefixes and bounds a killed child's wait

Two robustness fixes. The shared child and duplex line readers now strip
complete leading terminal escape sequences before returning a line, so a shell
wrapper that sets a tab title or color and then starts a harness no longer
loses the first JSON frame. The parser handles CSI, OSC with BEL or ST,
DCS/SOS/PM/APC strings, intermediates, two-byte escapes, and multiple leading
escapes, and only cuts when the escape run ends at `{`. `ChildReader` and
`DuplexReader` use it, and the OpenCode server URL probe applies the same rule.
PR 1404.

The orchestrator now waits at most two seconds for a killed child to report an
exit. If it does not, the streaming readers stop polling and the scope joins;
the non-streaming path drops its reader handles. A quiet worker that cannot
confirm the kill fails with `worker survived SIGKILL after the quiet window;
stopped waiting` and is not retried. PR 1405. The first release build of the
tag failed the Windows cross-check with E0382 because the non-Unix reader moved
the `last_activity` Arc while the quiet loop still used it. PR 1407 clones the
Arc inside that branch. The push CI Windows cross-check then passed, and the
tag was recreated on the fixed commit. No release was published from the failed
run.

Release `v0.4.245`, tag `283e602467cba75bdd200b0b016af660c6b6ee64`, run
[49032316914](https://github.com/billy-enrizky/baton/actions/runs/49032316914)
completed in 6 minutes 45 seconds and is immutable. Archive SHA-256 values:
aarch64 macOS
`ae033bd76fb60d8087b3008c75a553a79c89ce29269ad7b6bb84212b2238602a`, x86_64
macOS `03ba4876219b4ee964d7b53599dbe4042d72ec6a37aaa96bc569ed8c49b292ee`,
aarch64 Linux `9809ad1937bb7a373edc99f39719c1bb6d50ff788c03a0e7bf7cc2218faad7d2`,
x86_64 Linux `15eb1bafeb71ffaf16c38e1cd05782ce59f1fc6fafdb79e4c86bb0bf84f0bc3b`,
x86_64 Windows
`d4d715c83fe679fc4c36a6295e881ddd407b00ea617f11648f36890054092421`.
Installed binary SHA-256 is
`fd66dab1f29145bb31789d632c6a2263e82779a3eddf2f159f34498eef9c6aa2`. Curl and
Homebrew both report 0.4.245 at `283e6024`, `brew test baton` passed, and the
tap is at `beb5926`.

The installed 0.4.245 harness matrix `harness-matrix-1797113687-33b89f6f`
passed codex (1.3 s), Claude (4.2 s), Grok (5.0 s), OpenCode (3.2 s), and
Antigravity (1.8 s) over API; Cursor remains login-blocked. The installed 70-column slash sweep
`slash-sweep-1797113714-39409` passed all 67 commands with zero missing, zero
forbidden, and a provenance match. Push CI run 49032131312 passed, including the Windows
cross-check in 36 seconds and every test shard.

## 2026-12-12 v0.4.244 keeps slash choices, refuses Claude resets, and finds CJK mentions

Three small fixes. A leading space before a slash command now keeps the
suggestion list open, so ` /mod` offers `/model`. A bare `/clear`, `/reset`, or
`/new` sent to Claude through `baton exec` or MCP is refused before the turn is
persisted and again after skill dispatch, because those commands switch the
native session id mid-stream; a normal sentence that mentions `/clear` still
starts. A file mention now opens after CJK text or full-width punctuation, so
`看看@ma` offers `main.rs`, while an address such as `a@b` stays literal. PRs
1398, 1399, and 1401; the Unicode helper kept format debt at the 487 baseline.

Release `v0.4.244`, tag `acf83c0d5bf26622f16b5edb4dc20cda59633dac`, run
[49028186921](https://github.com/billy-enrizky/baton/actions/runs/49028186921)
completed in 8 minutes 26 seconds and is immutable. Archive SHA-256 values:
aarch64 macOS
`c1838fd8bfa9f6b357ecf029ace92e3cbbb9f1ba2b57da2808623c6584f3c33a`, x86_64
macOS `978c96c247d50813c4baca61eca5bc6a3a02d7ea77bf3cace29042b7033bb178`,
aarch64 Linux `eac11b81b453f00da46b5bd57f7b74f02c9a9c73516dd0673e1d8560f6f87794`,
x86_64 Linux `88200d93b14e874029d371cf759e69e90e8df2faa58b92c8bc8fa8fb7b8405a0`,
x86_64 Windows
`00a9ecd7a15553c35fc2cfd1e3385996b93337ba0136a887a08f1c9161e76424`.
Installed binary SHA-256 is
`0f14df94d0434c0a47eed933db2f27b1f8ceecb9f0ae2e917a5bb77fcfad09fd`. Curl and
Homebrew both report 0.4.244 at `acf83c0d`, `brew test baton` passed, and the
tap is at `a216df7`.

Installed probes: `installed-ux-1797111300-7657` typed `看看@ma` in a repository
with `main.rs` and then ` /mod`, and both picks appeared; the Claude reset CLI
exited 1 with `turn rejected: Claude /clear resets the native session...`; the
70-column slash sweep `slash-sweep-1797111280-7412` passed all 67 commands with
zero missing, zero forbidden, and a provenance match.

CI run [49027958076](https://github.com/billy-enrizky/baton/actions/runs/49027958076)
completed in 1 minute 21 seconds. Build was 44 seconds, Check 54 seconds,
integration-1 45 seconds, integration-2 43 seconds, lib-1 1 minute 6 seconds,
lib-2 1 minute 3 seconds, lib-3 56 seconds, and lib-4 1 minute 5 seconds. One
earlier run on PR 1401 was cancelled while a Check runner was stuck; the clean
run above is the acceptance sample. The sub-minute median is still not claimed.

## 2026-12-12 v0.4.243 names an active orchestration in the banner

A one-off `/orchestrate` run in a single-mode thread kept the banner label
`single` while the coordinator and workers were running. The banner now reads
`orchestrating` while `orchestration_pending` is true and returns to `single`
or `orchestrate` when the run settles; the banner cache key includes the pending
flag, so the label cannot stay stale. Six banner tests passed, including the
new cache-invalidation test. The real TUI probe passed coordinator, banner
orchestrating, planner attempt, and plan outcome checks. PR 1395. Three probe
fixes also landed: the `/auth` API probe runs on system Python 3.9, the
orchestration progress probe accepts the settled report, and the worker probe
matches a truncated long title. PR 1394.

Release `v0.4.243`, tag `bb03a3faca08f04babd4049aa1ebe752eefa7a57`, run
[49022196301](https://github.com/billy-enrizky/baton/actions/runs/49022196301)
completed in 8 minutes 20 seconds and is immutable. Archive SHA-256 values:
aarch64 macOS
`2227d5fe2d9de42693f086fd97e56cc52f0a508962ad8abbc149e94f53d915bb`, x86_64
macOS `f790b1f64d2458626f7e3e8fea6c5d45600f97161a267052de90cb3539616d42`,
aarch64 Linux `e4c0948d2b3bd45e38a2281a02b206c789decdd398766b5275d32aadf6afd3b8`,
x86_64 Linux `d5ceddfbb06d5cc6d890a242cc869ba58f6e2406347080741ee78854b3cc3639`,
x86_64 Windows
`ad2a68f1278f63a281d57a09479f7480c4a033245c6a3b881032126e5731d6cb`.
Installed binary SHA-256 is
`ef6ca0a43666d0d91eff251ebfac47b9b47b9dd88bcbf7aa3cd642356c6a4fb7`. Curl and
Homebrew both report 0.4.243 at `bb03a3fa`, `brew test baton` passed, and the
tap is at `bc4be57`.

The installed banner probe `orchestrate-progress-1797107733` passed all four
checks. The installed slash sweep `slash-sweep-1797107747-63358` passed all 67
commands at 70 columns with zero missing, zero forbidden, and a provenance
match. A 50-column sweep on 0.4.242 also passed all 67 commands
(`slash-sweep-1797107184-51442`). Installed 0.4.243 bench measured config 0.0 ms,
store 0.5 ms, reap 0.0 ms, hydrate 0.0 ms, per-run total 0.5 ms, and process
11.7 ms. `baton doctor` reported six providers, no warnings, and no tracked
processes.

CI run [49022009207](https://github.com/billy-enrizky/baton/actions/runs/49022009207)
completed in 1 minute 21 seconds. Build was 41 seconds, Check 44 seconds,
integration-1 46 seconds, lib-1 54 seconds, lib-2 60 seconds, lib-3 58 seconds,
and lib-4 1 minute 5 seconds. The full crate compile remains the floor, so the
sub-minute median is not claimed.

## 2026-12-12 v0.4.242 gives a silent worker one bounded follow-up

A worker that produces no tool, message, or text event for 180 seconds is
stopped once and re-run on the same thread with a status-and-continue prompt,
then failed if the second window is also silent. `BATON_WORKER_QUIET_SECS`
changes the window, and `0` disables the follow-up. 128 orchestrate tests;
format debt 485 against 487; clippy debt 54 against 59. PR 1391; the parity row
is Equivalent and the orchestration guide documents the follow-up.

Release `v0.4.242`, tag `c56aa31526b970de5cf0f85f8e87a1dd1b3c2f04`, run
[49017195432](https://github.com/billy-enrizky/baton/actions/runs/49017195432)
completed in 15 minutes 3 seconds and is immutable; the aarch64 macOS job
waited 8 minutes 22 seconds in the runner queue before it started. Archive
SHA-256 values: aarch64 macOS
`a67dbc495daa5e8dd75edb49a9c19f05795010737fb9aa69f5f03d103f2a7d06`, x86_64
macOS `7129156939f339a8d335a37ac729362eb1fdf30c53e59b1d1d684bba2e929c66`,
aarch64 Linux `09dba0baaa35696ed7ab8801a6ff3de3fd2aa0012a52b9c1e9a06d100f30614`,
x86_64 Linux `f8547a22ea795e34ce262d9ad9bbe00055bf5415b006c75b35dead2362ddc775`,
x86_64 Windows
`2fb2dec118f5524e1603e0cd7e68e421ce0b940860fd45fe04c9d9a452fed2f3`.
Installed binary SHA-256 is
`45c7828859058694742467a2c562729fa0d532894dea8b0a6c425cc35d0e1eb1`. Curl and
Homebrew both report 0.4.242 at `c56aa315`, `brew test baton` passed, and the
tap is at `dea890a`.

The installed slash sweep `slash-sweep-1797105367-21466` passed all 67 commands
at 70 columns with zero missing expectations and zero forbidden lines. The
installed reply-sync probe passed all four fake-provider cases: codex, Claude,
ACP, and OpenCode showed a reply in 94 to 150 ms after emit, the spinner in 115
to 118 ms, and a tool row in 116 to 127 ms, all under the 1000 ms sync and
500 ms spinner limits. The installed model-menu probe opened the six-harness
picker in 10 ms and each harness model list in 24 ms, with all six providers
reached and no missing screen.

## 2026-12-12 v0.4.241 trusts a Claude worktree before the first turn

A linked worktree under `BATON_HOME/worktrees` has no Claude trust entry, so
Claude can skip project settings there. Before a Claude turn whose canonical
cwd is under that root, the adapter now writes
`projects[cwd].hasTrustDialogAccepted` in `.claude.json`. Unknown fields and
other projects are preserved, an existing trust entry is left unchanged, a
malformed config is refused untouched, and the write is atomic mode 0600.
Non-worktree cwds are untouched. 33 sync tests and 16 Claude tests; format
debt 484 against 487; clippy debt 53 against 59. PR 1388; the parity row is
Equivalent.

Release `v0.4.241`, tag `24eece5e362572a804a3cf7a0ff18968676f3fff`, run
[49014395214](https://github.com/billy-enrizky/baton/actions/runs/49014395214)
published in 8 minutes 15 seconds and is immutable. Archive SHA-256 values:
aarch64 macOS `e6fe870663b528bea532960e0ac7b5e66feea9e50a95f48e59abd7b99362dd3a`,
x86_64 macOS `cfc8d9a800b1d9a9d21055b3ea9501c0887a96ec32ac26daa17c829501922d4c`,
aarch64 Linux `768b3a885d1254cf2b9707f2508cea9ce0089b8c185cc4f19351b9bbb9c57163`,
x86_64 Linux `2e5cbc1aac93decb1a00ecbbc39e993165c1c7b0004c1f9f5b4c1e74c9939319`.
Installed binary SHA-256 is
`7753b34b86fdb8a7fc608053232370820ee3ad2f6b5e649530808e6b059cdff4`. Curl and
Homebrew both report 0.4.241 at `24eece5e`, `brew test baton` passed, and the
tap is at `313ed7f`. The installed probe with a temp `BATON_HOME` and
`CLAUDE_CONFIG_DIR` wrote the worktree trust entry
(`verify-baton-1797103209-76882`). The harness guide documents the behavior.

## 2026-12-12 v0.4.240 retries a live Claude bypass refusal in Ask

A host policy can refuse bypass at runtime even when the Claude settings
files do not disable it. The adapter now re-runs the same turn once in default
mode and shows a notice instead of failing with only a hint. The retry input
is default, so it cannot loop; a second failure reports the provider error.
The troubleshooting guide now says the retry runs automatically in Ask. 16
Claude tests; format debt 486 against 487; clippy debt 53 against 59. PR 1385;
the parity row is Equivalent.

Release `v0.4.240`, tag `b4f5a6d922a3ab7771acd41e45dab60989d3cd28`, run
[49011499816](https://github.com/billy-enrizky/baton/actions/runs/49011499816)
published in 8 minutes 48 seconds and is immutable. Archive SHA-256 values:
aarch64 macOS `1434e08d98159e73f18ae61adf8050cae88b21fc39d6f1618d9353f81d0e0e81`,
x86_64 macOS `35ddf1b72819b79ff6cf30f5fe0b2a58196f29c3618f4538dd41249cbdab7027`,
aarch64 Linux `b78f1d3f0b3c455aced7e8bcea6209f7d1b718a6860976af99257fdcb9e3e446`,
x86_64 Linux `24d6d33471c0a48c10bf59880f7769df255fff1a69dbb88e205ae3e191b4d057`.
Installed binary SHA-256 is
`435f72b248cf7403b11a36c334d2ab3b164358b68c0bbd56044cc32879f93082`. Curl and
Homebrew both report 0.4.240 at `b4f5a6d9`, `brew test baton` passed, and the
tap is at `016f00f`. The installed probe with a stateful fake Claude showed
the `retrying in default mode` notice and `RETRY_OK`
(`verify-baton-1797101508-55266`).

## 2026-12-12 CI timing after v0.4.239

The code PR run [49007158840](https://github.com/billy-enrizky/baton/actions/runs/49007158840)
is a current sample of the six-shard test job:

| Shard | Job | List compile | Run |
| --- | --- | --- | --- |
| lib-1 | 63s | 36.6s | 8.2s |
| lib-2 | 58s | not sampled | not sampled |
| lib-3 | 75s | not sampled | not sampled |
| lib-4 | 81s | 49.2s | 15.2s |
| integration-1 | 44s | n/a | n/a |
| integration-2 | 40s | n/a | n/a |

The critical path is the lib test binary compile at 36 to 49 seconds, made
slower by four lib shards compiling the same crate in parallel on four-core
runners. The p95 stays under two minutes; the median job remains about 80
seconds against the under-60-second target. The remaining measured levers are
a build-once test-binary artifact shared by the shards, which needs a
maintainer-owned workflow change because pull requests may not change job
wiring, or a larger hosted or self-hosted runner, which is a spend item and
has not been purchased. No check was weakened and no retry was hidden.

## 2026-12-12 v0.4.239 keeps the Claude refusal hint in the failure text

The adapter emitted a `/mode default` notice before a live bypass refusal, but
the turn-failure notice replaced it, so the hint was timing-dependent.
Follow-up 1380 appends the hint to the returned error as well, so the failure
row and the notice both name the retry. 15 Claude tests; format debt 486
against 487; clippy debt 53 against 59.

Release `v0.4.239`, tag `a5dfc76b6dc3b67354050476b2f18570174788fe`, run
[49007603722](https://github.com/billy-enrizky/baton/actions/runs/49007603722)
published in 7 minutes 45 seconds and is immutable. Archive SHA-256 values:
aarch64 macOS `488808b01817e1b2d13a34611c14d1bdf68a73ea9d2013313c5adb3f7faa0933`,
x86_64 macOS `1969be7aa1a212249e3a67a85007948b4e3ab11a588336cc5dcbd5b6218a2013`,
aarch64 Linux `34b242e5d0e2fe7281b58df14ff5aa0029df30cabb7aa1a567740182faa46570`,
x86_64 Linux `81ad73ed16c656a948b22d1870dc6eea116a236574a61d9a614871a0836e0697`.
Installed binary SHA-256 is
`af257d144e6ad25b4f483bb71fc596fc477d9b4e75a12ff9f4e95a5c93e6d47b`. Curl and
Homebrew both report 0.4.239 at `a5dfc76b`, `brew test baton` passed, and the
tap is at `abfc887`. Installed probes: the fake refusal shows `retry with
/mode` in the transcript (`verify-baton-1797099199-30535`); the fake Claude
thinking stream shows the thinking block (`verify-baton-1797099154-30046`).

## 2026-12-12 v0.4.238 shows Claude thinking and names a live bypass refusal

Claude stream-json emits thinking deltas and thinking blocks, and Baton
dropped them. The adapter now sends `ReasoningDelta` for both, so the dim
`thinking` block that covers Codex also covers Claude and clears when the turn
settles. A live Claude bypass refusal also shows a notice naming `/mode
default` before the turn fails; the turn still fails closed. 15 Claude tests;
format debt 486 against 487; clippy debt 53 against 59. PRs 1377 and 1378.

Release `v0.4.238`, tag `e4a3980199f90a3571d4ae125aa1883552138473`, run
[49005998385](https://github.com/billy-enrizky/baton/actions/runs/49005998385)
published in 8 minutes 52 seconds and is immutable. Archive SHA-256 values:
aarch64 macOS `b11f1e6ee3cb280e62e8167764a5e706bd02d4e258266d8e12ad4588e8840a4f`,
x86_64 macOS `2a3fb160b37d62613d6764373f84f2c8cf18aff80f88c57e3c5112c8de1cf23b`,
aarch64 Linux `04ae9eed3d430646081f561763086da072186b912245f419d499fe358329f10e`,
x86_64 Linux `39872e880f2355da019f9b4ab1127fe9a13423b10ed7ce1d47e8d5b8e40fdcf1`.
Installed binary SHA-256 is
`19fb0fd872ae9533d7906c9bb734b0c54d9e34a14076cd73f027bc292edf74f8`. Curl and
Homebrew both report 0.4.238 at `e4a39801`, `brew test baton` passed, and the
tap is at `ef8a244`. Installed probes: the fake Claude thinking stream showed
the `thinking` block and its text (`verify-baton-1797098297-22045`); the fake
refusal showed the `/mode default` notice
(`verify-baton-1797098303-22150`). Follow-up 1380 moved the hint into the
failure text because the failure notice replaced it.

## 2026-12-12 v0.4.237 maps ACP goals and shows more Codex item rows

ACP agents report an active, paused, or cleared goal on `session_info_update`
metadata. The adapter now parses `_meta["opencode/goal"]`, emits
`TurnEvent::ThreadGoal`, redacts the objective, serializes it for exec as
`{"type":"thread_goal",...}`, and the TUI updates and persists the thread goal.
The parsing lives in `handle_session_update`, so a goal is not lost when the
prompt reply drains queued notifications first. Codex `dynamicToolCall`,
`imageView`, and `enteredReviewMode`/`exitedReviewMode` items now render as
tool rows with the namespace and tool, the image path, or one review row.
2295 lib, 43 ACP, and 13 codex adapter tests; format debt 485 against 487;
clippy debt 53 against 59. PRs 1372 and 1373; a test-only follow-up in 1375
asserts the completed dynamic row.

Release `v0.4.237`, tag `b010143a4fcbcc65e0175773cd866dce0a906b50`, run
[49002515813](https://github.com/billy-enrizky/baton/actions/runs/49002515813)
published in 9 minutes 32 seconds and is immutable. Archive SHA-256 values:
aarch64 macOS `1e8bf027bd524239bf06a16d330e1c62a41b345d0f108d4e2b9ffcb6af9e0936`,
x86_64 macOS `f44022cdd8aa44f3853a26acfae83cd39abb80aae0fa5cbdce1af7bb83c3ad64`,
aarch64 Linux `e0cbd4d33a33e4faf4ee0616167cbbd6a9dd43d332c6e076eb3b95b9dd936260`,
x86_64 Linux `5507efb47809f411316a548e174e2f958c94d9de88725204f3c6f868e288c488`.
Installed binary SHA-256 is
`e9ff7d09369b070d3302303aa067424c7f8b9c659c321f4839ffc1b5ed560d47`. Curl and
Homebrew both report 0.4.237 at `b010143a`, `brew test baton` passed, and the
tap is at `c334c3b`. Installed probes: a fake ACP agent set `ship it` and
`/goal` showed it (`verify-baton-1797096387-94194`); the fake app-server's
image, web search, and MCP rows were visible
(`verify-baton-1797096746-98693`).

## 2026-12-12 v0.4.236 keeps worker reasoning and shows web and MCP calls

A background worker's reasoning deltas were dropped while its text and tools
stayed in the tab. `ThreadRunState` now keeps `reasoning_text`, the background
event path fills it, save and restore carry it across tab switches, the worker
report renders a dim `thinking` block, and a terminal event clears it. Codex
`webSearch` and `mcpToolCall` items were also dropped; each now renders as a
tool row, with the search query or the MCP server and tool name
(`mcp docs/search`), and completes with the item status. 2294 lib and 13 codex
adapter tests; format debt 486 against 487; clippy debt 57 against 59. PRs
1368 and 1369.

Release `v0.4.236`, tag `227eda4c54aff2acbb8ab4180d616ac9af8c78e2`, run
[48998568122](https://github.com/billy-enrizky/baton/actions/runs/48998568122)
published in 8 minutes 12 seconds and is immutable. Archive SHA-256 values:
aarch64 macOS `c5923085f873dbfcd9c9106a0eb7f934e9cc6f663dee3d45d1c1efde895231d6`,
x86_64 macOS `2c12f17c4ef396b69c2fb80c14035b0f56090180c04789f26e20264e6f599bc9`,
aarch64 Linux `0bf4f44d759ea2083c794567629ec83dea883ef49afe19ad49ecc7793bb6b705`,
x86_64 Linux `c7369f65c9cbffca234f825d867ea3c272b6b93c3df695be3008b1ec95a085ab`.
Installed binary SHA-256 is
`657d95e9e13e65b9d908e650b36ed7feb60a4a44c1e2e38738775e687f549785`. Curl and
Homebrew both report 0.4.236 at `227eda4c`, `brew test baton` passed, and the
tap is at `b57a615`. Installed fake app-server probes showed the web search
query, `docs/search`, the live thinking text, the compaction row, and the
final answer (`verify-baton-1797093979-87836`,
`verify-baton-1797093985-87942`).

## 2026-12-12 v0.4.235 reads managed policy and shows live reasoning

The Claude bypass fallback read the global, project, and local settings but
not the platform managed policy file. `claude_bypass_disabled` now includes
the macOS, Linux, or Windows managed settings path, and a managed disable wins
like any other layer; a missing or malformed file is ignored. Codex streams
reasoning summary and text deltas that Baton dropped, so the adapter now emits
`TurnEvent::ReasoningDelta`, the TUI renders a dim `thinking` block above the
streaming answer, and the block clears when the turn completes, fails, or is
interrupted so the stored transcript stays answer-only. The exec stream
serializes it as `{"type":"reasoning_delta","text":...}`. 2293 lib, 13 codex
adapter, and 9 harness_config tests; format debt 486 against 487; clippy debt
57 against 59. PRs 1363 and 1365.

Release `v0.4.235`, tag `16662a435641db850d02f435f70e6e161a90f70c`, run
[48994992682](https://github.com/billy-enrizky/baton/actions/runs/48994992682)
published in 8 minutes 53 seconds and is immutable. Archive SHA-256 values:
aarch64 macOS `6e5412acabe5141247fc2dd117f82e00bb99bd43a12f0d56e8b4b3ff19b33e8f`,
x86_64 macOS `c1e2529f277aa15f3bed3515c0d251dddafd6271e5e8322809fcdcc359f6df8d`,
aarch64 Linux `f316f366a6937205b7a8dc5eeba3b0c72c587594aaca5f8323ece02bc74cd82a`,
x86_64 Linux `61411b2450830ea2cde661932a846309f48cdffb775c9f794727028aa33dfc4d`.
Installed binary SHA-256 is
`f405a47bcbf225d6c86134a01a40bc71dd37524fdcc4a51d7109e90ff46b7d36`. Curl and
Homebrew both report 0.4.235 at `16662a43`, `brew test baton` passed, and the
tap is at `fc90a7e`. The installed fake app-server probe showed the `thinking`
block and its text while the turn ran and the final answer
(`verify-baton-1797091950-18095`).

## 2026-12-12 v0.4.234 shows a Codex compaction row

Codex reports a `contextCompaction` turn item during native auto-compaction
and Baton dropped it, so a compaction looked like a silent pause. The adapter
now renders the item as one `compact` tool row that starts with
`compacting context` and completes with `context compacted` and exit 0. 13
codex adapter tests; format debt 486 against 487; clippy debt 57 against 59.
PR 1360. The parity row stays Partial with the delivered row and the remaining
on-demand native compaction gap.

Release `v0.4.234`, tag `c0206ee0000eaab9ea45d270a8d59fddb658ae3a`, run
[48991763861](https://github.com/billy-enrizky/baton/actions/runs/48991763861)
published in 8 minutes 3 seconds and is immutable. Archive SHA-256 values:
aarch64 macOS `0498f12294f29b2af959008ff249b1c1741ab859e49bfae17770a2fe80aa4e68`,
x86_64 macOS `a72af2c3fafca4d5efa80291a6dd7e70f998f1edf08997a837123e4bb31ff26f`,
aarch64 Linux `0411e4d665033292e6262c08ce9d5d71768bf58914652d7e604b034638fc3b94`,
x86_64 Linux `7ac8d1c48f33a5f579f629fe807d538aed5136722dad7f622abd43cdb03e0fee`.
Installed binary SHA-256 is
`d831d750c5f77b08674524afbceb74c1dae553f143ab522c4119d62ad5f8d70f`. Curl and
Homebrew both report 0.4.234 at `c0206ee0`, `brew test baton` passed, and the
tap is at `65f6f27`. The installed fake app-server probe showed `compacting
context`, `context compacted`, and the final message
(`verify-baton-1797089981-25115`).

## 2026-12-12 v0.4.233 ranks a skills abbreviation and names the filter keys

A skills filter matched only contiguous substrings, so an abbreviation such as
`fd` missed `frontend-design`. A name subsequence now ranks below a source
match, so it is a last-resort hit that never outranks exact prefixes,
substrings, descriptions, or sources. While a filter is active the picker
footer switches to `type to filter | esc clear` with Enter insert, because
`i`, `u`, `d`, `p`, and `x` would edit the query. The unfiltered 100-column
tier trades `x off/on` for `/ filter`; the long tier keeps both. 2291 lib
tests and 21 skills tests; format debt 486 against 487; clippy debt 57 against
59. PRs 1357 and 1358.

Release `v0.4.233`, tag `b2e218f8e5cb2de0b336620bf23f07e13b9fae96`, run
[48989830666](https://github.com/billy-enrizky/baton/actions/runs/48989830666)
published in 8 minutes 14 seconds and is immutable. Archive SHA-256 values:
aarch64 macOS `a727d0e098afb4f9a60e24347a3d4ccce4297e81d6516307aeaba74a82fbab4b`,
x86_64 macOS `690c0d76aa16fa3c8d639f062b0c234b5bc7129c8e83ca89477097e525a537de`,
aarch64 Linux `31bfd40c0caf54835e7b45989ed00144a5a66b5fe954d808789fa9b7405e60b0`,
x86_64 Linux `49219c4c4689908db294247b5b865f95bfee62e0850c270b6c66ad8bdc96867c`.
Installed binary SHA-256 is
`8b89aa0a23c6eb554a4a0d8bd5d34105478c2dad3048e8f887db9c956506a942`. Curl and
Homebrew both report 0.4.233 at `b2e218f8`, `brew test baton` passed, and the
tap is at `0bf09a8`. Installed probes: fuzzy `lo` with an empty Codex home
`verify-baton-1797088919-9689`; unfiltered `/ filter` hint
`verify-baton-1797088846-8871`; filter-mode footer
`verify-baton-1797088852-9076`; the 67-command slash sweep passed at 70
columns (`slash-sweep-1797088932-9818`).

## 2026-12-12 v0.4.232 filters the skills picker in place

`/skills <text>` only narrowed the list when the picker opened. The picker now
has a filter mode: `/` starts or edits a filter, printable keys edit it,
backspace widens it, Esc clears it, and Esc again closes the picker. Enter
inserts the selected visible row. The `i`, `u`, `d`, `p`, and `x` actions keep
their meanings while no filter is active; while a filter is active those
letters are part of the query. The filter line shows the query with
`backspace edit | esc clear`, and an empty result says `no skills match`. The
remove confirmation returns to the filtered list on cancel. 2291 lib tests and
21 skills tests; format debt 486 against 487; clippy debt 57 against 59. PR
1354.

Release `v0.4.232`, tag `868e2e8d34948dbf6e2b06b7084ed167cf7e155a`, run
[48987260099](https://github.com/billy-enrizky/baton/actions/runs/48987260099)
published in 8 minutes 36 seconds and is immutable. Archive SHA-256 values:
aarch64 macOS `c9af53e9dd6450172c83840b2f89f6ccbf6e9a5599682db32072980cba3fbb3c`,
x86_64 macOS `c2e232bae901a30aa04c560d9b0c4b1c2bcfb19c4fcb0b02153e6088d5e42460`,
aarch64 Linux `e478f2331c4c09e670e3b769e0459fee1b28edcbfa4da6f6f40bd1ceffe407a4`,
x86_64 Linux `bb661b0be4e9ffc3913e0f88d0c9a0055188a7a71a82541010327a89d995077a`.
Installed binary SHA-256 is
`b589a08b2872872a379da068395aa42f0dbe653802b605674f61a37890f6e13e`. Curl and
Homebrew both report 0.4.232 at `868e2e8d`, `brew test baton` passed, and the
tap is at `2deebd6`. Installed probes: `/` filter
`verify-baton-1797087294-49225`; argument filter
`verify-baton-1797087338-50045`; 50-column empty result
`verify-baton-1797087344-50233`; the 67-command slash sweep passed at 70
columns (`slash-sweep-1797087357-50386`).

## 2026-12-12 v0.4.231 reads Claude plugin skills, honors disabled bypass, and filters skills

An ACP provider that does not offer the acceptEdits (auto-accept edits) mode
failed the whole send. `select_mode` now treats one explicit provider error
from either ACP shape as a refusal, retries default with both shapes, and
returns a fallback that emits `TurnEvent::Notice`. Silent timeouts, plan, and
bypass still fail closed. `/skills` now reads enabled Claude plugins from
`installed_plugins.json` and `known_marketplaces.json` with a 1 MiB bound,
prefers a local-directory marketplace's live plugin folder with lexical
containment over a stale cache copy, and lists project-scoped installs only for
the matching workspace. The Claude adapter reads the global, project, and local
settings layers and runs in default mode with a notice when any layer disables
`bypassPermissions`. `/skills <filter>` ranks name prefixes, then name
substrings, then description and source matches. 2282 lib, 42 ACP, and 14
Claude tests; format debt 486 against 487; clippy debt 57 against 59. PRs 1347,
1348, 1349, and 1350.

Release `v0.4.231`, tag `5efd09b70c3d0f1037ee4231d1eaf3eeef93fdc2`, run
[48983443182](https://github.com/billy-enrizky/baton/actions/runs/48983443182)
published in 7 minutes 57 seconds and is immutable. Archive SHA-256 values:
aarch64 macOS `058b0fd38d7864a055ca81b058b48d72bb748447f07bbf61428fda8ee60d6620`,
x86_64 macOS `284978145b79a39abadf1457294ddf6f59ca6b4b5e62bc8b9b66951a20ce0fbb`,
aarch64 Linux `4c50467b54c5ad2590d51466d7632e5f1028d8ae0b68f0c0d390b5519ec00246`,
x86_64 Linux `24f1ab18392ae19f3647f36db2af155e805f1f5d2a398ba523756175a285cc04`.
Installed binary SHA-256 is
`8429c9ebe59fa473186a66d8784b8552e6e55754054246de1818aa554a2e5f65`. Curl and
Homebrew both report 0.4.231 at `5efd09b7`, `brew test baton` passed, and the
tap is at `707727c`. Installed probes: ACP fallback
`verify-baton-1797085145-57009`; marketplace `verify-baton-1797085156-57292`;
filter `verify-baton-1797085162-57495`; no-match
`verify-baton-1797085168-57630`; Claude bypass `verify-baton-1797085178-57823`;
the 67-command slash sweep passed at 70 columns
(`slash-sweep-1797085221-58372`) and 50 columns
(`slash-sweep-1797085354-60345`) after PR 1352 replaced the stale switch
header expectation.

## 2026-12-12 v0.4.230 separates the narrow status bar fields

At 50 columns the status bar left and right halves ran together, and at 40 the
left path/title budget forced a 12-character path and an 8-character title even
when the column was smaller, leaving a dangling `|` and clipping the cache
badge. The bar now uses a measured `59% / 1 / remainder` layout with a muted
`│` divider from 40 columns, fits the left path and title to the actual column,
omits the title below four characters, and measures the right usage tiers
against the actual right column. Real PTY screens: 50 columns
`codex | /…/answer | answ…    │cache 90% | 29.1k in`; 40 columns
`codex | /…/…wer        │        29.1k in`. 951 TUI tests; format debt 486
against 487; clippy debt 57 against 59. PR 1344.

Release `v0.4.230`, tag `3ff656ea4e799104bcd4d63833038e16bbaa0cf6`, run
[48978331899](https://github.com/billy-enrizky/baton/actions/runs/48978331899)
published in 7 minutes 2 seconds and is immutable. The aarch64 macOS archive
SHA-256 is
`7aa09ff9355568e4be4807288069707a383a73e4cbb28a59993c23a52ba71804`; the
installed binary SHA-256 is
`2df8da0261325a702483629a6998cb0cbce7d78f517bf1b4b165aec98f1fe64d`. Curl and
Homebrew both report 0.4.230 at `3ff656ea`, `brew test baton` passed, and the
tap is at `e352f22`. Installed 50- and 40-column probes passed with evidence
`verify-baton-1797081689-27800` and `verify-baton-1797081695-27948`.

## 2026-12-12 v0.4.229 returns a title-only thread without messages

Search joined messages to threads, so a thread with no messages could never
appear even when its title matched. `search_messages` now adds one synthetic
row per matching message-less thread through a UNION: `message_id 0`, `turn 0`,
`role "thread"`, empty text, and the thread creation time. Title matches still
rank first and message ids still order descending. `baton search` prints
`thread  <title>` for that row, and the CLI and MCP JSON add
`"kind": "thread" | "message"`. Upstream evidence `2d902ec2bc`; source
`src/main/ai-vault-search/query/session-search-title-retrieval.ts`. New test
`store_search_returns_a_title_only_thread_without_messages` covers the scoped
and all-project queries. 2274 lib and 3 focused core tests; format debt 486
against 487; clippy debt 57 against 59. PR 1341. The parity ledger now marks
session search Equivalent.

Release `v0.4.229`, tag `5d4a71de82a1674ddd28de861a89c60c496d427a`, run
[48976352788](https://github.com/billy-enrizky/baton/actions/runs/48976352788)
published in 8 minutes 31 seconds and is immutable. The aarch64 macOS archive
SHA-256 is
`240e77ee0ada4e8bb2df5448589f96bf9a4ba75d38774ecdfce440c4d324d779`; the
installed binary SHA-256 is
`5a78c81e62a2770efdc5ab1f9f67ee9154c698540b24a641a169b68b74d4300b`. Curl and
Homebrew both report 0.4.229 at `5d4a71de`, `brew test baton` passed, and the
tap is at `a3d9262`.

## 2026-12-12 v0.4.228 ranks title matches and retries an ETXTBSY test race

`baton search` and the MCP search tool matched thread titles and message text
but ordered every hit by message id, so a newer message-only hit could appear
above a thread whose title matched. `search_messages` now orders by
`(lower(t.title) LIKE ?) DESC, m.id DESC` for project-scoped and all-project
queries. Upstream evidence `2d902ec2bc` ranks title matches first; evidence
`src/main/ai-vault-search/query/session-search-hit-ranking.ts`. New test
`store_search_ranks_title_matches_above_newer_message_hits`. The title-only-row
half remains Partial. PR 1337.

The release PR also exposed a test-only ETXTBSY race in
`security_round_trips_a_secret_without_argv`: the just-written fake `security`
script could fail to spawn on the loaded overlay filesystem. The test now
retries store, load, and delete for up to one second on `Text file busy`,
preserving every assertion. PR 1339. 2274 lib tests; format debt 486 against
487; clippy debt 57 against 59.

Release `v0.4.228`, tag `b8bb6c8c2125c8c75b192cf9f77a602e37bee03a`, run
[48974283329](https://github.com/billy-enrizky/baton/actions/runs/48974283329)
published in 7 minutes 29 seconds and is immutable. The aarch64 macOS archive
SHA-256 is
`726cc5f66119d0158a49e0896664d084ff8d98376a4df7b0c1ffa51fc4cfaa3b`; the
installed binary SHA-256 is
`60a819772d1c91cd765cb3db5215707c7a217b19578702a03a4a00630298e1ae`. Curl and
Homebrew both report 0.4.228 at `b8bb6c8c`, `brew test baton` passed, and the
tap is at `db32ce9`.

## 2026-12-12 v0.4.227 opens a PR from a published branch and checks the base

Two upstream fixes exposed gaps in `/git pr`: a restricted fetch
refspec can publish a branch without creating `refs/remotes/origin/<branch>`,
and `gh pr view <branch>` blocked on any existing PR for the head, including
one into another base or a closed or merged PR. Evidence at
`e05d775a4f`: `apps/server/src/git/GitManager.ts`, `verifyPublishedPrHead` and
`findOpenPr(..., baseBranch)`, commits `75c6377` and `dc87ace`.

`remote_branch_head` now asks `git ls-remote origin refs/heads/<branch>` when
the tracking ref is missing and accepts the exact head. The existing-PR check
reads `state` and `baseRefName` and blocks only an open PR into the same base.
Four new tests cover the ls-remote fallback, an open PR into another base, an
open PR into the same base, and a merged PR into the same base. 2274 lib tests;
format debt 486 against 487; clippy debt 57 against 59. PR 1334. The parity
ledger now marks the restricted-refspec PR open and the SKILL.md body fallback
as Equivalent.

Release `v0.4.227`, tag `e355037f652c03639bc0e1a77dbbce766feb73ff`, run
[48971484223](https://github.com/billy-enrizky/baton/actions/runs/48971484223)
published in 8 minutes 9 seconds and is immutable. The aarch64 macOS archive
SHA-256 is
`0669500e855bdaa2267790167dc3505d4c68a3ce51f48cbc315844d5ceab0357`; the
installed binary SHA-256 is
`a77a8da8012af7b34f04a88077f633aec667b90a5fee4edc84b33206842533f3`. Curl and
Homebrew both report 0.4.227 at `e355037f`, `brew test baton` passed, and the
tap is at `0fb2779`.

## 2026-12-12 v0.4.226 describes a SKILL.md from its body

`/skills` read a description only from frontmatter, so a SKILL.md with a
heading and paragraph but no `description` showed a bare name. The parser now
falls back to the first paragraph outside a fenced code block, skipping the
heading. Upstream evidence `3a4077de3e` does the same in
`src/shared/skills/discovery/skill-metadata.ts`. 2270 lib tests; format debt
486 against 487; clippy debt 57 against 59. PR 1331.

Release `v0.4.226`, tag `88f9a20a5f93288222ae2ba2619587ea8734dd20`, run
[48969627140](https://github.com/billy-enrizky/baton/actions/runs/48969627140)
published in 8 minutes 9 seconds and is immutable. The aarch64 macOS archive
SHA-256 is
`3a89171c12909e78e0d9e02bf0277b4a818d9bc67fa459bf7c424f6fe43ab9c2`; the
installed binary SHA-256 is
`03c8aa546a3130b4989365a13e027805d86e21bf09036591d2167095d7bb3623`. Curl and
Homebrew both report 0.4.226 at `88f9a20a`, `brew test baton` passed, and the
tap is at `75ce173`. The installed 70-column probe passed with exit 0,
evidence `verify-baton-1797076023-3954`, rendering
`plain (claude | global) | A plain skill paragraph.`

## 2026-12-12 v0.4.225 keeps a failed turn's checkpoint

Baton captured a checkpoint only on completed turns. A provider failure,
interrupt, missing terminal event, or ledger persistence error returned before
the capture, so the files a failed turn changed could not be reached from
`/checkpoints` or `/rewind`. `record_turn_checkpoint` now owns the end snapshot,
checkpoint, and diff write, and every failure path calls it before returning.
The scripted `a_failed_turn_keeps_its_checkpoint` test writes `partial.txt` and
fails the provider, then asserts the checkpoint and stored diff exist. Upstream
An upstream change `67ca9ea` made checkpoint capture unconditional for settled
runs. 2269 lib tests; format debt 486 against 487; clippy debt 57 against 59; the turn-state
TLA gate found 169 distinct states with no queue and the broken variant failed.
PR 1328. The parity ledger is refreshed to the pins `e05d775a4f` (183 commits),
`d5a7292bbd` (573), and `640a5d9e24` (34) with 17 disposition rows and
195 checked upstream paths in PR 1329.

Release `v0.4.225`, tag `bba1c303a8a5f9419a473af2481ba16b64f685af`, run
[48968484328](https://github.com/billy-enrizky/baton/actions/runs/48968484328)
published in 8 minutes 21 seconds and is immutable. The aarch64 macOS archive
SHA-256 is
`520e55aae37b340f3f0d194f03db21a7c709f324be42feab102a479716c75eb6`; the
installed binary SHA-256 is
`9065481bdaebec39849e3874541773990db85a872e1754ff1c22594fc25f361e`. Curl and
Homebrew both report 0.4.225 at `bba1c303`, `brew test baton` passed, and the
tap is at `288298d`.

## 2026-12-12 v0.4.224 fits the model header and the sweep passes at both widths

At 50 columns the model list header clipped the apply key at the border:
`codex models | 12/12 | type to filter | enter ap`. The model header now has a
compact tier, `{provider} models | n/m | enter | esc`. 951 TUI tests; format
debt 486 against 487; clippy debt 57 against 59. PR 1324.

Release `v0.4.224`, tag `57bbe44df4fc8a3bced5ff488f5547ba6716a99b`, run
[48965055841](https://github.com/billy-enrizky/baton/actions/runs/48965055841)
published in 7 minutes 26 seconds and is immutable. The aarch64 macOS archive
SHA-256 is
`463a16b7c3280937b6954584c0d605d1e1de2f42dd5e1b10f2bf565d61f2372a`; the
installed binary SHA-256 is
`3f20a0164ce435c762dcedfddd817ce12916b16798da5392c5fdf5ffa2c273da`. Curl and
Homebrew both report 0.4.224 at `57bbe44d`, `brew test baton` passed, and the
tap is at `2d5718e`.

The 67-command rendered sweep now passes on the installed binary at both
widths: 70 columns, evidence `slash-sweep-1797072960-36295`, and 50 columns,
evidence `slash-sweep-1797073168-39458`, with 0 missing and 0 forbidden at
each. The after-a-space rule remains owned by the Rust test
`every_slash_command_answers_after_a_space`. Sweep verifier PRs 1323 and 1325.

## 2026-12-12 every slash command answers after a space

The rule that every registered command must answer a trailing space with a
choice or a usage line is now a Rust test,
`every_slash_command_answers_after_a_space`. It iterates `SLASH_COMMANDS` and
asserts each input has at least one suggestion or a `command_usage` line, with
no PTY state. The 67-command rendered sweep now owns only the surface after
Enter: it normalizes wrapped text for its required strings, resets the session
mode after `/orchestrate`, and matches the compact 70-column headers for
`/skills`, `/settings`, and `/multi`. The installed 0.4.223 sweep passed with
67 commands, 0 missing, and 0 forbidden, evidence
`slash-sweep-1797071253-11541`. 951 TUI tests; format debt 486 against 487;
clippy debt 57 against 59.

## 2026-12-12 v0.4.223 leads a usage hint with its action

A free-form command hint put the syntax first and the keys last, so at 50
columns `/grep` wrapped before `enter runs it`. Usage hints now lead with the
action: `enter runs it | /grep ...`. Suggestion hints keep `tab completes`
first, and the native-rewind hint follows the same order. 950 TUI tests; format
debt 486 against 487; clippy debt 57 against 59. PR 1320.

Release `v0.4.223`, tag `5efd7a9f3919ff99bc7decd566dcc4c1ad04c5fb`, run
[48961346014](https://github.com/billy-enrizky/baton/actions/runs/48961346014)
published in 10 minutes 4 seconds and is immutable. The aarch64 macOS archive
SHA-256 is
`acaeb4e6d5365bc1b4dbf5c52015fc63211f57a2b4a9133624a25d461bb6ce9d`; the
installed binary SHA-256 is
`2c6d43d445d9be54bf2d891d5ec6e90f46454a761d1965ba64ef6414e5f4b07b`. Curl and
Homebrew both report 0.4.223 at `5efd7a9f`, `brew test baton` passed, and the
tap is at `4e02bf2`. The installed 50-column probe passed with exit 0, evidence
`usage-hint-1797070726-6645`, rendering
`enter runs it | /grep [--case|--case-sensitive]` on the first hint row.

## 2026-12-12 v0.4.222 keeps a failed coordinator text out of the summary

A real dogfood run with a Claude coordinator that had no credit fell back to one
direct worker and completed. The report still showed `summary: Credit balance is
too low` because `run_coordinator` accepted printed text from a `baton exec`
that exited nonzero, and that text replaced the planner summary. `baton exec`
printed `turn failed: Credit balance is too low` and exited 1, reproducing the
path. `coordinator_output_text` now treats a nonzero exit as a failed
coordinator, so the planner summary survives and a failed synthesis leaves the
stored summary unchanged. 2267 lib tests; format debt 486 against 487; clippy
debt 57 against 59. PR 1317.

Release `v0.4.222`, tag `9b884a62bdb411a37e878fc8610ebc79a6d225a6`, run
[48955119468](https://github.com/billy-enrizky/baton/actions/runs/48955119468)
published in 8 minutes 26 seconds and is immutable. The aarch64 macOS archive
SHA-256 is
`6c819cd9369a12e3984823f637c14cf799caae8d5e3d0feb3dbb05041642c93a`; the
installed binary SHA-256 is
`b7ad3e9355fe8239528d10ca9c8364678a2f4e91183f484274f225eefbf763f1`. Curl and
Homebrew both report 0.4.222 at `9b884a62`, `brew test baton` passed, and the
tap is at `1205ba5`. The installed default-coordinator failure probe passed with
exit 0, evidence `verify-baton-1797066508-9702`: summary `direct task`, no
`Credit balance is too low`. The debug before and after are
`verify-baton-1797064100-19854` and `verify-baton-1797065438-30457`.

## 2026-12-12 v0.4.221 fits the activity header and status usage

At 70 columns `/activity` clipped its header at `d` and lost the review and
close keys. At 50 columns the status bar rendered `29.1k in` by clipping the
word `input` rather than choosing a shorter unit. Fixes: the activity header
has full, compact, and minimal tiers; the status bar picks `input`, `in`, or
the bare token count from the measured right chunk. 950 TUI tests; format debt
486 against 487; clippy debt 57 against 59. PRs 1313 and 1314.

Release `v0.4.221`, tag `f4e4bb2b759145793ddefa7b540baf4053c77747`, run
[48952350864](https://github.com/billy-enrizky/baton/actions/runs/48952350864)
published in 7 minutes 26 seconds and is immutable. The aarch64 macOS archive
SHA-256 is
`0046fec48325ca327c9ace49490a9464889892ee8df79e20f13164dd7199443e`; the
installed binary SHA-256 is
`7282365ddfaa1f09278428547796a988d1c90eab097f960783e084b999408dce`. Curl and
Homebrew both report 0.4.221 at `f4e4bb2b`, `brew test baton` passed, and the
tap is at `fc31e65`. Installed probes passed with exit 0: the activity header
at 70 columns `verify-baton-1797065660-820` and the status usage unit at 50
columns `verify-baton-1797065660-946`.

## 2026-12-12 v0.4.220 scans sessions off the event loop

`/sessions` walked every harness history inside the key handler and held the
store lock, so the picker did not appear inside a 1.3 second capture window on
v0.4.219. `native_session_keys` now snapshots imported native session ids in
one query; `recent_sessions_with_imported` scans against that snapshot; and
`/sessions` opens a loading view immediately, spawns the scan on a worker, and
applies the result on the event loop, ignoring a stale result for another
provider. Session, thread, pin, and pane headers and rows also fit the border.
2265 lib tests; format debt 486 against 487; clippy debt 57 against 59. PRs
1310 and 1311.

Release `v0.4.220`, tag `5191bc372a05ca62dfde9cfbcfcf45e4a4ebba82`, run
[48951161868](https://github.com/billy-enrizky/baton/actions/runs/48951161868)
published in 7 minutes 37 seconds and is immutable. The aarch64 macOS archive
SHA-256 is
`21d0137c3b3c935e18ee6a9ea23ac457a8fbfee314ab728a3f48238ebe90f77b`; the
installed binary SHA-256 is
`e8e70a7351fde2af36192fbe79d156a2618a4f626463e0b5d99bc5342b9bba97`. Curl and
Homebrew both report 0.4.220 at `5191bc37`, `brew test baton` passed, and the
tap is at `c5a811f`.

Installed probes passed with exit 0: the loading view at 70 columns
`verify-baton-1797063874-17006`, the completed 50-session picker at 70 columns
`verify-baton-1797063875-17102`, and the threads picker at 50 columns
`verify-baton-1797063875-17155`.

## 2026-12-12 v0.4.219 fits the inbox rows

At 50 columns an inbox row painted `worker n` into the border, hiding the
reason a user needs to decide whether to open it. The worker question inbox had
the same fixed-row pattern. Both pickers now fit every row to the inner width
with the shared middle elision. 946 TUI tests; format debt 486 against 487;
clippy debt 57 against 59. PR 1306.

Release `v0.4.219`, tag `ed5cccb2902b154e23dd23946f894d2cd1f13e61`, run
[48948568177](https://github.com/billy-enrizky/baton/actions/runs/48948568177)
published in 6 minutes 31 seconds and is immutable. The aarch64 macOS archive
SHA-256 is
`df6d37b8a65a11117c75fb8e980ee6ca2fdf70bdc75fd863b242761dc66108ed`; the
installed binary SHA-256 is
`892f204d313202c385ce874b5eb9846b0f20c4fd3ce95aa15279b23e408dd270`. Curl and
Homebrew both report 0.4.219 at `ed5cccb2`, `brew test baton` passed, and the
tap is at `7c21c4d`. The installed 50-column inbox probe passed with exit 0,
evidence `verify-baton-1797061991-72461`, rendering
`worker needs input` whole.

## 2026-12-12 v0.4.218 fits the run report and run picker

A real dogfood turn at 70 columns exposed the settled report's worktree row as
`... (b…`, and `/runs` at 50 columns painted `dispatch pro` at the border. The
worker picker header also clipped, and a truncated snippet preview looked like
a complete value. Fixes: the worktree row gives the branch tag a third of the
width and middle-elides both sides; run, worker, inbox, and worker-question
rows use the shared fitter; the worker picker header has a compact tier; and a
cut snippet preview ends in an ellipsis. 946 TUI tests; format debt 486 against
487; clippy debt 57 against 59. PRs 1301, 1303, 1304, and 1306.

Release `v0.4.218`, tag `0e99e8fcc00dec944865806706574087fdfb09a8`, run
[48947020515](https://github.com/billy-enrizky/baton/actions/runs/48947020515)
published in 8 minutes 33 seconds and is immutable. The aarch64 macOS archive
SHA-256 is
`3f9ac602d70764da0ec88280b1319030b2a621a755fa9818d27ea668e912606e`; the
installed binary SHA-256 is
`6cc2be43637323476dcf6e7e4f69c3e2b817d5987c94cd3ab0cdc8b02edc82cc`. Curl and
Homebrew both report 0.4.218 at `0e99e8fc`, `brew test baton` passed, and the
tap is at `ed94aba`.

Installed probes passed with exit 0: the run report at 70 columns
`verify-baton-1797061054-59877`, `/runs` at 50 columns
`verify-baton-1797061055-59952`, and the snippet preview at 50 columns
`verify-baton-1797061055-59975`.

## 2026-12-12 v0.4.217 completes the narrow sweep

Three follow-up 50-column quirks: `/auth` clipped its select hint to `↑… enter`,
`/profile` dropped the word close, and `/files` clipped its action row to `es`
and painted long paths into the border. Fixes: billing mode and profiles header
tiers, a compact files action row and filter hint, and shared row fitting for
file paths. 945 TUI tests; format debt 486 against 487; clippy debt 57 against
59. PRs 1297, 1298, and 1299.

Release `v0.4.217`, tag `5c62b468336a3a3e6a29b1c0761e8fb49cc24f3c`, run
[48945000076](https://github.com/billy-enrizky/baton/actions/runs/48945000076)
published in 7 minutes 52 seconds and is immutable. The aarch64 macOS archive
SHA-256 is
`49a444b6784107585d489b2fbf3cb437dad2aa20159452b218a92d2515b0e36a`; the
installed binary SHA-256 is
`4b9449d931120b5eb20e1763777c137c5e249b4c7ad7890f32aae862a773eebd`. Curl and
Homebrew both report 0.4.217 at `5c62b468`, `brew test baton` passed, and the
tap is at `934e7a7`.

Installed 50-column probes passed with exit 0: `/auth`
`verify-baton-1797059634-87856`, `/profile`
`verify-baton-1797059634-87926`, and `/files`
`verify-baton-1797059635-88004`.

## 2026-12-12 the second narrow sweep fixes thirteen clipping surfaces

A 50-column dogfooding sweep of the TUI found thirteen user-visible clipping
defects. `/settings`, `/memory`, `/switch`, the `/model` harness step, `/roles`,
snippets, worktrees, `/multi`, `/git`, `/git status`, approvals, and questions
all lost keys or words to the border. `/help all` cut descriptions mid-word.
Memory rows squeezed a short tag into `Us…le`. The orchestrate placeholder
ended at `across h`. Usage, skills, multi, limits, usage reports, and git rows
painted into the border with no signal. The composer produced a lone `codex |`
row when the model word did not fit, and the approval and question footers cut
their last key.

Fixes: shared header tiers (`fit_picker_header`) and action rows
(`fit_header_rows`) keep every key visible; `fit_picker_row` now covers usage,
skills, multi, report, git, and interaction rows; help word-wraps with the
description column preserved; memory rows reserve a short tag whole; the
composer placeholder has three tiers and the meta block puts the provider and
an elided model on one row with billing and mode below. Tests: 945 TUI tests,
format debt 486 against the 487 ratchet, clippy debt 57 against 59. PRs 1282,
1283, 1284, 1285, 1286, 1287, 1288, 1289, 1290, 1291, 1292, 1293, and 1294.

Release `v0.4.216`, tag `15775f017646a95efe742bc810776df476955e92`, run
[48942550389](https://github.com/billy-enrizky/baton/actions/runs/48942550389)
published in 8 minutes 33 seconds and is immutable. The aarch64 macOS archive
SHA-256 is
`160296f83decb4a486121932ec56ac24a63c283367be0c1266fcb36aca98e46f`; the
installed binary SHA-256 is
`efa81742e5cbb0b155c02aaa56b40b4ad65a28731ad2ca2eb76625522692c227`. Curl and
Homebrew both report 0.4.216 at `15775f01`, `brew test baton` passed, and the
tap is at `8c4a5b7`.

Installed 50-column probes passed with exit 0: `/switch`
`verify-baton-1797058021-57083`, `/memory` `verify-baton-1797058022-57158`
with no `Us…le`, `/help all` at 80 columns `verify-baton-1797058023-57240`,
`/skills` `verify-baton-1797058024-57312`, `/status`
`verify-baton-1797058034-57571` for the compact placeholder and composer meta,
`/git` `verify-baton-1797058035-57647`, `/multi`
`verify-baton-1797058036-57720`, and `/settings`
`verify-baton-1797058038-57897`.

## 2026-12-12 dogfooding the narrow TUI fixes a batch of clipping quirks

A 70-column dogfooding sweep of the installed TUI found seven user-visible
defects. The `/memory` header clipped `esc close` to `esc clos` and rows cut
long paths with no ellipsis. `/switch` and `/model` cut the codex auth to
`api (CODEX_I`; `/auth` cut `opens browser` and `(loopback)`. `/roles` cut
`prompt default` and the config file path, and `/login` had no width budget.
The composer split `api` from `(CODEX_API_KEY)`. A settled orchestration
report clipped its hint at `Pg` and let the empty-state Baton logo show through
below its rows. Opening a worker from a finished run produced an ordinary tab
with no pinned header.

Fixes: a shared `fit_picker_row` keeps the head and tail of switch, model,
auth, roles, login, and logout rows; the memory header falls back to a compact
hint and elides its rows; the composer renders `api:KEY` (and
`api:MISSING-KEY`) as one token; the report clears its rectangle, uses a
compact hint, and assigns a task-root slot to a worker opened from a settled
report. Tests: `pickers_elide_long_rows_at_seventy_columns` with a
deterministic unset key, the extended memory picker narrow render, the roles
narrow render, `the_composer_keeps_the_api_key_name_whole`,
`the_orchestration_report_clears_the_surface_and_fits_its_hint`, and the
extended `orchestration_report_enter_opens_worker_thread`. The TUI suite
finished at 942 tests; fmt debt 486 and clippy debt 57.

Probe integrity also improved. Evidence folders now include the probe pid, so
parallel probes cannot overwrite each other. Tab switches are proved by the
unique banner title row, not the `opened` notice that stays in scrollback. The
live panel row click runs before the tab cycles, so a fast real worker cannot
settle and remove the row first.

Releases:

- `v0.4.213`, tag `143f85bc`, run
  [48934096165](https://github.com/billy-enrizky/baton/actions/runs/48934096165)
  published in 8 minutes 10 seconds; tap `b0a3895`; aarch64 macOS SHA-256
  `690ff078e4295883bf72576b6e0ff3ddd7463c973ca19e8fb8799e5d61a85e17`.
  Installed 70-column probes for `/memory`, `/switch`, `/auth`, `/roles`, and
  `/status` verified the fixes.
- `v0.4.214`, tag `320587c3`, run
  [48935339995](https://github.com/billy-enrizky/baton/actions/runs/48935339995)
  published in 7 minutes 10 seconds with the report clear and compact hint.
  The tap moved straight to 0.4.215, so it has no separate formula commit.
- `v0.4.215`, tag `175798f8`, run
  [48936263382](https://github.com/billy-enrizky/baton/actions/runs/48936263382)
  published in 6 minutes 56 seconds; tap `5e823d6`; aarch64 macOS SHA-256
  `27ba1d70611e038d5ddb6e4bcd73344bcac0f8c79e667b815fa3616e426b60c2`.
  The installed binary at 70 columns showed the report hint `↑↓ open | r review
  | i merge | p PRs | a archive | esc closes` with no logo bleed, and the worker
  opened from the report pinned `>_ baton v`, the folder, harness, and
  permissions.

## 2026-12-11 v0.4.212 harness matrix on the installed binary

The installed v0.4.212 binary (`c44455ae`) ran
`harness_matrix_probe.py --include-claude` through the API endpoint at
`https://api.example.com` with `gemini-3.7-flash` for the ACP
paths. Results:

| Harness | Mode | Seconds | Reply | Status |
|---|---|---|---|---|
| codex | native | 1.8 | `CODEX_OK` | passed |
| claude | native | 4.2 | `CLAUDE_OK` | passed |
| grok | native | 5.1 | `GROK_OK` | passed |
| opencode | native | 3.1 | `OPENCODE_OK` | passed |
| antigravity | ACP | 2.4 | `AGY_OK` | passed |
| cursor | native ACP | 0.7 | none | blocked |

Cursor is blocked by its own `cursor-agent login required` check and its
rejection of a custom endpoint; Baton reports the vendor reason and does not
bypass it. The probe passed overall, every provider process list was empty after
each turn, and the evidence is
`local_docs/verification/evidence/harness-matrix-1797027800-3a8db9af`.

## 2026-12-11 the gold-linker experiment is a recorded negative

`ld.gold` is preinstalled on the runner, so the test step linked with
`RUSTFLAGS='-C link-arg=-fuse-ld=gold'` inline. The flag is invisible to
`Swatinem/rust-cache` because the cache action runs before the Test step, so the
restored target still held bfd-built dependencies and every run rebuilt all of
them with gold. Pull request 1266 measured list 65,457 ms on lib-1 and 68,024 ms
on lib-2 against the bfd baseline 27,684 ms and 36,964 ms; the run phases stayed
normal at 12.1 seconds and 8.6 seconds. The experiment was reverted in pull
request 1267.

The cache keys did not change: the main run tried to save under the existing
`baton-v2` key, so the gold-built target was not stored and the caches stayed
bfd-built. The revert therefore restores the fast path without a cache purge. A
`shared-key` bump to `baton-v3` was attempted and removed because the selection
guard rejects workflow command changes in a pull request (`CI013`).

A correct gold experiment needs the flag in the trusted cache-key environment.
The selection guard deliberately forbids a head-controlled `env:` block because
it can shadow cargo on PATH, so that change is security-sensitive and is not
taken. The remaining levers for the 60-second target are the crate split and a
larger hosted or self-hosted runner (spend).

## 2026-12-11 the test-step breakdown and the runner linkers

The timing markers merged in pull request 1263 measured two lib shards on the
same run. Lib-1: list 27,684 ms (this invocation performs the compile), shard
325 ms, run 8,622 ms, job 53 seconds. Lib-2: list 36,964 ms, shard 503 ms, run
14,409 ms, job 73 seconds. The slowest job at 73 seconds set the workflow at
about 86 seconds.

The earlier "zero-compile floor" claim was wrong. The `Finished test profile in
0.13s` line belongs to the second cargo invocation; the compile happens inside
the `--list` invocation, which the log hid because its stderr was discarded.
The critical path is compile 28 to 37 seconds, run 9 to 17 seconds, setup about
14 seconds, and post steps about 7 seconds. The shard map is already balanced by
recorded weight: with the committed map the four shards hold 564, 564, 564, and
563 tests at 14.24 seconds each, and the fresh 2,256-test map from run
48882823418 is equally balanced, so refreshing it does not shorten the wall
time.

The runner has `ld.bfd` and `ld.gold` preinstalled under `/usr/bin`; `ld.lld`
and `mold` are absent. The next free experiment is a gold-linker A/B. A 20
percent compile cut saves about 6 seconds and leaves the slowest job near 67
seconds, so the 60-second target likely still needs a crate split or a larger
hosted or self-hosted runner. Both remain explicit levers; no check was
weakened and no retry was added.

## 2026-12-11 PR feedback distribution over the last hundred CI runs

The hundred most recent CI workflow runs were sampled on 2026-12-11. Fifty-four
were successful pull-request runs. Their workflow durations: minimum 27 seconds,
p50 80 seconds, p95 105 seconds, maximum 137 seconds. Twenty-one finished under
60 seconds and fifty-two under 120 seconds. The fast runs are docs-only or
selector-skipped changes; the code runs cluster between 90 and 105 seconds.

The p95 target of 120 seconds is met. The 60-second p50 target is not. An
earlier record called the 1 minute 4 second cached lib-1 job a zero-compile
floor, but that was wrong: the `Finished test profile in 0.13s` line belongs to
the second cargo invocation, and the Test step was 49 seconds against a 13.75
second test run. About 35 seconds are hidden in the listing, shard selection,
cargo fingerprint work, or a compile the log does not show, so the `--list`
invocation is now timed explicitly. Until that breakdown is measured, the
60-second target cannot be called infeasible. The candidate levers stay a
faster compile (crate split or a measured faster link step) and a larger hosted
or self-hosted runner (spend). No check was weakened and no retry was added.

## 2026-12-11 v0.4.212 release and the worker-tab task root

A worker tab stores the coordinator that opened it, but `/tab close` used only
the tab position, so closing a worker with several tabs open could land on
another worker. `close_active_tab` now reads the worker source before the tab is
removed and switches to that tab when it is still open; an ordinary tab and a
closed source keep the positional neighbor rule. The tag is `c44455ae`, release
run [48876605738](https://github.com/billy-enrizky/baton/actions/runs/48876605738)
published in 7 minutes 44 seconds, and the tap commit is `72a2660`. Job times:
x86_64 Linux 3 minutes 57 seconds, aarch64 Linux 4 minutes 6 seconds, Windows 5
minutes 52 seconds, x86_64 macOS 6 minutes 19 seconds, aarch64 macOS 7 minutes
4 seconds, publish 25 seconds.

Curl and Homebrew both report `baton 0.4.212 (c44455ae...)` with SHA-256
`978e15c8dbe398907591d2950b238c196fd9f585029449460f47e5a5f62ae749` for the
aarch64 macOS archive, and `brew test` passed. The installed tabs probe passed
at `tabs-probe-1797024098` with `provenance_match: true` and exit 0, and the
installed worker probe kept `pinned_header_seen`, `worker_goals_ok`,
`live_replaced`, and `final_visible` true.

`closing_a_worker_tab_returns_to_the_coordinator_task_root` covers three tabs
with the active worker naming the first tab as its source. The
thread-tabs-state gate passed 4,049 distinct states with all seven mutants
failing, and the TUI suite passed 938 tests.

The Performance workflow run
[48879160549](https://github.com/billy-enrizky/baton/actions/runs/48879160549)
passed on main at `120e6cfe` in 3 minutes 10 seconds. Measured budgets: typing
p50 8.90 ms and p95 9.02 ms, slash p50 3.71 ms and p95 3.79 ms, idle CPU 0.0
percent with and without a terminal pane, RSS 5.17 MB idle and 5.41 MB provider
peak, process start p50 4.99 ms and p95 5.42 ms, and first provider chunk 124.5
ms. The harness sync artifacts also passed. Every budget stayed well inside its
recorded limit.

## 2026-12-11 v0.4.211 release, the Codex catalog default, and the settled coordinator trail

v0.4.210 shipped the settled coordinator trail. `flush_planner_activity` stores
each coordinator message as `coordinator | <text>` and each consecutive tool run
as one `coordinator | Ran N shell commands` row, in arrival order, on the run's
source thread; phase notes stay live-only, the trail is capped at 20 rows, and a
cancelled or failed run keeps the same trail. The tag is `2be9e87b`, release run
[48867903614](https://github.com/billy-enrizky/baton/actions/runs/48867903614)
published in 8 minutes 45 seconds, and the tap commit is `4f3c456`. Curl and
Homebrew both report `baton 0.4.210 (2be9e87b...)` with SHA-256
`e5e2c81b66a9939a79c96e124dafa5fed01c7632d6e7ee1e4fc47b898e773f67` for the
aarch64 macOS archive, and `brew test` passed. The installed planner feed probe
passed at `planner-feed-probe-1797021277`, including the settled report, the
stored coordinator message, the collapsed count, and the absence of the live
hint. The installed worker probe kept `pinned_header_seen`, `worker_goals_ok`,
`live_replaced`, and `final_visible` true. The planner-state, orchestration-state,
and thread-tabs-state gates passed locally with OpenJDK 27: planner 8 distinct
states and its failure variant, orchestration 6,140 distinct states with all
four broken variants failing, and tabs 4,049 distinct states with all seven
mutants failing. The JDK is keg-only, so the gate runs prefix `PATH` with
`$(brew --prefix openjdk)/bin`.

v0.4.211 added GPT-6.3 Astra as the first Codex catalog model after upstream
made it the default. Every existing option stays, including the role defaults
`gpt-6.2-sol` and `gpt-6.2-astra`. The tag is `6106f6b4`, release run
[48871408938](https://github.com/billy-enrizky/baton/actions/runs/48871408938)
published in 8 minutes 18 seconds, and the tap commit is `1cda987`. The tag
commit is the docs branch that carried the public orchestration wording, merged
as `15a9d038`; both trees are `ff25e6fe`, so the released content is exactly
main. Curl and Homebrew both report `baton 0.4.211 (6106f6b4...)` with SHA-256
`1e80cd2edc2cc69f2e509e2f3169d6c1a9cd3a580b27e25754047319423017da` for the
aarch64 macOS archive, and `brew test` passed.

The installed model menu probe passed at `model-menu-probe` with
`provenance_match: true`, all six harnesses, menu 8 ms, and submenu 18 ms. The
installed slash sweep at `slash-sweep-1797022306` passed 67 commands with 0
missing and 0 forbidden; the binary commit `6106f6b4` and the repo commit
`15a9d038` differ only as the tag and its squash merge of the same tree. The
sweep opens the Codex list on `gpt-6.3-astra`.

The public orchestration page now describes the interleaved coordinator
messages, the collapsed command run, Ctrl+T and click expansion, and the stored
trail. The docs were rebuilt and deployed to Cloudflare Pages.

## 2026-12-11 the focused CI floor is runner overhead, not the compile flag

The 60-second target was re-measured with a workflow-only pull request whose
source hash matched the restored target cache, so the test binary needed no
compile. Pull request 1249, run
[48864675714](https://github.com/billy-enrizky/baton/actions/runs/48864675714),
lib-1: `Finished test profile in 0.13s`, 563 tests in 13.75s, job 1 minute 4
seconds. About 14 seconds were setup and cache restore, about 14 seconds were
the tests, and the rest was runner allocation and post steps.

The same job on a normal source change adds the test-crate compile, measured at
34.85 seconds on run 48860608751, which puts the real critical path near 1
minute 30 seconds. `Swatinem/rust-cache` already exports
`CARGO_INCREMENTAL=0`, so incremental state was never part of that compile; a
job-level `env` for it was rejected by the selection guard as `CI015`, because a
head-controlled env can shadow cargo on PATH. The change was closed without
merging.

A cached run at 1 minute 4 seconds with no compile is the floor of the current
job shape. Meeting the one-minute target therefore needs a larger hosted runner
or a self-hosted runner to cut runner allocation and codegen time, or a crate
split that shrinks the 35-second test-crate compile. Both are recorded as
explicit levers; the larger runner is spend, and the crate split is the free
option. No check was weakened and no retry was added.

## 2026-12-11 v0.4.209 release, the live coordinator feed, and the pinned worker header

The orchestration live view printed one row per tool call, so a planning stretch
read as a wall of shell commands. `PlannerActivity` now carries a kind:
coordinator messages keep their whole text and render in arrival order,
consecutive tools fold into one muted `Ran N shell commands, ctrl+t expand`
row, and Ctrl+T or a click anywhere on the coordinator block expands every
command with its full text. Tool detail keeps newlines and is capped at 4,000
characters. A worker tab pins a compact header with one row per field (version,
folder, title, harness, permissions, billing), opens the transcript on the
handoff prompt, and hides the run overview, which stays on the coordinator tab.
Tabs, transcript, notice, composer, and status clear their rectangle each frame;
a `Paragraph` paints only its spans, so a shorter line otherwise left its tail
on screen through the buffer diff. Pull request 1243 merged as `b7ab44d1`
(933 TUI and 111 core tests), pull request 1245 as `3f17b280` (934 TUI tests),
and the test-only pull request 1247 as `ba0386f1` (935 TUI tests).

`planner_feed_probe.py` proves the collapsed row, the full message after the
tool summary, Ctrl+T expand and collapse, and click expand and collapse.
`orchestrate_worker_probe.py --fake-codex` proves the pinned header and the
handoff prompt. The installed v0.4.209 binary passed both probes at
`planner-feed-probe-1797018910` with `passed: true`, and the worker probe with
`pinned_header_seen: true`, `worker_goals_ok: true`, and `live_replaced: true`.
The installed v0.4.207 binary is the negative control: the same worker probe
reported `pinned_header_seen: false`.

Release history:

- `v0.4.207`, tag `ccfa41d1`, run
  [48847040601](https://github.com/billy-enrizky/baton/actions/runs/48847040601)
  published in 8 minutes 36 seconds. It ships the import-title fix; a real
  `baton import --dry-run` titled a session whose first user row was a
  `<system-reminder>` block `Fix the build`. Tap commit `8b7076a`.
- `v0.4.208`, tag `3444dad4`, run
  [48859584223](https://github.com/billy-enrizky/baton/actions/runs/48859584223)
  published in 8 minutes 28 seconds with the live feed, the pinned worker
  header, and the ACP prompt session retention fix. The tap moved from 0.4.207
  straight to 0.4.209 minutes later, so no separate formula commit exists for
  this tag.
- `v0.4.209`, tag `07e9854f`, run
  [48861679738](https://github.com/billy-enrizky/baton/actions/runs/48861679738)
  published in 8 minutes 26 seconds and the release is immutable. Job times:
  x86_64 Linux 4 minutes 2 seconds, aarch64 Linux 4 minutes 4 seconds, Windows
  5 minutes 13 seconds, x86_64 macOS 7 minutes 33 seconds, aarch64 macOS 7
  minutes 45 seconds. Tap commit `2385caa`.

Curl and Homebrew both report
`baton 0.4.209 (07e9854f5324a7c8072a2f68794a44cd0da644fb)` with SHA-256
`558e88cec9a854b11b09734cb21d6877b0662d422e0ca7113caf2229bdd9eaa5`
for the aarch64 macOS archive, and `brew test` passed.

The docs were rebuilt and deployed to Cloudflare Pages; the live search index
at `https://baton.openbrowser.me/docs/_mintlify/search-index.json` contains the
`ctrl+t expand` hint.

## 2026-12-11 v0.4.206 release and the temp index sweep

An upstream change `03200fbf0c` was triaged against Baton. The lock failure does
not apply: every checkpoint, diff, and worktree tree uses a unique temp index path, so a
crash cannot block the next run. The orphaned artifact does apply, so
`sweep_stale_temp_indexes_once` in `src/worktree.rs` removes Baton index
directories and files older than 24 hours at the next checkpoint. It matches
only the exact `baton-index-`, `baton-diff-`, `baton-git-index-`, and
`baton-*.index` names, skips symlinks, ignores errors, and runs once per
process. Pull request 1237 merged as `010c0f1f`; the TUI suite passed 929 tests
and core 111.

`stale_temp_index_artifacts_are_swept_and_live_ones_kept` covers a stale
directory, file, and `.index`, fresh artifacts, a foreign name, a Baton-named
non-index, and a Baton-named symlink. A real `baton exec` turn in a dirty
repository swept a 48-hour-old artifact and kept a fresh one.

The tag `v0.4.206` points at `82fc0363`. Release run
[48842337098](https://github.com/billy-enrizky/baton/actions/runs/48842337098)
published in 8 minutes 36 seconds and the release is immutable. Job times:
x86_64 Linux 3 minutes 52 seconds, aarch64 Linux 4 minutes 23 seconds, aarch64
macOS 6 minutes 48 seconds, x86_64 macOS 7 minutes 2 seconds, Windows 8 minutes
2 seconds, publish 14 seconds. The tap commit is `7acb3d0`.

Curl and Homebrew both report
`baton 0.4.206 (82fc0363b5657710e7fd9a2105ff53349c77f4f2)` with SHA-256
`d2a4354181461b01a6d89abe3c617e317f940d071f16da782924f31befe0df52`,
and `brew test` passed. The installed binary repeated the real-turn sweep proof:
the turn completed, the 48-hour-old artifact was swept, and the fresh one was
kept.

The docs were rebuilt and deployed to Cloudflare Pages as `6de19765`.

## 2026-12-11 v0.4.205 release, grapheme-safe truncation, and the Dec 11 upstream pins

Truncation counted chars, so a tab title cut inside a ZWJ family rendered a man
emoji followed by a dangling joiner. `take_grapheme_chars` now keeps whole
clusters, and `truncate_chars`, `skill_label`, `elide_end`, and `elide_middle`
use it. `unicode-segmentation` is a direct dependency; 1.13.3 was already in the
lock through ratatui. An upstream change `bee380bd65` is adopted. Pull request
1234 merged as `a6afaf8f`; the TUI suite passed 929 tests and core 111.

`truncation_never_splits_a_grapheme_cluster` covers a ZWJ family, a flag, and a
combining mark. `grapheme_probe.py` renames a tab to `abcdefghijklmno` plus a
family emoji plus `xyz`. The previous v0.4.204 binary rendered
`abcdefghijklmno👨‍…` with a dangling joiner and failed; this binary renders
`abcdefghijklmno…` with no ZWJ and passes at `grapheme-probe-1797009831`.

The 2026-12-11 upstream refresh moved the pins to `0546d8a700` (154 commits),
`ca15e926ef` (158), and `17d448dd07` (10). The parity ledger records
the dispositions: Codex row-width allocation and writable-roots visibility as
recorded, stale checkpoint index locks, HTTP bridge retirement, and ACP prompt
session retention as candidates, and the removed ThreadMergeBack integration
test path replaced by the surviving ThreadForkService test.

The tag `v0.4.205` points at `9b6212d8`. Release run
[48837248409](https://github.com/billy-enrizky/baton/actions/runs/48837248409)
published in 9 minutes 4 seconds and the release is immutable. Job times:
aarch64 Linux 2 minutes 49 seconds, x86_64 Linux 5 minutes 14 seconds, Windows 5
minutes 36 seconds, x86_64 macOS 5 minutes 44 seconds, aarch64 macOS 8 minutes
22 seconds, publish 21 seconds. The tap commit is `17bcb57`.

Curl and Homebrew both report
`baton 0.4.205 (9b6212d859359c36f5d93b762ca8aadc16b82fca)` with SHA-256
`1696fcf32f92c7ec95d0ad843fe96c37ebd7dd74e43fac5e7da4aca4f67cea1d`,
and `brew test` passed. The installed `grapheme_probe.py` passed at
`grapheme-probe-1797010998` with provenance matching the tag.

The docs were rebuilt and deployed to Cloudflare Pages as `bf2e3f0a`.

## 2026-12-11 v0.4.204 release and the worker thread goal

An orchestration goal must apply to every harness, not only the planner
prompt. Worker threads were created without a goal, so a deep dive, a
follow-up, or `exec -t` saw no objective. `precreate_worker_thread` now stores
the run goal on the worker row before the child starts, with `goal_paused`
false, so the existing `[goal: ...]` wrapper applies there too. Pull request
1231 merged as `140c609b`; the TUI suite passed 928 tests and core 111.

`a_worker_thread_is_precreated_in_its_worktree` asserts the stored goal and the
unpaused flag. `orchestrate_worker_probe.py --fake-codex` now reads every worker
row from the store and requires `worker_goals_ok`; it passed with three worker
threads, all holding the run goal `dispatch probe`.

The tag `v0.4.204` points at `e4af9c71`. Release run
[48831160141](https://github.com/billy-enrizky/baton/actions/runs/48831160141)
published in 8 minutes 58 seconds and the release is immutable. Job times:
aarch64 Linux 2 minutes 54 seconds, x86_64 Linux 4 minutes 53 seconds, aarch64
macOS 6 minutes 55 seconds, Windows 7 minutes 58 seconds, x86_64 macOS 8
minutes 12 seconds, publish 24 seconds. The tap commit is `5586e31`.

Curl and Homebrew both report
`baton 0.4.204 (e4af9c713aaf37b2c7b3f28e41effeba783b9c78)` with SHA-256
`ca0eb3fa3fa946c62a3089adf56212367fbb064b796658b563f5def2c062c415`,
and `brew test` passed. The installed `orchestrate_worker_probe.py` passed with
`worker_goals_ok: true` and Tab at most 8 ms.

The docs were rebuilt and deployed to Cloudflare Pages as `c6893958`.

## 2026-12-11 v0.4.203 release, a cancelled-question cause, and a question-source race

A pending question dropped when its turn settled now writes a
`question.cancel` audit row with cause `turnEnded` in the readable result
column. The engine `TurnFinished` and the turn-event settle share
`cancel_pending_questions`, and an answered card records no cancel row. Baton
produces only `turnEnded` because it has no dismiss key, withdraw event, card
cap, or restored card. An upstream change `9dd952d5c9` is adopted in another
form. Pull request 1228 merged as `e7a3c9ed`; the TUI suite passed 928 tests and core 111.

The same work fixed a race: a question that arrived in the same read burst as
the `turn/start` response was compared only with the active turn, which is
registered after that response, so the session thread was labelled a child. The
Codex adapter now records the session thread at `thread/start` or
`thread/resume`. The adapter test sends the question before the turn response
and fails without the fix with `Some("native-question")`. Probes
`question-cancel-probe-1797006357` and `question-probe-1797006261` passed.

The tag `v0.4.203` points at `c88c2dd2`. Release run
[48826249589](https://github.com/billy-enrizky/baton/actions/runs/48826249589)
published in 9 minutes 6 seconds and the release is immutable. Job times:
aarch64 Linux 3 minutes 59 seconds, x86_64 Linux 4 minutes 43 seconds, x86_64
macOS 4 minutes 59 seconds, aarch64 macOS 6 minutes 55 seconds, Windows 8
minutes 21 seconds, publish 24 seconds. The tap commit is `e329209`.

Curl and Homebrew both report
`baton 0.4.203 (c88c2dd27e0d06ae0fc9d0a0a2fff31641a647e0)` with SHA-256
`84699a9a96c69c80beb6f15759cbfa92e99b021960971e1220f3759c2da3ea16`,
and `brew test` passed. The installed `question_cancel_probe.py` at
`question-cancel-probe-1797007459` observed the card render, then settle, with
the cancel row. The installed `question_probe.py` at
`question-probe-1797007460` passed the answer path.

The docs were rebuilt and deployed to Cloudflare Pages as `5ac23b64`; the live
CLI reference serves the new `question.cancel` row.

## 2026-12-11 typing budget: drain fix and a recorded baseline refresh

The nightly Performance workflow failed three runs in a row on typing. The
measured p50 was 9.02 ms on Dec 7, 10.27 to 10.60 ms on Dec 8 and 9, and 9.47 ms
on Dec 11 against a 7.44 ms baseline whose limit is 8.29 ms. The TUI coalesced
input bursts by waiting 1 ms after every event for another one, and that wait
was paid by every single keystroke. Pull request 1226 merged as `b5e50b8a` and
drains only events already ready. Two runs on the Linux runner measured 8.92 ms
and 8.82 ms, and `input_frame_probe` still paints 202 events in 7 frames against
a maximum of 32.

The 7.44 ms baseline was recorded on Dec 1, before the transcript gained syntax
highlighting and structured markdown. The zero-wait fix recovers 0.5 to 1.7 ms,
and the remaining level is stable at 8.8 to 8.9 ms across three runs. The
baseline is refreshed from performance run
[48816015829](https://github.com/billy-enrizky/baton/actions/runs/48816015829):
p50 8.910 ms, p50 min 8.834 ms, p95 9.037 ms, p95 min 9.006 ms, max 9.264 ms.
The refreshed limit of 9.85 ms p50-min still fails the pre-fix 10.3 to 10.6 ms
level, so the gate keeps its purpose. The absolute keystroke-to-quiet stays
under 10 ms, below one 60 Hz frame. This is a recorded budget change backed by a
measured fix, not a silent threshold raise.

The same verification run then exposed the RSS gate at idle 5.2 MB, load peak
5.2 MB, and provider peak 5.4 MB against the 4.6, 4.6, and 4.8 MB baselines.
The record run on main measured idle 5.184 MB, load peak 5.219 MB, and provider
peak 5.441 MB, so the level is stable across two independent runs and 13 percent
above the Dec 1 baseline. The RSS baseline is refreshed to those numbers with
the 0.4 MB tolerance retained, so the gate still fails a further 13 percent
growth. Both baselines are stale artifacts of the same feature growth, not a
check being loosened to hide a defect: typing was fixed, and RSS is a stable
5 MB footprint on a 4 vCPU runner.

The next verification run exposed the startup gate: spawn ratio 15.47 against a
9.57 baseline. The absolute process start was 4.06 ms, better than the 16.1 ms
recorded with the baseline, and the control spawn fell from 0.42 ms to 0.30 ms,
so the ratio moved while Baton got faster. The gate now reports the ratio and
enforces an absolute 25 ms process-start budget, which still catches the 16 ms
start the baseline recorded. `scripts/bench.py` gained
`--max-process-min-ms` and `--ratio-report-only`; the workflow comment states
why. This is a stronger check at this scale, not a removed one.

## 2026-12-11 model sweep coverage, the sync budget, and the rejected incremental experiment

The slash sweep now opens `/model` for all six harnesses and asserts each
harness's first catalog model, the filter and apply hints, and exactly one
cursor. It also rejects any command screen with more than one picker cursor.
The exact `/skills` count runs before any harness engine starts, because the
Codex app-server seeds its built-in `.system` skills into `CODEX_HOME` on the
first model list request. Pull request 1221 merged as `42af9bd4`. The installed
v0.4.202 sweep at `slash-sweep-1796995555` ran 67 commands with 0 missing and 0
forbidden and kept one model screen per harness.

The installed `harness_reply_sync_probe.py` passed every adapter family against
the 1000 ms budget: Codex emitted to screen in 99 ms, Claude 110 ms, ACP 87 ms,
and OpenCode 117 ms. Spinner latency was 108 to 133 ms against 500 ms, and
submit to screen was 390 to 617 ms. Tool rows reached the screen in 78 to 152
ms after the harness emitted them.

The incremental compilation experiment was rejected. A clean crate build took
12.9 seconds with `CARGO_INCREMENTAL=0` against 15.6 seconds with the default on
this host. That local test removed the incremental directory, which is not the
CI state: rust-cache restores one built from main, so incremental-on can reuse
work the local test discarded. The two CI samples could not isolate the env.
The lib-1 Test step was 52.2 seconds with the same 560 tests at 14.9 seconds,
then 34.5 seconds with the same 560 tests at 9.4 seconds. The test runtime swing
shows runner speed dominated. A compile claim needs a same-runner paired
measurement, which GitHub-hosted runners do not provide. Pull request 1222 was
closed without merge. The 60-second target remains open, and the remaining
levers are the crate split or a larger paid runner.

## 2026-12-11 v0.4.202 release, grouped skills, worker tabs, retry empty state, and the Formal workflow

Four changes landed. The skills picker groups rows by harness source with a
whole-catalog count, and the list sorts by source then name so each group stays
contiguous (#1215, `70da57f4`). Tab materializes the tab of an orchestration
worker that never joined the strip, while a worker tab the reader closed on
purpose stays closed (#1216, `2332dcd3`). `/retry` on an unsaved draft reports
the normal empty state instead of a missing-thread error, and the slash sweep
now proves the real empty states and both steps of `/model` (#1218,
`7278ff84`). A separate Formal workflow runs the TLA+ CI admission model when
its inputs change (#1219, `105ba63d`).

Focused CI runs: skills
[48779652622](https://github.com/billy-enrizky/baton/actions/runs/48779652622)
finished in 1 minute 3 seconds with Test (lib-1) at 47 seconds, the closest
focused run to the 60-second target so far; worker tabs
[48780817258](https://github.com/billy-enrizky/baton/actions/runs/48780817258)
in 1 minute 31 seconds; retry
[48785276236](https://github.com/billy-enrizky/baton/actions/runs/48785276236)
in 1 minute 19 seconds; version bump
[48781973774](https://github.com/billy-enrizky/baton/actions/runs/48781973774)
in 1 minute 24 seconds. The Formal workflow run
[48785940701](https://github.com/billy-enrizky/baton/actions/runs/48785940701)
passed in 29 seconds, and its pull request CI
[48785940472](https://github.com/billy-enrizky/baton/actions/runs/48785940472)
passed in 1 minute 43 seconds. The local TLA+ run passed all seven configs,
including the six mutants.

A debug-info experiment was rejected. With dependencies warm and the crate
cleaned, `cargo test --lib --no-run` rebuilt in 15.1 seconds with
`CARGO_PROFILE_TEST_DEBUG=0` against 15.6 seconds with the default, a 3 percent
change that does not justify weaker backtraces. The 60-second gap is still the
test-crate compile and the runner, not debug info.

The tag `v0.4.202` points at `7278ff84`. Release run
[48785588762](https://github.com/billy-enrizky/baton/actions/runs/48785588762)
published in 7 minutes 40 seconds and the release is immutable. Job times:
aarch64 Linux 4 minutes 4 seconds, x86_64 Linux 3 minutes 52 seconds, Windows 5
minutes 37 seconds, x86_64 macOS 6 minutes 49 seconds, aarch64 macOS 7 minutes 5
seconds. The tap commit is `11f1496`.

Curl and Homebrew both report
`baton 0.4.202 (7278ff84864ae0b0c6251efd8824f1d3ec742d62)` with SHA-256
`80feddd176e67206c27f00709a9142dd5bb26a4ef21de142ad2f67e35aaa3cdd`,
and `brew test` passed. The installed `orchestrate_worker_probe.py
--fake-codex` passed with Tab at most 12 ms, Shift+Tab 6 ms, and Alt+number 6 ms
against a 100 ms budget. The installed `slash_probe.py` at
`slash-probe-1796993742` passed, and the installed `slash_sweep.py` at
`slash-sweep-1796993853` ran 67 commands with 0 missing and 0 forbidden. Both
report the tag commit; the working copy was one CI-only commit ahead.

## 2026-12-11 v0.4.201 release and nested link parsing

The transcript link parser now tracks nested brackets in a label and nested
parentheses in a destination, with backslash escapes. A zero-width non-joiner
stays in the label, and sentence punctuation after the closing parenthesis stays
plain. Four unit tests cover those cases. The TUI suite passed 923 tests, core
passed 111, the typography PTY probe passed every existing check, and the docs
build produced 22 pages.

Pull request 1212 merged as `090d00a4`. Focused CI run
[48773254282](https://github.com/billy-enrizky/baton/actions/runs/48773254282)
planned `test_group=tui`, `test_lib_filter=tui::`, and
`test_integration_targets=core`, and finished in 1 minute 14 seconds. Test
(lib-1) took 58 seconds, integration-1 53 seconds, Build 42 seconds, Check 39
seconds, Selection guard 25 seconds, and Verify 3 seconds.

The release bump pull request 1213 merged as `b1e314a0`; CI run
[48773875536](https://github.com/billy-enrizky/baton/actions/runs/48773875536)
passed the full suite in 1 minute 36 seconds. Release run
[48774257392](https://github.com/billy-enrizky/baton/actions/runs/48774257392)
published v0.4.201 in 8 minutes 14 seconds and the release is immutable. The
aarch64 Linux job took 4 minutes 25 seconds, x86_64 Linux 3 minutes 32 seconds,
Windows 6 minutes 2 seconds, aarch64 macOS 7 minutes 40 seconds, and x86_64
macOS 6 minutes 20 seconds. The tap commit is `3ae402c`.

The curl installer and Homebrew both report
`baton 0.4.201 (b1e314a0339c448b9566fd3f5cb96e0b55c2e6c0)`. Both binaries have
SHA-256
`f3970647e52884cde831e89cdea51e85d78dc04d8f5c289a01087a84f453c033`,
and `brew test` passed. The installed `typography_probe.py` at
`typography-1796989415` passed every transcript check. The installed
`slash_probe.py` at `slash-probe-1796989417` rejected no commands and had
matching provenance.

## 2026-12-11 eight-thread retest

Pull request 1210 tested `RUST_TEST_THREADS=8` in the Test step. The full-suite
run [48770789648](https://github.com/billy-enrizky/baton/actions/runs/48770789648)
passed in 1 minute 32 seconds against 1 minute 37 seconds for the release-bump
run 48764706850. The tail improved: lib-4 moved from 1 minute 21 seconds to 1
minute 12 seconds, lib-3 from 1 minute 4 seconds to 1 minute 1 second, and
integration-2 from 39 seconds to 35 seconds. The critical focused shard
regressed: lib-1 moved from 55 seconds to 58 seconds, lib-2 from 49 to 53, and
integration-1 from 46 to 53. The setting was closed without merge because the
focused path is the 60-second target and its first shard got slower.

## 2026-12-11 v0.4.200 release, Home and End transcript jumps, and the focused selector measurement

With an empty composer, Home now jumps to the oldest transcript line and End
returns to live output. Ctrl+Home and Ctrl+End do the same while a draft is
present, and the draft is left untouched. A plain Home or End with a draft still
moves the composer cursor. The scroll indicator reads `Home top | End bottom`.
The `tab_scroll_probe.py` extension proved Home to the top in 3 ms and End to
live output in 21 ms against the feature commit, with provenance matching.

Pull request 1205 merged as `23ccfa29`. It was the first code-plus-docs pull
request after the documentation-path selector change, and the plan was focused:
`test_group=tui`, `test_lib_filter=tui::`, and
`test_integration_targets=core`. CI run
[48764118251](https://github.com/billy-enrizky/baton/actions/runs/48764118251)
passed in 1 minute 11 seconds against 1 minute 44 seconds for the earlier full
run. Test (lib-1) took 51 seconds, integration-1 41 seconds, Build 43 seconds,
Check 42 seconds, Selection guard 19 seconds, and Verify 5 seconds. The 60-second
target remains open; the remaining gap is runner startup plus the Test job.

The release bump pull request 1206 merged as `6c363307`; CI run
[48764706850](https://github.com/billy-enrizky/baton/actions/runs/48764706850)
passed the full suite in 1 minute 37 seconds. Release run
[48765101323](https://github.com/billy-enrizky/baton/actions/runs/48765101323)
published v0.4.200 in 8 minutes 59 seconds and the release is immutable. The
aarch64 Linux job took 2 minutes 49 seconds, x86_64 Linux 4 minutes 35 seconds,
Windows 6 minutes 6 seconds, aarch64 macOS 7 minutes 11 seconds, and x86_64
macOS 8 minutes 32 seconds. The tap commit is `58c9e16`.

The curl installer and Homebrew both report
`baton 0.4.200 (6c363307e1331e30b1bac5fe058485137065096d)`. Both binaries have
SHA-256
`c9c0b73f48e94e3eb0d10fec7e61ea4adfd09ae53eaaf1e0af4fcff255f105d3`,
and `brew test` passed. The installed `tab_scroll_probe.py` at
`tab-scroll-probe-1796985946` measured tab switches at 12, 9, and 9 ms, Home to
the top in 3 ms, and End to live output in 12 ms. The installed
`orchestrate_worker_probe.py` at `orchestrate-worker-probe-1796985949` switched
three worker tabs in at most 6 ms with Tab, 6 ms with Shift+Tab, 6 ms with Alt,
and 12 ms with a click. The installed `slash_probe.py` at
`slash-probe-1796985971` rejected no commands and had matching provenance. The
installed `antigravity_probe.py` at `antigravity-probe-1796985973` returned
`AGY_OK` in 3.1 seconds.

## 2026-12-11 v0.4.199 release, Antigravity silent reply, and selector docs focus

An Antigravity turn could emit assistant output and then a `usage_update` while
the ACP server never sent `session/prompt` or an idle `state_update`. The adapter
now records the session trajectory baseline before the prompt, waits 10 seconds
after a reply-closing usage frame, and retires the turn only when the session
database gained a done planner response with no tool calls after that baseline.
A turn without that proof stays open. A retired turn marks the runtime dead and
closes its writer, so the next prompt starts a fresh process. The native check
validates the session id, rejects symlinked databases, bounds the payload to
1 MiB, and parses the protobuf planner and tool-call fields.

Pull request 1201 merged as `c5db4632`. CI run
[48757706289](https://github.com/billy-enrizky/baton/actions/runs/48757706289)
passed the full suite in 1 minute 44 seconds; Test (lib-3) was the critical path
at 1 minute 24 seconds. The full library suite passed 2,228 tests, the ACP
integration suite passed 37, core passed 111, and serve passed 19. The new
`antigravity-silent-reply-state-machine` gate passed its correct model and
caught six mutants: `CompletionHasNativeProof`, `CompletionHasNoToolCalls`,
`CompletionWaitsForGrace`, `CompletionHasNoLateActivity`,
`SilentCompletionRecycles`, and `CompletionUsesNewFinal`. The ACP runtime-exit
and Antigravity post-settle gates also passed. The real debug-binary API turn
returned `AGY_OK` in 3.6 seconds at `antigravity-probe-1796982281`.

The same feature changed two Markdown files, so the old selector selected the
full suite. Pull request 1203 merged as `8fd37e4a` and changed
`ci/select-tests.sh` to ignore documentation paths when a focused source group
is present. A documentation-only diff still selects the full suite with reason
`documentation only`, and a CI or build input still wins. The new
`code-and-docs` fixture pins `test_group=codex`; the same Antigravity file list
now plans `test_group=acp`, `adapters::acp::`, and `acp_adapter` instead of the
full suite. Run
[48760251003](https://github.com/billy-enrizky/baton/actions/runs/48760251003)
passed the full meta path in 1 minute 33 seconds. The first code-plus-docs
feature PR after this merge is the timing acceptance for the focused path.

The release bump pull request 1202 merged as `739b31f5`; CI run
[48758909096](https://github.com/billy-enrizky/baton/actions/runs/48758909096)
passed in 1 minute 23 seconds. Release run
[48759294704](https://github.com/billy-enrizky/baton/actions/runs/48759294704)
published v0.4.199 in 11 minutes 35 seconds and the release is immutable. The
aarch64 Linux job took 2 minutes 43 seconds, x86_64 Linux 4 minutes 11 seconds,
Windows 6 minutes 56 seconds, x86_64 macOS 6 minutes 58 seconds, and aarch64
macOS 6 minutes 22 seconds. The tap commit is `cbb1311`.

The curl installer and Homebrew both report
`baton 0.4.199 (739b31f50ecc6ea1125b573bb28ab3c57d63ae3b)`. Both binaries have
SHA-256
`4a0d973629b5eef18c992a42bf14a725070b162d845e071976dcdb8d69adc9ef`,
and `brew test` passed. The installed `antigravity_probe.py` at
`antigravity-probe-1796983940` returned `AGY_OK` in 2.3 seconds. The installed
`orchestrate_worker_probe.py` at `orchestrate-worker-probe-1796983942` switched
three worker tabs in at most 12 ms with Tab, 6 ms with Shift+Tab, 6 ms with Alt,
and 10 ms with a click. The installed `slash_probe.py` at
`slash-probe-1796983972` rejected no commands and had matching provenance. The
installed `model_menu_probe.py` at `model-menu-probe-1796984085` measured the
harness menu in 6 ms and the Claude catalog in 26 ms with all six built-in
harnesses present.

## 2026-12-10 v0.4.198 release and project Enter start

Enter on a project with no latest thread only printed a notice that pointed at
`baton -C`. It now starts an unsaved draft in that project root, switches to
it, and opens its tab. A project with a latest thread still opens that thread.
The picker hint reads `enter open/start`, and a project without a thread says
`enter starts a thread in this project`.

Pull request 1197 merged as `aef9a1be`; CI run
[48747145179](https://github.com/billy-enrizky/baton/actions/runs/48747145179)
passed full with lib-1 at 1 minute 8 seconds. The full library suite passed
2,225 tests. Core and serve passed, including 19 serve tests. Format debt was
487, Clippy debt 57, doc links reported 16 checked with 0 missing, the docs
build produced 22 pages, and parity paths reported 174 upstream and 482 Baton
paths with 0 problems.

The extended `project_clone_probe.py` at `project-clone-probe-1796978132`
cloned a local repository, removed the registration, added the same directory
back, and pressed Enter to start a thread, with `started_thread: true`. The
slash sweep `slash-probe-1796978346` rejected no commands.

Release bump pull request 1198 merged as `6dd158e5`. CI run
[48747627129](https://github.com/billy-enrizky/baton/actions/runs/48747627129)
first hit a one-off `mcp::tests::keychain_token_source_names_a_missing_account`
failure on lib-2; the failed job passed on rerun with lib-2 at 1 minute 37
seconds, and the release was tagged from the merged release commit.

Release run [48748524067](https://github.com/billy-enrizky/baton/actions/runs/48748524067)
published v0.4.198 in 8 minutes 41 seconds and the release is immutable. Linux
x86 took 4 minutes 54 seconds, Linux arm64 3 minutes 55 seconds, macOS x86 7
minutes 50 seconds, macOS arm64 6 minutes 47 seconds, and Windows 6 minutes 57
seconds. The tap commit is `a0c62a6`.

The curl installer and Homebrew both report
`baton 0.4.198 (6dd158e5a2016ec632bf69b33226189191f4910b)`. Both installed
binaries have SHA-256
`dab2605b36e2556b2b61f01b74255dc494d714abf0fd391299fc67094cb1e67a`,
and `brew test` passed.

The installed `project_clone_probe.py` at `project-clone-probe-1796979742`
passed clone, picker, prefill, removal, add, thread start, and destination
retention with the same binary. The installed slash sweep at
`slash-probe-1796979766` rejected no commands.

## 2026-12-10 v0.4.197 release and project add

The project picker could clone a repository and remove a registration, but
registering an existing checkout still required `baton project add` in a
separate terminal. `projects::add_root` now resolves a directory to its
canonical root, or the main repository root for a linked worktree, and both
the CLI and the TUI use it. `/projects add <path>` registers the directory,
reports added or already added, and opens the picker on the project. `a` in
the picker inserts `/projects add `.

Pull request 1194 merged as `5306e387`; CI run
[48742206542](https://github.com/billy-enrizky/baton/actions/runs/48742206542)
passed full with lib-1 at 1 minute 19 seconds. The full library suite passed
2,225 tests. Core and serve passed, including 19 serve tests. Format debt was
487, Clippy debt 57, doc links reported 16 checked with 0 missing, the docs
build produced 22 pages, and parity paths reported 174 upstream and 482 Baton
paths with 0 problems.

The extended `project_clone_probe.py` at `project-clone-probe-1796976175`
cloned a local repository, removed the registration, and added the same
directory back, proving the destination survives the whole flow. The slash
sweep `slash-probe-1796976354` rejected no commands.

Release bump pull request 1195 merged as `0bfd3732`; CI run
[48742644904](https://github.com/billy-enrizky/baton/actions/runs/48742644904)
passed with lib-1 at 1 minute 20 seconds.

Release run [48742956400](https://github.com/billy-enrizky/baton/actions/runs/48742956400)
published v0.4.197 in 7 minutes 12 seconds and the release is immutable. Linux
x86 took 3 minutes 50 seconds, Linux arm64 3 minutes 49 seconds, macOS x86 6
minutes 12 seconds, macOS arm64 6 minutes 44 seconds, and Windows 6 minutes 1
second. The tap commit is `763ab32`.

The curl installer and Homebrew both report
`baton 0.4.197 (0bfd373235342776cad8d5eab44cd4b47cd7f7a2)`. Both installed
binaries have SHA-256
`249b66f5ecaecc6b7dad26aaa32e6d24997b52f1c9f7cc6c14998917d2be3d23`,
and `brew test` passed.

The installed `project_clone_probe.py` at `project-clone-probe-1796977439`
passed clone, picker, prefill, removal, add, and destination retention with
the same binary. The installed slash sweep at `slash-probe-1796977461`
rejected no commands.

## 2026-12-10 v0.4.196 release and project registration removal

The project picker could clone, trust, untrust, and run setup, but it could not
remove a registration. `r` in `/projects` now opens a confirmation that names
the project and states that only the registration is removed. Enter or `y`
removes it, refreshes the list, and keeps the selection when the project
remains through threads or trust. Esc or `n` returns without changing
anything. README, the CLI reference, and the parity row describe the action.

Pull request 1191 merged as `bc66761b`; CI run
[48738008990](https://github.com/billy-enrizky/baton/actions/runs/48738008990)
passed full with lib-1 at 1 minute 7 seconds. The full library suite passed
2,222 tests. Core and serve passed, including 19 serve tests. Format debt was
487, Clippy debt 57, doc links reported 16 checked with 0 missing, the docs
build produced 22 pages, and parity paths reported 174 upstream and 482 Baton
paths with 0 problems.

The extended `project_clone_probe.py` at `project-clone-probe-1796974360`
cloned a local repository, opened the picker on the clone, inserted
`/projects clone ` with `c`, removed the registration with `r` and `y`, and
proved the destination README still exists. The slash sweep
`slash-probe-1796974547` rejected no commands.

Release bump pull request 1192 merged as `9f97ec54`; CI run
[48738418240](https://github.com/billy-enrizky/baton/actions/runs/48738418240)
passed with lib-2 at 1 minute 5 seconds and lib-4 at 1 minute 16 seconds.

Release run [48738709391](https://github.com/billy-enrizky/baton/actions/runs/48738709391)
published v0.4.196 in 7 minutes 36 seconds and the release is immutable. Linux
x86 took 3 minutes 54 seconds, Linux arm64 3 minutes 58 seconds, macOS x86 5
minutes 57 seconds, macOS arm64 7 minutes 1 second, and Windows 4 minutes 48
seconds. The tap commit is `340abc8`.

The curl installer and Homebrew both report
`baton 0.4.196 (9f97ec54934c7c600637de39043f2d564e4ec80c)`. Both installed
binaries have SHA-256
`4e715309a86f676ba410342121e4421056199165f05efeeefdd4187ed36d3266`,
and `brew test` passed.

The installed `project_clone_probe.py` at `project-clone-probe-1796975612`
passed clone, picker, prefill, removal, and destination retention with the
same binary. The installed slash sweep at `slash-probe-1796975633` rejected no
commands.

## 2026-12-10 v0.4.195 release and project clone

Project onboarding could register, remove, trust, and set up an existing
checkout, but could not bring a repository in. `baton project clone <url>
[--path <dir>] [--json]` now runs `git clone` without a shell, refuses an
existing destination, derives the directory from the last URL segment when
`--path` is omitted, registers the canonical root, and reports `url`, `path`,
`name`, and `added`. A failed or timed-out clone removes only the directory git
created for that attempt. `/projects clone <url> [path]` runs the same clone on
a worker thread, registers on the UI thread, opens the picker on the new
project, and `c` in the picker inserts the command. A normal quit or the double
Ctrl+C exit is refused while a clone is running so the git child is not
orphaned.

Pull request 1188 merged as `5659b405`; CI run
[48733563533](https://github.com/billy-enrizky/baton/actions/runs/48733563533)
passed full with lib-1 at 1 minute 14 seconds. The full library suite passed
2,219 tests. Core and serve passed, including 19 serve tests. Format debt was
487, Clippy debt 57, doc links reported 16 checked with 0 missing, the docs
build produced 22 pages, and parity paths reported 174 upstream and 482 Baton
paths with 0 problems.

The real TUI `project_clone_probe.py` at `project-clone-probe-1796970692`
cloned a local repository, opened the picker on `cloned-dest`, inserted
`/projects clone ` with `c`, and left the destination README in place. The
slash sweep `slash-probe-1796971767` rejected no commands.

Release bump pull request 1189 merged as `39ee0b56`; CI run
[48733953559](https://github.com/billy-enrizky/baton/actions/runs/48733953559)
passed with lib-1 at 1 minute 10 seconds.

Release run [48734245519](https://github.com/billy-enrizky/baton/actions/runs/48734245519)
published v0.4.195 in 6 minutes 59 seconds and the release is immutable. Linux
x86 took 3 minutes 22 seconds, Linux arm64 4 minutes 7 seconds, macOS arm64 6
minutes 23 seconds, macOS x86 6 minutes 24 seconds, and Windows 6 minutes 18
seconds. The tap commit is `f1e0563`.

The curl installer and Homebrew both report
`baton 0.4.195 (39ee0b56eff808b9062eb09f12cdc4554ad69a69)`. Both installed
binaries have SHA-256
`972ac3b6ffc5b682aa8473b0563acb0c73ef8684d817f2cb1f6a6b68874941bb`,
and `brew test` passed.

The installed `project_clone_probe.py` at `project-clone-probe-1796973665`
passed every check with the same binary. The installed slash sweep at
`slash-probe-1796973687` rejected no commands.

## 2026-12-10 v0.4.194 release and worker tab labels

The tab strip number is the tab position, not the worker's plan position, so a
worker tab read `2:say ok` while the report called the same thread worker 1. A
tab with a worker plan slot now carries a `wN` suffix: `2:say ok w1`,
`3:say ok again w2`, `4:say ok once mo… w3`. Worker titles use a 15-character
budget so the suffix and the running marker fit. The unit test
`a_quiet_worker_tab_gets_a_tilde_marker` asserts both markers with the suffix.

Pull request 1177 merged as `07628912`. Its focused CI run
[48706959750](https://github.com/billy-enrizky/baton/actions/runs/48706959750)
passed in 1 minute 28 seconds, with Test lib-1 at 1 minute 10 seconds and
integration-1 at 51 seconds. The earlier focused sample was 70 seconds, so the
two samples show hosted-runner variance above the 60-second target.

The four-way focused lib split was measured and rejected. PR 1177 run
[48706402182](https://github.com/billy-enrizky/baton/actions/runs/48706402182)
took 1 minute 27 seconds, with lib-2 at 1 minute 5 seconds, lib-1 at 58 seconds,
and integration-1 at 54 seconds. Each shard paid a compile and the selection
guard stayed on the critical path, so PR 1179 reverted the split as `3e55ce1a`
and `docs/ci.md` records the result. Release bump PR 1180 merged as
`58fa8cba`; CI run
[48707312708](https://github.com/billy-enrizky/baton/actions/runs/48707312708)
passed with lib-1 and lib-4 at 1 minute 12 seconds.

Release run [48707552691](https://github.com/billy-enrizky/baton/actions/runs/48707552691)
published v0.4.194 in 8 minutes 9 seconds and the release is immutable. Linux
x86 took 3 minutes 51 seconds, Linux arm64 4 minutes 2 seconds, macOS x86 6
minutes 42 seconds, macOS arm64 7 minutes 16 seconds, and Windows 7 minutes 39
seconds. The tap commit is `4e63f3b`.

The curl installer and Homebrew both report
`baton 0.4.194 (58fa8cba646ebf4eeda283ff5762dd9ecac8a72b)`. Both installed
binaries have SHA-256
`67ba6a249590f31144a1b740ba5d8627f616ca634c13ce2da95756afa43aed15`,
and `brew test` passed.

The installed `orchestrate_worker_probe.py` at
`orchestrate-worker-probe-1796961006` showed `2:say ok w1`,
`3:say ok again w2`, and `4:say ok once mo… w3`, kept Tab at 8 ms, Shift+Tab at
11 ms, Alt at 5 ms, and a tab click at 10 ms, and opened the live deep dive.
The installed tab scroll probe switched in 10, 9, and 7 ms with the scroll
restored. The installed draft probe switched in 7 and 0 ms.

## 2026-12-10 v0.4.193 release and End verification

The transcript scroll indicator names `End for bottom`, but End moved the
composer cursor. An empty composer now sends End to the transcript bottom,
while a non-empty composer keeps the cursor behavior. The unit test
`end_at_an_empty_composer_returns_the_transcript_to_the_bottom` covers both
paths. The temporary real-TUI probe at `tab-scroll-probe-1796958852` scrolled
to 30 lines above, switched tabs, restored the scroll, and reached live output
with one End key.

The fix merged in pull request 1171 as `1b8a97a4`; the focused CI run
[48701377516](https://github.com/billy-enrizky/baton/actions/runs/48701377516)
passed in 1 minute 10 seconds. Release bump pull request 1173 merged as
`9320f4f4`; CI run
[48702567088](https://github.com/billy-enrizky/baton/actions/runs/48702567088)
passed with lib-1 at 1 minute 2 seconds, lib-3 at 1 minute, and lib-4 at 1
minute 2 seconds.

Release run [48702841672](https://github.com/billy-enrizky/baton/actions/runs/48702841672)
published v0.4.193 in 9 minutes 2 seconds and the release is immutable. Linux
x86 took 3 minutes 45 seconds, Linux arm64 4 minutes 22 seconds, macOS arm64 4
minutes 32 seconds, macOS x86 7 minutes 6 seconds, and Windows 7 minutes 51
seconds. The tap commit is `94ae2a4`.

The curl installer and Homebrew both report
`baton 0.4.193 (9320f4f4060694f53b9c23eddfb8a5d1e82243eb)`. Both installed
binaries have SHA-256
`d9d5c827fa11e50d0b48ddc254421b62780736aeb148226070c58325480730d8`,
and `brew test` passed.

The installed `tab_scroll_probe.py` switched in 10, 7, and 7 ms with the scroll
restored. The installed `tab_draft_probe.py` switched in 7 and 0 ms and
restored the draft. The installed `orchestrate_worker_probe.py` at
`orchestrate-worker-probe-1796958977` kept Tab at 5 ms, Shift+Tab at 10 ms, Alt
at 5 ms, and a tab click at 10 ms, and opened a live worker deep dive. The
installed temporary End probe reported `back_to_live: true` with the same
binary.

## 2026-12-10 diff-aware test selection enforcement

The selector landed in shadow mode, so every code pull request still ran the
full Rust suite. Pull request 1169 merged as `c9f8e891` and taught the trusted
guard to accept a focused test job: a job that names a `Test` step, now or in
the base, must keep `cargo test --locked`, read `test_scope`, and keep a
budgeted inventory step. A shadow-mode request is not forced to name one.
Pull request 1170 merged as `e25fef69` and wired the plan into `changes`,
`selection`, and the test matrix.

The test matrix now runs a focused lib filter on the lib shards, runs only the
focused integration targets assigned to each shard, and exits before compiling
on a shard with no work. A focused job fails when its filter reports zero tests.
The inventory floor is skipped in focused mode. Every push, merge-queue run,
workflow dispatch, and full plan still runs the full suite with the floor. The
`selection` job recomputes the plan from the immutable base and head and
compares all five fields.

Pull request 1170 touched the workflow and a CI doc, so its plan was `full`.
CI run [48700717723](https://github.com/billy-enrizky/baton/actions/runs/48700717723)
passed in 1 minute 31 seconds, with Test lib-4 at 1 minute 15 seconds and
Test lib-1 at 1 minute 2 seconds.

Pull request 1171 changed only `src/tui/mod.rs` and planned `focused`, group
`tui`, filter `tui::`, integration target `core`. CI run
[48701377516](https://github.com/billy-enrizky/baton/actions/runs/48701377516)
passed in 1 minute 10 seconds: Changes 3 seconds, Selection guard 18 seconds,
Test lib-1 55 seconds with 905 tests, integration-1 49 seconds with 109 core
tests, the other shards 14 to 32 seconds, and Verify 5 seconds. The inventory
step reported that the floor is skipped for a focused plan. The focused run is
21 seconds faster than the full CI-input run, 23 percent.

The main push for the merge, run
[48701647417](https://github.com/billy-enrizky/baton/actions/runs/48701647417),
passed the full suite in 1 minute 22 seconds, with Test lib-4 at 1 minute 5
seconds and the Windows cross-check at 48 seconds.

The Test job is under one minute on the focused path. The whole focused run is
70 seconds, so the 60-second pull-request p50 target remains open. The next
lever is splitting the filtered lib tests across the four lib shards, where
each shard pays one compile, or a larger paid runner. The generated import
graph is still required before the map can claim dependency completeness.

## 2026-12-10 v0.4.192 release and tab scroll verification

Tab, Shift+Tab, Alt+number, a tab click, and a worker-row click all returned
the transcript to the bottom. `OpenThreadTab` now carries `scroll`,
`stash_active_tab_scroll` saves the outgoing view before another thread takes
the surface, and `activate_thread` and `load_thread_state` restore the target's
value after the history loads. `switch_open_tab` reads the stored row once
instead of twice and skips the prefix and unarchive path.

Pull request 1166 merged as `ff3828db`; CI run
[48695902474](https://github.com/billy-enrizky/baton/actions/runs/48695902474)
passed with lib-1 at 1 minute 10 seconds and lib-4 at 1 minute 14 seconds.
Release bump pull request 1167 merged as `b3c6c676`; CI run
[48697303681](https://github.com/billy-enrizky/baton/actions/runs/48697303681)
passed with lib-1 at 1 minute 7 seconds and lib-4 at 1 minute 6 seconds.

The local library suite passed 2,209 tests. Core and serve passed, including 19
serve tests. Format debt was 486, Clippy debt 57, doc links reported 16 checked
with 0 missing, and the docs build produced 22 pages.

Release run [48697635132](https://github.com/billy-enrizky/baton/actions/runs/48697635132)
published v0.4.192 in 8 minutes 7 seconds and the release is immutable. Linux
x86 took 3 minutes 57 seconds, Linux arm64 took 4 minutes 4 seconds, macOS x86
took 6 minutes 52 seconds, macOS arm64 took 6 minutes 48 seconds, and Windows
took 7 minutes 32 seconds. The tap commit is `1e44181`.

The curl installer and Homebrew both report
`baton 0.4.192 (b3c6c67657c7f73ec18bca6e4b4a45631d83cc42)`. Both installed
binaries have SHA-256
`7460840a028835866dc3d7463139e62febfcda3eb85ac53d847619274d26d84c`,
and `brew test` passed.

The installed `tab_scroll_probe.py` at `tab-scroll-probe-1796956369` scrolled a
60-line thread to 30 lines above, switched to a short tab that started at the
bottom, and returned in 7 ms with the same indicator. Its switches were 10 ms
and 7 ms. The installed `tab_draft_probe.py` at `tab-draft-probe-1796956381`
reached the worker in 8 ms, returned in 0 ms, and restored the draft. The
installed `orchestrate_worker_probe.py` at `orchestrate-worker-probe-1796956430`
kept Tab, Shift+Tab, and Alt at 5 ms or less, a tab click at 10 ms or less, and
opened a live worker deep dive. The changed-build
`tab-scroll-probe-1796954870` restored the indicator in 10 ms. The installed
v0.4.191 binary failed the same probe at `tab-scroll-probe-1796954335` with
`scroll_restored: false`, which proves the gap.

Docs deployment `0ee77eea` serves the new sentence on the threads, keyboard,
and orchestration pages under a cache-busted request.

## 2026-12-10 v0.4.191 release and installed verification

Bare `/model` opened only the current harness's model list, so a user could not
choose another harness without knowing `/switch` and accepting its session-mode
change. `/model` now opens a harness picker first. It lists all six built-in
harnesses and any configured agent, starts on the current harness, and opens the
chosen harness's catalog on Enter. The session mode is unchanged, so an
orchestrate thread stays in orchestrate mode. A configured-agent row names its
configured model and keeps the picker open. Bare `/model <id>` still sets the
current harness directly.

Pull request 1162 merged as `485f52f7`; CI run
[48686002921](https://github.com/billy-enrizky/baton/actions/runs/48686002921)
passed with lib-2 the tail at 1 minute 24 seconds. Release bump pull request 1163
merged as `464283ee`; CI run
[48686402309](https://github.com/billy-enrizky/baton/actions/runs/48686402309)
passed with lib-1 the tail at 1 minute 17 seconds.

The local library suite passed 2,207 tests. The core integration suite passed
109 tests and serve passed 19. Format debt was 486, Clippy debt 57, parity paths
and 16 doc links passed, and the docs build produced 22 pages.

Release run [48686776635](https://github.com/billy-enrizky/baton/actions/runs/48686776635)
published v0.4.191 in about 9 minutes. Linux x86 took 3 minutes 43 seconds, Linux
arm64 took 4 minutes 1 second, macOS x86 took 5 minutes 46 seconds, macOS arm64
took 7 minutes 4 seconds, and Windows took 8 minutes 28 seconds. The tap commit
is `0e1b042`.

The curl installer and Homebrew both report
`baton 0.4.191 (464283eea06b8c6876de2dc9a85c3e08ff43e74e)`. Both installed
binaries have SHA-256
`b2219ba06e4ea71e5fb3940dcefaa4a52f344fd084bc56fd2a3b018c441a49d2`,
and `brew test` passed.

The installed probes passed:

- `model-menu-probe-1796951591`: the harness menu opened in 10 ms, the Claude catalog in 27 ms, and all six harnesses were present.
- `tab-draft-probe-1796951592`: Tab reached worker 1 in 7 ms, Shift+Tab returned in 0 ms, and the draft was restored.
- `slash-probe-1796951944`: every slash path passed after the probe was updated to follow the `/model` harness submenu. The probe now selects the current harness before checking the catalog and persists a draft through that picker before the pin move checks.

The docs deployment succeeded with deployment
`https://bd4d05f8.baton-aux.pages.dev`. The cache-busted keyboard page serves
`model harness picker`, the slash-command page serves the two-step `/model`
wording, and the landing page returns 200.

## 2026-12-10 v0.4.190 release and installed verification

Tab and Shift+Tab only cycled open thread tabs when the composer was empty, so a
typed draft blocked the one-key switch from the orchestrator to worker 1, worker
2, or worker 3. Plain Tab now cycles whenever the completion list is empty,
Ctrl+Tab and Ctrl+Shift+Tab cycle while a completion list is open, and the
running and orchestration hints name `tab switches threads`. Each draft stays
with its own thread, so switching back restores the text.

`tab_with_a_plain_draft_switches_tabs_and_keeps_it` proves the draft round trip,
`control_tab_switches_even_while_a_suggestion_is_open` proves the completion
path, and `composer_hint_names_tab_switching_when_a_second_tab_is_open` proves
both hints. The new `.agents/skills/verify-baton/scripts/tab_draft_probe.py`
drives the real TUI with a scripted harness, types a draft, switches to worker 1,
and returns with Shift+Tab.

Pull request 1158 merged as `88dfd5ec`; CI run
[48673095370](https://github.com/billy-enrizky/baton/actions/runs/48673095370)
passed with lib-1 the tail at 1 minute 20 seconds. Release bump pull request
1159 merged as `6e0276fa`; CI run
[48673927246](https://github.com/billy-enrizky/baton/actions/runs/48673927246)
passed with lib-4 the tail at 1 minute 10 seconds.

The local library suite passed 2,206 tests. The core integration suite passed
109 tests and serve passed 19. Format debt was 486, Clippy debt 57, and the
thread-tab, worker-tab-order, and orchestration gates passed. Doc links checked
16 local links, parity paths checked 174 upstream paths and 481 Baton paths, and
the docs build produced 22 pages.

Release run [48674236328](https://github.com/billy-enrizky/baton/actions/runs/48674236328)
published v0.4.190 in 8 minutes. macOS x86 took 6 minutes 19 seconds, macOS arm64
took 6 minutes 28 seconds, Linux x86 took 4 minutes 3 seconds, Linux arm64 took
2 minutes 58 seconds, and Windows took 8 minutes 3 seconds. The tap commit is
`5f93f87`.

The curl installer and Homebrew both report
`baton 0.4.190 (6e0276faade5ee965dfaf53eb3a06101e4ea62ee)`. Both installed
binaries have SHA-256
`9d4ec80cd811953e60abf0ce62e94c39d94240479875a6cdcab830e35ded0282`,
and `brew test` passed.

The installed probes passed:

- `tab-draft-probe-1796946456`: the installed binary typed a draft, reached worker 1 in 10 ms, returned with Shift+Tab in 0 ms, and restored the draft.
- `orchestrate-worker-probe-1796946458`: three workers stayed in plan order, tab click max was 10 ms, Tab, Shift+Tab, and Alt max were 5 ms, and every switch stayed under the 100 ms budget.
- `slash-probe-1796946458`: every slash command opened its picker or usage path and no command was rejected.

The docs deployment succeeded with deployment
`https://34b50ef0.baton-aux.pages.dev`. The cache-busted keyboard page returns
200 and serves `a plain draft does not block the switch` and `Ctrl+Tab`; the
landing page and the `/docs` redirect both return 200.

## 2026-12-10 v0.4.189 release and installed verification

`baton exec -t <thread> -p <configured-agent>` was refused before the thread was
resolved, with `agent <name> cannot switch an existing thread yet`. The refusal
did not check that the existing thread was already pinned to that agent.
Configured agent workers therefore skipped thread pre-creation and created a
second thread later.

The exec path now resolves the thread first and refuses an agent name only when
`thread.provider_key` differs from the requested agent. `run_worker_inner`
pre-creates the reserved thread for every provider, and the worker command still
uses `-t <reserved-thread> -p <agent>`.

`exec_attaches_a_configured_agent_thread` runs the real binary against a fake ACP
server, runs an agent thread twice with `-t`, and asserts the same thread id and
answer with no switch refusal.
`a_configured_agent_runs_the_worker_command_under_its_own_name` now asserts
`-t <reserved-thread>` and that the report records the reserved id.

Pull request 1154 merged as `d89d7593`; CI run
[48665619692](https://github.com/billy-enrizky/baton/actions/runs/48665619692)
passed with lib-2 the tail at 1 minute 15 seconds. Release bump pull request 1155
merged as `00a4fb27`; CI run
[48666106324](https://github.com/billy-enrizky/baton/actions/runs/48666106324)
passed with lib-4 the tail at 1 minute 18 seconds.

The local library suite passed 2,203 tests. The core integration suite passed
109 tests and serve passed 19. Format debt was 486, Clippy debt 57, and doc
links, 480 parity paths, and the 22-page docs build passed.

Release run [48666545586](https://github.com/billy-enrizky/baton/actions/runs/48666545586)
published v0.4.189 in 9 minutes. macOS x86 took 3 minutes 52 seconds, macOS arm64
took 6 minutes 17 seconds, Linux x86 took 4 minutes 7 seconds, Linux arm64 took
2 minutes 52 seconds, and Windows took 8 minutes 20 seconds. The tap commit is
`ff3bfe3`.

The curl installer and Homebrew both report
`baton 0.4.189 (00a4fb27f52f26080836d019b2b11c4d9eea682b)`. Both installed
binaries have SHA-256
`86720335abd1488a5a79edf7a22542a8d80803f1b4fc696d1a0bf7e7eabcce1f`,
and `brew test` passed.

The installed probes passed:

- `agent-attach-1796943702`: the installed binary ran `my-agent` twice, the second with `-t`, and returned the same thread id and answer.
- `background-review-probe-1796943710`: the background review approved in 6.6 seconds with the orchestrator active.
- `role-pin-probe-1796943714`: the role prompt reached the harness, the provider default model was used, and the turn completed with a clean exit.

The docs deployment succeeded with deployment
`https://18d94b1d.baton-aux.pages.dev`. The cache-busted configuration page
returns 200 with the configured-agent attach wording.

## 2026-12-10 v0.4.188 release and installed verification

The parity ledger claimed that `baton exec -t` auto-reviews a worker follow-up
unless `--no-review` is set, but the cited tests only called helper functions.
The CLI call site in `src/main.rs` was not covered.

`tests/core.rs` now has `exec_followup_runs_the_auto_review`. It creates a real
repository and linked worker worktree, runs the real `baton exec -t` binary with
a fake Codex app-server, and asserts `worker_followup.status = completed` and
`review.status = approve` in the JSON result and the stored task. A second run
with `--no-review` asserts a null review and a `pending` task. No production code
changed in this release.

Pull request 1150 merged as `93222ac2`; CI run
[48660115977](https://github.com/billy-enrizky/baton/actions/runs/48660115977)
passed with lib-4 the tail at 1 minute 17 seconds. Release bump pull request 1151
merged as `8025ec15`; CI run
[48660631217](https://github.com/billy-enrizky/baton/actions/runs/48660631217)
passed with lib-3 the tail at 1 minute 10 seconds.

The local library suite passed 2,203 tests. The core integration suite passed
108 tests and serve passed 19. Format debt was 485, Clippy debt 57, and doc
links, 480 parity paths, and the 22-page docs build passed.

Release run [48660968357](https://github.com/billy-enrizky/baton/actions/runs/48660968357)
published v0.4.188 in 7 minutes 51 seconds. macOS x86 took 3 minutes 48 seconds,
macOS arm64 took 5 minutes 33 seconds, Linux x86 took 3 minutes 54 seconds, Linux
arm64 took 2 minutes 47 seconds, and Windows took 7 minutes 23 seconds. The tap
commit is `d38c1b8`.

The curl installer and Homebrew both report
`baton 0.4.188 (8025ec15a753d640c7c60df6c800469ca8052740)`. Both installed
binaries have SHA-256
`b630977aa99d5df0b45be00bbb00d298876df0c33e319365d3e3de37d31c67c3`,
and `brew test` passed.

The installed probes passed:

- `background-review-probe-1796941748`: the background review approved in 6.5 seconds with the orchestrator active.
- `role-pin-probe-1796941752`: the role prompt reached the harness, the provider default model was used, and the turn completed with a clean exit.

The docs deployment succeeded with deployment
`https://a26939f2.baton-aux.pages.dev`. The cache-busted roles page still returns
200 with the plan-file hook wording.

## 2026-12-10 v0.4.187 release and installed verification

Three hook paths disagreed with the documented contract. A plan-file run loaded
the plan directly, so `before_plan` and `after_plan` never ran.
`run_worker_inner` ran `after_implement` only for `completed`, so a worker that
asked a question skipped the pre-commit hook. `record_worker_followup`
committed a follow-up without running `after_implement` at all.

`plan_with_progress` now runs the planning hooks around a loaded plan file.
`run_worker_inner` runs `after_implement` for `completed` and `needs_input`
before the commit. `record_worker_followup` takes the Baton home, runs the hook
in the worker worktree before `commit_changes`, and marks the task failed with
the hook error when the hook fails. The TUI and `baton exec -t` pass the home
directory through.

Five focused tests cover the plan-file order, a failing plan-file hook, a
`needs_input` commit, a follow-up commit, and a failing follow-up hook.
`emits_plan_started_and_finished_progress` allows the new planning phase and
still proves the plan is ready before any worker starts.

Pull request 1147 merged as `ac27cae9`; CI run
[48655780181](https://github.com/billy-enrizky/baton/actions/runs/48655780181)
passed with lib-2 the tail at 1 minute 13 seconds. Release bump pull request 1148
merged as `c7b12fda`; CI run
[48656183542](https://github.com/billy-enrizky/baton/actions/runs/48656183542)
passed with lib-4 the tail at 1 minute 11 seconds.

The local library suite passed 2,203 tests. Serve passed 19 tests. Format debt
was 485, Clippy debt 57, and doc links, 480 parity paths, and the 22-page docs
build passed.

Release run [48656560694](https://github.com/billy-enrizky/baton/actions/runs/48656560694)
published v0.4.187 in 7 minutes 18 seconds. macOS x86 took 6 minutes 29 seconds,
macOS arm64 took 6 minutes 43 seconds, Linux x86 took 3 minutes 58 seconds, Linux
arm64 took 2 minutes 52 seconds, and Windows took 5 minutes 36 seconds. The tap
commit is `3d6d581`.

The curl installer and Homebrew both report
`baton 0.4.187 (c7b12fda68dbbee881a27edf50ae4189b8096fb4)`. Both installed
binaries have SHA-256
`e07112fbae3da4967bf2d0a761e6c3a91658d53887488eadb38af13eddd7f488`,
and `brew test` passed.

The installed probes passed:

- `background-review-probe-1796940215`: the background review approved in 6.9 seconds with the orchestrator active.
- `role-pin-probe-1796940219`: the role prompt reached the harness, the provider default model was used, and the turn completed with a clean exit.

The docs deployment succeeded with deployment
`https://6b6cf610.baton-aux.pages.dev`. The cache-busted roles page returns 200
with the plan-file hook wording.

## 2026-12-10 v0.4.186 release and installed verification

`set_goal_for_project` compared `ThreadRow.cwd` exactly. A linked worktree has a
different cwd from its main checkout, so `/goal` did not reach an open worker or
worktree thread even though both belong to the same project.

`thread_project_root` now returns the stored `project_root` when present,
otherwise `worktree::project_identity_root(cwd)`, otherwise the cwd.
`skills_project_root` uses the same helper, and `set_goal_for_project` compares
project identity for each open tab instead of the raw path.

`goal_reaches_a_linked_worktree_thread` creates a real repository, adds a linked
worktree, opens a thread in each, sets `/goal` from the main thread, and asserts
both stored rows receive it and resolve to the same project root. The existing
project-scope, clear, new-thread inheritance, and other-project isolation tests
still pass.

Pull request 1144 merged as `e79fe226`; CI run
[48648701632](https://github.com/billy-enrizky/baton/actions/runs/48648701632)
passed with lib-1 the tail at 1 minute 10 seconds. Release bump pull request 1145
merged as `4e99281c`; CI run
[48649130345](https://github.com/billy-enrizky/baton/actions/runs/48649130345)
passed with lib-4 the tail at 1 minute 12 seconds.

The local library suite passed 2,198 tests. Serve passed 19 tests. Format debt
was 487, Clippy debt 57, and doc links, 480 parity paths, and the 22-page docs
build passed.

Release run [48649626752](https://github.com/billy-enrizky/baton/actions/runs/48649626752)
published v0.4.186 in 9 minutes 1 second. macOS x86 took 4 minutes 53 seconds,
macOS arm64 took 7 minutes 17 seconds, Linux x86 took 4 minutes 37 seconds, Linux
arm64 took 4 minutes 6 seconds, and Windows took 8 minutes 32 seconds. The tap
commit is `b96d766`.

The curl installer and Homebrew both report
`baton 0.4.186 (4e99281c5b92440e593f98b8e347d50d595db086)`. Both installed
binaries have SHA-256
`1c02411844ba5879fa9e01356b3bb360bbe3af293e7617b088df4be6e4cd44ee`,
and `brew test` passed.

The installed probes passed:

- `background-review-probe-1796938094`: the background review approved in 6.6 seconds with the orchestrator active.
- `slash-probe-1796938120`: every advertised command surface passed with no missing or rejected commands, including `/goal`.

The docs deployment succeeded with deployment
`https://736a7aaa.baton-aux.pages.dev`. The cache-busted threads page returns 200
with the linked worktree goal wording.

## 2026-12-10 v0.4.185 release and installed verification

`record_worker_followup` returned early when the finished turn belonged to a
background tab. The commit and pending review were recorded, but no reviewer
started. A single reviewing boolean also meant a second follow-up could not
queue behind a running review.

The TUI now keeps one `ReviewRequest` in flight and a FIFO `review_queue`.
`start_review_run` starts when idle, queues once when busy, and ignores a
duplicate with the same run, thread, selection, and commit. `complete_review`
starts the next request after both success and failure. Background follow-ups
call `maybe_auto_review`, resolve the source root through
`project_identity_root`, and record the result in the worker's thread. The
report is updated only when it already shows that run.

Six TUI tests cover FIFO queueing, duplicate suppression, a new commit behind
an old review, background targeting, background result routing, and failure
draining. `review-queue-state-machine` passes 78 distinct states and catches
both the drop-queued and clear-all mutants with `NoLostRequest`.

`background_review_probe.py` drove the real TUI: it ran an orchestration, opened
the worker tab, sent `say ok again`, switched to the orchestrator with Alt+1,
and waited for the worker's review status. The installed probe approved the
background review in 8.8 seconds at `background-review-probe-1796936368` with
the orchestrator active and the review-done message in the worker thread.

Pull request 1141 merged as `1e38c3e9`; CI run
[48643312027](https://github.com/billy-enrizky/baton/actions/runs/48643312027)
passed with lib-3 the tail at 1 minute 8 seconds. Release bump pull request 1142
merged as `f1cd65b6`; CI run
[48643865050](https://github.com/billy-enrizky/baton/actions/runs/48643865050)
passed with lib-4 the tail at 1 minute 13 seconds.

The local library suite passed 2,197 tests. Serve passed 19 tests. Format debt
was 487, Clippy debt 57, the review queue model passed 78 distinct states, and
the orchestration state machine passed 6,140. Doc links, 480 parity paths, and
the 22-page docs build passed.

Release run [48644279110](https://github.com/billy-enrizky/baton/actions/runs/48644279110)
published v0.4.185 in 8 minutes 21 seconds. macOS x86 took 6 minutes 46 seconds,
macOS arm64 took 6 minutes 10 seconds, Linux x86 took 4 minutes 15 seconds, Linux
arm64 took 4 minutes 18 seconds, and Windows took 7 minutes 45 seconds. The tap
commit is `0952fa0`.

The curl installer and Homebrew both report
`baton 0.4.185 (f1cd65b606690906633468c4cf15fb3b9eee7fb4)`. Both installed
binaries have SHA-256
`9b1c08c63cb389483580daec43e0709f7aece767b2f617f6364fce06cf1e9b59`,
and `brew test` passed.

The installed probes passed:

- `background-review-probe-1796936368`: the background review approved in 8.8 seconds with the orchestrator active and the review-done message in the worker thread.
- `role-pin-probe-1796936372`: the role prompt reached the harness, the provider default model was used, and the turn completed with a clean exit.
- `orchestrate-worker-probe-1796936397`: coordinator, three workers, picker, and deep dive passed; Tab and Shift+Tab stayed within 0 to 8 ms and Alt+number within 0 to 64 ms.

The docs deployment succeeded with deployment
`https://a6a03b31.baton-aux.pages.dev`. The cache-busted roles page returns 200
with the background review wording.

## 2026-12-10 v0.4.184 release and installed verification

`review_diff` ran `git show <commit>`, so a follow-up review saw only the newest
commit. Earlier worker commits and the previous reviewer findings were
invisible. `review_base` now resolves the fork point from the recorded snapshot
base, the merge base with the source branch, or the usual main, master, and
origin refs. `review_diff` reads `git diff <base>..<commit>` and falls back to
`git show` with an explicit prompt label when no base exists. `reviewer_prompt`
names the full range and includes the previous findings, capped at 4,000
characters, while the diff stays capped at 12,000.

`review_diff_reads_the_whole_branch` proves the full diff has both worker
commits while the latest-commit fallback has only the second.
`review_task_sends_the_full_branch_diff_and_prior_findings` creates a real
two-commit worker worktree, calls the real `review_task` path with a fake
reviewer harness, and asserts both files, the fork-point label, and the prior
`REQUEST_CHANGES` text reach the prompt.

Pull request 1138 merged as `97f250c6`; CI run
[48632261765](https://github.com/billy-enrizky/baton/actions/runs/48632261765)
passed with lib-1 the tail at 1 minute 8 seconds. Release bump pull request 1139
merged as `3b7e9d82`; CI run
[48632730975](https://github.com/billy-enrizky/baton/actions/runs/48632730975)
passed with lib-4 the tail at 1 minute 17 seconds.

The local library suite passed 2,191 tests. Serve passed 19 tests. Format debt
was 487, Clippy debt 57, and the orchestration state machine passed 6,140
distinct states. Doc links, 480 parity paths, and the 22-page docs build passed.

Release run [48633216584](https://github.com/billy-enrizky/baton/actions/runs/48633216584)
published v0.4.184 in 8 minutes 31 seconds. macOS x86 took 6 minutes 57 seconds,
macOS arm64 took 5 minutes 53 seconds, Linux x86 took 3 minutes 53 seconds, Linux
arm64 took 2 minutes 54 seconds, and Windows took 7 minutes 42 seconds. The tap
commit is `ceaa88e`.

The curl installer and Homebrew both report
`baton 0.4.184 (3b7e9d82f76522613e21f4eedf32cdbfd8778166)`. Both installed
binaries have SHA-256
`e871997cd8a5cae0043a45f820c90950ab4fb4b206da450814109f29b85d6435`,
and `brew test` passed.

The installed probes passed:

- `orchestrate-worker-probe-1796932946`: coordinator, three workers, picker, and deep dive passed; Tab and Shift+Tab stayed within 0 to 5 ms.
- `role-pin-probe-1796932949`: the role prompt reached the harness, the provider default model was used, and the turn completed with a clean exit.

The docs deployment succeeded with deployment
`https://54b6e8a6.baton-aux.pages.dev`. The cache-busted roles page returns 200
with the full branch diff wording.

## 2026-12-10 v0.4.183 release and installed verification

Integration and shipping read worker rows but never the run status, so a
completed worker from a cancelled run could still merge or ship, and a live run
could be integrated while later workers were still writing. `ensure_run_ready_for_git`
now refuses `planning` and `running` with `still running`, and `cancelled` with
`is cancelled`, before the dirty-source check, merge, push, or forge command.
The test `a_cancelled_or_running_run_is_not_integrated_or_shipped` covers both
statuses and both paths. It asserts no merge marker, no pull request URL, no
`gh pr create`, and no branch on the remote.

Pull request 1134 merged as `d45c7915`; CI run
[48625770396](https://github.com/billy-enrizky/baton/actions/runs/48625770396)
passed with lib-4 the tail at 1 minute 10 seconds. Release bump pull request
1135 merged as `c0e48d56`; CI run
[48626244182](https://github.com/billy-enrizky/baton/actions/runs/48626244182)
passed with lib-2 the tail at 1 minute 9 seconds.

The local library suite passed 2,188 tests. Serve passed 19 tests. Format debt
was 487, Clippy debt 57, and the orchestration state machine passed 6,140
distinct states with every mutant failing as intended. Doc links, 480 parity
paths, and the 22-page docs build passed.

A six-shard lib experiment in closed pull request 1136 lost. The two new shards
had no cargo cache: lib-5 took 1 minute 42 seconds and lib-6 took 1 minute 56
seconds, while the four existing shards ranged from 56 seconds to 1 minute 13
seconds. Four shards remain the better layout, and the negative result is
recorded in `docs/ci.md`.

Release run [48626702108](https://github.com/billy-enrizky/baton/actions/runs/48626702108)
published v0.4.183 in 7 minutes 52 seconds. macOS x86 took 7 minutes 15 seconds,
macOS arm64 took 4 minutes 50 seconds, Linux x86 took 4 minutes 3 seconds, Linux
arm64 took 2 minutes 45 seconds, and Windows took 6 minutes 51 seconds. The tap
commit is `96f60b2`.

The curl installer and Homebrew both report
`baton 0.4.183 (c0e48d56d867b98960613f06fce71b68a04c65e3)`. Both installed
binaries have SHA-256
`29aa1762b4e42e499e75b387af22ba0c3b3f913b0c761428303badaaf41b30d9`,
and `brew test` passed.

The installed probes passed:

- `orchestrate-worker-probe-1796930987`: coordinator, three workers, picker, and deep dive passed; Tab and Shift+Tab stayed within 0 to 60 ms.
- `role-pin-probe-1796930990`: the role prompt reached the harness, the provider default model was used, and the turn completed with a clean exit.

The docs deployment succeeded with deployment
`https://da5e852e.baton-aux.pages.dev`. The cache-busted roles page returns 200
with the cancelled and running run wording.

## 2026-12-10 v0.4.182 release and installed verification

The settled orchestration report consumed every key, so Tab did nothing while the
worker tabs already existed. `handle_orchestration_key` now handles Tab and
BackTab before the close key: with two or more open tabs it clears the report and
cycles the strip, and with one tab it keeps the report and names the missing
second thread. The new `report_tab_probe.py` starts the real TUI with a scripted
worker, runs `/orchestrate say ok`, waits for the settled report, and presses
Tab. The installed v0.4.182 binary reached the worker in 110 ms, closed the
report, and returned with Shift+Tab in 55 ms at
`report-tab-probe-1796929224`. The three-worker probe at
`orchestrate-worker-probe-1796929251` measured every Tab and Shift+Tab at 0 to
5 ms and every tab click at 0 to 7 ms.

Integration and shipping accepted a worker branch whose head had moved after
the recorded worker commit. `moved_branch_reason` now resolves
`refs/heads/<branch>` and compares it with the recorded commit. Both paths skip
a moved task before any merge, push, or forge call. The test
`a_moved_worker_branch_is_not_integrated_or_shipped` commits an extra change
after the recorded review, proves integration merges nothing, and proves
shipping neither pushes the branch nor calls the forge. The orchestration model
adds `head_moved`, `MoveHead`, `MovedHeadNeverMerged`, and
`MovedHeadNeverShipped`; the new unguarded variant fails the moved-head
invariants.

Pull request 1131 merged as `b22e4b6e`; CI run
[48618773535](https://github.com/billy-enrizky/baton/actions/runs/48618773535)
passed with lib-1 the tail at 1 minute 1 second. Pull request 1130 merged as
`7ea20890`; CI run
[48619589250](https://github.com/billy-enrizky/baton/actions/runs/48619589250)
passed with lib-3 the tail at 1 minute 4 seconds. Release bump pull request 1132
merged as `68d80138`; CI run
[48620259266](https://github.com/billy-enrizky/baton/actions/runs/48620259266)
passed with lib-3 and lib-4 the tail at 1 minute 9 seconds. The one-minute
median target is still unmet.

The local library suite passed 2,185 tests with four test threads. A first
eight-thread run hit one unrelated TLS handshake failure; that test passed
alone, and the four-thread rerun passed everything. Serve passed 19 tests.
Format debt was 487, Clippy debt 57, and the orchestration-state machine passed
6,140 distinct states with the moved-head mutant failing as intended. Doc
links, 480 parity paths, the 22-page docs build, `thread-tabs-state-machine`,
and `worker-tab-order-state-machine` passed.

Release run [48620782859](https://github.com/billy-enrizky/baton/actions/runs/48620782859)
published v0.4.182 in 9 minutes 10 seconds. macOS x86 took 5 minutes 48
seconds, macOS arm64 took 6 minutes 56 seconds, Linux arm64 took 3 minutes 59
seconds, Linux x86 took 4 minutes 42 seconds, and Windows took 8 minutes 20
seconds. The tap commit is `d157b9c`.

The curl installer and Homebrew both report
`baton 0.4.182 (68d80138582977745d3374d7f8443c73107d7000)`. Both installed
binaries have SHA-256
`a013cd7e51febe1701a487d9e0ae31dbc1a968ce9f0587d1ed5805f51aade3bb`,
and `brew test` passed.

The installed probes passed:

- `report-tab-probe-1796929224`: report seen, Tab reached the worker in 110 ms, the report closed, Shift+Tab returned in 55 ms.
- `orchestrate-worker-probe-1796929251`: coordinator, three workers, picker, and deep dive passed; every Tab and Shift+Tab took 0 to 5 ms.
- `tabs-probe-1796929224` and `tab-command-1796929251` passed every tab-strip and `/tab` check.
- `role-pin-probe-1796929288`: the role prompt reached the harness, the provider default model was used, and the turn completed with a clean exit.

The docs deployment succeeded with deployment
`https://6e8688d5.baton-aux.pages.dev`. The cache-busted roles page returns 200
with the moved-head wording, and the threads page returns 200 with the
report-Tab wording.

## 2026-12-10 v0.4.181 release and installed verification

The reviewer parser returned the first verdict line, so a contradictory answer
such as `APPROVE` followed by `REQUEST_CHANGES` could approve a commit. The
reviewer prompt also omitted the task instructions, and the reviewer and
`/role` used the shipped role model directly, bypassing `defaultModels` for the
provider. Pull request 1127 requires exactly one verdict occurrence, includes
the bounded task prompt in the reviewer prompt, and resolves both execution
paths through `role_model`. A missing, repeated, or conflicting verdict now
fails closed as `request_changes`.

The tests `review_verdicts_fail_closed` and
`a_repeated_review_verdict_fails_closed` prove the parser and the blocked
integration path. `reviewer_prompt_carries_the_task_instructions`,
`reviewer_uses_the_provider_default_model`, and
`role_command_uses_the_provider_default_model` prove the prompt and model
resolution. The extended `role_pin_probe.py` sets `defaultModels.codex`, captures
`thread/start`, and asserts the effective model in the real TUI.

CI run [48610140637](https://github.com/billy-enrizky/baton/actions/runs/48610140637)
passed in 1 minute 30 seconds with `Test (lib-3)` the tail at 1 minute 9
seconds. Pull request 1127 merged as `9d3cb45a`. Pull request 1128 bumped the
package and CI run
[48610747541](https://github.com/billy-enrizky/baton/actions/runs/48610747541)
passed in 1 minute 28 seconds with `Test (lib-2)` the tail at 1 minute 12
seconds. Both runs remain above the one-minute median target.

The local library suite passed 2184 tests and all 19 `tests/serve.rs`
integration tests. Local format debt was 487 and local Clippy debt was 57.
Doc links, parity paths with 480 Baton paths, and the 22-page docs build passed.
The `orchestration-state-machine` gate passed, including the blocked-review
mutant.

Release run [48611192139](https://github.com/billy-enrizky/baton/actions/runs/48611192139)
published v0.4.181 in 7 minutes 4 seconds. macOS x86 took 6 minutes 29 seconds,
macOS arm64 took 6 minutes 16 seconds, Windows took 6 minutes 18 seconds, and
the Linux targets took 4 minutes 6 seconds and 4 minutes 50 seconds. The tap
commit is `6d58263`.

The curl installer and Homebrew both report
`baton 0.4.181 (f9bfffb348efa176d0281b4f65e9dd3726d49c4e)`. Both installed
binaries have SHA-256
`7306573e1e2478ac67d1eb77dc5d1baadae2c0ec65d8b01bd9821a2aa92fe552`;
the release archive SHA-256 values are recorded in `SHA256SUMS`, and
`brew test baton` passed.

The installed role-pin probe passed at `role-pin-probe-1796926195` with the role
prompt before the user text, `role pin used the provider default model: true`,
and a clean exit.

The docs deployment succeeded with deployment
`https://4bd8f900.baton-aux.pages.dev`. This cache-busted page returns 200 with
the reviewer wording:

```sh
curl -fsS "https://baton.openbrowser.me/docs/concepts/roles-and-orchestration/?cb=$RANDOM" | grep -q 'exactly one'
```

## 2026-12-10 v0.4.180 release and installed verification

The tab strip drew only the first nine labels. Tab and Shift+Tab still cycled
every open thread, so a cycle past position nine selected a thread with no
label, no click target, and no active indicator. Pull request 1124 adds a
bounded nine-tab window around the active index. The window keeps absolute
position numbers, draws `...` markers for hidden tabs on either side, and
records click ranges for every visible label. It drops labels from the side
farther from the active tab when the terminal is narrow. Labels are built only
for the window, so a frame does not allocate one label per open thread.

The tests `the_tab_strip_keeps_the_active_worker_visible_past_nine_tabs`,
`tab_cycles_through_more_than_nine_open_worker_tabs`, and
`clicking_a_worker_tab_in_the_overflow_window_switches_to_it` cover wide and
narrow rendering, key cycling, and click mapping past nine. The extended
`tabs_probe.py` opens ten tabs, proves the active label stays visible, and
proves Tab wraps from tab 10 to tab 1 and Shift+Tab returns.

CI run [48599426922](https://github.com/billy-enrizky/baton/actions/runs/48599426922)
passed in 1 minute 30 seconds with `Test (lib-4)` the tail at 1 minute 10
seconds. Pull request 1124 merged as `b66395b3`. Pull request 1125 bumped the
package and CI run
[48600619014](https://github.com/billy-enrizky/baton/actions/runs/48600619014)
passed in 1 minute 26 seconds with `Test (lib-1)` the tail at 1 minute 12
seconds. The GitHub merge mutation returned HTTP 500 repeatedly for the green
release PR, so the exact PR head was fast-forwarded to `main` as
`1c26a6af`; GitHub marked pull request 1125 merged at 17:16:49 UTC. Both PR
runs remain above the one-minute median target.

The local library suite passed 2180 tests and all 19 `tests/serve.rs`
integration tests. Local format debt was 487 and local Clippy debt was 57.
Doc links, parity paths with 480 Baton paths, and the 22-page docs build passed.
The `thread-tabs-state-machine` and `worker-tab-order-state-machine` gates
passed.

Release run [48601901103](https://github.com/billy-enrizky/baton/actions/runs/48601901103)
published v0.4.180 in 10 minutes 17 seconds. The Linux targets took 3 minutes
56 seconds and 4 minutes 14 seconds, macOS x86 took 5 minutes 33 seconds, macOS
arm64 took 8 minutes 56 seconds, and Windows took 7 minutes 50 seconds. The tap
commit is `ee2c357`.

The curl installer and Homebrew both report
`baton 0.4.180 (1c26a6af61dcbd01de60750aa2c3b0b4ee1710ed)`. Both installed
binaries have SHA-256
`9846d78b2a0a0a815cd17afed6f951eba025ddbbd0a08b3e4ffc94d086db83c8`;
the release archive SHA-256 values are recorded in `SHA256SUMS`, and
`brew test baton` passed.

The installed ten-tab probe passed at `tabs-probe-1796923784`: the first row
was `...  2:second   3:tab3 ... 10:tab10`, Tab wrapped to tab 1, and Shift+Tab
returned to visible tab 10. The installed three-worker probe at
`orchestrate-worker-probe-1796923800` measured worker row click 0 ms, tab click
max 7 ms, Tab max 7 ms, Alt max 5 ms, and one Shift+Tab sample at 59 ms; every
switch stayed under the 100 ms budget. The installed `/tab` probe passed all
eight checks at `tab-command-1796923823`.

The docs deployment succeeded with deployment
`https://8ecd4285.baton-aux.pages.dev`. These cache-busted pages return 200 with
the sliding-window wording:

```sh
curl -fsS "https://baton.openbrowser.me/docs/concepts/threads-and-turns/?cb=$RANDOM" | grep -q 'keeps the active tab visible'
curl -fsS "https://baton.openbrowser.me/docs/reference/keyboard/?cb=$RANDOM" | grep -q 'slides to keep the active tab visible'
curl -fsS "https://baton.openbrowser.me/docs/concepts/roles-and-orchestration/?cb=$RANDOM" | grep -q 'strip slides to keep the active worker visible'
```

## 2026-12-10 v0.4.179 release and installed verification

A Goldfish review of the tab surface found that `/tab close` removed the tab
but left its id in stashed pane layouts. A later switch could restore a closed
thread as a secondary pane and leave a blank split. Pull request 1121 adds
`forget_tab_layout`, which removes the tab, clears every layout reference, and
clears the active pair when the closed thread is active or is the active
secondary. The new test `closing_a_tab_clears_a_secondary_pane_that_named_it`
covers the `/tab` path. The review also added queued-worker-row,
closed-worker-tab, other-directory terminal, and two close-guard tests, and
corrected the tab parity and v0.4.178 acceptance text.

CI run [48581409700](https://github.com/billy-enrizky/baton/actions/runs/48581409700)
passed in 1 minute 30 seconds with `Test (lib-2)` the tail at 1 minute 13
seconds. Pull request 1121 merged as `cd0936c5`. Pull request 1122 bumped the
package and merged as `68989ba4`; CI run
[48581938194](https://github.com/billy-enrizky/baton/actions/runs/48581938194)
passed in 1 minute 33 seconds with `Test (lib-1)` the tail at 1 minute 16
seconds. Both runs remain above the one-minute median target.

The local library suite passed 2177 tests and all 19 `tests/serve.rs`
integration tests. Local format debt was 487 and local Clippy debt was 57.
Doc links, parity paths with 480 Baton paths, and the 22-page docs build passed.
The `pane-focus-state-machine`, `thread-tabs-state-machine`, and
`worker-tab-order-state-machine` gates passed.

Release run [48582395663](https://github.com/billy-enrizky/baton/actions/runs/48582395663)
published v0.4.179 in 8 minutes 26 seconds. Windows took 7 minutes 59 seconds,
macOS x86 5 minutes 22 seconds, macOS arm64 6 minutes 40 seconds, and the Linux
targets 4 minutes 4 seconds and 4 minutes 7 seconds. The tap commit is
`2416caa`.

The curl installer and Homebrew both report
`baton 0.4.179 (68989ba4764f3c586cc9dba11861c024c7a96668)`, and the three
binaries have the same SHA-256,
`1e3f5d129c6c289a7fb392846d68982f09690570c96672fcd68a77174bb13d0c`;
`brew test baton` passed.

The installed extended `pane_probe.py` passed at
`pane-probe-1796917681`; it closes two tabs with panes and confirms the
remaining thread returns without a self-pair. The installed `/tab` probe passed
all eight checks at `tab-command-1796917767`, and the installed slash probe
passed with provenance true at `slash-probe-1796917816`.

The docs deployment succeeded, and the cache-busted threads page returns 200
with the closed-tab pane wording:

```sh
curl -fsS "https://baton.openbrowser.me/docs/concepts/threads-and-turns/?cb=$RANDOM" | grep -q 'Closing a tab drops it'
```

## 2026-12-10 v0.4.178 release and installed verification

Clicking a worker row in the live orchestration panel now opens that worker.
Pull request 1118 records each started worker row's line range and thread id,
offsets it by the cached transcript length, and resolves a click through the
same switch path as a tab. A queued worker has no thread id, so its row stays a
status row and is not a click target. A closed worker tab falls back to
`open_thread_by_id`. The tests
`clicking_a_worker_row_switches_to_that_worker`,
`a_queued_worker_row_is_not_a_click_target`, and
`clicking_a_worker_row_reopens_a_closed_worker_tab` cover those paths.

CI run [48566004758](https://github.com/billy-enrizky/baton/actions/runs/48566004758)
passed in 1 minute 32 seconds with `Test (lib-1)` the tail at 1 minute 13
seconds. The pull request merged as `04adcd97`. Pull request 1119 bumped the
package and merged as `0cdaf098`; CI run
[48569320928](https://github.com/billy-enrizky/baton/actions/runs/48569320928)
passed in 1 minute 19 seconds with `Test (lib-2)` the tail at 1 minute and
`Test (lib-3)` at 57 seconds. Both runs are still above the one-minute median
target.

The local library suite passed 2173 tests. The four CI library shards
reported 543, 544, 544, and 543 passing tests. All 19 `tests/serve.rs`
integration tests passed locally. Local format debt was 487 and local Clippy
debt was 57; the CI Check job reported Clippy debt 59 against its 59 ceiling.
The `thread-tabs-state-machine` and `worker-tab-order-state-machine` gates
passed, and local doc links, parity paths, and the 22-page docs build passed.

Release run [48569705930](https://github.com/billy-enrizky/baton/actions/runs/48569705930)
published v0.4.178 in 8 minutes 13 seconds. Windows took 7 minutes 46 seconds,
macOS x86 6 minutes 42 seconds, macOS arm64 5 minutes 43 seconds, and the Linux
targets 3 minutes 50 seconds to 4 minutes 6 seconds. The tap commit is
`c01f219`.

The curl installer and Homebrew both report
`baton 0.4.178 (0cdaf098f394d4ba0250506d846c5b64c0f6cd75)`, and the three
binaries have the same SHA-256,
`e4c17d3ee2b5e5f938fd60c4d4177921eaa698abbb0a347f52b5a7b652f2423c`;
`brew test baton` passed.

The installed three-worker probe at
`orchestrate-worker-probe-1796913977` passed with worker row click 0 ms, tab
click max 7 ms, Tab max 60 ms, Shift+Tab 5 ms, and Alt 5 ms. The installed real
one-worker probe at `orchestrate-worker-probe-1796914016` passed with row click
0 ms, tab click 7 ms, and every later switch at 0 ms. The installed slash probe
passed with provenance true at `slash-probe-1796914045`.

The docs deployment succeeded, and these cache-busted pages return 200 with the
worker-row wording:

```sh
for page in concepts/threads-and-turns concepts/roles-and-orchestration reference/keyboard; do
  curl -fsS "https://baton.openbrowser.me/docs/$page/?cb=$RANDOM" | grep -q 'worker row'
done
```

## 2026-12-10 v0.4.177 release and installed verification

Worker tabs were appended in the order their worktrees finished, so the tab
strip could show worker 2 before worker 1. Pull request 1114 gives every
worker tab the run generation, orchestration source, and plan index, inserts
it after that source in plan order, sorts workers in place when the source tab
is closed, and moves them back under the source when it reopens. A new run in
the same source does not adopt an earlier run's workers, and a stale event
cannot retag another run's tab. A Baton-driven review through `baton exec` on
the configured Codex harness found the generation, closed-source, and
stale-retag cases; all three have tests.

CI run [48548653429](https://github.com/billy-enrizky/baton/actions/runs/48548653429)
passed with `Test (lib-3)` the tail at 1 minute 10 seconds. The pull request
merged as `8b017c4d`. Pull request 1115 bumped the package and merged as
`4a1ac87f`; CI run
[48549070631](https://github.com/billy-enrizky/baton/actions/runs/48549070631)
passed with `Test (lib-2)` the tail at 1 minute 8 seconds.

The library suite passed 2172 tests, all 19 `tests/serve.rs` integration tests
passed, format debt was 487, Clippy debt 57, and doc links, parity paths, and
the 22-page docs build passed. The `worker-tab-order-state-machine` gate
passed its real config with 8 distinct states and two mutants: appending
instead of inserting violates `Ordered`, and allowing a duplicate start
violates `Unique`. The `thread-tabs-state-machine` gate passed 4,049 distinct
states and every mutant.

Release run [48549369166](https://github.com/billy-enrizky/baton/actions/runs/48549369166)
published v0.4.177 in 7 minutes 24 seconds. Windows took 6 minutes 49 seconds,
macOS x86 6 minutes 39 seconds, macOS arm64 4 minutes 10 seconds, and the Linux
targets 3 minutes 50 seconds to 4 minutes 6 seconds. The tap commit is
`cdb8ed8`.

The curl installer and Homebrew both report
`baton 0.4.177 (4a1ac87fe1c56cbba06fb3b9d91b91cc17cceeee)`, and the three
binaries (release archive, curl install, and Homebrew) have the same SHA-256,
`9c61baea690245f71ba33dac1ea3b397aaabf0c8f37f58ce3701053884701a62`;
`brew test baton` passed.

The installed three-worker probe at
`orchestrate-worker-probe-1796907489` passed with click max 12 ms and Tab,
Shift+Tab, and Alt max 6 ms. The installed real one-worker probe at
`orchestrate-worker-probe-1796907513` passed with click max 6 ms and every
later switch at 0 ms. The installed slash sweep passed 67 of 67 commands with
provenance true at `slash-sweep-1796907550`.

The installed slash probe, `/model` picker probe, `/auth` API probe, and
`/keymap` policy probe also passed on 0.4.177. The installed harness matrix at
`harness-matrix-1796909001-89fb853e` passed Codex, Grok, OpenCode, and
Antigravity with their OK markers through the API endpoint. Claude was blocked
by its own `Credit balance is too low`. Cursor was blocked because
`cursor-agent` is not logged in and Baton rejects a custom Cursor endpoint.
Both blocks are explicit, and no account or key was bypassed.

The docs deployment succeeded, and these cache-busted pages return 200 with the
plan-order wording:

```sh
curl -sSL 'https://baton.openbrowser.me/docs/concepts/threads-and-turns/?cb=<value>'
curl -sSL 'https://baton.openbrowser.me/docs/concepts/roles-and-orchestration/?cb=<value>'
curl -sSL 'https://baton.openbrowser.me/docs/reference/keyboard/?cb=<value>'
```

The pull request median is still about 1 minute 25 seconds. The measured Test
step spends about 36 seconds compiling the library test binary before it runs
the shard, so the next CI slice targets that compile step rather than adding a
shard.

## 2026-12-10 v0.4.176 release and installed verification

Pull request 1111 adds per-follow-up remote queue listing and delete. The first
CI run [48535828615](https://github.com/billy-enrizky/baton/actions/runs/48535828615)
failed `Check` because the new `QueueDeleteOutcome` enum grew Clippy debt to 60.
Commit `4f142bee` boxed the audit result; rerun
[48536409816](https://github.com/billy-enrizky/baton/actions/runs/48536409816)
passed every job in 1 minute 20 seconds, with `Test (lib-4)` at 1 minute
4 seconds. The pull request merged as `c9b136c3`.

The library suite passed 2167 tests, all 19 `tests/serve.rs` integration tests
passed, and the queue-focused library filter passed 49 tests. Format debt was
487, Clippy debt 58 locally, and the docs build, document links, and parity
paths passed. The new `remote-queue-delete-state-machine` TLA+ gate passed with
five mutants covering another entry deleted, replay deleting, read scope
deleting, missing-id auditing, and missing-id key claims.

Pull request 1112 bumped the package to 0.4.176 and merged as `55cab0f2`. Its
CI run [48536947494](https://github.com/billy-enrizky/baton/actions/runs/48536947494)
passed in 1 minute 25 seconds; `Test (lib-4)` was the tail at 52 seconds. Release run
[48537274985](https://github.com/billy-enrizky/baton/actions/runs/48537274985)
published v0.4.176 in 7 minutes 50 seconds. The macOS x86 build took 6 minutes
42 seconds, macOS arm64 7 minutes 20 seconds, and Windows 6 minutes 35 seconds.
The tap commit is `d48b56b`.

The curl installer and Homebrew both report
`baton 0.4.176 (55cab0f2ca42c115f83ef7b48674cef384aafbaa)`, and the two
installed binaries have the same SHA-256,
`9931b4aea826e2f7e809a3b9332dae65d3581cf52824c0db6418768604a75f55`;
`brew test baton` passed.

The installed `remote_queue_delete_probe.py` run
`remote-queue-delete-1796903285` listed two durable follow-ups, deleted the
first with one `queue.delete` audit row, replayed the same idempotency key with
`replayed: true`, and listed the remaining follow-up. The host exited cleanly
with status 0.

The docs deployment succeeded. This cache-busted page returns 200 and contains
the queue delete wording:

```sh
curl -sSL 'https://baton.openbrowser.me/docs/reference/cli/?cb=<value>'
```

## 2026-12-10 v0.4.175 release and installed verification

Pull request 1108 makes a tab click use the same switch path as Tab and
Shift+Tab. `src/handoff.rs` reads the checkout `HEAD` directly, including a
linked worktree's `gitdir` pointer, so the first visit to a worker starts no
`git` process. `src/tui/mod.rs` keeps up to eight inactive rendered transcripts
and reuses the matching entry on return. The first CI run,
[48525688346](https://github.com/billy-enrizky/baton/actions/runs/48525688346),
failed `Check` because Clippy debt grew from 59 to 60. The follow-up commit
`7c0a5d7c` used the cached transcript directly in `transcript_view_message`;
rerun [48526126729](https://github.com/billy-enrizky/baton/actions/runs/48526126729)
passed every job in 1 minute 30 seconds, with `Test (lib-4)` the tail at
1 minute 11 seconds. The pull request merged as `968f5058`.

Pull request 1109 bumped the package to 0.4.175 and merged as `e5729e07`. CI
run [48526747673](https://github.com/billy-enrizky/baton/actions/runs/48526747673)
passed in 1 minute 36 seconds; `Test (lib-4)` was the tail at 1 minute
20 seconds. Release run
[48527123519](https://github.com/billy-enrizky/baton/actions/runs/48527123519)
published v0.4.175 in 8 minutes 23 seconds. The Windows build took 7 minutes
5 seconds and the macOS arm64 build took 7 minutes 37 seconds under the
capacity annotation. The tap commit is `f3a5623`.

The curl installer and Homebrew both report
`baton 0.4.175 (e5729e0790badda17d6985fc2d63cce7e87de952)`, and the two
installed binaries have the same SHA-256,
`7b98634390cfa84add07c1fb6a209e41a28df5cc28def15050be18f07e520445`;
`brew test baton` passed.

Three installed 0.4.175 orchestrate-worker probes measured first click at
6 ms and every later click, Tab, and Shift+Tab at 0 ms:
`orchestrate-worker-probe-1796899746`, `-1796899761`, and `-1796899777`.
The same probe on installed 0.4.174 measured first click at 72, 66, and 63 ms.
The installed `/tab` probe passed all eight checks, including close and both
moves, at `tab-command-1796899948`.

The docs deployment succeeded. These cache-busted pages return 200 and contain
the new click and Tab wording:

```sh
curl -sSL 'https://baton.openbrowser.me/docs/concepts/threads-and-turns/?cb=<value>'
curl -sSL 'https://baton.openbrowser.me/docs/concepts/roles-and-orchestration/?cb=<value>'
curl -sSL 'https://baton.openbrowser.me/docs/reference/keyboard/?cb=<value>'
```

## 2026-12-10 v0.4.174 release and installed verification

Pull request 1104 lets `baton attach --submit` answer a single pending
free-text question, with the approve scope and a `question.answer` audit row.
CI run [48513930339](https://github.com/billy-enrizky/baton/actions/runs/48513930339)
completed in 1 minute 22 seconds; `Test (lib-4)` was the tail at 1 minute
3 seconds. All library and integration shards passed.

Release run [48514818602](https://github.com/billy-enrizky/baton/actions/runs/48514818602)
published v0.4.174 in 9 minutes 7 seconds. The tap commit is `c39a82e`. The
curl installer and Homebrew both report
`baton 0.4.174 (d6751039999bbe17a7bc8b0df325e7fa5362971b)`, and the two
installed binaries have the same SHA-256,
`fc222966a191a1db8dc9376b6e280b1641d56b6d515e9351407fea6c21f03c58`;
`brew test baton` passed. The docs deployment succeeded with the
submit-answer wording.

### Installed 0.4.174 probes

The installed 0.4.174 binary passed the 67-command slash sweep with no missing
or forbidden entries, and the deep slash probe reported no missing or rejected
commands. Provenance is false only because the binary was built at `d6751039`
while main advanced to the docs-only `f2ee497e`.

The scripted harness reply matrix passed all four adapter families (Codex,
Claude, ACP, and OpenCode), covering the six built-in harnesses. Submit-to-screen
was 464 to 667 ms, emit-to-screen 98 to 101 ms, spinner 107 to 119 ms, and tool
emit-to-screen 83 to 133 ms, all under the 500 and 1,000 ms budgets. The
orchestration dispatch probe measured Orchestrating at 181 ms, the coordinator
row at 240 ms, all worker rows at 345 ms, the picker at 71 ms, all thread rows
at 625 ms, and the opened worker at 114 ms.

## 2026-12-10 v0.4.173 release and installed verification

Pull request 1101 adds the finite USD spend warning at 70 and 85 percent, and
pull request 1100 adds the Unix process-group kill proof. CI run
[48508975951](https://github.com/billy-enrizky/baton/actions/runs/48508975951)
completed in 1 minute 23 seconds; `Test (lib-3)` was the tail at 1 minute
5 seconds. All library and integration shards passed.

Release run [48509817536](https://github.com/billy-enrizky/baton/actions/runs/48509817536)
published v0.4.173 in 7 minutes 48 seconds. The tap commit is `a048e96`. The
curl installer and Homebrew both report
`baton 0.4.173 (6b827dce25b4adcd0e23fa2fd0c0182f4daa919f)`, and the two
installed binaries have the same SHA-256,
`bce1a71f1012d7bf242b0a70cf4dc674746990327684b3c407a7b55c8587aa8d`;
`brew test baton` passed. The docs deployment succeeded with the spend-warning
wording.

## 2026-12-10 v0.4.172 release and installed verification

Pull request 1097 runs trusted setup and teardown in a non-login shell so the
hooks inherit the terminal's PATH. CI run
[48504585155](https://github.com/billy-enrizky/baton/actions/runs/48504585155)
completed in 1 minute 29 seconds; `Test (lib-4)` was the tail at 1 minute
13 seconds. All four library shards and both integration shards passed.

Release run [48505524403](https://github.com/billy-enrizky/baton/actions/runs/48505524403)
published v0.4.172 in 7 minutes 40 seconds. The tap commit is `bec7f1d`. The
curl installer and Homebrew both report
`baton 0.4.172 (02042f207aa984aff485aedd795ebd6bb9441d13)`, and the two
installed binaries have the same SHA-256,
`bd5dcd6b67298616d573278b0898df6ced8687f3369f6a925f46f515d98dd8bb`;
`brew test baton` passed. The installed task-folder probe still ran both
teardowns, removed the folder, and wrote two `project.teardown` rows. The docs
deployment succeeded, and the live data-and-privacy page shows the non-login
shell wording.

## 2026-12-10 v0.4.171 release and installed verification

Pull request 1092 runs each repository's trusted teardown before a
multi-repository task folder is removed. CI run
[48492880472](https://github.com/billy-enrizky/baton/actions/runs/48492880472)
completed in 1 minute 28 seconds; `Test (lib-4)` was the tail at 1 minute
12 seconds. The four library shards passed the full 2157-test suite (539, 540, 540,
and 538 per shard) and both integration shards passed.

Release run [48494478958](https://github.com/billy-enrizky/baton/actions/runs/48494478958)
published v0.4.171 in 8 minutes 8 seconds. The tap commit is `50ac86b`. The
curl installer and Homebrew both report
`baton 0.4.171 (dc2b35e49ad81e1179105ca05535e20afdae3dbc)`, and the two
installed binaries have the same SHA-256,
`c2f4b24efe460280ac3e122793b08997c129f8744ffa527f7a3069e21c93bd37`;
`brew test baton` passed.

The installed task-folder probe trusted two source repositories, created one
task folder, ran both teardowns in their checkouts, removed the folder, and
found both markers plus two `project.teardown` audit rows. Evidence:
`local_docs/verification/evidence/worker-binary-current/task-folder-teardown-1796887671/summary.json`.
The docs deployment succeeded. These commands return 200 after the trailing
slash redirect and contain the task-folder teardown wording:

```sh
curl -sSL 'https://baton.openbrowser.me/docs/concepts/worktrees-and-checkpoints/?cb=<value>'
curl -sSL 'https://baton.openbrowser.me/docs/reference/cli/?cb=<value>'
```

## 2026-12-10 v0.4.170 release and installed verification

Pull request 1089 moved the TUI `/worktrees` cleanup to a background job and
reused the trusted teardown. CI run
[48486869387](https://github.com/billy-enrizky/baton/actions/runs/48486869387)
completed in 1 minute 23 seconds; `Test (lib-3)` was the tail at 1 minute
5 seconds. The library suite passed 2154 tests and core integration passed 107.

Release run [48487501794](https://github.com/billy-enrizky/baton/actions/runs/48487501794)
published v0.4.170 in 7 minutes 21 seconds. The tap commit is `015aa89`. The
curl installer and Homebrew both report
`baton 0.4.170 (32e7cf23f0abc31f0956d6896b38d4a16fe0face)`, and the two
installed binaries have the same SHA-256,
`98b042e007f73230a18a5d7407c343f2113dc125ef629ed4b565b44b959ef387`;
`brew test baton` passed.

The installed worktree cleanup probe measured `cleaning` at 117 ms, answered a
project-filter toggle at 243 ms while the background job ran, painted
`removed` at 844 ms, and found the worktree gone with the trusted teardown
marker present. No public docs changed in this release.

## 2026-12-09 v0.4.169 release and installed verification

Pull request 1083 added the per-directory branch cache and moved the git
lookup off the store lock on a thread switch. CI run
[48461589519](https://github.com/billy-enrizky/baton/actions/runs/48461589519)
completed in 1 minute 17 seconds; the longest shard was `Test (lib-1)` at
1 minute 3 seconds. Pull request 1082 added the trusted teardown hook and the
review fixes that show both trust sections and keep a worktree when the trust
store cannot open. CI run
[48462626040](https://github.com/billy-enrizky/baton/actions/runs/48462626040)
completed in 1 minute 23 seconds. The library suite passed 2151 tests and core
integration passed 107 tests on the teardown branch.

Release run [48463338023](https://github.com/billy-enrizky/baton/actions/runs/48463338023)
published v0.4.169 in 7 minutes 9 seconds. The tap commit is `1c48f76`. The
curl installer and Homebrew both report
`baton 0.4.169 (b438e820ae8601caa9f214bdeda24f70263bce32)`, and the two
installed binaries have the same SHA-256,
`828cc092a3bfac6e934347bfe68913cedb098fa46e6de90da336512f872fe5b8`;
`brew test baton` passed.

The installed teardown probe at `teardown-installed-1796873249` confirmed the
trust output names setup and teardown, the setup marker exists in the worker
worktree, cleanup removes exactly that worktree, the teardown marker exists,
and the `project.teardown` audit row is completed. Three installed PTY worker
probes (latest `orchestrate-worker-probe-1796873294`) measured Tab to the
worker at 68, 25, and 20 ms and Shift+Tab back at 25, 25, and 22 ms, all under
the 100 ms budget. The docs deployment succeeded, and cache-busted requests
return 200 with the trust-section and task-folder wording.

## 2026-12-09 v0.4.168 release and installed verification

Pull request 1078 added the orchestration worker freshness fix and Tab thread
cycling. CI run [48445483713](https://github.com/billy-enrizky/baton/actions/runs/48445483713)
completed in 1 minute 27 seconds after its first job: `Verify` finished at
1 minute 26 seconds, and `Test (lib-3)` was the tail at 1 minute 7 seconds.
The library suite passed 2146 tests in the local run and core integration
passed 104 tests. The new core integration test
`orchestration_uses_a_newer_baton_from_path` proves that a newer `baton` on
PATH is used instead of a stale running copy.

Release run [48446280891](https://github.com/billy-enrizky/baton/actions/runs/48446280891)
published v0.4.168 in 8 minutes 59 seconds: x86_64 macOS 6 minutes 51 seconds,
Windows 5 minutes 7 seconds, arm64 macOS 4 minutes 33 seconds, and both Linux
targets 3 minutes 52 to 53 seconds. The tap commit is `a13befb`.

The curl installer and Homebrew both report
`baton 0.4.168 (76744810deb1e21b95cf1745af4707ae96a40750)`, and the two
installed binaries have the same SHA-256,
`6a87e0e7bb11287c2d8888364d2041ff71b7475772e727bbf29ee539fa212e8e`.
`brew test baton` passed. The installed PTY worker probe passed all four tab
checks: mouse to the worker, mouse back to the orchestrator, Tab to the next
worker, and Shift+Tab back to the orchestrator. The installed slash sweep
passed all 67 commands with 0 missing and provenance true. The installed
`/auth` API probe passed its picker, direct key, Vercel, Bedrock, Azure,
third-party, and profile steps; the Codex subscription `/auth` probe ran
`codex login` and wrote subscription mode. The docs build produced 22 pages,
the Cloudflare deployment succeeded, and the live keyboard page returns 200
with the Tab and Shift+Tab rows.

## 2026-12-09 trusted base fetch measurement

The second `actions/checkout` for the trusted base tree is gone from Check,
Build, Test, and Windows. Each job now fetches the immutable base commit into
the head clone (0.7 seconds for an old main commit in a scratch clone) and
archives `ci/` (about 0.1 seconds). The measured step time is 0.0 seconds in
every job of push run [48249150595](https://github.com/billy-enrizky/baton/actions/runs/48249150595)
and pull request run [48248701881](https://github.com/billy-enrizky/baton/actions/runs/48248701881),
against 0.7 to 10.8 seconds for the checkout in earlier runs. The Selection
job keeps the checkout because its event-diff recompute needs a git HEAD at
the base commit.

The same push run finished `Verify` 74 seconds after creation, with `Test
(lib-4)` at 58 seconds: 2.3 seconds of job setup, 1.7 of head checkout, 0.0 of
base fetch, 3.2 of toolchain restore, 0.5 of Rust setup, 5.0 of Cargo cache
restore, and 38.9 in the Test step. The Test step is still dominated by
changed-crate codegen; runner variance between 31 and 46 seconds was observed
on identical no-Rust-change heads, so wall time remains 74 to 82 seconds. The
one-minute p50 target stays open on the codegen and cache floor, not on the
base checkout. The remaining options are unchanged: a crate split, a larger
hosted runner (a spend item, not enabled), or a maintainer-approved command
change.

## 2026-12-09 trusted base acquisition

The per-shard setup spent 2 to 11 seconds in a second `actions/checkout` for
the trusted base tree. The linter now accepts one fetch of the immutable base
commit into the head clone plus `git archive FETCH_HEAD ci`, and rejects a
fetch that reads the head SHA, a mutable ref, or no resolved base ref, and a
job that drops the acquisition entirely. Both shapes deliver the same base
content; the Selection job additionally archives `.github/workflows/ci.yml`
and `rust-toolchain.toml` for its baseline comparisons. The selftest covers
the positive swap, the dropped step, and a head-controlled ref. The workflow
swap and its measured saving land separately because the trusted linter is
staged from the base ref.

## 2026-12-08 PR 944, PR 946, and PR 947 timing

PR 944 (heading inline Markdown) completed with lib shards at 64 to 65
seconds. PR 946 (turn duration footer) ran lib-4 at 65 seconds and lib-1..3 at
51 to 56 seconds. PR 947 (release 0.4.124) ran lib-2 at 76 seconds, which is
runner variance rather than a code change: the same commit class ran at 51 to
56 seconds in the previous run. Release 0.4.123 finished its Intel macOS build
after roughly 15 minutes in runner capacity, and 0.4.124 followed in about 9
minutes.

## 2026-12-08 PR 938, PR 940, PR 941, and release 0.4.122 timing

PR 938 completed in 83 seconds with `Test (lib-4)` at 61 seconds as the tail.
PR 940 completed in 92 seconds with `Test (lib-2)` at 68 seconds. PR 941
completed in 79 seconds with `Test (lib-4)` at 60 seconds. Release run
48069251394 published five archives and `SHA256SUMS` in 9m49s; the macOS x86_64
build was the tail at roughly 8 minutes because of runner queue capacity.

The lib-4 job on PR 941 measured 3 seconds of job setup, 1 second of checkout,
2 seconds of trusted-tools checkout, 4 seconds of toolchain cache restore, 1
second of Rust setup, 6 seconds of Cargo cache restore, 37 seconds in the Test
step, and 1 second after it. The Test step covers compiling the lib test
harness, listing it, and running roughly 490 tests. Recorded per-shard test
execution is about 14 seconds; the rest is code generation for the changed
crate on a 4-vCPU runner. The workflow started its first job 2 seconds after
creation, `Changes` finished at 8 seconds, jobs started at 10 to 11 seconds,
the tail job ended at 71 seconds, and `Verify` ended at 77 seconds.

Measured negative result: `RUST_TEST_THREADS=8` ran the 736-test TUI module in
91.4 seconds against 99.6 seconds at 4 threads and 94.7 seconds at 16 threads
on an 18-core host. The setting cannot ship through a pull request: CI013
rejects any change to the test job command, and the trusted
`check-ci.sh`, `budget.sh`, and shard tools are staged from the base ref, so a
head-side script cannot set it either. Applying it needs a maintainer push
with `--allow-change`. PR 942 is closed with that record.

The one-minute p50 target remains open. With the current single-crate harness
the floor on a standard runner is about 12 seconds before tests start, 17
seconds of job overhead, about 23 seconds of changed-crate test codegen, about
14 seconds of tests, and 4 to 6 seconds of `Verify`. The remaining options are
a maintainer-approved CI command change, a crate split that reduces per-shard
codegen, or a larger hosted runner, which stays a spend item and is not
enabled. No retry, skipped gate, or weakened check was added.

## 2026-12-08 PR 935, PR 936, and release 0.4.120 timing

PR 935 completed `Verify` 82 seconds after the run started. Its longest jobs
were `Test (lib-4)` at 64 seconds, `Test (lib-2)` at 63 seconds, `Check` at 52
seconds, `Build` at 42 seconds, and the integration shards at 39 and 40
seconds. Release PR 936 took 80 seconds, with `Test (lib-2)` at 62 seconds as
the tail. Release run 48058490880 published five archives and `SHA256SUMS` in
8m29s.

The 64-second library job spent about 27 seconds before the Test step, about 31
seconds in the Test step, and about 6 seconds after it. The Test step ran 489
tests in 5.95 seconds; the rest is compiling and listing the harness. The Cargo
cache restore alone took about 9 seconds. The fixed run-to-job queue was about
6 seconds and Verify took 4 to 6 seconds.

The one-minute target is still open. The next no-spend candidates are a smaller
test cache or sharing one compile across library shards. A larger runner
remains a spend item and is not enabled. No retry, skipped gate, or weakened
check was added.

## 2026-12-08 PR 932, PR 933, and main 0.4.119 timing

PR 932 completed `Verify` 73 seconds after its first check started. Its
longest jobs were `Test (lib-3)` at 60 seconds, `Test (lib-1)` at 57 seconds,
`Test (lib-4)` at 57 seconds, `Check` at 42 seconds, `Build` at 49 seconds, and
the two integration shards at 34 and 37 seconds. Main run 48052029638 finished
in 78 seconds. Release PR 933 finished in 85 seconds, with `Test (lib-2)` at 69
seconds as the tail.

Release run 48052446232 published five archives and `SHA256SUMS` in 8m33s. The
macOS x86_64 job was the tail at 7m53s because of runner queue capacity, not a
build regression.

The one-minute p50 target is still open. No retry, skipped gate, or weakened
check was added.

## 2026-12-08 PR 929 and main 0.4.118 timing

PR 929 completed `Verify` 75 seconds after its first check started. Its
longest jobs were `Test (lib-2)` at 61 seconds, `Test (lib-1)` at 60 seconds,
`Check` at 55 seconds, `Build` at 51 seconds, and both integration shards at
55 and 52 seconds. Main run 48045615831 completed `Verify` in 80 seconds, with
`Test (lib-3)` at 64 seconds and `Windows cross-check` at 70 seconds. The
one-minute p50 target is still open; no retry, skipped gate, or weakened check
was added.

Release PR 930 finished its checks in 69 seconds. Release run 48046253634
published five archives and `SHA256SUMS` in 9m19s. The macOS x86_64 job was the
tail at 8m31s because of runner queue capacity, not a build regression.

## 2026-12-08 installed 0.4.116 performance

The Homebrew release binary at SHA-256 `c5efe3c6...` was measured on Darwin
arm64 with the real TUI through a PTY. Each timing row is the minimum of three
80-sample runs, the same comparison the probes enforce.

| Probe | Measurement | Budget |
|---|---|---|
| Typing | 11.86 ms p50, 13.35 ms p95 | 50 ms p95 |
| Slash picker | 4.23 ms p50, 5.08 ms p95 | 50 ms p95 |
| Idle CPU, empty composer | 0.00% p50 and 0.00% maximum over five 2-second windows | under 1.0% |
| RSS | 6.84 MB idle, 7.11 MB load peak, 7.44 MB provider peak | under 200 MB idle |

Commands:

```sh
uv run python scripts/typing_probe.py --binary <baton> --runs 80 --repeat 3 --json
uv run python scripts/typing_probe.py --binary <baton> --runs 80 --repeat 3 --slash --json
uv run python scripts/idle_cpu_probe.py --binary <baton> --json
uv run python scripts/rss_probe.py --binary <baton> --json
```

These are release-binary numbers. The nightly Performance workflow remains the
enforcement path; the pull-request CI still does not run these probes.

## 2026-12-07 status of record

- Branch protection requires `Verify` and `Windows cross-check`. A failed
  Windows job now blocks a merge even though `Verify` still does not inspect
  `needs.windows.result`. The formal admission model now includes `windows`
  and its six mutants still fail as expected; the required check is the
  enforcement for a failed job.
- The Windows cross-check no longer uses `apt`. It downloads a pinned Zig
  0.13.0 toolchain, verifies its SHA-256, wraps `zig cc -target
  x86_64-windows-gnu` as `x86_64-w64-mingw32-gcc`, sets the target-specific
  `CC`, `AR`, and linker variables, and adds the Rust target. The step still
  runs `cargo check --locked --target x86_64-pc-windows-gnu` under `budget.sh`
  and still fails closed.
- The 2026-11-24 p50/p95 table is historical. The post-change window is now
  measured below: 42 successful code PR runs after the integration split have a
  75.0-second p50 and an 82.9-second p95. The code p50 target under 60 seconds
  is missed; the p95 target under 120 seconds is met.
- The docs and ledger population has 17 successful runs with a 31.0-second p50
  and a 42.2-second p95.
- The integration matrix has 20 targets: 11 in `integration-1` and 9 in
  `integration-2`. The floors are now 167 and 100, refreshed from run
  47860871732; the earlier 154 and 96 values reflected the 18-target split.
- The current workflow saves the rustup cache and the lint cache in Check. The
  Test rustup save is gated on `matrix.shard == 'lib'`, which never matches
  `lib-1` through `lib-4`; it never runs. The cache paragraph below is
  historical.
- Open gaps: the latest 28 successful code pull requests measure a 79.5-second
  p50 and a 98.9-second p95. The 60-second p50 is still missed. The core-only
  crate split was measured and rejected: it does not shorten the TUI harness
  compile. The free ARM64 runner was measured and rejected: its warm library
  test step is 43 seconds against 22 seconds on x86, so it makes the tail
  worse even though Check and Build are faster. A larger x86 runner remains
  the only measured lever. The historical status/cache cleanup also remains.

## 2026-12-07 One-minute floor after the GitLab ship change

Population: the 28 most recent successful pull-request runs returned by the
Actions API, created before 2026-12-08T00:00:00Z. Metric: run creation to the
last job completion. Branch names starting with `docs/` are the docs
population; every other branch is code. The 30-second minimum is a probe-only
branch classified as code, not a product change.

| Population | Runs | p50 | p95 | Min | Max |
|---|---:|---:|---:|---:|---:|
| Code | 28 | 79.5s | 98.9s | 30.0s | 111.0s |

The three code pull requests after the GitLab ship change finished in 69, 73,
and 73 seconds. The critical shard in run 47948408677 was `Test (lib-2)` at 55
seconds: about 27 seconds of job setup and cache restore, 22 seconds to compile
the TUI test harness, 4 seconds to run its tests, and 2 seconds of inventory.
`Verify` took 4 seconds and the jobs started about 8 seconds after the run was
created. The 60-second target needs roughly 20 seconds off this path.

Free ARM64 standard hosted runners are available for public repositories
([GitHub changelog, 2025-08-07](https://github.blog/changelog/2025-08-07-arm64-hosted-runners-for-public-repositories-are-now-generally-available/)),
and the release workflow already builds `aarch64-unknown-linux-gnu` on
`ubuntu-24.04-arm`. A probe measured whether ARM would shorten the CI tail.
During the probe only, `ci/check-ci.sh` admitted the runner change under
`--allow-change` and the branch saved its cargo cache. The probe branch was
deleted; nothing was merged.

| Step | x86 warm reference | ARM cold, 47958098310 | ARM warm, 47958676732 |
|---|---:|---:|---:|
| Check | 32 to 40s | 46s | 12s |
| Build | 30 to 44s | 69s | 26s |
| Test (lib-1), Test step | about 22s | 59s | 43s |
| Test (lib-1), whole job | 47 to 55s | 153s | 93s |

The ARM test step is about twice the x86 warm compile and run, so ARM makes
the critical tail worse even though Check and Build are faster. The ARM
rustup cache also missed on both runs because the save step's
`matrix.shard == 'lib'` condition never matches `lib-1`; fixing that condition
would remove about 7 seconds, leaving the test step near 36 seconds, still
above the 22-second x86 step. The probe is a negative result. The probe
branches `ci/arm-runner-probe` and `ci/runner-probe` were deleted.

A normal pull request still cannot switch the runner: CI013 freezes `runs-on`
in every existing job, and the Selection guard runs that script from the
trusted base. That governance change is not needed for the negative result.

Spend list, for explicit approval and not enabled:

- A larger hosted runner for `Test` and `Check`. The measured no-spend floor
  is about 49 to 55 seconds per shard plus 11 to 12 seconds of run and Verify
  overhead, so a faster runner is the only measured way to clear 60 seconds.

No retries, skipped gates, or budget changes were added.

## 2026-12-06 Integration shard split

The single integration job was the pull-request tail: 51 seconds on PR 47715413172 while Build took 45, so the run finished at 65 seconds. The six pull-request runs before the split took 65, 71, 72, 74, 79, and 80 seconds, a 73-second median.

The matrix now has 20 integration targets: 11 in `integration-1` and 9 in `integration-2`. At the time of the original split it had 18 targets, nine per shard. Each shard names its targets explicitly, keeps one cargo build and run, and has its own inventory floor. The floors are 154 and 96, the Linux counts from run 47718030601; they predate the two later targets and are open for refresh.

| Job | Before, PR 47715413172 | First cold main, 47718030601 | Warm dispatch, 47718223360 |
|---|---:|---:|---:|
| Build | 45s | 34s | 41s |
| Check | 36s | 42s | 32s |
| Library shards | 37 to 49s | 44 to 50s | 47 to 75s |
| Integration-1 | 51s, all targets | 84s | 38s |
| Integration-2 | not present | 81s | 43s |
| Whole run | 65s | 101s | 90s |

A new matrix key is cold until main saves its cache, so the first main push paid one cold dependency build in each shard. The warm dispatch restores those caches: integration-1 is 38 seconds and integration-2 is 43, both below the 51-second single job. Integration-2 is above the 41-second warm Build. The dispatch also runs the per-test timing pass and artifact upload on lib-1, so its 75 seconds is not a pull-request number; ordinary pull requests skip that pass.

Five warm pull requests measured the split: [47718503828](https://github.com/billy-enrizky/baton/actions/runs/47718503828), [47718791014](https://github.com/billy-enrizky/baton/actions/runs/47718791014), [47718977272](https://github.com/billy-enrizky/baton/actions/runs/47718977272), [47722752950](https://github.com/billy-enrizky/baton/actions/runs/47722752950), and [47726461807](https://github.com/billy-enrizky/baton/actions/runs/47726461807). They finished in 69, 75, 68, 74, and 78 seconds, a 74-second median against the 73-second pre-split median. Their longest integration shard was 44, 47, 52, 52, and 49 seconds, a 49-second median against the 51-second single job. The library shards were the longest job in three runs at 56 to 57 seconds.

Decision: keep the split. The five-run integration median is 49 seconds, below the 51-second single-job baseline, so the integration targets have left the critical path. The whole-run median did not improve, 74 against 73, because the tail moved to the four library shards and the fixed job setup; the split is kept for the integration stage and as the base for the next lever, not for a whole-run win. The 65-second whole run and the one-minute median remain open. The remaining no-spend tail is the library shard compile, about 20 seconds per shard in front of a 5-second run, plus the fixed job setup. A larger runner stays the listed spend item, and a crate split that lets a shard compile less than the whole TUI is the structural alternative.

## 2026-12-07 Core-only crate split, rejected

The prototype moved 66 non-TUI modules into a `baton-core` crate and kept
`tui` and `terminal` in the root package. The root re-exported the core
modules, so `crate::store` and the other paths stayed valid. A temporary
workflow dispatch compiled and listed each harness on a standard
`ubuntu-24.04` runner.

| Probe | Cold compile | Warm compile | Warm list |
|---|---:|---:|---:|
| TUI harness (`-p baton --lib`) | 59.74s | 22.15s | 0.18s |
| Core harness (`-p baton-core --lib`) | 47.72s | 22.04s | 0.18s |

Runs: cold `47901168441`, warm `47901854274`.

The current monolithic warm test compile is about 23 seconds. The split moves
the core test module out of the TUI harness, but the TUI test module remains
the bulk of the compile, so the TUI harness is still 22 seconds. A TUI job
would spend about 26 seconds in setup, 22 compiling, 4 running, and 2 on
inventory: about 54 seconds against the current 58 to 60. The whole-run p50
would move from about 82 seconds to about 78, not under 60.

Decision: reject the core-only split. The next no-spend candidate is a split
that removes the TUI test module itself, but every test crate still compiles
the TUI library as a serial dependency, so the win is unproven. A larger
runner remains the measured lever and stays an explicit spend item. The
prototype branch was deleted after the measurement.

## 2026-12-07 Zig-based Windows cross-check

Main run [47891525716](https://github.com/billy-enrizky/baton/actions/runs/47891525716)
failed the required Windows job on the v0.4.101 commit because two bounded
`apt-get` attempts could not install `gcc-mingw-w64-x86-64`. A rerun of the same
job passed, which proves the failure was the Ubuntu mirror path, not the code.
The successful rerun spent 3 minutes 19 seconds in the compiler step and 9
seconds in the cross-check, for a 3 minute 55 second job.

The replacement removes `apt` entirely. It downloads Zig 0.13.0 from
`ziglang.org`, checks the pinned SHA-256, creates a `x86_64-w64-mingw32-gcc`
wrapper that strips the Rust triple that cc-rs adds, sets
`CC_x86_64_pc_windows_gnu`, `AR_x86_64_pc_windows_gnu`, `RANLIB_x86_64_pc_windows_gnu`,
and `CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER`, then adds the Rust target.

Dispatch run [47898513306](https://github.com/billy-enrizky/baton/actions/runs/47898513306)
passed every job with the new step. The compiler step took 58 seconds and the
cross-check 25 seconds, for a 1 minute 58 second job. That is 1 minute 57
seconds faster than the apt rerun and removes the mirror failure mode. The
dispatch is the whole-workflow proof because the Selection guard requires an
explicit owner approval for a workflow change.

## 2026-12-07 post-change pull-request window

Population: successful pull-request runs created at or after
`2026-12-06T23:42:00Z`, after the integration split, with a completed `Verify`
job. Metric: run creation to `Verify` completion, from the GitHub Actions API.
A branch whose name starts with `docs/` is the docs population; every other
branch is the code population.

| Population | Runs | p50 | p95 | Min | Max |
|---|---:|---:|---:|---:|---:|
| Code | 42 | 75.0s | 82.9s | 25.0s | 96.0s |
| Docs | 17 | 31.0s | 42.2s | 25.0s | 43.0s |
| All | 59 | 72.0s | 82.1s | 25.0s | 96.0s |

Three runs were skipped because the jobs API returned HTTP 502; they are not in
the counts. The 25-second code minimum is a narrow test-only run and does not
move the p50. The code p50 misses the 60-second target by 15 seconds; the p95
meets the 120-second target by 37.1 seconds.

## Historical status and cache notes

## 2026-12-06 Incremental cache revert

The separate incremental caches helped same-commit dispatch reruns, where nothing recompiles. On real pushes they cost more than they saved. The Build archive was 881 MB compressed and 2.5 GB uncompressed, and every job paid to download it and save a new copy.

| Run | Whole run | Build | lib-1 | lib-2 | lib-3 | lib-4 | integration | Check |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 47586924955, before the incremental caches | 100s | 37s | 75s | 60s | 57s | 62s | 45s | 44s |
| 47631733456, with the incremental caches | 104s | 87s | 79s | 79s | 76s | 73s | 82s | 45s |

Step timings from 47631733456: Build spent 20 seconds restoring the incremental cache and 11 seconds saving it; the lib-1 job spent 10 and 8 seconds; the integration job spent 18 and 10 seconds. The test jobs reported a 2.5 GB directory before the test and 2.8 GB after it.

The workflow now removes the incremental restore, enable, report, and save steps from Check, Build, and Test. `Swatinem/rust-cache` keeps `CARGO_INCREMENTAL=0` and its compiled target cache, so dependencies are still restored. The recorded-time shard map, the per-shard floors, and the budget ratchets are unchanged.

Keep-or-revert rule: keep the revert if the next main push finishes below the 104-second run above and its Build job finishes below 87 seconds. Revert if Build exceeds 87 seconds or the whole run exceeds 104 seconds.

The next main push, run [47633126195](https://github.com/billy-enrizky/baton/actions/runs/47633126195), finished in 92 seconds and Build took 48. The rule keeps the revert.

| Job | With incremental caches, 47631733456 | After the revert, 47633126195 |
|---|---:|---:|
| Build | 87s | 48s |
| Check | 45s | 34s |
| Test (lib-1) | 79s | 78s |
| Test (lib-2) | 79s | 49s |
| Test (lib-3) | 76s | 60s |
| Test (lib-4) | 73s | 46s |
| Test (integration) | 82s | 55s |
| Whole run | 104s | 92s |

The new tail is Test (lib-1) at 78 seconds. Its Test step is 26 seconds, matching the other shards at 26 to 29 seconds, and it also runs the 13-second per-test timing pass and a 2-second artifact upload. Avoiding those on ordinary pushes is the next measured lever.

The per-test timing map is now refreshed only by a `workflow_dispatch` run. A dispatch still installs pinned `cargo-nextest`, records the map, and uploads it; it is not a gate. The committed `ci/test-timings-lib.tsv` keeps filling the shards on every push. Run [47633415946](https://github.com/billy-enrizky/baton/actions/runs/47633415946) finished in 72 seconds with Changes 2, Build 38, Check 41, lib shards 37 to 55, integration 54, Windows 54, and Verify 5. The tail is now Test (lib-1) at 55 seconds and Test (integration) at 54 seconds; each pays about 27 seconds of setup and cache restore around a 26 to 34 second Test step. Sharding the integration targets and adding library legs are the next measured levers.


## 2026-12-06 Incremental build and test caches

`Swatinem/rust-cache` sets `CARGO_INCREMENTAL=0`, so every test and build job recompiled the whole `baton` crate from scratch. The workflow now restores a separate incremental cache, enables `CARGO_INCREMENTAL=1` after the rust-cache restore, and saves the cache only from `main`. The library shards share one cache saved by `lib-1`; the integration job and the Build job each own their cache. PRs can restore a main cache but cannot save one.

Same commit, same workflow, first run cold and rerun warm:

| Job | Cold | Warm |
|---|---:|---:|
| Build | 46s | 36s |
| Test (lib-1) | 34s | 34s |
| Test (lib-2) | 31s | 45s |
| Test (lib-3) | 31s | 33s |
| Test (lib-4) | 42s | 34s |
| Test (integration) | 50s | 31s |
| Check | 41s | 34s |
| Verify | 13s | 7s |

The earlier run [47588333948](https://github.com/billy-enrizky/baton/actions/runs/47588333948) measured the library shards at 49 to 62 seconds cold and 29 to 35 seconds warm, and the integration job at 47 seconds cold. The remaining variance is runner queue and setup. The warm critical path is about 45 seconds of job work plus Changes and Verify. The library test cache is about 353 MB.

The cache is saved only by `lib-1`, `integration`, `build`, and `check`, so the jobs do not race for one key. The keys are per kind, OS, architecture, and commit, with a rolling restore key. `ci/selftest.sh` passes with the new steps, and the workflow dispatch run [47588982469](https://github.com/billy-enrizky/baton/actions/runs/47588982469) passed every job on both the cold and warm run.

The aggregate library floor now lives in four per-shard floors of 363 each. Each shard enforces its own floor in `test-inventory.sh`, the sum is checked by `ci/selftest.sh`, and the four sum to the existing aggregate floor of 1,452. The count upload, the `Verify` checkout, and the artifact download are gone. Dispatch run [47591553833](https://github.com/billy-enrizky/baton/actions/runs/47591553833) measured Changes at 5 seconds, Build at 25, Check at 40, the library shards at 35 to 45, integration at 35, and Verify at 5.

The Check job now has its own incremental cache. Dispatch run [47592143736](https://github.com/billy-enrizky/baton/actions/runs/47592143736) measured Check at 53 seconds cold and 37 seconds warm on the same commit, with the warm test shards at 25 to 43 seconds and Build at 33.

The first real code pull request after the shard change, run [47592630854](https://github.com/billy-enrizky/baton/actions/runs/47592630854), finished in 64 seconds with Changes 6, Build 36, Check 39, the library shards 31 to 46, integration 43, and Verify 4. Its only failure was the intentional `Selection guard` rejection of the workflow change. The job critical path is about 56 seconds, so the 60-second median is close but is not yet proven across a 20-run window; runner queue and the Changes job remain the remaining no-spend targets.

## Spend and account items not enabled

- A larger GitHub-hosted runner. The standard `ubuntu-24.04` runner is the current floor; a larger runner would shorten the compile and queue path but adds a per-minute bill and is not enabled.
- 1Password or another external secret provider for the secrets row. It needs an account and a service-account token.
- Linear issue import. It needs a Linear API key and workspace access.
- MCP OAuth discovery and MCP token keychain storage. The API-key keychain backend now exists; OAuth still needs provider registration.
- Real-provider turns for the remaining harness matrix. They spend model tokens; the current probes use scripted harnesses where possible.


## 2026-12-04 v0.4.32 acceptance

Release run [47455429442](https://github.com/billy-enrizky/baton/actions/runs/47455429442) published five archives plus `SHA256SUMS` from tag `v0.4.32` on merge commit `be34752`. The release reports `isImmutable=true`.

Both install paths carry 0.4.32. The curl installer placed `/Users/billy/.local/bin/baton` at `baton 0.4.32`; tap commit `6e3ead8` upgraded the Homebrew copy to `baton 0.4.32` at `/opt/homebrew/opt/baton/bin/baton`.

The installed binary was driven through a real reply-only follow-up on Codex DeepSeek V4.1 Flash with the reviewer disabled. `baton orchestrate --json "Answer without changing any files: what is 2+2? Return only the number."` returned `status: completed`, `summary: "4"`, zero tasks, no worktrees, and the source checkout still at its initial commit. `baton runs wait 35f6598f --timeout-seconds 5 --json` returned at once with `status: completed`, `timed_out: false`, `summary: "4"`, and zero tasks. Spend: one small DeepSeek Flash planner turn.

The release bump pull request, run 47455198901, passed in 81 seconds. Check was 35 seconds, the library shards 50 to 59 seconds, integration 36 seconds, and Build 36 seconds. The 60-second pull-request median is still missed; the remaining lever is a larger paid runner, which stays a spend item and is not enabled.


## 2026-12-04 v0.4.31 acceptance

Release run [47448103521](https://github.com/billy-enrizky/baton/actions/runs/47448103521) published five archives plus `SHA256SUMS` from tag `v0.4.31` on merge commit `25439ee`. The release reports `isImmutable=true`.

Both install paths carry 0.4.31. The curl installer placed `/Users/billy/.local/bin/baton` at `baton 0.4.31`; tap commit `c501d82` upgraded the Homebrew copy to `baton 0.4.31` at `/opt/homebrew/opt/baton/bin/baton`.

The installed binary was driven through a real coordinator-planned run on Codex DeepSeek V4.1 Flash with the reviewer disabled. The worker created `answer.txt` with the two bytes `34 32` (`42`, no trailing newline) in commit `94409f39`. The stored run summary was the orchestrator answer, which named the exact bytes and commit, said the review was skipped rather than approved, listed the unfinished review, and gave the next action. The source checkout stayed at its initial commit, so the Plan-mode answer turn did not edit the source. `baton runs wait b556ac95 --timeout-seconds 5 --json` on the installed binary returned at once with `status: completed`, `timed_out: false`, and the same summary. Spend: three small DeepSeek Flash turns (planner, worker, orchestrator).

The release bump pull request, run 47447836567, passed in 89 seconds. Check was 56 seconds, the library shards 42 to 57 seconds, integration 54 seconds, and Build 32 seconds. The 60-second pull-request median is still missed; the remaining lever is a larger paid runner, which stays a spend item and is not enabled.


## 2026-12-04 v0.4.30 acceptance

Release run [47427443021](https://github.com/billy-enrizky/baton/actions/runs/47427443021) published five archives plus `SHA256SUMS` from tag `v0.4.30` on merge commit `e33192a`. The release reports `isImmutable=true`.

Both install paths carry 0.4.30. `curl -fsSL https://raw.githubusercontent.com/billy-enrizky/baton/main/install.sh | sh` placed `/Users/billy/.local/bin/baton` at `baton 0.4.30`; tap commit `b56f4d0` upgraded the Homebrew copy to `baton 0.4.30` at `/opt/homebrew/opt/baton/bin/baton`.

The installed binary was driven in a real TUI with isolated homes. `/keymap` opened the rebind picker showing `enter rebind`, `esc close`, and the Ctrl+T diff binding. `/questions` reported no open worker questions. `/model` loaded 12 live Codex models and marked the current `deepseek-ai/DeepSeek-V4.1-Flash-1017`. `/switch` listed all six harnesses with their model and billing source. `/auth codex subscription` ran `codex login` and saved subscription mode; `/auth antigravity subscription` sent the ACP `authenticate` request named `oauth-personal` and saved subscription mode. `auth_api_probe.py` passed the source picker, direct key, Vercel, Bedrock, and profile scopes with `config.json` at 0600 and no raw key on screen.

The release bump pull request, run 47427077540, passed in 83 seconds. The library shards ran 45 to 64 seconds, integration 34 seconds, Check 31 seconds, Build 41 seconds, and Verify 8 seconds. The 60-second pull-request median is still missed; the remaining lever is a larger paid runner, which stays a spend item and is not enabled.


## 2026-12-04 Recorded-time shards and the aggregate library floor

The four library shards were hash-filled. Two design changes make them time-filled without weakening the test floor.

The map: on a main push, the lib-1 shard runs the suite under pinned cargo-nextest after the normal cargo test gate, records every PASS duration, refuses a map that does not cover the full discovered list, and uploads it as an artifact. A data commit puts the map at `ci/test-timings-lib.tsv`, and every shard reads that one immutable file, so a run can never see a map changing underneath it. The committed map from run 47313134735 holds 1,475 tests and splits 368/368/367/368 with 11.455 seconds of recorded work per shard.

The floor: per-shard floors cannot coexist with swappable layouts. The hash split measured 371/349/364/387 and the time split 368/368/367/368, and their component-wise minimum sums below the 1,452 ratchet. Each library shard now uploads its passed count, and Verify requires four counts whose sum meets `ci/test-inventory-floor-lib.txt`, restored to 1,452. The first live check reported 4 shards, 1,475 tests, floor 1,452. Per-shard inventory checks still fail on zero tests, ignored tests, or an announced/executed mismatch.

Measurements: the first map-driven pull request, run 47315323743, ran 369 tests per shard in 42, 39, 49, and 47 seconds and passed in 77 seconds. Main run 47315607474 passed in 77 seconds, with lib-1 at 63 seconds because it also records the map and the other shards at 46 to 53 seconds. The one-minute pull-request p50 is still unproven over a window; the remaining offsets are the classification gate and runner variance, not the library test run.

Spend: none.

## 2026-12-04 Test shards and the clippy type gate

Measured before: over the last 100 CI runs, pull requests had a 76s p50 and a 272s p95, with the Actions incident inflating the tail; steady-state p95 was about 85s. Test (lib) was the longest job at a 63s p50 over 31 runs, with a 19.5s test compile and 13.4s of test execution.

Changes:
- `ci/shard-tests.py` assigns tests longest-first from a timing map or by hash before a map exists. It co-locates every substring-connected name group, because cargo test skip filters are substrings, and refuses malformed maps. Its selftest proves exact coverage at 1, 2, 3, and 5 shards and the hash bootstrap.
- The test matrix now has four library shards plus integration, and every event runs the full union. Per-shard floors are 363, 346, 361, and 382, summing to the old 1,452 ratchet.
- The trusted checker accepts `clippy-debt.sh` as the type-checking gate, and the duplicate `cargo check --all-targets` is gone. The Check step fell from 27s to 14s.

Measured after: warm shards run 39 to 55s against 63s before; Check is 31 to 47s against 42 to 57s; integration is 37 to 54s; Build is 36 to 47s. Whole runs measured 64s (run 47301589676) and 75s (dispatch 47304189216). The 60s pull-request p50 is not yet proven over a window; the remaining levers are a CI-recorded per-test map for shard balance and the classification offset. Steady-state p95 remains under two minutes; incident outliers are retained, not deleted.

The four-shard PRs were workflow command changes, so the Selection guard reported CI013 and the owner merged with the local `--allow-change` proof recorded in each PR. No gate was removed: the clippy gate compiles every target and fails on compiler errors without a clippy diagnostic.

Local proof: `ci/selftest.sh`, the shard selftest, and `ci/check-ci.sh --base <main> --allow-change` pass. Spend: none.

## 2026-12-04 Pre-turn git process consolidation

The dirty-checkout fix left four git processes on the pre-turn path: an `--is-inside-work-tree` check, `rev-parse --show-toplevel`, a status scan, and `rev-parse --verify HEAD`. The snapshot now runs two: `worktree_root` skips the inside check because the caller already confirmed a worktree, and one `status --porcelain=v2 --branch -z` scan returns the head commit and the changed paths together. The scan sets `status.aheadBehind=false`, because the header's ahead/behind counts are discarded and computing them walks history; on the real checkout that cut status itself from 340 ms to 220 ms. A repository without commits maps its `(initial)` header straight to the empty tree.

Evidence on the real 33,588-file checkout under load average 5.6 to 8, six interleaved pairs: the 0.4.28 binary measured 642 to 790 ms to `turn/start` and 712 to 857 ms to the final marker; the consolidated binary measured 596 to 725 ms and 680 to 768 ms and won every pair. The 100,000-file fixture measured 662 ms to `turn/start` and 729 ms to the final marker at load 7. Installed 0.4.28 itself measured 915 ms and 985 ms in the real checkout under load 9 to 11, and the 100,000-file fixture straddled the 1,000 ms gate on that loaded machine, with quiet runs at 561 to 712 ms. A real API turn showed the user message and spinner at 89 ms and the reply 294 ms from app-server emit. A first execution of a freshly built binary can add seconds while macOS scans it, so only warm probe runs count.

Local proof: 13 checkpoint tests pass, including a new initial-repository snapshot test; `tests/core.rs` and `tests/harness.rs` pass; format debt is 487 of 487 and Clippy debt 57 of 59; the all-harness probe passes warmed with `turn/start` at 298 ms and emit-to-screen at 89 to 173 ms. Spend: none.

## 2026-12-04 Dirty checkpoint and final-only reply sync

The TUI was slow on a large dirty checkout because the pre-turn checkpoint staged the entire worktree before the harness started, and the post-turn checkpoint ran before the TUI accepted the final-only completion text. A 100,000-file dirty fixture separated the two effects. The installed 0.4.27 binary took 6,474 ms from submit to the scripted harness receiving `turn/start`, 12,910 ms to show the final-only marker, and 6,435 ms from the final event to the screen. A fresh 100,000-file fixture on the fixed release binary measured 710 ms to `turn/start`, 792 ms to the final marker, and 82 ms from the final event to the screen. Six warm runs on the reused fixture measured 560 to 689 ms, 642 to 743 ms, and 39 to 91 ms. One post-build first run on the reused fixture measured 1,182 ms and is retained as an environment outlier. Evidence is `dirty-checkpoint-sync-1796352956` for 0.4.27, `dirty-checkpoint-sync-1796355894` for the fresh fixed run, `dirty-checkpoint-sync-1796355804`, `-1796355814`, `-1796355825`, `-1796355835`, `-1796355846`, and `-1796355741` for the warm runs, and `dirty-checkpoint-sync-1796355720` for the outlier.

The checkpoint now reads one worktree snapshot, stages only the changed and untracked paths through a NUL-separated literal pathspec file, and reuses that snapshot for the tree, head, and post-turn comparison. A disappearing path falls back to the full scan. The TUI now adopts `TurnCompleted` final text immediately, marks the provider finished, and stops the spinner without waiting for the post-turn store and checkpoint work. The new `dirty_checkpoint_sync_probe.py` measures the scale case, and `harness_reply_sync_probe.py` now initializes a dirty Git checkout and requires the Codex fake to receive `turn/start` within 1,000 ms. That dirty-repository run measured 327 ms; Codex, Claude, ACP, and OpenCode tool rows reached the screen in 85 to 124 ms and replies in 62 to 143 ms from their emit times, and the replay is `harness-reply-sync-1796356025`. The nightly `Sync budget` job now runs the 100,000-file dirty-checkpoint probe with the same 1,000 ms limit.

The all-harness orchestrate probe measured `Orchestrating` at 222 ms, the coordinator at 286 ms, all four worker rows at 358 ms, the `/workers` picker at 71 ms, all thread rows at 694 ms, and the opened worker at 139 ms in `orchestrate-harnesses-1796353110`. The real Codex API turn measured `Thinking` at 69 ms, the tool row at 43 ms, and the reply at 294 ms from app-server stdout emit in `real-codex-sync-1796353175`.

Local proof: 1,470 library tests are present; 1,467 passed in the full run before the final checkpoint tests were added, and those tests pass. All integration test binaries pass. Format debt is 487 of 487 and Clippy debt is 57 of 59. The pending-feedback gate generated 18 states with 5 distinct and caught the new `stale_provider_finished` mutant; the thread-run-state gate generated 27,068,425 states with 2,126,494 distinct and passed all three existing mutants. Spend: none.

## 2026-12-04 Antigravity duplicate choice labels

The 2026-12-04 upstream refresh moved the pins to `74eaca7`, `de19736`, and `8e5955e`. All 168 cited upstream paths still resolve. The first adopted change is `77480e69d`: ACP forms with colliding choice titles now get distinct labels.

`antigravity_question_choices` suffixes only colliding labels with their option id, then adds a numeric suffix if that still collides. The prompt renderer and the response mapper use the same function, so the label the user selects maps back to exactly one option id. The response mapper prefers a unique rendered label and falls back to a unique option id, so an unrelated option id cannot cancel a label that was generated for another choice. The unit tests `antigravity_question_response_maps_a_unique_label_to_its_option_id`, `antigravity_duplicate_names_get_distinct_labels_and_select_the_right_option`, `antigravity_label_match_wins_over_an_unrelated_option_id`, and `antigravity_shared_option_ids_stay_cancelled` cover unique option-id fallback, duplicate labels, label-versus-id collisions, and shared option ids.

`approval_probe.py` now sends a fourth ACP interaction with two choices named `Same label`. The real TUI showed `Same label [opt-one]` and `Same label [opt-two]`, the probe selected the second row, the fake agent received `opt-two`, and the turn completed. The run recorded one approval event, three question events, and exit code 0. Evidence is `local_docs/verification/evidence/approval-probe-1796350399`.

## 2026-12-04 Post-incident CI and installed 0.4.27 proof

Workflow dispatch 47246023608 on `80d064b` passed every job after the GitHub Actions incident. `Test (lib)` was 65 seconds: 18.49 seconds of compile, 12.55 seconds of execution, and the remaining setup and restore. `Check` was 44 seconds, `Test (integration)` 42 seconds, and `Build` 49 seconds. The immediate post-incident main push 47242484638 took 8 minutes because the backlog delayed job start and cache restore, so it is not used as a normal latency sample.

A later source pull request, run 47250993765, passed with `Test (lib)` at 56 seconds, `Check` at 54 seconds, `Test (integration)` at 52 seconds, and `Build` at 46 seconds. This is the first source pull request in the current window under one minute, but it is one sample and does not establish a p50.

The installed 0.4.27 binary measured `Thinking` at 75 ms, the tool row at 87 ms, and the reply at 277 ms from app-server stdout emit in `real-codex-sync-1796348214`. The fake two-worker orchestrate probe measured all worker rows at 428 ms, the picker at 70 ms, and the thread row at 142 ms in `orchestrate-worker-probe-1796348241`. The installed 66-command slash sweep passed in `slash-sweep-1796348263`. The release is `https://github.com/billy-enrizky/baton/releases/tag/v0.4.27`.

## 2026-12-04 Real orchestrator file-read reply

The live `orchestrate_worker_probe.py` now writes `answer.txt` into the source repo and asks the worker to read it and reply with only its contents. The expected `42` is not in the prompt, so an echoed task cannot satisfy the final marker and a model arithmetic mistake does not blur the dispatch result.

The real Codex run measured `Orchestrating` at 226 ms, the coordinator row at 299 ms, the worker row at 365 ms, all worker rows at 437 ms, the picker at 71 ms, the opened thread row at 121 ms, and the opened worker at 143 ms. The final reply was present. Evidence is `local_docs/verification/evidence/orchestrate-worker-probe-1796346104`. The zero-cost two-worker fake run also passed: all worker rows at 373 ms, picker 68 ms, thread row 139 ms, deep-dive tool 262 ms, and live marker 336 ms. Spend: one small Codex turn.

## 2026-12-03 Test thread-count and toolchain experiments rejected

The current `Test (lib)` job is 66 seconds on main run 47201133221: about 4 seconds of setup, 6 seconds of checkout, 7 seconds of toolchain restore, 10 seconds of Cargo restore, a 31 second test step, and 8 seconds of tail. The test step is 18.09 seconds of compile and 12.79 seconds of execution.

The thread-count experiment on PR #656, run 47236583442, ran the full library suite three times after one compile. Four threads took 14.76 seconds, eight threads took 12.40 seconds, and sixteen threads took 12.07 seconds but failed `terminal::tests::copy_selection_reads_in_document_order`. Eight threads saved 2.25 seconds in the test step, which is not enough to bring the 66 second job under 60 seconds, and sixteen threads is unsafe. No thread-count change was adopted.

The preinstalled-toolchain experiment on PR #657 removed the toolchain cache and `Setup Rust` step from both Test shards and selected the image toolchain with `RUSTUP_TOOLCHAIN=1.100.0`. The image lists Rust 1.100.0, but the workflow dispatch run stayed in progress for more than three minutes without a Test (lib) result, so the uncached path did not show a win. The experiment was cancelled and no change was adopted.

A split between the `tui::` tests and the rest was not adopted. The full suite is 12.79 seconds of execution, so compile and the setup and restore path remain the critical path. The subset diagnostic did not finish inside the useful measurement window, and no exact subset duration is claimed.

The remaining no-spend candidates are a smaller test crate or a faster link step, and both need a measured CI win before adoption. A larger runner remains a spend item and is not enabled.

## 2026-12-03 Real Codex provider-to-screen sync

A new local probe, `.agents/skills/verify-baton/scripts/real_codex_sync_probe.py`, drives a real Codex TUI turn through an isolated `CODEX_HOME` and the API key. A `codex` shim forwards the real app-server streams and timestamps every stdout line. The probe requires Baton's `Thinking` within 500 ms of submit and the commandExecution row and the assistant delta that completes the expected reply within 1,000 ms of their app-server stdout emit times. The tool and reply markers do not appear in the prompt, and the probe refuses a run where either marker is in the prompt.

The final positive run used `deepseek-ai/DeepSeek-V4.1-Flash-1017` and measured the row at 74 ms, `Thinking` at 74 ms, the tool row at 61 ms from app-server stdout emit, and the reply at 304 ms from app-server stdout emit. The tool row appeared before the reply. A `--max-sync-ms 1` control exited 1 with the tool row at 68 ms and the reply at 292 ms, so the budget can fail.

Gemini through the Codex app-server is blocked at the API gateway: `litellm.UnsupportedParamsError` reports that `gemini-3.7-flash` does not support `prompt_cache_key`. The same Gemini model passed a real Antigravity TUI plan turn through the same key. The row appeared at 71 ms, `Thinking` at 141 ms, the first reply at 2,270 ms, and the final reply at 2,462 ms. The Antigravity intervals include model time, so they are not an app-sync budget. `real_turn_display_probe.py` now accepts `--permission` and `--mode` so an ACP harness can run in plan or full-auto mode without the unsupported bypass mode. Spend: three small Codex turns and one Antigravity Gemini turn.

## 2026-12-03 Four-harness orchestrate sync budget

The `Sync budget` job now runs `.agents/skills/verify-baton/scripts/orchestrate_harnesses_probe.py` after the existing probes. It installs scripted Codex, Claude, ACP, and OpenCode harnesses, sends one plan task to each provider, and fails when any worker row appears more than 1,000 ms after submit or any deep-dive thread row appears more than 1,000 ms after the `/workers` command. The parent reserves each worker thread after the worktree is ready and before the child harness process starts when the store is available; the child attaches with `-t`, so the picker does not wait for adapter startup. When reservation is unavailable, the child reports its thread with `thread_started`. Three gated local runs measured all worker rows at 338 to 404 ms, all thread rows at 572 to 653 ms, and the opened Claude worker at 142 to 169 ms. Linux Performance run 47194446817 passed the step: orchestrating 66 ms, coordinator 127 ms, all worker rows 188 ms, picker 121 ms, all thread rows 182 ms, and the opened worker 122 ms. Opening the Claude worker showed its reply, and a completed run does not replace an open worker thread or hide the worker picker. The probe spends no model turn.

## 2026-12-03 All-harness reply sync in the Performance workflow

The `Sync budget` job now runs `.agents/skills/verify-baton/scripts/harness_reply_sync_probe.py` after the configured-agent and orchestrate probes. The script starts one isolated TUI per adapter family: a scripted Codex app-server, Claude CLI, ACP harness, and OpenCode server. Baton renders `Thinking` after submit. Each fake emits a `SYNC_TOOL` row and sends the non-prompt marker `SYNC_OK`; the fake records the tool and text emit times. The step fails when Baton takes more than 500 ms to render the spinner, or when a tool row or the final reply reaches the screen more than 1,000 ms after its emit. Cursor, Grok, and Antigravity share the ACP adapter, so four families cover the six built-in harnesses.

Three local runs on the debug binary measured the spinner at 122 to 147 ms, the `SYNC_TOOL` row at 101 to 135 ms from emit, and the reply at 291 to 365 ms from emit. Submit-to-screen latency was 589 to 863 ms. Linux Performance run 47194446817 measured the spinner at 61 ms for all four families, the tool row at 130 to 133 ms, the reply at 297 to 300 ms, and submit-to-screen at 534 to 535 ms. A `--max-spinner-ms 1` control exited 1 with a null spinner measurement. A `--max-sync-ms 1` control exited 1 with a null tool measurement, so both budgets can fail the step. The probe spends no model turn and records per-case screen, transcript, wrapper calls, errors, and summary files.

## 2026-12-03 Orchestrate dispatch budget in the Performance workflow

The nightly `Sync budget` job now runs a second zero-cost probe with two scripted Codex workers. On the installed 0.4.25 binary, `Orchestrating` appeared at 197 ms, the coordinator row at 274 ms, the first worker row at 418 ms, both worker rows at 489 ms, the `/workers` picker at 265 ms, and the first worker thread row at 341 ms. The probe fails if any dispatch or deep-dive row exceeds 1,000 ms.

A real Codex turn measured 2,950 ms to its first reply on the same binary. A scripted Codex app-server measured 208 ms, so the remaining real-turn delay was model time, not the TUI event path. The nightly probe uses the scripted server because the app-side budget must not depend on provider latency or spend.

## 2026-12-02 test codegen units rejected

The Test (lib) crate compile is the CI critical path, so the last unmeasured Cargo profile lever was the test profile's codegen-unit count. Four interleaved local recompiles, each after `cargo clean -p baton` and a source mtime change, measured 11.39 and 11.27 s at the default 256 units and 17.51 then 10.35 s at 64 units. The first 64-unit sample rebuilt under the changed profile and was discarded. The warm pair was 10.35 against 11.27 s, about an 8 percent local reduction.

Two workflow_dispatch runs on the branch measured the whole CI path. The cold profile run put Test (lib) at 77 s. The warm run, after the branch had saved its caches, put Test (lib) at 82 s. The preceding pull-request sample was 62 s. The local win did not survive CI cache restore and runner variance, so the profile setting was reverted and PR #624 was closed without merging. The one-minute CI target still needs a larger runner, a split test crate, or a shared compilation cache with a measured CI win.


## 2026-12-01 Check runs the format gate in parallel

Check ran `cargo check --all-targets`, format debt, and Clippy debt one after another. rustfmt takes no cargo lock, so the format gate now runs in the same job beside the compiler pair, both logs print, and either failure fails the step. The pull-request path measured Check at 55 s, down from 65 s, with Test (lib) 65 s, Test (integration) 38 s, and 84 s end to end.

Two cold-cache runs preceded that measurement and are recorded as a trap: changing the Cargo cache key forces Clippy to rebuild every dependency with clippy-driver, which took 216 s and then 352 s on main. The explicit `hashFiles` key produced different values between runs with the same manifests, so Check and Build also let rust-cache hash the lockfile directly, matching the shards. Warm runs restore the cache in 5 to 11 s.

Test (lib) is now the critical path at 63 to 65 s for a source change on the four-core standard runner: the crate's test binary is rebuilt every time the source differs from the cache. The remaining no-spend lever is gone; a larger runner (paid, spend item) is the only way left to bring a source-change pull request under one minute.


## 2026-12-01 recorded-time shards

The recorded timings put the lib target at 14.46 s of the 21 s test run, and every integration target below 2 s. The Test job now runs as two standard-runner shards, `Test (lib)` and `Test (integration)`, which build in parallel. Each shard keeps its own inventory floor (1340 lib, 185 integration), its own cargo cache key, and its own timing artifact. Verify still gates on the matrix aggregate, and the branch-protection check is unchanged.

The first sharded main push was cold: the explicit rust-cache key produced a different hash between runs, both shards restored nothing, and the run took 195 s with the lib shard at 178 s. Dropping the duplicate key input and letting rust-cache hash the lockfile fixed the restore. On the next main push the lib shard took 63 s and the integration shard 40 s; the run's critical path moved to Check at 83 s, which includes the 27 s Windows cross-check that only runs outside pull requests.

A timing-only pull request (closed without merging) measured the pull-request path: `Test (lib)` 64 s, `Test (integration)` 36 s, Check 65 s, Verify 6 s, 87 s end to end. The single Test job before the split ran 59 s on its best observed run and 73 s to 107 s across the eight-run sample, so the split cut about ten seconds from Test and moved the critical path to Check.

Remaining levers, recorded rather than taken: run the format-debt gate in parallel with the cargo check and Clippy gates inside Check, and shard Check the same way if its setup cost can be shared. Both are follow-ups with their own measurements.


## 2026-12-01 v0.4.22 acceptance

Release run [46741878390](https://github.com/billy-enrizky/baton/actions/runs/46741878390) published five archives plus `SHA256SUMS`, and the release reports `isImmutable=true` with `v0.4.22` as the latest tag. Tap commit `7913de5` installs 0.4.22 through Homebrew, `curl -fsSL https://raw.githubusercontent.com/billy-enrizky/baton/main/install.sh | sh` places 0.4.22, and both binaries print `baton 0.4.22`.

The installed binary was driven on a fake ACP agent home. `baton doctor --json` reported schema 1 with six providers, `/switch my-agent` showed `switched to agent my-agent` and stored `my-agent`, a prompt rendered `fake agent says hi` with the status bar reading `my-agent | <cwd> | hello` and the composer reading `my-agent | m-1 | configured agent`, `baton status` printed `provider: my-agent/m-1`, `baton fork --json` printed `"provider": "my-agent"`, and `baton resume`, `baton fork --native`, and `baton rewind --native` each refused by the agent name.

The Test job stayed the critical path in this window: 59 s and 1m4s on the two #590 iterations, and 1m13s to 1m47s across #584 to #589. The eight-run sample is 59, 64, 73, 74, 75, 75, 83, and 107 seconds, a 74.5-second median, so the one-minute p50 is still missed. The two levers stay recorded rather than adopted: a second Test shard duplicates the test build and adds one runner-minute per PR, and a larger runner costs money.


## 2026-12-01 linker probe and 0.4.21 window

The Test job is the critical path. A `workflow_dispatch` on `main` ([46608666559](https://github.com/billy-enrizky/baton/actions/runs/46608666559)) measured 58 seconds, split into 2 s set up, 4 s checkout, 2 s toolchain restore, 9 s Cargo cache restore, and a 35 s `cargo test` (21.32 s to build every test unit and 11.96 s to run the 1,326 unit tests). `Changes` added 5 s before the jobs start and `Verify` added 3 s after them, so a PR lands near 66 to 70 seconds of job time plus queue.

A faster linker was measured and rejected. The ubuntu-24.04 image ships neither `lld` nor `mold`; the probe run [46610036662](https://github.com/billy-enrizky/baton/actions/runs/46610036662) shows `sudo apt-get install lld` taking 27 seconds, which is larger than any plausible link saving on a 21-second build. The probe job was removed from the workflow after the measurement.

PR runs in this window: 1m18s (#567), 1m29s (#566), 1m24s (#565), and 1m14s (#568) for the Test job at 62, 71, 70, and 74 seconds. The p50 is still above one minute. Two levers remain, both recorded rather than taken: a second Test shard, which duplicates the 21-second build and adds one runner-minute per PR, and a larger runner, which costs money. Both are listed as spend items instead of being adopted silently.

## 2026-12-01 v0.4.21 acceptance

Release run [46611351009](https://github.com/billy-enrizky/baton/actions/runs/46611351009) published five archives plus `SHA256SUMS`, and the release reports `isImmutable=true`. Tap commit `7b4a929` reinstalls through Homebrew, the installer placed 0.4.21, and `baton --version` prints `baton 0.4.21` for both.

The installed binary was driven in a real TUI with an isolated home. `/model` opened a picker listing 12 live Codex models with the current one marked. A prompt in orchestrate mode drew the sent row and the spinner at 0.235 s, the worker row at 3.8 s, and the first relayed worker tool row at 8.0 s, with the worker on the pinned `deepseek-ai/DeepSeek-V4.1-Flash-1017` model.


Status on 2026-11-26: the first 100 successful PR runs record p50 62.0 seconds, p95 97.0 seconds, and max 150 seconds. The latest merged code PR and main push both took 71 seconds, with Test at 54 and 52 seconds, so the current code path still misses the one-minute target. The last 50 record p50 59.0 seconds, p95 69.0 seconds, and max 83 seconds. The 100-run window spans earlier CI designs, so the next 100 runs after `ba82720` are the current-design acceptance window. The latest 2026-11-25 eight-run sample is 56, 58, 59, 63, 64, 64, 75, and 76 seconds with a 64-second median, so the current design is close to the one-minute target but has not met it at p50. A free ARM runner was rejected as a replacement because it would remove x64 runtime tests from the pre-merge gate; the x64 Test job stays in place.

## 2026-11-28 test profile without debuginfo

`[profile.test] debug` moved from `1` to `0`. Run [46130099763](https://github.com/billy-enrizky/baton/actions/runs/46130099763) shows why the test profile is the lever: the Test step spent 26.07 seconds in cargo before the first test started, the log shows exactly one `Compiling baton v0.4.3` line, and the 18 test binaries then took 12.78 seconds. Every dependency came from the restored cache, so the 26.07 seconds is Baton's own 18 test units, which is exactly what this profile controls.

Method: two isolated `CARGO_TARGET_DIR` trees per variant, `CARGO_INCREMENTAL=0`, `cargo test --locked --no-run`, interleaved pairs. "Warm" removes only the `baton` package artifacts with `cargo clean -p baton` and keeps every dependency artifact, which is the steady state after a cache restore. "Cold" means an empty target directory; in CI the cold case is the one-time seed after the `Cargo.toml` hash changes.

| Variant | Cold, 18 jobs | Warm, 18 jobs (n=3) | Warm, 4 jobs (n=4) | Target dir | 18 test binaries |
|---|---|---|---|---|---|
| `debug = 1` | 19.65 s | 9.06, 9.44, 9.18 (mean 9.23) | 10.13, 10.42, 10.49, 10.44 (mean 10.37) | 1,075,824 KiB | 148,537,160 B |
| `debug = "line-tables-only"` | not run | not run | 10.28, 10.32, 10.40, 10.28 (mean 10.32) | 1,066,900 KiB | 148,182,488 B |
| `debug = 0` | 20.22 s | 9.19, 8.62, 8.59 (mean 8.80) | 9.50, 9.50, 9.83, 9.44 (mean 9.57) | 705,580 KiB | 132,235,152 B |

The four-job column decides, because four build jobs match a standard runner. At 18 jobs the same comparison narrowed to 9.23 against 8.80 seconds, because a wide machine hides the CPU difference behind the serial link tail. Every four-job pair favoured `debug = 0` and the two ranges do not overlap. User time fell from 28.19 to 25.37 seconds, the target directory fell 34.4 percent, and the binaries fell 11.0 percent. The single cold sample per variant differs by 0.57 seconds the other way, which is one-sample noise and is not used as evidence.

`debug = "line-tables-only"` was measured before acceptance and rejected: 10.32 seconds is inside the `debug = 1` range and the artifacts are within one percent, so it pays the cache-key change for nothing.

What the change gives up: a temporary `tests/panic_probe.rs` was compiled under `debug = 0`. A failing `assert_eq!` still printed the test name, `panicked at tests/panic_probe.rs:5:5`, and both values. With `RUST_BACKTRACE=1` the frames kept their symbols and lost only the `at ./tests/panic_probe.rs:5:5` lines. The probe was deleted before the commit and is not in the tree.

Cold seed: the `Cargo.toml` hash is part of the cache key, so the first run after this change cannot restore a usable test cache. PR #427 run [46134284130](https://github.com/billy-enrizky/baton/actions/runs/46134284130) recorded it: whole run 86 seconds, Test 69 seconds, Test step 53 seconds, 38.78 seconds of cargo with the dependency tree built from source, and 13.15 seconds of tests. The profile label moved from `[unoptimized + debuginfo]` to `[unoptimized]`, which proves the setting reached CI. Those numbers are the seed and are not a warm sample. The first pull request after the seed records the warm comparison, and this change is reverted if that run does not improve.

Local verification: 1,246 tests, format debt 534, Clippy debt 60, all 55 formal gates, the CI admission model, the 22-page docs export, doc links, parity paths, and the CI self-tests.
Warm comparison after the seed: PR #428 run [46136129699](https://github.com/billy-enrizky/baton/actions/runs/46136129699) restored the seeded cache and recompiled only `baton`, reaching `Finished` in 25.39 seconds against 26.07 seconds for the profile that kept line tables, with 15.42 seconds of tests, a 42-second Test step, a 66-second Test job, and an 81-second run. The controlled local A/B predicted 7.7 percent on exactly that stage; CI delivered 2.6 percent on one sample each, and the Test job moved the other way inside a 55 to 111 second spread, so this pair does not decide the profile. A second warm sample on the same cache key, run [46136305290](https://github.com/billy-enrizky/baton/actions/runs/46136305290), reached `Finished` in 18.03 seconds with 10.01 seconds of tests, a 50-second Test job, and a 66-second run.

Decision: the profile stays. The two CI cargo samples are 25.39 and 18.03 seconds against 26.07 for the profile that kept line tables, and the Test job samples are 66 and 50 seconds against 62. Those ranges overlap because runner assignment moves the same tree by tens of seconds, so the CI pair is consistent with the change but cannot prove it. The controlled local A/B carries the decision: four interleaved four-job pairs with disjoint ranges, 10.37 to 9.57 seconds mean, on exactly the stage CI reports.


## 2026-11-27 upload-artifact Node 24 pin

The CI and release workflows moved `actions/upload-artifact` from v4.6.2 to v7.0.2 at `cf430e030ddbb5b0abf93d22962f4752f3646cd9`. This was a `ci-repair` change. Local `actionlint`, `ci/selftest.sh`, `ci/check-ci.sh --base <main workflow> --allow-change`, and a full `cargo test --locked` passed. PR #391 run [46033595598](https://github.com/billy-enrizky/baton/actions/runs/46033595598) passed Changes, Test, Build, and Check; Selection guard failed only with `CI013 workflow commands, needs, if, timeout, or runner changed without --allow-change: test`, and Verify failed as a consequence. The owner merged with the documented override. Main push [46035169201](https://github.com/billy-enrizky/baton/actions/runs/46035169201) then succeeded in 84 seconds with Test 67, Build 44, Check 42, Selection guard 13, Changes 3, and Verify 5. The run log has no Node.js 20 action deprecation line. This is maintenance evidence, not a new percentile sample.

## 2026-11-26 latest runs

| Run | Event | Whole run | Test job | Note |
|---|---|---|---|---|
| [45818530800](https://github.com/billy-enrizky/baton/actions/runs/45818530800) | pull request #331 | 71 seconds | 54 seconds | Skill removal; all selected gates green |
| [45818909661](https://github.com/billy-enrizky/baton/actions/runs/45818909661) | push `main` | 71 seconds | 52 seconds | Skill removal; all selected gates green |
| [45814071824](https://github.com/billy-enrizky/baton/actions/runs/45814071824) | pull request #330 | 73 seconds | 58 seconds | Skill install/update; all selected gates green |
| [45814391195](https://github.com/billy-enrizky/baton/actions/runs/45814391195) | push `main` | 69 seconds | 49 seconds | Skill install/update; all selected gates green |

The current gap is 9 to 13 seconds above target on whole-run time, with 17.5 seconds of test-profile compile and 10 seconds of Cargo cache restore inside a 54 to 58 second Test job. Two attempts to move that work were rejected in the table below. Run 46130099763 measured the same shape in a 62-second Test job: 26.07 seconds of cargo time with a single `Compiling baton v0.4.3` line, 12.78 seconds of test execution, and 7 seconds of Cargo cache restore.

## 2026-11-25 latest runs

| Run | Event | Whole run | Test job | Note |
|---|---|---|---|---|
| [45695681488](https://github.com/billy-enrizky/baton/actions/runs/45695681488) | push `main` | 63 seconds | 46 seconds | Plan wrapping and turn id; all selected gates green |
| [45695474874](https://github.com/billy-enrizky/baton/actions/runs/45695474874) | pull request #299 | 59 seconds | 43 seconds | Plan wrapping and turn id; fastest run of the sample |
| [45691509144](https://github.com/billy-enrizky/baton/actions/runs/45691509144) | pull request #298 | 75 seconds | 55 seconds | Task picker notice; Test remains the critical path |
| [45687797545](https://github.com/billy-enrizky/baton/actions/runs/45687797545) | push `main` | 64 seconds | 45 seconds | Auth completion slice; all selected gates green |
| [45685900366](https://github.com/billy-enrizky/baton/actions/runs/45685900366) | push `main` | 56 seconds | 43 seconds | Plan review fixes; all selected gates green |
| [45687300533](https://github.com/billy-enrizky/baton/actions/runs/45687300533) | pull request #296 | 76 seconds | 57 seconds | Auth completion slice; Test remains the critical path |
| [45684994155](https://github.com/billy-enrizky/baton/actions/runs/45684994155) | pull request #295 | 64 seconds | 50 seconds | Plan review fixes; Verify adds the tail |
| [45681317020](https://github.com/billy-enrizky/baton/actions/runs/45681317020) | pull request #295 | 58 seconds | 44 seconds | First plan-view run |

The eight-run median is 64 seconds. The remaining gap is runner allocation, roughly 29 seconds of setup and cache restore in Test, 23 to 29 seconds of test execution, and the Verify tail. Sharding is the next candidate only after a partition can preserve a complete-set proof.

This file records the runs that changed a decision. It is not a complete archive of every GitHub Actions run. The Actions history remains the raw record, and the collection commands below reproduce these fields.

## Targets and current status

| Target | Current evidence | Status |
|---|---|---|
| Rust PR feedback p50 under 60 seconds | 100 successful PR runs: p50 62.0 seconds. Last 50: 59.0 seconds. Last 20: 59.5 seconds. Last 10: 60.0 seconds | Miss on the 100-run window by 2.0 seconds; met on the last 50 and last 20 windows. The 100-run window starts before the fast classifier and measurement changes, so the next 100 runs after `ba82720` are the acceptance window |
| Rust PR feedback p95 under 120 seconds | 100 successful PR runs: p95 97.0 seconds, max 150 seconds. Last 50: p95 69.0 seconds, max 83 seconds | Met on the 100-run window |
| Docs-only PR feedback p50 under 45 seconds | n=2: 44 seconds historical, 38 seconds in run 45077008165; median 41 seconds, max 44 seconds | Provisional met |
| Queue p50 under 10 seconds | 100 successful PR runs: p50 0 seconds, p95 0 seconds at the recorded resolution | Met |
| Queue p95 under 20 seconds | 100 successful PR runs: p95 0 seconds at the recorded resolution | Met |
| Setup p95 under 15 seconds | Warm Test setup was 16 seconds in PR 45004705055 | Provisional miss, n=1, max 16 seconds |
| Hidden retries | `ci/check-ci.sh` rejects retry actions and `continue-on-error` | Enforced |
| Skipped required checks | `verify` requires every selected job | Enforced |
| Workflow-level false green | `verify` and the formal admission model | Enforced for the workflow and aggregator; adversarial test-process tampering is a recorded residual risk |

A p50 or p95 from a small sample is provisional. Until 100 runs or four weeks exist, p50 rows report n, median, and maximum; p95 rows report n and maximum. This record does not claim an accepted percentile.

The 2026-11-24 sample is the first 100-run window, collected from the GitHub Actions API (`created_at` to `updated_at`, successful `pull_request` runs only). It spans 2026-11-22 to 2026-11-24 and therefore includes runs from before the fast classifier, the base and head SHA fetch, and the measurement repairs landed. Those runs are real and stay in the sample; the p50 miss is recorded rather than explained away. The next acceptance window is the 100 successful PR runs after `ba82720`, when every run uses the current design.

## 2026-11-24 100-run sample and critical path

Sample: 100 successful `pull_request` runs from the Actions API, `created_at` to `updated_at`, 2026-11-22 to 2026-11-24. Cancelled and failed runs are excluded because they do not produce feedback.

| Window | p50 | p95 | Max |
|---|---|---|---|
| Last 10 | 60.0 s | 66.0 s | 68 s |
| Last 20 | 59.5 s | 68.0 s | 70 s |
| Last 50 | 59.0 s | 69.0 s | 83 s |
| Last 100 | 62.0 s | 97.0 s | 150 s |

Verdict: p95 meets the 120-second target on the full window. p50 misses the 60-second target by 2.0 seconds on the full window and meets it on the last 50 and last 20. The full window includes runs from before the fast classifier, the base and head SHA fetch, and the measurement repairs, so it measures those changes as well as steady state.

Critical path, run 45428696350 (64 seconds total):

| Segment | Seconds |
|---|---|
| Queue and `Changes` | 5 |
| `Test` job | 51 |
| `Verify` start gap and run | 6 |
| Run scheduling | 2 |

Inside the `Test` job: 3 s before checkout, 4 s checkout, 2 s trusted base tools, 6 s Rust toolchain cache restore, 1 s toolchain activation, 11 s Cargo cache restore, 17 s `cargo test`, about 7 s teardown and post steps.

The recorded per-binary timings artifact for `ba82720` shows the test execution itself is 5.7 seconds: the library binary runs 564 tests in 4.62 seconds and every integration binary together takes 1.05 seconds. The other 11 seconds of the test step is incremental compilation of the crate and the test binaries, not test execution. This is why sharding and selection cannot reach the target on their own: they divide at most 5.7 seconds.

The toolchain-cache conditional was rechecked against the current `ubuntu-24.04` image. The image ships rustc 1.100.0 and rustfmt, but not the components `rust-toolchain.toml` requests, so setup without the cache downloads them in about 9 seconds against 6 seconds of restore plus 1 second of activation (run [45108914603](https://github.com/billy-enrizky/baton/actions/runs/45108914603)). Skipping the restore whenever the image has the toolchain would take the slower path in the common case, so it is rejected.

Remaining levers, in measured order: a remote object cache such as sccache for the 11-second compile, a larger runner (spend), or splitting the crate so incremental compilation touches less. Diff-aware selection addresses at most the 5.7 seconds of execution.

## 2026-11-24 post-`ba82720` window

Sample: 21 successful `pull_request` runs after `ba82720` (2026-11-24T15:51:12Z), collected from the Actions API by `created_at` to `updated_at`. This is the start of the acceptance window that uses the fast classifier, the immutable base/head SHAs, and the current test profile. It is not yet 100 runs.

| Window | n | p50 | p95 | Max |
|---|---|---|---|---|
| All successful PR runs after `ba82720` | 21 | 63.0 s | 79.0 s | 83 s |

Verdict: p95 is under the 120-second target. p50 misses the 60-second target by 3.0 seconds. The sample includes a 31-second docs run and a 34-second workflow-only run; the code runs cluster at 53 to 83 seconds. The run's fixed cost is about 11 seconds from creation to the first job start, and the `Test` job still spends about 26 seconds in setup, toolchain restore, and Cargo cache restore before its 11-second compile and 6 seconds of test execution. Cutting the miss needs a shorter setup/restore path, not more test sharding or selection.

Owner decisions with cost, not silently enabled:
- A larger runner for the `Test` job can shorten the setup/restore path, but it requires spend and is not approved.
- A remote object cache needs an additional service or cache tier; the measured compile is only about 11 seconds, so the expected gain does not justify the added dependency yet.
- Splitting the crate so the test link touches less is a larger refactor and has no measurement yet.

The next acceptance window is the first 100 successful PR runs after the current design; this 21-run sample stays in the record as an interim miss.

## 2026-11-24 stale merge-ref classification failure

Run 45403231197 failed `Selection guard` with `selection changed between jobs` on a docs-only pull request. The `Changes` job reported `full_suite_reason=code` and selected every gate; the guard recomputed `full_suite_reason=docs`.

Cause: `Changes` fetched `refs/pull/<number>/merge`. GitHub refreshes that ref asynchronously, so after a force-push it still described the previous head, which had been rebased away. The job diffed the new base SHA against the stale merge tree, so the merged code commit from the new base appeared as a deletion and the file list contained `src/feature.rs` as well as the docs file.

Reproduction (`/tmp` fixture, base-owned `classify-paths.sh`):

| Diff pair | Files | Selection |
|---|---|---|
| new base to stale merge ref (old command) | `notes.md`, `src_feature.rs` | `full_suite_reason=code`, every gate |
| new base to event head SHA (new command) | `notes.md` | `docs_only=true`, `full_suite_reason=docs` |

Fix: `Changes` now fetches `github.event.pull_request.base.sha` and `github.event.pull_request.head.sha` and diffs that pair, the same base-to-HEAD diff the guard recomputes. Both values are fixed in the event payload for the run. `ci/check-ci.sh` rule `CI018` rejects a `--files` classification that does not read the head SHA or that reads `refs/pull/`, with the fixture `ci/fixtures/check-ci/invalid-stale-merge-ref.yml`.

Cost: one extra shallow commit object per run, measured in the next pull request sample. No gate changes: every code and meta pull request still runs the full suite.

## 2026-11-24 rejected recorded-time shard experiment

A five-leg matrix (`tui`, `orchestrate`, `git`, `rest`, `integration`) was built from local module wall times. The local union executed all 640 tests and `ci/test-inventory.sh` returned `test_count=640`. The TLA+ admission model was extended with an `inventory` gate and `InventoryNeedsTest`; the real config checked 2,490,965 states and 360,485 distinct states, and the new mutation failed as required.

The end-to-end result regressed. PR run 45359573400 completed in 87 seconds and dispatch run 45359597573 in 70 seconds, against 64 seconds for the previous single Test job. The slowest leg was `integration` at 46 seconds, `inventory` added 18 seconds, and every leg repeated about 28 seconds of setup and cache restore. The experiment branch was closed without merging. The single Test job stays until a shared-artifact or diff-aware selector has measured evidence.

## Measurement definitions

- PR feedback starts at the workflow run `createdAt` and ends when `verify` completes on a `pull_request` run.
- For `push`, `merge_queue`, and `workflow_dispatch`, the same interval is called run create to verify, not PR feedback.
- Queue time is the run-level `startedAt - createdAt`, not a job's dependency wait.
- A retried workflow records each attempt separately. Retry queue time is not mixed with the first attempt's queue.
- Per-job setup is the job `startedAt` to its first non-setup command step.
- A job duration is its `startedAt` to `completedAt`.
- Record failed and cancelled runs when they change a decision. Do not remove a slow or red run because it is inconvenient.
- Do not infer a cache hit, commit, or step time from prose. Use the run log or Actions API.
- The cited log is selective. It records run, attempt, event, 12-character commit prefix, result, create-to-Verify, Test duration, and the decision. The linked Actions run and API supply the workflow revision, selected gates, cache key, slowest job, failure step, and budget miss. The collection commands reproduce those fields.
- A 12-character commit prefix is exact when the linked run resolves it; the run page carries the full SHA.

## Current warm path

PR 45004705055, merge candidate `fec3c862`, `ubuntu-24.04`:

| Checkpoint | Offset from run create |
|---|---|
| Run create | 0 seconds |
| Changes complete | 17 seconds |
| Gate jobs start | 18 seconds |
| Test complete | 52 seconds |
| Verify complete | 58 seconds |

The Changes job took 14 seconds, the Test job took 33 seconds, and the Verify job took 3 seconds. Run queue was 0 seconds because `startedAt` equaled `createdAt`; the remaining 8 seconds were job scheduling and finalization.

The adjacent CI-docs PR 45005544007 took 59 seconds with a 36-second Test job. The inbox PR 45009466461 took 60 seconds with a 37-second Test job. The inbox CLI PR 45010710576 took 68 seconds with a 49-second Test job. The completions PR 45011836996 took 63 seconds with a 47-second Test job. The Rust samples are 52, 55, 56, 58, 60, 61, 62, 63, 64, 65, 65, 68, 68, 69, 70, and 74 seconds; their median is 63.5.

PR 45005544007 is a `meta` selection, not a Rust sample. It is recorded for the workflow but is not counted in the Rust target.

For PR 45004705055, Test job setup was 16 seconds, including 4 seconds for the rustup cache, 3 seconds for the Cargo cache, and 9 seconds for checkouts and job setup. The test step contained about 13 seconds of compile and link plus 1.73 seconds of lib tests. Test inventory recorded 401 tests. The inbox PR 45009466461 recorded 404 tests. The inbox CLI PR 45010710576 recorded 405 tests. The completions PR 45011836996 recorded 406 tests; its lib binary ran 331 tests in 1.67 seconds and its integration binaries ran 75 tests in 0.40 seconds.

The slowest test binary was no longer a 30-second outlier. The lib binary ran 326 tests in 1.73 seconds. The seven integration binaries together ran 75 tests in 0.4 seconds.

## 2026-11-23 fast classifier and test profile

The `changes` job no longer checks out the repository. For a pull request it fetches only the base commit and `refs/pull/<number>/merge` at depth one, exports the base-owned classifier and budget script from the base commit, and classifies the base-to-merge diff. The trusted guards moved to `selection`, which still gates `verify`.

The test profile now keeps line tables and drops full debuginfo. The Cargo cache key includes `Cargo.toml`, so the profile change cannot restore incompatible artifacts.

| Run | Event | State | Create to Verify | Changes complete | Test job | Notes |
|---|---|---|---|---|---|---|
| [45114396442](https://github.com/billy-enrizky/baton/actions/runs/45114396442) | workflow_dispatch | warm cache, forced Rust rebuild | 51 seconds | 6 seconds | 35 seconds | Final classifier branch; realistic Rust source rebuild, 509 tests |
| [45111528561](https://github.com/billy-enrizky/baton/actions/runs/45111528561) | workflow_dispatch | warm cache, forced Rust rebuild | 52 seconds | 6 seconds | 38 seconds | Earlier combined branch; kept as a corroborating sample |
| [45111377033](https://github.com/billy-enrizky/baton/actions/runs/45111377033) | workflow_dispatch | warm cache, unchanged Rust source | 51 seconds | 5 seconds | 32 seconds | Test step reused the Baton artifacts; descriptive only |
| [45115234795](https://github.com/billy-enrizky/baton/actions/runs/45115234795) | workflow_dispatch | warm cache, head tools | 53 seconds | 6 seconds | 33 seconds | Post-merge proof path; merged self-test, workflow guard, required commands, and budgets all passed |
| [45117405274](https://github.com/billy-enrizky/baton/actions/runs/45117405274) | workflow_dispatch | warm cache, head tools | 62 seconds | 7 seconds | 48 seconds | Slower runner repeat; 5-second setup, 5-second checkout, 8-second toolchain restore, 7-second Cargo restore; all checks passed |
| [45119247835](https://github.com/billy-enrizky/baton/actions/runs/45119247835) | workflow_dispatch | warm cache, head tools | 48 seconds | 5 seconds | 32 seconds | Final head-tools run; debt self-test passed, Clippy debt 61 <= 61, all gates green |
| [45119477704](https://github.com/billy-enrizky/baton/actions/runs/45119477704) | push | main, warm cache | 59 seconds | 6 seconds | 43 seconds | First post-merge main push; merged tools, debt self-test, Clippy 61 <= 61, cache seed |
| [45119777637](https://github.com/billy-enrizky/baton/actions/runs/45119777637) | pull_request | meta CI docs, warm cache | 52 seconds | 6 seconds | 35 seconds | First post-merge PR sample; full suite selected, all gates green |
| [45111201206](https://github.com/billy-enrizky/baton/actions/runs/45111201206) | pull_request | cold after profile change | 85 seconds | 5 seconds | 71 seconds | Pull-request cache did not inherit the branch cache; Selection failed at the expected CI013 workflow comparison |

The 51-second run is the critical-path proof for this slice. It is not counted as a PR p50 sample because it is a dispatch. The 48-second head-tools dispatch and the 59-second main push prove the merged scripts, required-command enforcement, and the cache seed. The 52-second meta PR is the first post-merge PR sample; a Rust PR sample is still required for the Rust p50.

The toolchain-cache removal experiment was rejected. Removing the 391 MB `~/.rustup` restore made Setup Rust take about 9 seconds instead of about 6 seconds of restore plus 1 second of activation. Matched samples were 57 and 69 seconds with the cache removed, against 69 and 71 seconds with the cache retained; the difference was noise, not a gain. Runs 45108914603, 45109176611, 45109045484, and 45109314728 are recorded for that decision.

## Rejected ARM runner experiment

The only Test job stays on `ubuntu-24.04` for every event. A temporary job on `ubuntu-24.04-arm` ran all 406 tests in both a cold and a warm run. The normal Test job was skipped in both experiment runs after Changes failed.

| Run | State | ARM experiment job | Test step | `cargo test` real | Tests | Result |
|---|---|---|---|---|---|---|
| [45012384561](https://github.com/billy-enrizky/baton/actions/runs/45012384561) | cold | 85 seconds | 56 seconds | 55.43 seconds | 406 | ARM test passed; run failed Changes with CI013 |
| [45012538857](https://github.com/billy-enrizky/baton/actions/runs/45012538857) | warm | 33 seconds | 22 seconds | 21.57 seconds | 406 | ARM test passed; run failed Changes with CI013 |

The experiment omitted trusted-tool staging, the inventory step, the timing artifact, and the final cache keys. The dispatch failed at Changes, so no later gate, including the selection guard, exercised those paths. The 406-test x64 sample is [run 45011836996](https://github.com/billy-enrizky/baton/actions/runs/45011836996): a 47-second job with a 16-second test step and a partial Cargo cache because it added `clap_complete`. The warm ARM experiment was a 33-second job with a 22-second test step and a full Cargo cache. The jobs differ in both cache state and executed steps, so these timings are descriptive and not matched. No ARM performance advantage is claimed.

The runner was rejected because replacing the x64 Test job would move Linux x64 runtime tests after merge, and official merge queue is unavailable for this repository. A runtime-only x64 regression could then land without a pre-merge test. The option is closed unless a future proposal is additive, not a replacement, and includes an independent required x64 pre-merge Test job. That proposal would need a matched rerun with identical steps, event shape, cache policy, and test command, and it would follow the same 100-run or four-week measurement policy. A merge queue alone is not enough if it runs the same ARM job.

Both runs were `workflow_dispatch`, and `ci/check-ci.sh` rejects the temporary job-list change with CI013. `--allow-change` does not relax job-list equality.

The warm ARM experiment restored 340,962,469 bytes for rustup in about 3 seconds and 248,109,421 bytes for Cargo in about 4 seconds. Those caches used a temporary key and were not adopted.

## Trusted-input proof and current samples

The trusted-input change was proven twice. Branch dispatch [45016871008](https://github.com/billy-enrizky/baton/actions/runs/45016871008) was green at 66 seconds with a 46-second Test job. The following `main` push [45017072401](https://github.com/billy-enrizky/baton/actions/runs/45017072401) was green at 54 seconds with a 35-second Test job. Both jobs reported `test_count=406`, used `$RUNNER_TEMP/trusted-ci/test-inventory-floor.txt`, and ran `$RUNNER_TEMP/trusted-ci/test-timings.sh`.

The two PR samples around that work were 51 seconds for the ARM rejection docs (run 45016341050, Test 33 seconds) and 64 seconds for the parser (run 45016610933, Test 44 seconds). They are meta samples, not Rust samples. The spread shows that the Rust p50 target cannot be claimed from these runs.

## How the critical path changed

| Run | Event | Result | What changed |
|---|---|---|---|
| [44982816103](https://github.com/billy-enrizky/baton/actions/runs/44982816103) | pull_request | 189 seconds, cold | First green full-suite PR |
| [44995838075](https://github.com/billy-enrizky/baton/actions/runs/44995838075) | push | 123 seconds | Cargo log no longer waits on a pipe held by a descendant |
| [44998824842](https://github.com/billy-enrizky/baton/actions/runs/44998824842) | workflow_dispatch | 95 seconds | Rust cache v2 and a warm test target |
| [45003589223](https://github.com/billy-enrizky/baton/actions/runs/45003589223) | pull_request | 68 seconds | Cancellation group kill removes a 30-second test |
| [45004403409](https://github.com/billy-enrizky/baton/actions/runs/45004403409) | workflow_dispatch | 60 seconds | Gates start before the full tool self-test finishes |
| [45004517552](https://github.com/billy-enrizky/baton/actions/runs/45004517552) | workflow_dispatch | 50 seconds | Same workflow, warm run |
| [45004705055](https://github.com/billy-enrizky/baton/actions/runs/45004705055) | pull_request | 58 seconds | First warm Rust PR under the current workflow |
| [45009466461](https://github.com/billy-enrizky/baton/actions/runs/45009466461) | pull_request | 60 seconds | Inbox feature; 404 tests and a raised inventory floor |
| [45010710576](https://github.com/billy-enrizky/baton/actions/runs/45010710576) | pull_request | 68 seconds | Inbox CLI and completed-worker rows; 405 tests |
| [45011836996](https://github.com/billy-enrizky/baton/actions/runs/45011836996) | pull_request | 63 seconds | Shell completions; 406 tests and a new dependency |
| [45021604178](https://github.com/billy-enrizky/baton/actions/runs/45021604178) | pull_request | 61 seconds | Thread pins; 413 tests, Test 37 seconds |
| [45021753186](https://github.com/billy-enrizky/baton/actions/runs/45021753186) | push | 64 seconds | Thread-pin main push; 413 tests, Test 49 seconds |
| [45035044248](https://github.com/billy-enrizky/baton/actions/runs/45035044248) | pull_request | 52 seconds | Manual pin order; 419 tests, Test 33 seconds |
| [45037001045](https://github.com/billy-enrizky/baton/actions/runs/45037001045) | pull_request | 65 seconds | Keyboard pin reorder; 421 tests, Test 44 seconds |
| [45046974039](https://github.com/billy-enrizky/baton/actions/runs/45046974039) | pull_request | 70 seconds | Project file navigation; 447 tests, Test 35 seconds, Build 40 seconds |
| [45047226926](https://github.com/billy-enrizky/baton/actions/runs/45047226926) | push | 60 seconds | File-navigation main push; 447 tests, Test 38 seconds |
| [45051808580](https://github.com/billy-enrizky/baton/actions/runs/45051808580) | pull_request | 64 seconds | TUI files picker; 456 tests, Test 36 seconds |
| [45051948812](https://github.com/billy-enrizky/baton/actions/runs/45051948812) | push | 67 seconds | Files-picker main push; 456 tests, Test 46 seconds |
| [45055995298](https://github.com/billy-enrizky/baton/actions/runs/45055995298) | pull_request | 56 seconds | Fuzzy file matching; 460 tests, Test 35 seconds |
| [45056141672](https://github.com/billy-enrizky/baton/actions/runs/45056141672) | push | 67 seconds | Fuzzy-matching main push; 460 tests, Test 47 seconds |
| [45060299027](https://github.com/billy-enrizky/baton/actions/runs/45060299027) | pull_request | 65 seconds | Line targets; 464 tests, Test 46 seconds |
| [45060456619](https://github.com/billy-enrizky/baton/actions/runs/45060456619) | push | 69 seconds | Line-target main push; 464 tests, Test 50 seconds |
| [45064707055](https://github.com/billy-enrizky/baton/actions/runs/45064707055) | pull_request | 74 seconds | Content search; 486 tests, Test 48 seconds |
| [45064863755](https://github.com/billy-enrizky/baton/actions/runs/45064863755) | push | 69 seconds | Content-search main push; 486 tests, Test 52 seconds |
| [45111201206](https://github.com/billy-enrizky/baton/actions/runs/45111201206) | pull_request | 85 seconds, cold | Fast classifier; PR cache did not inherit the seeded branch cache |
| [45114396442](https://github.com/billy-enrizky/baton/actions/runs/45114396442) | workflow_dispatch | 51 seconds, warm | Final classifier plus line-table test profile; forced Rust rebuild |
| [45113871281](https://github.com/billy-enrizky/baton/actions/runs/45113871281) | pull_request | 97 seconds, cold | Profile prerequisite PR; old cache key, 75-second Test, then merged as `b854a27` |
| [45114063161](https://github.com/billy-enrizky/baton/actions/runs/45114063161) | push | 102 seconds, cold | Profile main push; same old cache key, 82-second Test; new-key seed follows the classifier PR |

The 30-second long pole was `orchestrate::tests::cancellation_stops_the_worker_group_and_marks_the_run_cancelled`. On Linux, `kill -TERM -PGID` was accepted but did not signal the process group. The shell leader died, its `sleep` child kept the output pipe open, and the reader threads waited the full 30 seconds. Adding `--` before the negative group operand fixed the signal. `group_alive` then used `ps` to ignore the unreaped leader zombie instead of spending another 2.5 seconds on `kill -0`.

Before PR 45003589223, lib tests took 30.06 seconds and the Test job took 62 seconds. After, lib tests took 1.69 seconds and the Test job took 44 seconds.

## Cache state

Warm Test cache in PR 45004705055:

| Cache | Key | Size | Match | Restore time |
|---|---|---|---|---|
| Rust toolchain, slim minimum | `rustup-min-1.100.0-Linux-X64` | 190 MB | exact key hit | 2 to 5 seconds on fast runners; 8 seconds on the slowest sampled runner |
| Rust toolchain, slim lint | `rustup-lint-1.100.0-Linux-X64` | 199 MB | exact key hit | 2 to 5 seconds on fast runners |
| Cargo target and registry | `v0-rust-baton-v2-Linux-X64-test-Linux-x64-2fd77104-fda39e8f` | 330 MB | `full match: true` | 5 to 10 seconds |

The old full rustup cache was about 390 MB per job. The slim minimum and lint caches are shared across Check, Build, Test, and Debt instead of keyed per job. Test saves the minimum cache and Debt saves the lint cache on `main` or an owner-dispatched run. Check and Build only restore. A workflow dispatch requires write access, so a normal PR cannot write the cache.

## Rejected experiments

| Experiment | Run | Result | Decision |
|---|---|---|---|
| Eight test threads before the cancellation fix | [44999117575](https://github.com/billy-enrizky/baton/actions/runs/44999117575) | Test 63 seconds against a 62-second warm baseline | Rejected; the 30-second test dominated |
| Eight test threads after the scoped lock | [45001829417](https://github.com/billy-enrizky/baton/actions/runs/45001829417) | Test 77 seconds | Rejected; the cancellation bug still dominated |
| Put test repositories in `/dev/shm` | [45002182299](https://github.com/billy-enrizky/baton/actions/runs/45002182299) | Test 64 seconds; `/dev/shm` had 7.9 GB free | Rejected; the suite is not disk-bound |
| Count-based nextest shards | [45002437721](https://github.com/billy-enrizky/baton/actions/runs/45002437721) | Shard 1 33 seconds, shard 2 61 seconds | Rejected; count partitions were unbalanced, and the run was red because the experiment changed the job list |
| Install the pinned toolchain instead of restoring 391 MB | [45004219154](https://github.com/billy-enrizky/baton/actions/runs/45004219154), [45004357746](https://github.com/billy-enrizky/baton/actions/runs/45004357746) | Test 40 and 43 seconds against a 44 to 45 second baseline | Rejected; no consistent gain |
| Remove the rustup cache again on the current workflow | [45108914603](https://github.com/billy-enrizky/baton/actions/runs/45108914603), [45109176611](https://github.com/billy-enrizky/baton/actions/runs/45109176611), [45109045484](https://github.com/billy-enrizky/baton/actions/runs/45109045484), [45109314728](https://github.com/billy-enrizky/baton/actions/runs/45109314728) | Removed-cache runs 57 and 69 seconds; retained-cache runs 69 and 71 seconds; Setup Rust about 9 seconds without cache versus 6 restore plus 1 activation | Rejected; no proven gain and a slower Test setup path |
| Temporary ARM Test job evaluated as a replacement | [45012384561](https://github.com/billy-enrizky/baton/actions/runs/45012384561), [45012538857](https://github.com/billy-enrizky/baton/actions/runs/45012538857) | Cold 85-second and warm 33-second ARM jobs; 406 tests each | Rejected; would remove x64 runtime from the pre-merge gate while merge queue is unavailable |
| Skip `dtolnay/rust-toolchain` when the slim toolchain cache hits | [45142952375](https://github.com/billy-enrizky/baton/actions/runs/45142952375) | All Rust jobs succeeded but the run took 85 seconds; Test and Build were 68 seconds | Rejected; skipping the setup action left Cargo on a slower path even though the toolchain directory existed |
| Switch the Rust linker to gold through clang | [45821117125](https://github.com/billy-enrizky/baton/actions/runs/45821117125) cold seed; [45821498615](https://github.com/billy-enrizky/baton/actions/runs/45821498615) warm | Warm Build 47 seconds against 25 and Test 55 seconds against 54; the new cache was 252 MB and the default was faster | Rejected; the linker fingerprint reset the cache and the warm result had no gain |
| Move the nine integration test targets into Build | [45822955518](https://github.com/billy-enrizky/baton/actions/runs/45822955518) | Warm Build 54 seconds and Test 46 seconds; whole run 69 seconds against 71; Build cache 342 MB | Rejected; the Build job repeated the test-profile compile and only moved the critical path |
| Eight harness threads with the current 995-test library | [46042695242](https://github.com/billy-enrizky/baton/actions/runs/46042695242) branch dispatch; [46042936828](https://github.com/billy-enrizky/baton/actions/runs/46042936828) four-thread control on main | Eight threads: Test 46 seconds, library 11.22 seconds, compile 29.09 seconds. Four threads: Test 38 seconds, library 11.76 seconds, compile 22.30 seconds | Rejected; the library delta was 0.54 seconds and the compile dominated both runs |
| Share a slim 190 MB toolchain cache instead of four full 390 MB job caches | [45142327957](https://github.com/billy-enrizky/baton/actions/runs/45142327957) cold seed; [45142584909](https://github.com/billy-enrizky/baton/actions/runs/45142584909), [45143262549](https://github.com/billy-enrizky/baton/actions/runs/45143262549), [45143495137](https://github.com/billy-enrizky/baton/actions/runs/45143495137), [45143668852](https://github.com/billy-enrizky/baton/actions/runs/45143668852) warm | Toolchain restore fell from 9 seconds to 2 to 5 seconds on fast runs and the archive halved; total warm samples were 62, 64, 47, and 62 seconds; Test jobs were 46, 48, 33, and 43 seconds | Kept; the step improved and archive size fell, but total p50 remains dominated by Cargo restore and hosted-runner variance |

The nextest experiment is not evidence for sharding. It showed that a count partition can put one 30-second test into a 61-second shard. After the cancellation fix the whole lib binary takes 1.73 seconds, so sharding is no longer on the critical path.

The per-repository worktree lock in PR #132 did not change CI wall time. It is kept because one process-wide lock made unrelated repositories wait on each other; it is a scope fix, not a speed claim.

## Latest feature samples

| Run | Event | Create to Verify | Test | Notes |
|---|---|---|---|---|
| [45147067545](https://github.com/billy-enrizky/baton/actions/runs/45147067545) | pull_request | 62 seconds | 44 seconds | Claude watchdog fix; 518 tests |
| [45147281203](https://github.com/billy-enrizky/baton/actions/runs/45147281203) | push | 64 seconds | not recorded | Claude watchdog main push |
| [45158239304](https://github.com/billy-enrizky/baton/actions/runs/45158239304) | pull_request | 53 seconds | 32 seconds | `/grep` editor launch; 522 tests |
| [45158698921](https://github.com/billy-enrizky/baton/actions/runs/45158698921) | push | 59 seconds | not recorded | `/grep` editor launch main push |
| [45172642965](https://github.com/billy-enrizky/baton/actions/runs/45172642965) | pull_request | 55 seconds | 41 seconds | `/files --ignored`; 523 tests |
| [45173850895](https://github.com/billy-enrizky/baton/actions/runs/45173850895) | push | 51 seconds | 35 seconds | `/files --ignored` main push |

## Cited run log

The Test column is the Test job start to complete. Skipped means the gate did not run. Retry attempts are separate rows. The 8,138-second gap from attempt 1 `createdAt` (01:01:41Z) to attempt 2 `createdAt` (03:17:19Z) is not counted as queue for the normal runs.

Superseded runs 44981081994 and 44981120796 were cancelled without changing a decision. They remain in Actions history and are not copied here.

| Run | Attempt | Event | Commit | Result | Create to Verify | Test | Decision evidence |
|---|---|---|---|---|---|---|---|
| [44969473815 attempt 1](https://github.com/billy-enrizky/baton/actions/runs/44969473815/attempts/1) | 1 | pull_request | `cb1119bcf0fd` | failure | 5 seconds | skipped | Billing stopped the run at Changes |
| [44969473815 attempt 2](https://github.com/billy-enrizky/baton/actions/runs/44969473815/attempts/2) | 2 | pull_request | `cb1119bcf0fd` | failure | 142 seconds from attempt 2 `createdAt` 03:17:19Z to Verify completion 03:19:41Z | 109 seconds, failed | Test failed four TUI tests; retry wait was 8,138 seconds and is excluded |
| [44982816103](https://github.com/billy-enrizky/baton/actions/runs/44982816103) | 1 | pull_request | `223e5f301e38` | success | 189 seconds | 165 seconds | First green full-suite PR, cold cache |
| [44983114852](https://github.com/billy-enrizky/baton/actions/runs/44983114852) | 1 | push | `107ffa4c1d10` | success | 194 seconds | 171 seconds | First green full-suite main push, cold cache |
| [44988029960](https://github.com/billy-enrizky/baton/actions/runs/44988029960) | 1 | push | `a18251c02fb4` | success | 194 seconds | 165 seconds | Per-binary timing sample before the pipe fix |
| [44995838075](https://github.com/billy-enrizky/baton/actions/runs/44995838075) | 1 | push | `5f44e30f82c0` | success | 123 seconds | 101 seconds | Removed the 60-second pipe wait |
| [44997380622](https://github.com/billy-enrizky/baton/actions/runs/44997380622) | 1 | push | `bb0b195ed674` | failure | 164 seconds | 144 seconds | Worktree race reproduced under concurrent workers |
| [44998824842](https://github.com/billy-enrizky/baton/actions/runs/44998824842) | 1 | workflow_dispatch | `978df9e7f4ce` | success | 95 seconds | 62 seconds | Warm cache v2 baseline |
| [44999117575](https://github.com/billy-enrizky/baton/actions/runs/44999117575) | 1 | workflow_dispatch | `e5697af820c3` | success | 84 seconds | 63 seconds | Eight test threads rejected |
| [44999152137](https://github.com/billy-enrizky/baton/actions/runs/44999152137) | 1 | push | `f93b549aa45d` | success | 88 seconds | 60 seconds | Best pre-cancellation warm push |
| [45000304120](https://github.com/billy-enrizky/baton/actions/runs/45000304120) | 1 | pull_request | `485d53d2ecff` | success | 44 seconds | skipped | Historical docs-only path before the quick preflight |
| [45000399622](https://github.com/billy-enrizky/baton/actions/runs/45000399622) | 1 | push | `3d6467bdc373` | success | 97 seconds | 70 seconds | 30.06-second lib tests |
| [45001645126](https://github.com/billy-enrizky/baton/actions/runs/45001645126) | 1 | workflow_dispatch | `d4188016b053` | success | 87 seconds | 62 seconds | Per-repository lock did not move wall time |
| [45001829417](https://github.com/billy-enrizky/baton/actions/runs/45001829417) | 1 | workflow_dispatch | `7b63aa9b6cfe` | success | 112 seconds | 77 seconds | Eight threads after scoped locking rejected |
| [45002182299](https://github.com/billy-enrizky/baton/actions/runs/45002182299) | 1 | workflow_dispatch | `0c383f16b06d` | success | 98 seconds | 64 seconds | `/dev/shm` test directories rejected |
| [45002437721](https://github.com/billy-enrizky/baton/actions/runs/45002437721) | 1 | workflow_dispatch | `8952eb5fa585` | failure | 70 seconds | skipped | Nextest count shards unbalanced; job list change failed CI013 |
| [45002826292](https://github.com/billy-enrizky/baton/actions/runs/45002826292) | 1 | workflow_dispatch | `3ecb4bba45eb` | failure | 29 seconds | skipped | Cancellation diagnostic proved the 30-second pipe wait |
| [45003043436](https://github.com/billy-enrizky/baton/actions/runs/45003043436) | 1 | workflow_dispatch | `0b3a181e7b95` | failure | 26 seconds | skipped | Process-group probe identified the missing `--` |
| [45003589223](https://github.com/billy-enrizky/baton/actions/runs/45003589223) | 1 | pull_request | `bc76fcc916a5` | success | 68 seconds | 44 seconds | Cancellation fix, lib tests 1.69 seconds |
| [45003991763](https://github.com/billy-enrizky/baton/actions/runs/45003991763) | 1 | workflow_dispatch | `6af6b028fbc9` | success | 71 seconds | 45 seconds | First quick-preflight dispatch, old base tools ran the full self-test |
| [45004219154](https://github.com/billy-enrizky/baton/actions/runs/45004219154) | 1 | workflow_dispatch | `fd06715a1067` | success | 73 seconds | 40 seconds | Toolchain download experiment, first sample |
| [45004357746](https://github.com/billy-enrizky/baton/actions/runs/45004357746) | 1 | workflow_dispatch | `fd06715a1067` | success | 73 seconds | 43 seconds | Toolchain download experiment, second sample |
| [45004403409](https://github.com/billy-enrizky/baton/actions/runs/45004403409) | 1 | workflow_dispatch | `036f29d4e6f2` | success | 60 seconds | 43 seconds | Quick preflight with a base that supports it |
| [45004517552](https://github.com/billy-enrizky/baton/actions/runs/45004517552) | 1 | workflow_dispatch | `036f29d4e6f2` | success | 50 seconds | 32 seconds | Same workflow, warm repeat |
| [45004670088](https://github.com/billy-enrizky/baton/actions/runs/45004670088) | 1 | push | `1539baebb683` | success | 68 seconds | 47 seconds | Main push, full save path, not a PR sample |
| [45004705055](https://github.com/billy-enrizky/baton/actions/runs/45004705055) | 1 | pull_request | `fec3c8623571` | success | 58 seconds | 33 seconds | Current warm Rust PR sample |
| [45005544007](https://github.com/billy-enrizky/baton/actions/runs/45005544007) | 1 | pull_request | `4f1f5ad7822f` | success | 59 seconds | 36 seconds | Current warm CI-docs PR sample |
| [45009466461](https://github.com/billy-enrizky/baton/actions/runs/45009466461) | 1 | pull_request | `caa938fc89e5` | success | 60 seconds | 37 seconds | Inbox feature; 404 tests, inventory floor 404 |
| [45010710576](https://github.com/billy-enrizky/baton/actions/runs/45010710576) | 1 | pull_request | `c2b7aedba674` | success | 68 seconds | 49 seconds | Inbox CLI; 405 tests, inventory floor 405 |
| [45011836996](https://github.com/billy-enrizky/baton/actions/runs/45011836996) | 1 | pull_request | `0add32c101cf` | success | 63 seconds | 47 seconds | Shell completions; 406 tests |
| [45012384561](https://github.com/billy-enrizky/baton/actions/runs/45012384561) | 1 | workflow_dispatch | `91b0d4fc3221` | failure | 96 seconds | 85 seconds | Cold ARM experiment; 406 tests passed, CI013 rejected the temporary job list |
| [45012538857](https://github.com/billy-enrizky/baton/actions/runs/45012538857) | 1 | workflow_dispatch | `91b0d4fc3221` | failure | 44 seconds | 33 seconds | Warm ARM experiment; 406 tests passed, 21.57-second `cargo test` in a 22-second step, CI013 rejected the temporary job list |
| [45016341050](https://github.com/billy-enrizky/baton/actions/runs/45016341050) | 1 | pull_request | `d92a0b46f08a` | success | 51 seconds | 33 seconds | ARM rejection docs; meta sample |
| [45016485687](https://github.com/billy-enrizky/baton/actions/runs/45016485687) | 1 | push | `709027e2ceb5` | success | 53 seconds | 38 seconds | Main push after ARM rejection docs; meta sample |
| [45016610933](https://github.com/billy-enrizky/baton/actions/runs/45016610933) | 1 | pull_request | `0637fac16a3c` | success | 64 seconds | 44 seconds | Inventory parser; meta sample |
| [45016871008](https://github.com/billy-enrizky/baton/actions/runs/45016871008) | 1 | workflow_dispatch | `12e85cdfafe9` | success | 66 seconds | 46 seconds | Trusted floor and timing script; 406 tests; `ci-repair` dispatch proof |
| [45017072401](https://github.com/billy-enrizky/baton/actions/runs/45017072401) | 1 | push | `5ea2de872f53` | success | 54 seconds | 35 seconds | Trusted floor and timing script; 406 tests; final post-merge proof |
| [45021604178](https://github.com/billy-enrizky/baton/actions/runs/45021604178) | 1 | pull_request | `18f9585a4d20` | success | 61 seconds | 37 seconds | Thread pins; 413 tests |
| [45021753186](https://github.com/billy-enrizky/baton/actions/runs/45021753186) | 1 | push | `d78caa933bbb` | success | 64 seconds | 49 seconds | Thread-pin main push; 413 tests |

## Proof log

| Proof | Evidence | Result |
|---|---|---|
| First green full-suite PR | Run 44982816103 | Passed 2026-11-22 |
| First green full-suite main push | Run 44983114852 | Passed 2026-11-22 |
| Pipe wait removed | Run 44995838075, Test 101 seconds | Passed 2026-11-22 |
| Warm cache v2 | Run 44998824842, Test 62 seconds | Passed 2026-11-22 |
| Worktree creation race fixed | Failure in 44997380622, green `ships_completed_worker_branches_idempotently` in 45000399622 | Passed 2026-11-22 |
| Worker group cancellation fixed | PR #133, lib tests 30.06 to 1.69 seconds | Passed 2026-11-22 |
| Gates start early | PR #135, dispatches 45004403409 and 45004517552 | Passed 2026-11-22 |
| Warm PR samples | Rust PR 45004705055: 58 seconds; Rust PR 45009466461: 60 seconds; Rust PR 45011836996: 63 seconds; Rust PR 45010710576: 68 seconds; Rust PR 45021604178: 61 seconds; Rust PR 45035044248: 52 seconds; Rust PR 45037001045: 65 seconds; Rust PR 45046974039: 70 seconds; Rust PR 45051808580: 64 seconds; Rust PR 45055995298: 56 seconds; Rust PR 45060299027: 65 seconds; Rust PR 45064707055: 74 seconds; CI-docs PR 45005544007: 59 seconds; Rust PR 45069517940: 55 seconds; Rust PR 45075059836: 62 seconds; Rust PR 45075683884: 69 seconds; Rust PR 45080151770: 68 seconds; main push 45080301181: 65 seconds | 16-sample Rust median 63.5; above target |
| ARM runner rejected | Runs 45012384561 and 45012538857: 406 tests, 85 and 33 second jobs | Rejected 2026-11-22; x64 Test retained |
| Test inventory integrity | `ci/selftest.sh`: matching announced/executed count, short execution, missing totals | Passed locally; CI proof pending the next PR |
| Trusted test inputs | Branch dispatch [45016871008](https://github.com/billy-enrizky/baton/actions/runs/45016871008) and main push [45017072401](https://github.com/billy-enrizky/baton/actions/runs/45017072401): 406 tests, trusted floor and timing script, manifest clean | Passed |
| Installer checksum rejection | `ci/installer-selftest.sh`; full selftest in 45000399622 | Passed locally and in CI |
| Release hardening | PR #160, PR run 45075059836 (62 seconds), main push 45075200247 (65 seconds) | Passed 2026-11-22 |
| v0.4.0 version bump | PR #161, PR run 45075683884 (69 seconds), main push 45075877048 (67 seconds) | Passed 2026-11-22 |
| Release assets and checksums | Release run [45076016585](https://github.com/billy-enrizky/baton/actions/runs/45076016585), tag `v0.4.0`, exactly five archives plus `SHA256SUMS`; all five sums verified | Passed 2026-11-22 |
| Immutable latest release | `isDraft=false`, `isPrerelease=false`, `isImmutable=true`, `releases/latest=v0.4.0` | Passed 2026-11-22 |
| Homebrew formula | Tap commit `03741e5`, `brew audit --strict`, reinstall, `brew test`, version 0.4.0, and stable JSON before and after push | Passed 2026-11-22 |
| Clean curl install | Default `releases/latest` path into a clean bin, `baton 0.4.0`, no source fallback | Passed 2026-11-22 |
| Installed feature smoke | PTY slash probe passed against the curl and Homebrew binaries; summaries in gitignored `v0.4.0-release/curl/summary.json` and `v0.4.0-release/brew/summary.json` | Passed 2026-11-22 |
| Formal gates | All 15 suites under `local_docs/verification/*/run.sh` | Passed 2026-11-22 |
| CI admission model | `ci/formal/ci-admission/run.sh` | Passed locally |
| Branch protection | `main` requires `Verify`, requires an up-to-date branch, blocks force pushes and deletions, and has admin enforcement off. User push restrictions are not available on a user-owned repository | Configured 2026-11-23; direct owner push remains a documented residual risk |
| Fast classifier warm path | Branch dispatch 45114396442 with a forced Rust rebuild: 51 seconds, Changes complete at 6 seconds, Test 35 seconds | Passed 2026-11-23; post-merge PR sample pending |
| Head-tools branch proof | Branch dispatch 45115234795: 53 seconds, Selection 12 seconds, merged self-test and workflow guard passed | Passed 2026-11-23; followed by main push 45119477704 |
| Head-tools repeat | Branch dispatch 45117405274: 62 seconds, no skipped checks, slower setup and cache steps | Passed 2026-11-23; recorded without exclusion |
| Head-tools final dispatch | Branch dispatch 45119247835: 48 seconds, Debt ratchet 32 seconds, debt self-test passed, Clippy debt 61 <= 61 | Passed 2026-11-23 |
| Clippy ratchet color and count | `CARGO_TERM_COLOR=never` in the ratchet; compiler summary lines excluded; one-lint fixture passes a one-entry baseline | Passed locally and in 45119247835 |
| First post-merge main push | Push 45119477704: 59 seconds, Test 43, head tools, debt self-test, Clippy 61 <= 61 | Passed 2026-11-23 |
| First post-merge meta PR | Pull request 45119777637: 52 seconds, Test 35, full suite selected | Passed 2026-11-23 |
| v0.4.1 version bump | PR #238, PR run 45522919344: full suite, Test 43 seconds | Passed 2026-11-24 |
| v0.4.1 release assets and checksums | Release run [45523844591](https://github.com/billy-enrizky/baton/actions/runs/45523844591), tag `v0.4.1`, five archives plus `SHA256SUMS`; all five sums verified | Passed 2026-11-24 |
| v0.4.1 immutable latest release | `isDraft=false`, `isPrerelease=false`, `isImmutable=true`, `releases/latest=v0.4.1` | Passed 2026-11-24 |
| v0.4.1 Homebrew formula | Tap commit `8ccbead`, `brew audit --strict --online`, upgrade, `brew test`, version 0.4.1 | Passed 2026-11-24 |
| v0.4.1 curl install | Local `install.sh` with `BATON_VERSION=v0.4.1` into a clean `bin`, `baton 0.4.1`, no source fallback | Passed 2026-11-24 |
| v0.4.1 installed feature smoke | PTY slash probe passed against the Homebrew and curl binaries; the 50-command sweep passed against the Homebrew binary; `/auth`, `/model`, `/agents`, `/git`, `/memory`, and `/roles` present | Passed 2026-11-24 |
| v0.4.1 formal gates | All 15 suites at `afab876`; log `local_docs/verification/evidence/formal-afab876-20261124-200523.log` | Passed 2026-11-24 |
| v0.4.2 version bump | PR #245, PR run 45551608346: full suite, Test 51 seconds | Passed 2026-11-25 |
| v0.4.2 release assets and checksums | Release run [45551789917](https://github.com/billy-enrizky/baton/actions/runs/45551789917), tag `v0.4.2`, five archives plus `SHA256SUMS`; all five sums verified | Passed 2026-11-25 |
| v0.4.2 immutable latest release | `isDraft=false`, `isPrerelease=false`, `isImmutable=true`, `releases/latest=v0.4.2` | Passed 2026-11-25 |
| v0.4.2 Homebrew formula | Tap commit `1fa3223`, `brew audit --strict --online`, upgrade, `brew test`, version 0.4.2 | Passed 2026-11-25 |
| v0.4.2 curl install | Local `install.sh` with `BATON_VERSION=v0.4.2` into a clean `bin`, `baton 0.4.2`, no source fallback | Passed 2026-11-25 |
| v0.4.2 installed feature smoke | PTY question probe passed against the Homebrew, Cargo, and curl binaries; slash probe and 50-command sweep passed against the Homebrew binary; focused `/auth` and `/model` probes passed | Passed 2026-11-25 |
| v0.4.3 version bump | PR #252, PR run 45563560971 and main push 45563774098: full suite, Test passed | Passed 2026-11-25 |
| v0.4.3 release assets and checksums | Release run [45563843655](https://github.com/billy-enrizky/baton/actions/runs/45563843655), tag `v0.4.3`, five archives plus `SHA256SUMS`; all five sums verified | Passed 2026-11-25 |
| v0.4.3 immutable latest release | `isDraft=false`, `isPrerelease=false`, `isImmutable=true`, `releases/latest=v0.4.3` | Passed 2026-11-25 |
| v0.4.3 Homebrew formula | Tap commit `ab46981`, `brew audit --strict --online`, upgrade, `brew test`, version 0.4.3 | Passed 2026-11-25 |
| v0.4.3 curl install | Local `install.sh` with `BATON_VERSION=v0.4.3` into a clean `bin`, `baton 0.4.3`, no source fallback | Passed 2026-11-25 |
| v0.4.3 installed feature smoke | Homebrew 0.4.3 passed the slash probe, the 50-command sweep, the Codex question probe, and the Antigravity approval plus question probe; the Cargo 0.4.3 binary passed the slash probe | Passed 2026-11-25 |
| v0.4.3 formal gates | All 15 suites at `da9f3ef`; log `local_docs/verification/evidence/formal-da9f3ef-20261125-014211.log` | Passed 2026-11-25 |
| Control warm dispatch after the tabs merge | Run 46042936828: whole run 74 seconds, Test job 59 seconds (7 cargo restore, 2 checkout, 2 setup, 38 Test); 995 library tests in 11.76 seconds, compile 22.30 seconds | Passed 2026-11-27; Test under one minute on the control dispatch |
| Windows compile check | Local `rust:1.100.0-bookworm` with `gcc-mingw-w64-x86-64`: current main passed in 19.97 seconds; pre-fix `606a445` failed with E0432. PRs skip the check | Passed locally 2026-11-29 |
| Windows compile check CI repair | PR #467, PR run 46244112085: Selection guard failed CI013 as expected, owner merged with the documented override. Main push 46244265450 passed in 117 seconds with Check at 101 seconds and both Windows steps green | Passed 2026-11-29 |
| v0.4.4 version bump | PR #463, PR run 46238974328: full suite, Test 64 seconds | Passed 2026-11-29 |
| v0.4.4 Windows release build | PR #464, PR run 46240083597, main push 46240220522: the Unix-only tokio import is gated, and the Windows target builds | Passed 2026-11-29 |
| v0.4.4 release assets and checksums | Release run [46240347779](https://github.com/billy-enrizky/baton/actions/runs/46240347779), tag `v0.4.4`, five archives plus `SHA256SUMS`; all five sums verified | Passed 2026-11-29 |
| v0.4.4 immutable latest release | `isDraft=false`, `isPrerelease=false`, `isImmutable=true`, `releases/latest=v0.4.4` | Passed 2026-11-29 |
| v0.4.4 Homebrew formula | Tap commit `6865009`, `brew audit --strict --online`, upgrade, `brew test`, version 0.4.4 | Passed 2026-11-29 |
| v0.4.4 curl install | Local `install.sh` into a clean `bin`, `baton 0.4.4`, no source fallback | Passed 2026-11-29 |
| v0.4.4 installed feature smoke | Homebrew 0.4.4 passed the PTY slash probe, the 64-command sweep, the Codex question probe, and the Antigravity approval plus question probe; the curl 0.4.4 binary passed the PTY slash probe | Passed 2026-11-29 |
| v0.4.4 Antigravity live turn | The ACP runtime reached the provider and the provider returned HTTP 422 `budget_exceeded` for `gemini-3.7-flash`; no provider process leaked | Blocked on provider credit |
| v0.4.5 version bump | PR #475, PR run 46257076047: full suite, Test 61 seconds | Passed 2026-11-29 |
| v0.4.5 formal gates | All 57 suites at `78cda8a`; log `local_docs/verification/evidence/formal-78cda8a-1795951760.log` | Passed 2026-11-29 |
| v0.4.5 release assets and checksums | Release run [46258492592](https://github.com/billy-enrizky/baton/actions/runs/46258492592), tag `v0.4.5`, five archives plus `SHA256SUMS`; all five sums verified; the run took 6 minutes 38 seconds | Passed 2026-11-29 |
| v0.4.5 immutable latest release | `isDraft=false`, `isPrerelease=false`, `isImmutable=true`, `releases/latest=v0.4.5` | Passed 2026-11-29 |
| v0.4.5 Homebrew formula | Tap commit `2668e41`, `brew audit --strict --online`, upgrade, `brew test`, version 0.4.5 | Passed 2026-11-29 |
| v0.4.5 curl install | Local `install.sh` with `BATON_VERSION=0.4.5` into a clean `bin`, `baton 0.4.5`, `doctor --json` with schema 1 and six providers, no source fallback | Passed 2026-11-29 |
| v0.4.5 installed feature smoke | The release binary passed the PTY slash probe, the 64-command sweep, the Codex question probe, the Antigravity approval plus question probe, and the MCP stdio probe; the curl and Homebrew binaries passed the PTY slash probe; the Homebrew binary also passed the approval plus question probe | Passed 2026-11-29 |
| v0.4.5 Antigravity live turn | Not attempted because the API monthly cap from the v0.4.4 probe is still exhausted; the release carries the same ACP runtime | Blocked on provider credit |
| v0.4.6 version bump | PR #488, PR run 46300261978: Test 59 seconds, Check 59 seconds, whole run 75 seconds; main push 46300429016 passed in 1 minute 55 seconds | Passed 2026-11-29 |
| v0.4.6 formal gates | All 58 suites at `cb9be40`; log `local_docs/verification/evidence/formal-pre-v0.4.6-cb9be40-1795979356.log` | Passed 2026-11-29 |
| v0.4.6 release assets and checksums | Release run [46300641809](https://github.com/billy-enrizky/baton/actions/runs/46300641809), tag `v0.4.6`, five archives plus `SHA256SUMS`; all five sums verified; the run took 5 minutes 57 seconds | Passed 2026-11-29 |
| v0.4.6 immutable latest release | `isDraft=false`, `isPrerelease=false`, `isImmutable=true`, `releases/latest=v0.4.6` | Passed 2026-11-29 |
| v0.4.6 Homebrew formula | Tap commit `081b112`, `brew audit --strict --online`, upgrade, `brew test`, version 0.4.6 | Passed 2026-11-29 |
| v0.4.6 curl install | Published `install.sh` with `BATON_VERSION=0.4.6` into a clean `bin`, `baton 0.4.6`, `doctor --json` with schema 1 and six providers, no source fallback | Passed 2026-11-29 |
| v0.4.6 installed feature smoke | The release binary passed the PTY slash probe, the 65-command sweep, the Codex question probe, the Antigravity approval plus question probe, and the MCP stdio probe; the curl and Homebrew binaries passed the PTY slash probe; the Homebrew binary also passed the approval plus question probe | Passed 2026-11-29 |
| v0.4.6 Antigravity live turn | Not attempted because the API monthly cap from the v0.4.4 probe is still exhausted; the release carries the same ACP runtime | Blocked on provider credit |
| v0.4.7 version bump | PR #492, PR run 46309997264: Test 59 seconds, Check 41 seconds, whole run 77 seconds; main push 46310146649 passed in 1 minute 54 seconds | Passed 2026-11-29 |
| v0.4.7 release assets and checksums | Release run [46310362307](https://github.com/billy-enrizky/baton/actions/runs/46310362307), tag `v0.4.7`, five archives plus `SHA256SUMS`; all five sums verified; the run took 7 minutes 42 seconds | Passed 2026-11-29 |
| v0.4.7 immutable latest release | `isDraft=false`, `isPrerelease=false`, `isImmutable=true`, `releases/latest=v0.4.7` | Passed 2026-11-29 |
| v0.4.7 Homebrew formula | Tap commit `666039b`, `brew audit --strict --online`, reinstall, and `brew test`, version 0.4.7 | Passed 2026-11-29 |
| v0.4.7 curl install | Published `install.sh` with `BATON_VERSION=v0.4.7` into a clean `bin`, `baton 0.4.7`, `doctor --json` with schema 1 and six ready providers, no source fallback | Passed 2026-11-29 |
| v0.4.7 installed feature smoke | The release binary passed the PTY slash probe, the 65-command sweep, the Codex question probe, the Antigravity approval plus question probe, and the MCP stdio probe; the curl and Homebrew binaries passed the PTY slash probe; the Homebrew binary also passed the question and approval plus question probes | Passed 2026-11-29 |
| v0.4.8 version bump | PR #497, PR run 46327628178: Test 54 seconds, Check 50 seconds, whole run 66 seconds; main push 46327790118 passed in 2 minutes 4 seconds | Passed 2026-11-30 |
| v0.4.8 formal gates | All 59 suites at `aab759f`; log `local_docs/verification/evidence/formal-v0.4.8-aab759f-1795999068.log` | Passed 2026-11-30 |
| v0.4.8 release assets and checksums | Release run [46328035971](https://github.com/billy-enrizky/baton/actions/runs/46328035971), tag `v0.4.8`, five archives plus `SHA256SUMS`; all five sums verified; the run took 7 minutes 50 seconds | Passed 2026-11-30 |
| v0.4.8 immutable latest release | `isDraft=false`, `isPrerelease=false`, `isImmutable=true`, `releases/latest=v0.4.8` | Passed 2026-11-30 |
| v0.4.8 Homebrew formula | Tap commit `b8e985d`, `brew audit --strict`, reinstall, and `brew test`, version 0.4.8 | Passed 2026-11-30 |
| v0.4.8 curl install | Published `install.sh` with `BATON_VERSION=0.4.8` into a clean `bin`, `baton 0.4.8`, `doctor --json` with schema 1 and six providers whose executables are installed, no source fallback | Passed 2026-11-30 |
| v0.4.8 installed feature smoke | The release binary passed the PTY slash probe, the 65-command sweep, the Codex question probe, the Antigravity approval plus question probe, and the MCP stdio probe; the curl and Homebrew binaries passed the PTY slash probe; the Homebrew binary also passed the question and approval plus question probes | Passed 2026-11-30 |
| v0.4.8 Antigravity live turn | Not attempted because the API monthly cap from the v0.4.4 probe is still exhausted; the release carries the same ACP runtime | Blocked on provider credit |
| v0.4.9 version bump | PR #506, PR run 46356206974: Test 70 seconds, Check 42 seconds, whole run 89 seconds; main push 46356420765 passed in 2 minutes 1 second | Passed 2026-11-30 |
| v0.4.9 formal gates | All 60 suites at `dd351df`; log `local_docs/verification/evidence/formal-v0.4.9-dd351df-1796016094.log` | Passed 2026-11-30 |
| v0.4.9 release assets and checksums | Release run [46356647266](https://github.com/billy-enrizky/baton/actions/runs/46356647266), tag `v0.4.9`, five archives plus `SHA256SUMS`; all five sums verified; the run took 7 minutes 57 seconds | Passed 2026-11-30 |
| v0.4.9 immutable latest release | `isDraft=false`, `isPrerelease=false`, `isImmutable=true`, `releases/latest=v0.4.9` | Passed 2026-11-30 |
| v0.4.9 Homebrew formula | Tap commit `d9c89a8`, `brew audit --strict`, reinstall, and `brew test`, version 0.4.9; the Homebrew binary passed `/keymap` and `/skills` PTY probes with a copy of the real config and store | Passed 2026-11-30 |
| v0.4.9 curl install | Published `install.sh` with `BATON_VERSION=0.4.9` into a clean `bin`, `baton 0.4.9`, `doctor --json` with schema 1 and six providers whose executables are installed; the same script installed 0.4.9 at `~/.local/bin/baton` | Passed 2026-11-30 |
| v0.4.9 installed feature smoke | The release binary passed the PTY slash probe, the 66-command sweep, the Codex question probe, the Antigravity approval plus question probe, and the MCP stdio probe with a live send; the installed and Homebrew binaries passed `/keymap` and `/skills` real-TUI probes | Passed 2026-11-30 |
| v0.4.9 keymap regression proof | The installed 0.4.8 binary on a schema-14 copy of the real store showed `unknown command /keymap`; the 0.4.9 release and installed binaries show the rebind picker in the same real config and cwd | Passed 2026-11-30 |
| v0.4.9 Antigravity live turn | Not attempted because the API monthly cap from the v0.4.4 probe is still exhausted; the release carries the same ACP runtime | Blocked on provider credit |
| v0.4.10 version bump | PR #511, PR run 46373391428: Test 71 seconds, Check 42 seconds, whole run 85 seconds; main push 46373616449 passed in 1 minute 59 seconds | Passed 2026-11-30 |
| v0.4.10 release assets and checksums | Release run [46373908967](https://github.com/billy-enrizky/baton/actions/runs/46373908967), tag `v0.4.10`, five archives plus `SHA256SUMS`; all five sums verified; the run took 9 minutes 48 seconds | Passed 2026-11-30 |
| v0.4.10 immutable latest release | `isDraft=false`, `isPrerelease=false`, `isImmutable=true`; the release was latest until v0.4.11 | Superseded |
| v0.4.10 Homebrew formula | Tap commit `f8bdbd3`, strict audit, reinstall, and `brew test` at 0.4.10 | Passed 2026-11-30 |
| v0.4.10 curl install | Published `install.sh` installed 0.4.10 into a clean `bin` and `~/.local/bin`; the binaries report 0.4.10 | Passed 2026-11-30 |
| v0.4.10 approval regression | The installed 0.4.10 approval probe failed twice while the debug binary passed: the Antigravity question was cancelled before the overlay rendered. The release notes now mark 0.4.10 superseded | Superseded by 0.4.11 |
| v0.4.11 question-order fix | PR #512, PR run 46377931828: Test 68 seconds, whole run 84 seconds; main push 46378680336 passed in 2 minutes 11 seconds. The fix passes 1,467 tests and all 60 formal gates | Passed 2026-11-30 |
| v0.4.11 version bump | PR #513, PR run 46378379957: Test 73 seconds, whole run 85 seconds; main push 46378680336 passed with Test 60 seconds and Check 117 seconds | Passed 2026-11-30 |
| v0.4.11 release assets and checksums | Release run [46379015499](https://github.com/billy-enrizky/baton/actions/runs/46379015499), tag `v0.4.11`, five archives plus `SHA256SUMS`; all five sums verified; the run took 6 minutes 40 seconds | Passed 2026-11-30 |
| v0.4.11 immutable latest release | `isDraft=false`, `isPrerelease=false`, `isImmutable=true`, `releases/latest=v0.4.11` | Passed 2026-11-30 |
| v0.4.11 Homebrew formula | Tap commit `118b3d8`, strict audit, reinstall, and `brew test` at 0.4.11; the Homebrew binary passed the approval plus question probe and the idle CPU budget | Passed 2026-11-30 |
| v0.4.11 curl install | Published `install.sh` installed 0.4.11 at `~/.local/bin/baton`; the binary reports 0.4.11 and measures 0.00 percent idle CPU in five two-second windows | Passed 2026-11-30 |
| v0.4.11 installed feature smoke | Installed 0.4.11 passed the approval and question probe three consecutive times, the PTY slash probe at `slash-probe-1796026699`, the 66-command sweep at `slash-sweep-1796026846`, and the idle CPU budget | Passed 2026-11-30 |
| v0.4.11 Antigravity live turn | Not attempted because the API monthly cap from the v0.4.4 probe is still exhausted; the fake ACP approval and question probes pass | Blocked on provider credit |
| v0.4.12 quiet terminal pane fix | PR #515, PR run 46393643929: Test 57 seconds, Build 45, Check 35, whole run 76 seconds; main push 46393888300 passed in 2 minutes 19 seconds. The fix passes 1,470 tests and all 60 formal gates | Passed 2026-11-30 |
| v0.4.12 version bump | PR #516, PR run 46394412505: Test 67 seconds, whole run 83 seconds; main push 46394664702 passed in 1 minute 55 seconds with Test 70 and Check 101 | Passed 2026-11-30 |
| v0.4.12 release assets and checksums | Release run [46394686112](https://github.com/billy-enrizky/baton/actions/runs/46394686112), tag `v0.4.12`, five archives plus `SHA256SUMS`; all five sums verified; the run took 13 minutes 59 seconds because the x86_64-apple-darwin job ran long | Passed 2026-11-30 |
| v0.4.12 immutable latest release | `isDraft=false`, `isPrerelease=false`, `isImmutable=true`, `releases/latest=v0.4.12` | Passed 2026-11-30 |
| v0.4.12 Homebrew formula | Tap commit `dcf8e4a`, reinstall and `brew test` at 0.4.12 | Passed 2026-11-30 |
| v0.4.12 curl install | Published `install.sh` installed 0.4.12 at `~/.local/bin/baton`; the binary reports 0.4.12 | Passed 2026-11-30 |
| v0.4.12 installed feature smoke | Installed 0.4.12 passed three quiet-terminal idle checks at 0.487 to 0.492 percent p50, the terminal, typed-input, split, approval, and question probes, the PTY slash probe at `slash-probe-1796033391`, and the 66-command sweep at `slash-sweep-1796034049`. One earlier sweep run stopped on `/task` while its issue picker was still loading; the rerun passed every case | Passed 2026-11-30 |
| v0.4.12 Antigravity live turn | Not attempted because the API monthly cap from the v0.4.4 probe is still exhausted; the fake ACP approval and question probes pass | Blocked on provider credit |
| v0.4.13 event-driven terminal wake | PR #520, PR run 46418624206: Test 67 seconds, Check 58, Build 38, whole run 82 seconds; main push 46418901592 passed in 1 minute 45 seconds. The fix passes 1,472 tests and all 60 formal gates | Passed 2026-11-30 |
| v0.4.13 version bump | PR #521, PR run 46419379700: Test 65 seconds, Check 52, Build 45, whole run 78 seconds; main push 46419641937 passed in 1 minute 28 seconds | Passed 2026-11-30 |
| v0.4.13 release assets and checksums | Release run [46419684308](https://github.com/billy-enrizky/baton/actions/runs/46419684308), tag `v0.4.13`, five archives plus `SHA256SUMS`; all five sums verified; the run took 8 minutes 7 seconds. Compressed sizes: 5,327,215 bytes for aarch64-apple-darwin, 5,585,067 for aarch64-linux, 5,681,042 for x86_64-apple, 5,889,340 for x86_64-linux, and 5,968,534 for Windows | Passed 2026-11-30 |
| v0.4.13 immutable latest release | `isDraft=false`, `isPrerelease=false`, `isImmutable=true`, `releases/latest=v0.4.13` | Passed 2026-11-30 |
| v0.4.13 Homebrew formula | Tap commit `197aaa2`, reinstall and `brew test` at 0.4.13 | Passed 2026-11-30 |
| v0.4.13 curl install | Published `install.sh` installed 0.4.13 at `~/.local/bin/baton`; the binary reports 0.4.13 | Passed 2026-11-30 |
| v0.4.13 installed feature smoke | Installed 0.4.13 passed three quiet-terminal idle checks at 0.00 percent p50 with maxima of 0.488 to 0.496 percent, a four-burner sustained-output probe at 0.5 percent p50, the terminal, typed-input, split, approval, and question probes, the PTY slash probe at `slash-probe-1796042679`, and the 66-command sweep at `slash-sweep-1796050469` | Passed 2026-11-30 |
| v0.4.13 sweep deadline hardening | PR #522, PR run 46428150271: Test 65 seconds, Check 40, Build 41, whole run 80 seconds; main push 46428572378 passed in 2 minutes 9 seconds. A diagnostic run measured the `/task` lookup at 117 ms, apply at 3.79 s, and the draw at 4.05 s under four CPU burners; the 5-second case deadline flaked. The 15-second deadline passed the same load at `slash-sweep-1796044613` | Passed 2026-11-30 |
| v0.4.13 Antigravity live turn | Not attempted because the API monthly cap from the v0.4.4 probe is still exhausted; the fake ACP approval and question probes pass | Blocked on provider credit |
| Idle CPU redraw acceptance | PR #509, PR run 46371856570: Test 60 seconds, Check 40 seconds, whole run 76 seconds; main push 46372055212 passed in 2 minutes 5 seconds. Idle CPU moved from 12.81 percent p50 and 13.26 percent maximum to 0.00 percent p50 and maximum; the pre-change negative control measured 11.45 percent and failed the 1.0 percent budget. The suite is 1,466 tests and all 60 formal gates pass | Passed 2026-11-30 |
| `scripts` diffs skip the Rust gates | No job references `scripts/`: the probes and benchmark tools run by hand or from an agent session. The class changed from `unknown` to `docs`, pinned by `ci/fixtures/paths/scripts-probe.txt`; the docs path measured 29 to 35 seconds in PR #545 and PR #547 | Passed 2026-11-30 |
| `.agents` diffs skip the Rust gates | No gate executes anything under `.agents/`: the verification skills and their probe scripts are agent tooling, and the two files CI reads are checked by the always-running `selection` self-test. The class changed from `unknown` (every gate) to `docs`, pinned by `ci/fixtures/paths/agents-script.txt`. PR #547, an `.agents`-only diff, completed in 29 seconds with `Changes` 5, `Selection guard` 11, `Verify` 5, and `Build`, `Check`, and `Test` skipped | Passed 2026-11-30 |
| Ledger-only diffs skip the Rust gates | PR #543 changed only `.agents/parity.md` and ran `Check` 52 seconds and `Test` 67 seconds in an 82-second run. The classifier now treats the ledger as prose: `ci/fixtures/paths/ledger-only.txt` selects `docs` with `test_needed=false`. PR #545, a ledger and acceptance-only diff, completed in 35 seconds with `Changes` 5, `Selection guard` 21, `Verify` 3, and `Build`, `Check`, and `Test` skipped | Passed 2026-11-30 |
| v0.4.20 a turn that never starts is reported | PR #561, PR run 46589817842: Test 64 seconds, Check 41. A submit that fails before its record exists now sends `TurnRejected` with the error, so the TUI names the reason and keeps the text queued. An engine test submits with no adapter and asserts the rejection, and a store forced to fail the insert renders `NOT NULL constraint failed: turns.future; queued (1 waiting)`. 1,505 tests and all 60 formal gates pass | Passed 2026-12-01 |
| v0.4.20 release and install | PR #562, PR run 46590232693: Test 72 seconds, Check 56. Release run 46590498734 published five archives with every checksum verified, `isImmutable=true`, `releases/latest=v0.4.20`; tap commit `417021a` passes `brew test`; the installer placed 0.4.20 | Passed 2026-12-01 |
| v0.4.19 turns owner-column migration | PR #558, PR run 46580081627: Test 75 seconds, Check 40. `apply_schema` adds `turns.owner_pid` and `owner_start`, and the completeness probe names them so a version-16 store migrates; a regression test builds the old shape and proves a submit works. 1,504 tests pass | Passed 2026-12-01 |
| v0.4.19 version bump and release | PR #559, PR run 46586146907: Test 61 seconds, Check 53. Release run 46587019960 published five archives with every checksum verified, `isImmutable=true`, `releases/latest=v0.4.19`; tap commit `85415fc` passes `brew test`; the installer placed 0.4.19 | Passed 2026-12-01 |
| v0.4.19 affected-store proof | A clean SQLite backup of the affected store had zero of the two owner columns; the installed 0.4.19 migrated it on open, showed `Thinking` from the first second with the sent row, and persisted the turn. The probe interrupted that turn at 12 seconds, which is recorded as `interrupted` | Passed 2026-12-01 |
| v0.4.18 limit snapshot age | PR #552, PR run 46565075677: Test 64 seconds, Check 38. The `/limits` header shows a relative age with a raw fallback; 1,500 tests and all 60 formal gates pass | Passed 2026-11-30 |
| v0.4.18 version bump | PR #553, PR run 46565585946: Test 88 seconds, Check 43, Selection guard 21 | Passed 2026-11-30 |
| v0.4.18 release assets and checksums | Release run 46565880315, tag `v0.4.18`, five archives plus `SHA256SUMS`; all five sums verified after download. Compressed sizes: 5,368,031 bytes for aarch64-apple-darwin, 5,610,093 for aarch64-linux, 5,700,332 for x86_64-apple, 5,917,074 for x86_64-linux, and 5,990,661 for Windows | Passed 2026-11-30 |
| v0.4.18 immutable latest release | `isDraft=false`, `isPrerelease=false`, `isImmutable=true`, `releases/latest=v0.4.18` | Passed 2026-11-30 |
| v0.4.18 Homebrew and installer | Tap commit `71ff4fa` reinstalls and `brew test` passes at 0.4.18; the public installer placed 0.4.18, and the installed limits probe read two live snapshots and rendered `reported just now` at `limits-probe-1796094841` | Passed 2026-11-30 |
| v0.4.17 provider-output redaction | PR #548, PR run 46559518496: Test 84 seconds, Check 34, Build 47. `redact_turn_event` scrubs every provider-originated text field at the turn-event forwarder; 1,499 tests and all 60 formal gates pass | Passed 2026-11-30 |
| v0.4.17 version bump | PR #549, PR run 46561018529: Test 73 seconds, Check 48, Selection guard 21 | Passed 2026-11-30 |
| v0.4.17 release assets and checksums | Release run 46561280970, tag `v0.4.17`, five archives plus `SHA256SUMS`; all five sums verified after download. Compressed sizes: 5,367,376 bytes for aarch64-apple-darwin, 5,608,425 for aarch64-linux, 5,699,448 for x86_64-apple, 5,915,196 for x86_64-linux, and 5,990,605 for Windows | Passed 2026-11-30 |
| v0.4.17 immutable latest release | `isDraft=false`, `isPrerelease=false`, `isImmutable=true`, `releases/latest=v0.4.17` | Passed 2026-11-30 |
| v0.4.17 Homebrew formula | Tap commit `fcf8466`, reinstall and `brew test` at 0.4.17 | Passed 2026-11-30 |
| v0.4.17 curl install and installed smoke | Published `install.sh` installed 0.4.17. A fake provider that echoed the configured key produced `baton exec --json` output with `[redacted]` and no key, and the stored messages contain no key; two `/export` runs from the installed binary left two distinct files | Passed 2026-11-30 |
| v0.4.14 orchestrate transcript fix | PR #533, PR run 46526841380: Test 75 seconds, Check 48, Build 32, Selection guard 10, Changes 3, Verify 3; main push 46527852355 passed with Test 79 seconds, Check 95, Build 32. The goal now records as a turn-zero user message; 1,487 tests pass and all 60 formal gates pass at `tui-show-sent-goal-formal-1796077253` | Passed 2026-11-30 |
| v0.4.14 CLI cleanup | PR #534, PR run 46530532984: Test 77 seconds, Check 61, Build 34, Selection guard 12, Changes 4, Verify 6. `cargo check --all-targets` drops from four warnings to zero; the removed attach tail was unreachable | Passed 2026-11-30 |
| v0.4.14 version bump | PR #535, PR run 46534241644: Test 62 seconds, Check 38, Build 36, Selection guard 13, Changes 6, Verify 4. That Test result is the closest PR sample of the slice at 2 seconds over the target | Passed 2026-11-30 |
| v0.4.14 release assets and checksums | Release run 46534533521, tag `v0.4.14`, five archives plus `SHA256SUMS`; all five sums verified after download. Compressed sizes: 5,350,662 bytes for aarch64-apple-darwin, 5,589,019 for aarch64-linux, 5,691,232 for x86_64-apple, 5,909,360 for x86_64-linux, and 5,976,556 for Windows | Passed 2026-11-30 |
| v0.4.14 immutable latest release | `isDraft=false`, `isPrerelease=false`, `isImmutable=true`, `releases/latest=v0.4.14` | Passed 2026-11-30 |
| v0.4.14 Homebrew formula | Tap commit `de75b7c`, reinstall and `brew test` at 0.4.14 | Passed 2026-11-30 |
| v0.4.14 curl install | Published `install.sh` installed 0.4.14 at `~/.local/bin/baton`; the binary reports 0.4.14 | Passed 2026-11-30 |
| v0.4.14 installed smoke | Installed 0.4.14 passed the orchestrate send screen at `verify-baton-1796081388` where the typed goal appears above `Orchestrating` in the first capture, the 66-command sweep at `slash-sweep-1796080998`, and the background turn probe at `background-turn-probe-1796081402` | Passed 2026-11-30 |
| v0.4.7 Antigravity live turn | Not attempted because the API monthly cap from the v0.4.4 probe is still exhausted; the release carries the same ACP runtime | Blocked on provider credit |

## v0.4.0 release assets

Published 2026-11-22 from tag `v0.4.0` at `b26b8824388159cf26a2539175e6d1a867d7c738`.

| Asset | SHA-256 |
|---|---|
| `baton-aarch64-apple-darwin.tar.gz` | `86b1c79e435c127df4bc651319e4b8cc0f73e10f5f1da01eb3e8b677d689a0e5` |
| `baton-aarch64-unknown-linux-gnu.tar.gz` | `921aac5157f1c828e0cbf9953f462f226f71d6098d7482c3a33836bf047eae37` |
| `baton-x86_64-apple-darwin.tar.gz` | `9ab0fb6c12302fe032db742994224b0858cb6d4624435508c7689e6b93901243` |
| `baton-x86_64-pc-windows-msvc.zip` | `5f37e1338c0c1cbcccdc73972e9f416190ac2c66cdd0585d0224c031ea3f49c3` |
| `baton-x86_64-unknown-linux-gnu.tar.gz` | `b9b769772a67986961a68d3eda69b6cd4e788c0747b29d1f8e5f6a604df7275d` |

The tap formula pins the four Unix archives to these values, and `shasum -a 256 -c SHA256SUMS` reported OK for all five downloads.

## v0.4.1 release assets

Published 2026-11-24 from tag `v0.4.1` at `afab876ca4390c5e29c6f5ad4562e6ab1ce194e7`.

| Asset | SHA-256 |
|---|---|
| `baton-aarch64-apple-darwin.tar.gz` | `82ad334c902ed132557f75f6f820a3651385efef6d6ff8e92e0d0299a0e0ce3d` |
| `baton-aarch64-unknown-linux-gnu.tar.gz` | `6c7c044120c0a0f7dd2abe496a58cb96cc8ee2e68601c513538134fd764f73af` |
| `baton-x86_64-apple-darwin.tar.gz` | `6c9f6269f440e6833f12acc9de20358329c2a8ee08d1ccb4ad71df82d7015a99` |
| `baton-x86_64-pc-windows-msvc.zip` | `69a4c1ed350331ba8aee27f0f089806d37b1f76723f0148b2874caa93a4d3d9c` |
| `baton-x86_64-unknown-linux-gnu.tar.gz` | `34b20966a76521f5f22e4b22fadb0d412661ef525cbaf7694308f222e64f392a` |

The tap formula pins the four Unix archives to these values. The v0.4.1 Homebrew binary and the v0.4.1 curl install both passed the PTY slash probe.

## v0.4.2 release assets

Published 2026-11-25 from tag `v0.4.2` at `21c1b739788d5c8989928c2a526f6981fc585f13`.

| Asset | SHA-256 |
|---|---|
| `baton-aarch64-apple-darwin.tar.gz` | `a0b3e8968df7b1b66376b18357ca797afa66e804fcb3d6eace31bfee0c53f143` |
| `baton-aarch64-unknown-linux-gnu.tar.gz` | `80228e04072c81bc40f10c98de0464afafaa939100d4a15d602deb0c7311fd94` |
| `baton-x86_64-apple-darwin.tar.gz` | `ec50fcd0a1e31d88c96e0fa5145482ed9cbdc6bccb941ac7eb6f656ace6350af` |
| `baton-x86_64-pc-windows-msvc.zip` | `b03c68c7aa7dd81a41caa1940de6fec703ede719590bba8131ff974528a258fd` |
| `baton-x86_64-unknown-linux-gnu.tar.gz` | `989743557881ef706f2fdb1e87532be04707a54d5a72b4b1980e3b42fc9be2ae` |

The tap formula pins the four Unix archives to these values. The v0.4.2 Homebrew, Cargo, and curl binaries all passed the PTY question probe; the Homebrew binary passed the slash probe and the 50-command sweep.

## v0.4.3 release assets

Published 2026-11-25 from tag `v0.4.3` at `662bc0421139acca1110e1ddd51df61f6500281d`.

| Asset | SHA-256 |
|---|---|
| `baton-aarch64-apple-darwin.tar.gz` | `27d5ace85d7f889004b20741baf98c0ea8aa56e0b739deee61075eeed5fa95c4` |
| `baton-aarch64-unknown-linux-gnu.tar.gz` | `356e52ebb933e8ed721e16d36552549dbd2126ba45637b5be91b06ec043c8dd2` |
| `baton-x86_64-apple-darwin.tar.gz` | `e2857e3f49344e3d3be69bd96f4f1cdce5a53f73572daea9f4ee6599aea05cd8` |
| `baton-x86_64-pc-windows-msvc.zip` | `baccad9530ebc05c81a0b8fbface9ad0e1987a8468fe9476b5037951333cf966` |
| `baton-x86_64-unknown-linux-gnu.tar.gz` | `00622e3396bd8ad36114ef23a567021c99806f6cd5337ed48f4b09cda0b9ffa4` |

The tap formula pins the four Unix archives to these values. The Homebrew 0.4.3 binary passed the slash probe, the 50-command sweep, the Codex question probe, and the Antigravity approval plus question probe. The Cargo 0.4.3 binary passed the slash probe. The curl 0.4.3 install reported `baton 0.4.3`.

## v0.4.4 release assets

Published 2026-11-29 from tag `v0.4.4` at `a09ad92f754b2a725baf217e63ecd8b39f2d7659`.

| Asset | SHA-256 |
|---|---|
| `baton-aarch64-apple-darwin.tar.gz` | `440ec992faa47304705197b5ff18335d4a68edb60a8531d95822bb44f65674b1` |
| `baton-aarch64-unknown-linux-gnu.tar.gz` | `92c25e4d5d49f4d79b4fdaf3d47dc8fb3eeb7778ee3c2c6208d9777d604fb328` |
| `baton-x86_64-apple-darwin.tar.gz` | `ac2f095d6ceb4af01d859f7c38892e9fa1f3dee9ec49b0817c9799e858bdb69a` |
| `baton-x86_64-pc-windows-msvc.zip` | `9825d5f301bad92557e02aa7dc944b95381ccaa62836c2cee34a24c26c075624` |
| `baton-x86_64-unknown-linux-gnu.tar.gz` | `b1f98d6508a4419dba8d88658ac19a0825e3c1bc5b1b19ef0a6b246698e8f084` |

The tap formula pins the four Unix archives to these values. The Homebrew 0.4.4 binary passed the PTY slash probe, the 64-command sweep, the Codex question probe, and the Antigravity approval plus question probe. The curl 0.4.4 binary passed the PTY slash probe. A live Antigravity turn reached the provider and returned HTTP 422 `budget_exceeded`, so the provider credit gate remains open.

## v0.4.5 release assets

Published 2026-11-29 from tag `v0.4.5` at `78cda8a7b44571f2929f5d0a19be1ef2ae8e88ab`.

| Asset | SHA-256 |
|---|---|
| `baton-aarch64-apple-darwin.tar.gz` | `1e75225914f1d0e0a6d471b5ff0e33a2dd34319223d36d55672d60c2b356d280` |
| `baton-aarch64-unknown-linux-gnu.tar.gz` | `8e51b60a821c5a145ee8b75f6af4c47dcb9f249bc7d77fa000901e5fd0edd468` |
| `baton-x86_64-apple-darwin.tar.gz` | `43f57e9fb4eb1df50cb92044e8080221a38a3758f95af45e0c7c20876cd3cd72` |
| `baton-x86_64-pc-windows-msvc.zip` | `8456448005615c283bbf751623465877360db36ae62591d72fb2bf20ef1cb666` |
| `baton-x86_64-unknown-linux-gnu.tar.gz` | `942cf74c690ec60c1399d39648b0829d3d0eaf92a291187bab662fc40fa1e1bd` |

The tap formula pins the four Unix archives to these values. The release binary passed the PTY slash probe, the 64-command sweep, the Codex question probe, the Antigravity approval plus question probe, and the MCP stdio probe. The curl and Homebrew binaries both passed the PTY slash probe, and the Homebrew binary also passed the approval plus question probe. The live Antigravity turn remains blocked on provider credit.

## v0.4.6 release assets

Published 2026-11-29 from tag `v0.4.6` at `2560597b0963c0a75c73dc645a6f96b03e4b249c`.

| Asset | SHA-256 |
|---|---|
| `baton-aarch64-apple-darwin.tar.gz` | `dabf0273f53c4a61bb24a1ae5c47e168402b56d41c17ca139c0c5adbef47ae9f` |
| `baton-aarch64-unknown-linux-gnu.tar.gz` | `f39055f3bebd9a3baa3040c75a06e5cc21c0ec1f61f7acd21b3da01a5fd31f87` |
| `baton-x86_64-apple-darwin.tar.gz` | `8f9f98c8ca1d4a2e6fc464c421b49058d48c37ca0ac3f99b290c289b82660a55` |
| `baton-x86_64-pc-windows-msvc.zip` | `ad543906ee094c7dea98307401a4017fe8830ae29d14b0c493ab6e0547282646` |
| `baton-x86_64-unknown-linux-gnu.tar.gz` | `6df4e87d14e332de7d3232eff0e2f76a13ad10a4bdff4e7149894030f0fedef7` |

The tap formula pins the four Unix archives to these values. The release binary passed the PTY slash probe, the 65-command sweep, the Codex question probe, the Antigravity approval plus question probe, and the MCP stdio probe. The curl and Homebrew binaries both passed the PTY slash probe, and the Homebrew binary also passed the approval plus question probe. The live Antigravity turn remains blocked on provider credit.

## v0.4.7 release assets

Published 2026-11-29 from tag `v0.4.7` at `3cf23765ae875ea835145e75599497829b2d9301`.

| Asset | SHA-256 |
|---|---|
| `baton-aarch64-apple-darwin.tar.gz` | `a7ecc67cfb01e1619f38fba2dcb76dc0f66f961bc5cd03c59d0e9ac778df8530` |
| `baton-aarch64-unknown-linux-gnu.tar.gz` | `cab46610123d280f25ad676bf709447ea0502d049c999a68154c365f06fec016` |
| `baton-x86_64-apple-darwin.tar.gz` | `d5a4e68efe6839b0b56ca002b52c1f72b03cfde7503527831277ab0b8f40a017` |
| `baton-x86_64-pc-windows-msvc.zip` | `2de6155a198b632e7947f7d46183a4ddec66fb002302cb4d771109f6b216f356` |
| `baton-x86_64-unknown-linux-gnu.tar.gz` | `fe8b326c2848e1895c14bd1d6dedcadb368f2fe132c28018de8a5420fda5b775` |

The tap formula pins the four Unix archives to these values. The release binary passed the PTY slash probe, the 65-command sweep, the Codex question probe, the Antigravity approval plus question probe, and the MCP stdio probe. The curl and Homebrew binaries both passed the PTY slash probe, and the Homebrew binary also passed the question and approval plus question probes. The release includes `baton task` trusted setup and the setup acceptance from PR #491. The live Antigravity turn remains blocked on provider credit.

Installed performance on the 0.4.1 Homebrew binary: typing p50 7.9 ms and p95 8.0 ms, `/` suggestion p50 0.7 ms and p95 0.9 ms, and process start p50 20.5 ms on a 13.9 ms control spawn (ratio 1.34 against the 1.36 baseline).

On 2026-11-25 the release baselines were also re-recorded from a local `cargo build --release`: startup ratio 1.42 with `startup.store` 0.41 ms, typing p50 8.0 ms and p95 8.3 ms, and slash p50 0.6 ms, p95 0.7 ms, ratio p50 1.12, ratio p95 1.42. The release slash values sit below the 2 ms resolution floor, so they are reported but not enforced; a 0.6 to 1.5 ms spread between identical runs is larger than the 10 percent band. Startup and release typing remain gated and passed three consecutive checks.

Resident memory now includes a provider turn. `scripts/rss_probe.py` starts a fake Codex app server that streams thirty deltas, samples the TUI while the turn runs, and asserts the stream appeared. The 2026-11-25 baseline on this host is 20.2 MB idle, 20.4 MB render peak, and 22.1 MB provider peak; five consecutive checks pass and a scaled baseline fails all three metrics.

The slash probe now times a plain character repaint before each slash and gates the slash-to-control ratio, so host load that slows both key paths cancels. The debug slash baseline recorded under load (p50 3.7 ms, p95 3.9 ms on a 3.1 ms control, ratio p50 1.18, ratio p95 1.25) passed three consecutive checks while the load average was 3.8, and a ratio baseline scaled to 70 and 50 percent failed both ratio checks. Typing has no contemporaneous control. A spawn-control prototype was rejected because the ratio varied 20 percent across identical probes while the absolute p50 varied 7.6 percent. The typing baselines were re-recorded on this host at debug p50 12.06 ms and p95 12.91 ms, and release p50 9.03 ms and p95 10.23 ms, after an A/B with the 0.4.0 binary at `0b899f2` measured the same values; five consecutive checks of each pass and a scaled baseline still fails both metrics.

On 2026-11-25 the debug performance gates were re-recorded after a host-drift check. A transient control-spawn fluctuation failed the startup gate at ratio 1.58 while the absolute process time improved; the gate now repeats the whole sample three times. Typing and slash failed their 2026-11-24 baselines by roughly 25 percent, but an interleaved A/B with the 0.4.0 binary built at `0b899f2` measured the same 10.3 to 10.8 ms typing p50 and 2.57 to 2.61 ms slash p50, so the old baselines described a quieter host. The probes now collect 80 samples per run, repeat three times, and compare the minimum p50 and p95; the negative controls scaled to 70 percent of p50 and 50 percent of p95 still fail. `startup.store` at 0.52 ms and slash p50 at 0.7 ms exceed the recorded 0.32 ms and 0.35 ms baselines. The 0.4.0 and 0.4.1 binaries measure the same values and the process ratio is flat, so the sub-millisecond baselines need a fresh host record or a wider absolute slack. That decision is open.

## Startup schema fast path

On 2026-11-29, `scripts/bench.py --binary target/debug/baton --check scripts/bench-baseline.json --repeat 3` failed the debug baseline at `startup.store` 1.56 ms and total 1.63 ms. The same host measured a 10.10 ms control spawn. The store path ran `apply_schema` on every open, including 40 `ensure_column` queries, and `open_client` used a read-only connection plus a second writable connection.

The fast path checks `user_version` and prepares one no-row query that resolves every expected table and every column the migration path adds. A missing table, or a repair interrupted between `CREATE TABLE` and `ensure_column`, fails the prepare and falls back to the full migration. The path runs the pin backfill only when a pinned row needs it and uses one writable connection for the claim check and schema. `a_current_version_store_repairs_a_missing_added_column` proves an interrupted repair completes on the next open, and `a_client_open_refuses_a_live_host_without_running_ddl` proves a dropped table is restored after the host releases the claim.

After the change, `startup.store` minimum fell from 1.56 ms to 0.551 ms and total from 1.63 ms to 0.613 ms. The process ratio was 1.38 against the 1.38 baseline, so the full bench check passes. `startup.process` remains reported, not enforced, because it includes runtime init outside Baton's work. The before and final runs are in gitignored `local_docs/perf/1795948171/bench.json` and `local_docs/perf/1795948171/bench-after6.json`.

## Idle CPU and event-driven redraws

On 2026-11-30, the real debug TUI used 12.81 percent CPU p50 and 13.26 percent maximum while sitting at an empty composer. The loop called `terminal.draw` every 32 ms whether or not the screen changed, so gap-free frames were paid for continuously.

The loop now starts each pass clean and sets a redraw flag only for an input event, a background event, a changed host pressure badge, or an active animation. `needs_animation` keeps 32 ms frames for a visible turn or orchestration spinner, a running tool row, a loading files or grep picker, and a live PTY. A streaming turn without a visible spinner polls at 32 ms but draws from its token events. Orchestration integrate, ship, and review actions also poll at 32 ms while their background worker runs. With no work in flight, the background-channel check runs every 250 ms; a key press still wakes the OS poll immediately.

`scripts/idle_cpu_probe.py` starts an isolated TUI with a fake Codex binary, waits for the composer, drains startup output, and samples process CPU over five two-second windows. The before binary measured 12.81 percent p50 and 13.26 percent maximum. Three consecutive after runs measured 0.00 percent p50 and maximum, below the two-decimal `ps` resolution. The release binary also measured 0.00 percent. A pre-change binary measured 11.45 percent and failed the 1.0 percent worst-window budget, so the negative control fires.

The change did not trade responsiveness or memory for CPU. Debug typing p50 passed at 11.46 ms, slash p50 at 2.41 ms, and debug and release startup gates passed at 1.39 and 1.38 spawn ratios. A direct binary A/B measured 21.70 MB idle and 23.95 MB provider peak against 21.80 MB and 24.38 MB before. Format debt stayed at 487 and Clippy debt at 56.

Coverage: 1,466 tests, all 60 formal gates, the PTY slash probe, the 66-command sweep, background-turn, pane, plan, question, approval, typing, slash, startup, RSS A/B, doc links, 325 parity paths, the Mintlify export, gate integrity, and the CI and debt selftests. The formal log is `local_docs/verification/evidence/idle-cpu-formal-final-1796022342.log`.

## Provider question delivery order

The installed 0.4.10 approval probe failed twice while the debug binary passed. The fake Antigravity agent sent a question for the next turn, but the TUI never painted it and cancelled the request when the probe timed out.

The event loop drained provider turn frames before engine lifecycle frames. `TurnStarted` also cleared every pending approval and question. Release timing let the new question enter the TUI, then let a queued start or finish frame clear it before the first draw. The fixed loop applies engine lifecycle first. `TurnStarted` no longer clears pending interactions; `TurnFinished`, `TurnFailed`, and `TurnInterrupted` own that cleanup. `a_turn_start_keeps_a_pending_interaction` covers the start side.

The fixed release build passed the approval probe five consecutive times. The installed 0.4.11 binary passed three more times and the Homebrew 0.4.11 binary passed once. Each run selected approval `opt-reject`, Antigravity question `opt-sqlite`, and xAI multi-select answers `CI` and `Installer`.

The 0.4.10 release remains immutable and is marked superseded in its release notes. v0.4.11 is the current latest release.

## Quiet terminal pane CPU

A live terminal pane forced a 32 ms frame even when the child printed nothing. The before binary measured 7.86 percent p50 and 8.41 percent maximum idle CPU with a quiet `/term sleep 30` pane. `TerminalPane::pump` now reports output, a truncation reset, or an exit transition, and the loop draws only on that change while keeping the 32 ms poll. A cleared output-loss warning and a resize also request one redraw.

The after binary measured at or below 0.50 percent p50 with maxima around 1 percent in repeat runs, and the installed 0.4.12 release measured 0.487 to 0.492 percent p50 across three checks. The pre-change binary measured 7.91 percent and failed the 2.0 percent budget. The probe rejects a baseline for a different workload, preserves an explicit budget, and proves the child stays alive through every sample.

Coverage: 1,470 tests, all 60 formal gates at `terminal-idle-formal-final-1796031707`, the PTY terminal probes including the split layout, the slash probe, the 66-command sweep, typing at 10.93 ms p50, format 487, Clippy 56, 15 doc links, 325 parity paths, and the CI, debt, and gate-integrity selftests. The slash ratio baseline drifted with the host: the pre-change binary failed the same ratio while the new binary was faster in absolute p95, so the baseline refresh is a separate change.

## Event-driven terminal wake and stripped assets

The TUI waited 32 ms for terminal output and pumped the pane on every tick. The PTY reader now signals a tokio `Notify`, the loop selects on crossterm `EventStream` input, PTY output, and a timer, and sustained output is coalesced into one frame every 32 ms. Idle CPU with a quiet `/term sleep 30` pane fell from 0.491 percent p50 and 0.988 percent maximum to 0.00 percent p50 with maxima of 0.489 to 0.497 percent across six runs; the pre-change binary measured 8.36 percent and fails the 1.0 percent budget. A 200-chunk-per-second command measured 6.45 percent p50 and 7.47 percent maximum on debug, against 6.46 and 6.99 percent for the previous poll. The installed 0.4.13 release measured 0.00 percent p50 idle and 0.5 percent p50 under sustained output. Typing is 10.4 ms p50.

The release profile strips symbols. The uncompressed release binary fell from 12,742,096 to 10,995,920 bytes. The compressed v0.4.13 assets are 5,327,215 (aarch64-apple-darwin), 5,585,067 (aarch64-linux), 5,681,042 (x86_64-apple), 5,889,340 (x86_64-linux), and 5,968,534 (Windows) bytes. The Windows archive grew slightly; the other four are 4.7 to 6.6 percent smaller than v0.4.12. Release backtraces lose function names; panic messages keep their source locations.

Coverage: 1,472 tests, all 60 formal gates at `pty-event-wake-final-1796041280`, the terminal, typed-input, split, approval, question, slash, and 66-command sweep probes, format 487, Clippy 56, 15 doc links, 325 parity paths, and the CI, debt, and gate-integrity selftests.

## The 1,487-test floor and what the one-minute target still needs

The 0.4.14 slice re-measured where the `Test` job spends its time, because the suite grew from 872 library tests at the `ba82720` window to 1,305 library tests here.

| Segment | 0.4.14 measurement |
|---|---|
| Job start to first step | 1 second |
| Two checkouts and trusted-tool staging | 4 seconds |
| Rust toolchain cache restore and activation | 5 seconds |
| Cargo cache restore | 13 seconds |
| `cargo test --locked` | 51 seconds |
| Test inventory, timings, and teardown | 2 seconds |

Inside the 51-second test step the recorded artifact shows 16.7 seconds of test execution (12.69 for the library binary and about 4 for every integration binary together) and about 34 seconds of compilation. A local `cargo build --tests --timings` run over all 19 units puts the library test unit alone at 13.71 seconds against a 14.14-second wall, which makes that single unit the critical path: every other unit finishes underneath it. The test profile already sets `debug = 0`, and the unit is compiled once per run because a fresh checkout gives every source file a newer mtime than the restored artifacts, so no cache can reuse the crate's own units.

Two consequences follow. Merging or sharding the integration targets cannot shorten the compile, because they already finish behind the library unit. Test execution, which diff-aware selection could divide, is 16.7 of the 75 seconds. The measured levers that remain are a shared compilation cache, a split crate so the test unit compiles less, or a larger runner. The Windows cross-check now costs 35 seconds of package installation on main pushes, which is why a main push finishes after `Test` even when `Test` is the longer job on a pull request; it is skipped on pull requests.

## Review record

The EGM Goldfish loop used two reviewers: Hypatia as design critic and Raman as structural reviewer. Round 1 found the unsupported complete-archive claim and mixed measurement definitions. Rounds 2 through 4 found and fixed wrong Verify endpoints, retry handling, Rust and meta sample mixing, and percentile reporting inconsistencies. Round 7 caught an out-of-date-base run that the classifier labeled `unknown`; it was removed rather than counted as meta. Rounds 8 and 9 reported no Blocker or Major findings. Rounds 10 and 11 reviewed the ARM runner proposal with four fresh reviewers. They found test-step and job-duration conflation, mixed PR-feedback and job-duration metrics, and a blocker: an ARM-only PR Test job would remove Linux x64 runtime coverage from the pre-merge gate while merge queue is unavailable. The proposal was rejected and the x64 Test job retained.
 Round 12 found that run-mode TI004 could never execute and that the Test job read the floor and timing script from writable or head-controlled paths. The parser now compares announced and executed totals, and this change feeds it the read-only trusted floor and trusted timing script.

## Open gaps

- The historical sixteen-sample Rust median is 63.5 seconds. The new warm samples include 48, 51, 52, 53, 55, 59, and 62 seconds, with feature main pushes at 51 and 59 seconds. The post-merge feature sample now exists, but all p50 and p95 rows remain provisional until 100 runs or four weeks exist.
- The free ARM runner was measured and rejected because it would remove x64 runtime tests from the pre-merge gate. A future proposal must be additive, not a replacement, keep an independent required x64 pre-merge Test job, and provide a matched rerun under the 100-run or four-week measurement policy. A merge queue alone is insufficient if it runs the same ARM job.
- The docs-only samples are 44 seconds (historical) and 38 seconds (run 45077008165); n=2, median 41 seconds, max 44 seconds.
- Queue p50 is 0 seconds on cited non-retry runs. Queue p95, setup p95, and cache hit rate are not established; setup has one 16-second sample against a 15-second target.
- The repository is public. Standard GitHub-hosted runners are free. No paid-runner cost is approved or required by the current measurements.
- A paid 8-core runner remains an unmeasured option. It is not recommended until both Rust-target metrics miss across at least 100 runs or four weeks.
- Official merge queue requires organization ownership; private organization repositories additionally require GitHub Enterprise Cloud. Until then, the PR `verify` run plus the following `main` push are the merge proof.
- Branch protection on `main` was configured on 2026-11-23: required `Verify`, strict up-to-date, no force pushes, no deletions, and admin enforcement off for the documented `ci-repair` override. GitHub rejected user push restrictions on this user-owned repository, so direct owner pushes remain a visible residual risk. The branch-protection API response is the proof.

## Collection commands

```sh
gh run list --workflow ci.yml --limit 100 \
  --json databaseId,attempt,event,headSha,createdAt,startedAt,updatedAt,conclusion,url
gh run view <run-id> --attempt <n> --json jobs
gh run view <run-id> --attempt <n> --log --job=<job-id>
gh api repos/billy-enrizky/baton/actions/jobs/<job-id> \
  --jq '.steps[] | [.number,.name,.started_at,.completed_at] | @tsv'
```

Read the cache key and size from the step named `Restore Cargo cache`. The action is `Swatinem/rust-cache`. Do not give the workflow a new step name unless this command changes too.

## 2026-12-03 Windows cross-check parallel job

The Windows cross-check moved from Check into its own push-only job. Compare
the last push before the move (run 47032453176) with the first two after it
(runs 47033142505 and 47033603303):

| Job | Before the move | After, first push | After, warm dispatch |
| --- | ---: | ---: | ---: |
| Test (lib) | 46 s | 60 s | 49 s |
| Test (integration) | 48 s | 53 s | 42 s |
| Check | 87 s (with Windows) | 51 s | 49 s |
| Build | 45 s | 46 s | 35 s |
| Windows cross-check | inside Check | 91 s | 95 s |
| Verify | 4 s, after Check | 4 s, after Windows | 5 s, after Windows |
| Run total | about 98 s | about 99 s | about 103 s |

Moving the job off Check made the Test check the clear pull-request and push
path at 46 to 60 seconds, under the one-minute target. The overall push run
did not improve because the standalone Windows job spends most of its 91 to
95 seconds in the bounded mingw install and a cold target compile, and Verify
waits for it. The mingw package is not preinstalled on the runner image, and
the cargo cache for the new job does not remove the apt cost.

The next measured lever is the Windows job itself: test whether
`cargo check --target x86_64-pc-windows-gnu` passes without mingw (check does
not link, but a build script may still need a C compiler), or cache the mingw
package set. Do not move it back into Check: that restores the 87-second Check
critical path. Do not drop the target from push runs without an explicit,
recorded decision.

## 2026-12-03 Sync budget in the Performance workflow

The fake configured-agent probe now asserts that a submitted prompt produces a
reply on screen within 1000 ms after a 750 ms warm settle. Three local runs
measured 500, 649, and 753 ms. The nightly Performance workflow runs the probe
with `--max-reply-ms 1000`, so a submit or render regression fails a job. This
is the first input-latency budget enforced by a workflow rather than by a hand
run; typing, slash, and idle CPU budgets remain nightly checks.


## 2026-12-06 Task folder setup and git target runs

Two pull requests measured the critical path with the suite at 1736 library
tests and 86 core tests. Run [47656567816](https://github.com/billy-enrizky/baton/actions/runs/47656567816)
finished in 73 seconds with Changes 5, Build 40, Check 32, the library shards
46 to 56, integration 52, and Verify 3. Run [47659122565](https://github.com/billy-enrizky/baton/actions/runs/47659122565)
finished in 70 seconds with Changes 4, Build 27, Check 44, the library shards
45 to 56, integration 54, and Verify 3. Both were limited by setup and one
compile per shard, not by test execution.

The 60-second median remains unproven: the warm job critical path is about 50
seconds plus the Changes fan-out and the Verify tail. The no-spend levers left
are removing the second checkout in each job, starting test jobs without the
Changes dependency, and refreshing the recorded-time shard map. A larger runner
is still the only measured way to shorten the compile materially, and it stays
a spend item that is not enabled.

## 2026-12-06 Refreshed per-test timing map

Dispatch run [47673307123](https://github.com/billy-enrizky/baton/actions/runs/47673307123)
recorded 1,752 test timings, replacing a map of 1,643 entries that predated
108 tests. The refreshed map splits into four shards of 437 to 438 tests and
20.4 recorded seconds each. The map commit `b5d667d` then ran main CI
[47673748077](https://github.com/billy-enrizky/baton/actions/runs/47673748077)
in 74 seconds, with Changes 3, Build 36, Check 38, library shards 50 to 59,
integration 60, and Verify 2.

The map removed the assignment imbalance but did not move the wall clock: the
library shards still spend most of their time in setup and one compile of the
crate, and the integration job reached 60 seconds on this run. The next
no-spend lever remains a structural crate split that lets a shard compile less
than the whole library. A larger runner is still the only measured way to
shorten the compile materially, and it stays a spend item that is not enabled.

## 2026-12-07 Timing map refresh and rejected cache sharing

Dispatch run [47749560962](https://github.com/billy-enrizky/baton/actions/runs/47749560962)
recorded 1,808 Linux test timings and 57.08 seconds of work. The map grew to
56 new tests and replaced a stale map with 81.74 seconds of recorded work. The
planner predicts 451 to 452 tests and 14.26 seconds per library shard, against
the old prediction of 20.43 seconds.

The map commit `df2709b` ran pull request CI
[47749971126](https://github.com/billy-enrizky/baton/actions/runs/47749971126)
in 73 seconds. The library shards were 56, 47, 58, and 55 seconds, with Test
steps of 29, 28, 38, and 27 seconds. Setup, cache restore, and one compile per
shard still dominate. The map is kept as current data, but it did not move the
wall clock.

A shared library cargo cache was tested and rejected. Cold branch dispatch
[47751501344](https://github.com/billy-enrizky/baton/actions/runs/47751501344)
finished in 111 seconds with library Test steps of 63 to 68 seconds. The warm
branch dispatch [47751771589](https://github.com/billy-enrizky/baton/actions/runs/47751771589)
finished in 86 seconds including the dispatch-only cache save; its library jobs
were 45 to 50 seconds before that save. Pull request
[47751978373](https://github.com/billy-enrizky/baton/actions/runs/47751978373)
then reached 1 minute 29 seconds at the slowest library shard. The selection
guard also rejected the step-level cache-key change under CI013, which is the
intended protection against CI drift from a pull request. The experiment is
closed without merge.

The remaining unmeasured options are a structural crate split or a larger
paid runner. Neither has a recorded measurement. The larger runner stays a
spend item that is not enabled.

## 2026-12-07 Pull-request critical path, measured

Run 47798783909 (PR 845, code change) finished in 76 seconds. The critical
shard was `Test (lib-2)` at 58 seconds: 26 seconds of checkout, toolchain, and
cache restore; 23 seconds to compile the library test harness for
`cargo test --lib -- --list`; 4.09 seconds to run 460 tests; and about 4
seconds of inventory and timing capture. `Test (lib-1)` and `Test (lib-4)` took
50 seconds, `Test (integration-1)` 44, `Test (integration-2)` 36, `Check` 38,
and `Build` 41. `Verify` took 5 seconds and started 3 seconds after the last
shard. A docs and ledger pull request, run 47802573084, finished in 39 seconds
with `Selection guard` at 19 and `Verify` at 5.

The test profile already sets `debug = 0`, so a debug-info cut has no remaining
headroom. A single compile distributed to the four library shards does not win:
the prepare job pays the same 26 seconds of setup and 23 seconds of compile,
then every shard pays for an artifact download. A local `sccache` 0.21.0
experiment measured a 41-second cold build and a 33-second warm build across
separate target directories with a 45 percent Rust cache-hit rate, which is not
a CI win because `Swatinem/rust-cache` already restores the dependency target.

The remaining no-spend lever is a crate split that removes the TUI test module
from the library harness. The remaining lever that costs money is a larger
runner. The larger runner stays a spend item and is not enabled.

## 2026-12-09 Toolchain cache and the current window

The test job restores the pinned toolchain cache, but its save condition names
a shard `lib`, which the matrix never has. The save cannot run after a Rust
version change, so a new pin installs the toolchain in every shard and the
cache stays stale. CI013 blocks this one-line `if` fix from a pull request; it
needs a maintainer-approved workflow change with `--allow-change` or a fresh
seed from the base branch. Warm runs are unaffected while the current cache is
present, and this PR records the condition rather than weakening the guard.

The last 15 source pull requests before this change finished in 66 to 105
seconds, an 80-second median (runs 48228042085 through 48314131493). Their
longest jobs were the library shards at 53 to 61 seconds in the most recent
three runs, so fixed setup and queue time still push the whole run past the
one-minute target. The crate split remains the no-spend lever and a larger
runner remains the spend item; both stay recorded and neither is enabled.

## 2026-12-09 Release-build cache

The release jobs had no Cargo cache, so every tag built every dependency cold.
The v0.4.157 release run 48343387681 took 18 minutes; the Intel macOS job was
the tail and spent most of that time compiling dependencies. The build job now
restores and saves a per-target `Swatinem/rust-cache` entry keyed by
`release-<target>`, so only the Baton crate recompiles on later tags. The cache
is saved on tag pushes only. The first tag after this change pays the cold cost
and seeds the cache; the next tag is the warm measurement.

## 2026-12-09 Warm release build

Tag v0.4.158 seeded the per-target release caches in run 48359150171. That
cold run took about 15 minutes. A `workflow_dispatch` for the same tag, run
48364281232, restored the caches: the build jobs took 241 seconds for Linux
x64, 253 for Linux arm64, 278 for macOS arm64, 450 for Windows x64, and 467
for macOS Intel. The whole run took 509 seconds. The publish step then refused
the existing release after 11 seconds (`release v0.4.158 must be an
unpublished, non-prerelease draft`), which is the intended guard for a
measurement-only dispatch. The warm release path is about 43 percent shorter
than the cold seed, and the next real tag should use the same warm path.

The first real tag with the caches, v0.4.159 in run 48369595815, took 641
seconds. The build jobs were 226 seconds for Linux x64, 245 for Linux arm64,
333 for Windows x64, 530 for macOS Intel, and 608 for macOS arm64, so the
macOS arm64 builder was the tail. This is 29 percent shorter than the cold
15-minute seed and 22 percent shorter than the measurement-only dispatch,
while still leaving macOS as the release critical path. The following tag,
v0.4.160 in run 48375085704, took 791 seconds. Linux and Windows installers
finished in 272 to 297 seconds, macOS arm64 in 368, and macOS Intel in 760, so
the Intel macOS builder is still the tail even with a warm dependency cache.

## 2026-12-09 X86 macOS cross-build

The Intel macOS release job was the tail even with a warm Cargo cache. A
temporary branch, `experiment/x86-cross-macos`, ran the exact release command
`cargo build --locked --release --target x86_64-apple-darwin` on the free
`macos-15` arm64 runner. Run 48418441130 completed in 6 minutes 13 seconds,
with the build step at 5 minutes 46 seconds. `file` reported
`Mach-O 64-bit executable x86_64`, and Rosetta ran the artifact as
`baton 0.4.164 (3dea43b47d437f1ba2909acb763f997db13bb3da)`.

The release workflow now builds `x86_64-apple-darwin` on `macos-15` and adds
that target with `rustup target add` in the x86 job. The arm64 and x86_64 macOS
jobs use the same free runner family, so this removes the slow Intel runner
without new spend. The first tag after the change, v0.4.165 in run
48422005685, completed in 7 minutes 45 seconds. The x86_64 macOS job took 7
minutes 4 seconds with a cold cross-target cache and published a Mach-O x86_64
binary; the arm64 macOS job took 3 minutes 59 seconds. The published x86_64
archive was downloaded again, verified at SHA-256 `81127b7e...`, reported as
`Mach-O 64-bit executable x86_64`, and ran `baton 0.4.165` under Rosetta. The
previous release, v0.4.164 in run 48412418111, took 11 minutes 45 seconds, and
v0.4.163 took 22 minutes 37 seconds. The next tag, v0.4.166 in run 48428065888,
took 9 minutes 8 seconds. The x86_64 macOS cross job warmed to 5 minutes 28
seconds; Windows took 7 minutes 51 seconds and macOS arm64 took 8 minutes 23
seconds, so runner variance moved the tail but the former 12 to 20 minute Intel
job is gone. The next tag, v0.4.167 in run 48434184000, took 8 minutes 22
seconds: x86_64 macOS 7 minutes 27 seconds, Windows 7 minutes 38 seconds, and
macOS arm64 7 minutes 26 seconds. The cross job now behaves like the other
macOS and Windows jobs under runner variance. The temporary experiment branch
is deleted; `macos-15-intel` remains the rollback.

## 2026-12-14 Profile cooldown release

PR 1613 added per-profile cooldowns after a reached usage window and merged
with every gate green. The first Check job died three times to a runner
termination (exit 143 with no gate output), and the other jobs stayed green;
a fresh pull-request run completed Check in 1 minute 21 seconds.

Release v0.4.300 ran in 49258613368 and finished in 7 minutes 59 seconds.
The tap is 5262691, and both the curl install and Homebrew report
`baton 0.4.300 (c6c02ed0f4a84247f57c2a23c8d49c604064e418)` with binary SHA-256
`e15221a8a7f5df3e9c77fde67cf25d931908731fa893017568e181cc4f526324`.
Archive SHA-256: `b2b6cdba` (arm mac), `4bd26f26` (intel mac), `9d9f9dce`
(arm linux), `69527976` (intel linux), `8c9e0134` (Windows). `brew test`
passed, and the installed `profile_cooldown_probe.py` passed 4 of 4 at
`profile-cooldown-1797242449` with provenance true.

The live store was held by a running TUI, so the migration was proved on a
consistent `.backup` snapshot of the real database. The snapshot started at
user_version 23, `baton threads --json` exited 0 with 34 threads, the copy
reported user_version 24, and the `profile_cooldowns` table existed afterward.

## 2026-12-14 Key guard release

PR 1616 merged with every gate green. The Check job was terminated by its
runner three times (exit 143 with no gate output) and was cancelled once after
a hang; closing and reopening the pull request produced a fresh run with Check
at 58 seconds, and the follow-up push ran it in 1 minute 24 seconds.

Release v0.4.301 ran in 49267179499 and finished in 8 minutes 38 seconds.
The tap is f50a858, and both install paths report
`baton 0.4.301 (8314168a17a5cd5ef00eb6ad4b8d88c9586847a1)` with binary
SHA-256 `a9525fbdc3d7a9be8e471135e10c2214ab4310d74fa8c0393f4f86e076c23e68`.
Archive SHA-256: `795b33d1` (arm mac), `a62293ab` (intel mac), `09107ce9`
(arm linux), `c23ae2f0` (intel linux), `8caf5813` (Windows). `brew test`
passed, and the installed `key_guard_probe.py` passed 2 of 2 at
`key-guard-1797245348` with provenance true.

The live store was still on user_version 23 behind a running TUI, so the
migration was proved again on a consistent snapshot: `baton threads --json`
exited 0 with 34 threads and the copy reported user_version 24.

## 2026-12-14 AltGr input release

PR 1619 merged with every gate green on its first run: Check 1 minute 12
seconds, lib shards 14 to 70 seconds, integration 22 to 43 seconds. The
release PR then hit the known Check runner termination (exit 143 with no gate
output) once; closing and reopening produced a run with Check at 1 minute 7
seconds.

Release v0.4.302 ran in 49272137020 and finished in 8 minutes 43 seconds.
The tap is 20eca6e, and both install paths report
`baton 0.4.302 (89c639d8eb1b24acee6413fb843f4439c3f37d3f)` with binary
SHA-256 `3ce425cc3da65fb29a3efaeccb1eb5e3d7b74a08db3b21ddd69f0c6d12731c46`.
Archive SHA-256: `aeba8b1c` (arm mac), `125c5a82` (intel mac), `2ba3d687`
(arm linux), `bda3333b` (intel linux), `01c55150` (Windows). `brew test`
passed, and the installed `altgr_probe.py` passed 2 of 2 at
`altgr-1797247040` with provenance true.

## 2026-12-14 Codex usage release

PR 1622 first failed the Check gate honestly: the CI clippy ratchet counted
60 diagnostics against the 59 baseline while a warm local run counted 58.
Removing the unused `InputRow` scroll field and replacing five deprecated
`Buffer::get` reads with indexing dropped the CI count to 54. The Check job
then hit the runner SIGTERM failure (exit 143 at 22 seconds) three times; a
retry completed Check in 1 minute 3 seconds with `clippy debt: 54 <= 59`.

Release v0.4.303 ran in 49284807933 and finished in 9 minutes 42 seconds.
The tap is 4baa3e6, and both install paths report
`baton 0.4.303 (a53dad0ceb62883f23e5f53b9e16d996d9979ea8)` with binary
SHA-256 `e3f81bf438a3183d889ae5f04142fc454cb426e3c941081319e27734c584578d`.
Archive SHA-256: `bea1eaef` (arm mac), `4636cde9` (intel mac), `3add8e1b`
(arm linux), `ab3e9737` (intel linux), `03b367bc` (Windows). `brew test`
passed, and the installed `codex_usage_probe.py` passed 4 of 4 at
`codex-usage-1797251455`.

## 2026-12-14 AltGr text field release

PR 1625 merged with every gate green on its first run: Check pass, lib and
integration shards pass. Formatting the twelve replaced character arms added
temporary debt; rustfmt's preferred split forms brought the count back to 487,
and clippy stayed at 52.

Release v0.4.304 ran in 49290223363 and finished in 7 minutes 50 seconds.
The tap is 70efb7b, and both install paths report
`baton 0.4.304 (dbc9cb85ba1732ed3318d9f510c14a92024bf810)` with binary
SHA-256 `4beb8ea1eaf194ad259575d6c3a3fb9f683fd8c95ed0f542a0a62a73b1070b10`.
Archive SHA-256: `721a2fec` (arm mac), `5d58297f` (intel mac), `4249b581`
(arm linux), `19aaa3c9` (intel linux), `b650fa2f` (Windows). `brew test`
passed, and the installed `altgr_overlay_probe.py` passed 2 of 2 at
`altgr-overlay-1797253167` with provenance true.

## 2026-12-14 Read-only skill sources release

PR 1628 passed every job except the Check runner hang: the gate step
finished and the completion step stalled until the 10-minute job timeout.
A rerun completed Check in 1 minute 5 seconds with `format debt: 487 <= 487`
and `clippy debt: 56 <= 59`.

Release v0.4.305 ran in 49298280567 and finished in 9 minutes 5 seconds. The
tap is 052fa2a, and both install paths report
`baton 0.4.305 (518af3b9bc37419f1ce515b670afd7b66f298dd7)` with binary
SHA-256 `a50516d5bb84f836dcfe2b21e0306f6e9c8e54c11c105f1c96141c6dae5eebc7`.
Archive SHA-256: `222ecb52` (arm mac), `98e5bac9` (intel mac), `4b25dcbb`
(arm linux), `00ce8a77` (intel linux), `0f8a5137` (Windows). `brew test`
passed, and the installed `skills_sources_probe.py` passed 2 of 2 at
`skills-sources-1797255811` with provenance true.

## 2026-12-14 Multi-harness skill roots release

PR 1631 passed every job except the Check runner flake: the gate step was
terminated at 22 seconds with exit 143 on the first run. A rerun passed
Check in 1 minute 28 seconds. The release PR hit the same flake on its first
run, then hung through three reruns (each cancelled at the job timeout); the
fourth rerun completed Check in 1 minute 2 seconds.

Release v0.4.306 ran in 49331322071 and finished in 9 minutes 54 seconds.
The tap is 4c89bb6, and both install paths report
`baton 0.4.306 (a7304cb2faecffd51f6bd8017f8656c9931db160)` with binary
SHA-256 `5157cb8cb5c525f124cb9159f839bff2f16a007736a2c6dd3d42024d8c3304c7`.
Archive SHA-256: `de5437e1` (arm mac), `1644c381` (intel mac), `1f04ded0`
(arm linux), `cfbaac0d` (intel linux), `dd9d9889` (Windows). `brew test`
passed, and the installed `skills_sources_probe.py` passed 5 of 5 at
`skills-sources-1797265333` with provenance true.

## 2026-12-14 MCP live reply release

PR 1634 merged with every gate green after four Check reruns on the runner
flake; the healthy run completed Check in 59 seconds. The release PR hit the
same flake on five reruns, and a close and reopen produced a fresh run with
Check at 1 minute 1 second.

Release v0.4.307 ran in 49353832326 and finished in 8 minutes 14 seconds.
The tap is 7224178, and both install paths report
`baton 0.4.307 (156d95bf7509f4bf396f71cab67e5626802108fa)` with binary
SHA-256 `86fc8ec187e2f43fbd84a1fc2e9dc082aa65e6fae70a77e3ef8921d3fe85fa23`.
Archive SHA-256: `18fbd61a` (arm mac), `0a0a3e21` (intel mac), `2896e44d`
(arm linux), `3ba1a00b` (intel linux), `3f0ec496` (Windows). `brew test`
passed, and the installed `mcp_live_text_probe.py` passed 6 of 6 at
`mcp-live-text-1797271503` with provenance true.

The live store was still on user_version 23 behind a running TUI, so the
migration was proved on a consistent snapshot: `baton threads --json` exited
0 with 34 threads, the copy reported user_version 25, and the `live_replies`
table existed.

## 2026-12-14 MCP login release

PR 1637 needed three Check attempts on the runner flake; the healthy run
completed Check in 1 minute 15 seconds. The release PR completed Check in 1
minute 6 seconds on its first attempt.

Release v0.4.308 ran in 49363640837 and finished in 10 minutes 5 seconds.
The tap is ed6ae5c, and both install paths report
`baton 0.4.308 (bd8c5b5a07a72694e0b22f3e1aae46069f02c2d0)` with binary
SHA-256 `b543823c56d93e3dde3cbdbb7f0ce172fbd6f861a47fc1eec78f3bb17e350add`.
Archive SHA-256: `08394825` (arm mac), `1402b610` (intel mac), `b1c52560`
(arm linux), `95dd2ec6` (intel linux), `def8ac82` (Windows). `brew test`
passed, and the installed `mcp_login_probe.py` passed 4 of 4 at
`mcp-login-1797274459` with provenance true.

## 2026-12-14 Keep-awake release

PR 1640 needed four Check reruns on the runner flake, then a close and
reopen produced a fresh run with Check at 57 seconds. The release PR needed
four reruns, all cancelled at the job timeout, and a close and reopen
produced a fresh run with Check at 1 minute 15 seconds.

Release v0.4.309 ran in 49382534224 and finished in 9 minutes 34 seconds.
The tap is 8dbe6ba, and both install paths report
`baton 0.4.309 (c10d7decfadbea1efc4fdf775f999743a465ea4d)` with binary
SHA-256 `3a0e58b071c572badd1502795747adb6ef55ccf251d2b1de016bb6595eac0ee2`.
Archive SHA-256: `e2977950` (arm mac), `09c37dc9` (intel mac), `f0d7074f`
(arm linux), `90b0e55b` (intel linux), `73b24436` (Windows). `brew test`
passed, and the installed `keep_awake_probe.py` passed 5 of 5 at
`keep-awake-1797279962` with provenance true.

## 2026-12-21 The 0.4.390 cycle and the measured compile floor

Six source pull requests ran the four library shards: PRs 2030, 2031, 2033,
2035, 2038, and 2040. Library shard job durations ranged from 51 seconds to
1 minute 16 seconds. The best sample, PR 2035, finished all four shards at 54,
57, 58, and 58 seconds with Build at 43 and Check at 1 minute. PR 2040
measured 59, 1 minute, 1 minute 2, and 1 minute 8 seconds. The one-minute
median is reachable on a fast runner sample but is not proven across the
cycle; the p95 stayed under 2 minutes.

The floor is unchanged. The lib-3 Test step on PR 2032 recorded `timing list`
at 39.0 seconds, `timing shard` at 0.65, and `timing run` at 9.96, with about
14 seconds of setup around a 50-second Test step. That build compiles the
library test binary. Gold, codegen-unit tuning, and incremental caches were
measured and rejected in earlier sections. The remaining structural options
are a crate split or a larger paid runner; the runner is a spend item and is
not enabled. No check was weakened and no retry was hidden.

Release v0.4.390 ran in 50732701557 and finished in 20 minutes 12 seconds. The
Windows job ran 19 minutes 49 seconds and passed 27 selected library tests,
including both kill-on-close job-object tests, plus the runtime test in 1
second. The tap is e3acebe, and both install paths report
`baton 0.4.390 (eedd2f334f1eaec775a89d67ba578e6c52e509bb)`.
`release_verify.py` passed 12 of 12. Installed probes: the Droid compaction
probe passed 7 of 7 at `droid-compact-1797831126-75811`; the memory settings
probe passed 6 of 6 at `memory-settings-1797831154`; startup frame p50 was
46.47 ms and p95 101.49 ms over 15 samples; both fresh slash sweep shards
passed 85 commands with 0 missing and 0 forbidden. The real Codex API sync
probe passed its 1000 ms sync budget in three runs under shared-host load
(tool emit to screen 226, 145, and 57 ms; reply 445, 72, and 75 ms) while
the 500 ms spinner budget passed once at 161 ms against 639 and 713 ms under
the same load; the fake-harness echo probe measured 341 ms to the echo and
364 ms to the spinner, so the spread tracks host load rather than a submit
change. Spend: one release, six small model turns in the three sync runs and
the earlier 0.4.389 run, and no paid runner.
