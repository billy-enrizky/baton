# Session search ranking

## Sub-features
- `baton search <query> [--json]` returns title and message hits from the store; `/find` and the MCP search tools share `BatonStore::search_messages`.
- Every title hit ranks above every message-only hit.
- Equally close title hits rank by the thread's last update, newest first, including a title-only thread with no messages.
- Message-only hits keep message-id order even when an older thread is renamed, which touches its `updated_at`.
- Search folds case, Latin accents and lookalikes (`Ł`, `Đ`, `ß`, `Ø`, `Æ`, `Œ`, `Þ`, `ı`, and related forms), the Greek final sigma, NFKC Thai and Lao SARA AM, and keeps Sinhala al-lakuna+ZWJ conjuncts intact. Lowercase and NFKC repeat until stable so compatibility characters that surface uppercase (such as `ℤ`) fold to `z`, and decomposed bases go through the Latin mappings so `ǣ` folds to `ae`.
- `baton search`, `/find`, and the MCP search tools share the same folding (`src/search.rs`): the store uses the deterministic `baton_search_contains` SQLite function with an ASCII `instr(lower(...))` fast path, the TUI uses `matching_line` and `context_window`, and MCP calls `BatonStore::search_messages`.
- `/find` snippets stay on grapheme and merged cluster boundaries, so a multibyte line never panics and a Thai or Lao SARA AM or Sinhala conjunct is never split; when compatibility normalization composes across grapheme boundaries (such as `ㄱ` followed by `ㅏ` becoming `가`), the match is widened to the folded span and mapped back to the whole original graphemes.

## How to get to it (user POV)
Run `baton search <query>` in a project with several threads whose titles and messages both match, or call the MCP search tool. A thread whose title matches your query and was updated most recently is the first row; a thread that matches only in message text stays in message-id order after the title hits.

## Driving it with the PTY/CLI harness
```sh
cargo test --locked --test core store_search
cargo test --locked --lib search::tests
cargo test --locked --lib find_
uv run python .agents/skills/verify-baton/scripts/search_ranking_probe.py \
  --binary target/debug/baton --evidence-dir local_docs/verification/evidence
uv run python .agents/skills/verify-baton/scripts/search_fold_probe.py \
  --binary target/debug/baton --evidence-dir local_docs/verification/evidence
```

`search_fold_probe.py` seeds an isolated store and drives both surfaces: `baton search --json` for `cafe`, decomposed `résumé`, `ทำ` against decomposed Thai, `οδοσ`, `straße`, Sinhala `ක්‍ය`, `가` against `ㄱㅏ`, `ae` against `ǣ`, and `z` against `ℤ`, then the real TUI through a PTY for the same `/find` queries plus `needle`, closing the picker with Escape and exiting with `/quit`. It checks 36 assertions, including that snippet rows keep the matched characters and that the query that used to panic on a multibyte prefix now returns a row.

The probe creates five threads with `baton new`, sets distinct `updated_at` values and messages directly in the isolated SQLite store, runs `baton search login --json`, and checks five ordering assertions: all five matches returned, newest title match first, title-only thread ranks by last update, older title message after title-only, and message-only hits keep message-id order.

## Gotchas
- `baton search` sorts by the thread's `updated_at` only for title hits; message-only rows use `message_id`, so a rename does not reorder them.
- A CLI title hit returns every message in that thread, so `baton search cafe` shows all messages of a matching thread while `/find cafe` searches message text only.
- The probe writes `search-ranking-latest.path` under the evidence directory; a negative-control run on an older binary overwrites it, so rerun the positive probe on the built commit so the pointer and provenance match.
- The binary embeds its build commit; build after committing or the probe records `provenance_match: false`.
