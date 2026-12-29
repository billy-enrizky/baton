# Transcript file links

## Sub-features
- `/links [query]` opens a picker of the file references a transcript already printed. The rows show `path[:line[:column]]` and the source line context, newest reference first, repeats collapsed, up to 50 rows; the heading shows `links | enter open | N/M | esc close`.
- The scan reads `path:line[:column]`, `path#Lline`, `path(line[, column])`, `path @ line N`, and quoted `"path", line N[, column N]` / `"path", line N, column N` shapes.
- R source references link their printed line: `sales.R#72`, `R/sales.R#72` (also inside an `Error in f() (from R/sales.R#72)` frame). A letter, digit, `_`, or `#` directly after the number (`sales.R#4abc`, `sales.R#4#L2`, `sales.R#4é`) is not a line reference and stays unlinked.
- Erlang stack traces link the frame line: `in function a:foo/1 (src/a.erl, line 12)` and raw tuples `{a,foo,1,[{file,"src/a.hrl"},{line,9}]}`. Prose like `(notes.txt, line 3)` stays unlinked, and the tuple path is not duplicated as a line-less link.
- An unquoted path whose first folder contains a space is grown left from its second word: `My Docs/a.txt:1:hello`, `rg: My Docs/a.txt:12:needle`, `modified:   My Docs/a.txt:2`, and `ok  My Docs/a.txt:8` all link the whole path. Growth stops at a sibling file (`src/a.ts src/b.ts:2`), a flag (`--flag src/b.ts:4`), a word with a path separator, a file name, or a path name longer than 255 bytes.
- `ls` shell-quoted names link: `"it's.md"`, `'a!b.md'`, `'a&b.md'`, and the GNU ls escaped apostrophe shape `'it'\''s & co.md'`. A quoted glob (`"src/**/*.ts"`), markup (`"</div>"`), a URL, or a bare word is not a link. A name continued by a `$'...'` chunk is not shortened.
- `git diff` and `git show` binary lines link the unprefixed repo paths of `Binary files a/old and b/new differ`, including a `/dev/null` side.
- Curly-quoted paths link: “src/my dir/a.txt” and ‘src/my dir/b.txt’, a straight-quoted path inside curly prose (“Can't open 'src/my dir/c.txt'”), and a curly single-quoted path inside curly double quotes (“Can’t open ‘src/my dir/d.txt’”). A closing ’ followed by a letter stays an apostrophe.
- A route folder links with a colon, column, hash, or parenthesized line: `app/(shop)/[id]/page.tsx:12`, `app/(shop)/[id]/page.tsx:3:1`, and `[tsl] ERROR in app/(shop)/[id]/page.tsx(10,5)` resolve the whole path. SvelteKit `[[lang=lang]]/[id=int]` and TanStack `{-$locale}` folders link too, and Next.js intercepting route folders keep their `(.)`, `(..)`, and `(...)` prefix (`app/@modal/(.)photo/[id]/page.tsx:3:5`). Wrapper punctuation (`(src/a.rs:3)`), an assignment (`KEY=src/a.rs:5`), and a bracket before a path (`[src/a.rs:4]`) do not join the path.
- A remote target (`scp`, `rsync`, `ssh` `user@host:path`, an `IPv6` bracketed host, a quoted remote path, or `host:"/tmp/a b"`) is not a link, while a local path beside it still is. An email sentence (`"bob@x.com: see src/a.rs:4"`), a local `@` file name (`system/foo@bar.service:ExecStart=src/a.rs:5`), and a local package scheme (`pkg@workspace:src/a.rs:12`) keep their local link.
- A candidate must resolve to an existing regular file under the thread cwd. The picker is the terminal form of a clickable link, and Enter opens the selected file at its line in the configured `VISUAL`/`EDITOR`.
- The empty state names the picker and says a path:line a turn printed appears here.

## How to get to it (user POV)
Have a turn print a file reference (for example `My Docs/a.txt:1:hello`), then type `/links` in the TUI. Type `/links <query>` to filter, Up/Down to select, Enter to open the file at its line, Esc to close.

```sh
baton
> ask the agent to run rg or git diff
/links
/links src
```

## Driving it with the verification harness
```sh
uv run --no-project python .agents/skills/verify-baton/scripts/links_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
```

The probe runs a fake Codex app server on an isolated `BATON_HOME` (default provider `codex`) whose turn prints fifteen references: the spaced folder, the GNU ls escaped name, a remote `scp` target, the git binary line, the email sentence, four curly-quote shapes (double, single, straight inside curly prose, and curly single inside curly double quotes), a route-folder path with a parenthesized line and column and with a colon line, an R traceback and sourced error with glued-letter decoys, and Erlang stack-frame and tuple lines with a prose decoy. It opens `/links`, requires the fifteen rows, the R and Erlang lines, no glued-letter or prose-row, and no remote row, scrolls with `j` to the hidden fifteenth row, filters with `/links src` (seven matches), opens `/links my docs` and presses Enter after the one second view-transition guard, then requires the `opened My Docs/a.txt:2` notice and a stub `vim` receiving `+2` and the resolved spaced path. It spends no model tokens.

The focused parser checks:
```sh
cargo test --locked --lib file_links::tests
```

`slash_sweep.py --only /links --fresh` keeps the empty-state picker on the whole slash surface.

## Gotchas
- The open Enter is ignored inside the one second view-transition guard after the picker opens, with `enter ignored while the view changes; release it and press again`. A probe that confirms a row must wait past that window.
- The screen also shows the transcript above the picker, so a probe must scope row checks to the picker box or the raw printed text will match.
- The picker shows ten rows at a time; press Down or `j` to reach the rest. The probe scrolls to row 15 before Esc.
- `/links` scans stored messages as well as live tool rows; a long thread keeps its older pages searchable.
- A path with a space inside the second folder is not grown: growth only reaches the words before the file name, and every candidate costs one host file check.
