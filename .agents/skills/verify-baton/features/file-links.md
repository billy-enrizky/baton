# Transcript file links

## Sub-features
- `/links [query]` opens a picker of the file references a transcript already printed. The rows show `path[:line[:column]]` and the source line context, newest reference first, repeats collapsed, up to 50 rows; the heading shows `links | enter open | N/M | esc close`.
- The scan reads `path:line[:column]`, `path#Lline`, `path(line[, column])`, `path @ line N`, and quoted `"path", line N[, column N]` / `"path", line N, column N` shapes.
- Line ranges open at their first position with an ASCII hyphen or an en dash (U+2013): both separators open `src/a.ts:12-20` at line 12, `src/a.ts:12:5-18:10` at line 12 column 5, and `#L12-L20` in text and in Markdown destinations at line 12; a Markdown colon range suffix or hash range opens the file at its first line, and a range that runs into name text (`src/a.ts:12:5-18:10text`, `src/a.ts:12-20.txt`, a `#L12-L20text` fragment) or `logs/app.log:2026-12-29` stops at the allowed suffix instead of swallowing name text. ISO-8601 timestamp filenames with fractional seconds and timezone offsets (`logs/2026-12-28T10:30:00.123-05:00`) stay whole.
- Bare extensionless filenames link when they are a whole token or the leaf of a relative path and the file exists: the added Podfile, Brewfile, Vagrantfile, Dangerfile, and CODEOWNERS names plus Makefile, Dockerfile, Justfile, Rakefile, Gemfile, Fastfile, Appfile, Pipfile, PKGBUILD, APKBUILD, Procfile, LICENSE, README, CHANGELOG, AUTHORS, NOTICE, and CONTRIBUTING, with an optional `:line[:column]` (`Podfile`, `Podfile:12`, `ios/Podfile:12:3`, `./Podfile:4`). Sentence punctuation is trimmed; unknown names (`Customfile`, `notPodfile`), a known name with no existing file (`Brewfile`), name-extended decoys (`Podfile.tmp`, `Podfile2`), URLs, remote targets (`deploy@host:ios/Podfile`), and tokens over 120 bytes stay unlinked.
- Prefix diagnostics open at the line printed before the path: `fatal: bad config line 4 in file .git/config` and `    ^ (from line 3 of requirements.txt)`. An explicit path position (`fatal: bad config line 4 in file src/a.rs(9):`) wins over the prefix line, and the quoted-name scan does not add a second line-less row for the same path.
- Node stack frames keep punctuation in folder names: `    at run (/repo/R&D/start.cjs:2:9)` links the absolute path at line 2 column 9. Simplified Chinese PowerShell diagnostics keep a column only beside `所在位置` (`D:\demo\check.ps1:3 字符: 5`), and a Git numstat row keeps a printed trailing space in a filename (`guide.md `).
- R source references link their printed line: `sales.R#72`, `R/sales.R#72` (also inside an `Error in f() (from R/sales.R#72)` frame). A letter, digit, `_`, or `#` directly after the number (`sales.R#4abc`, `sales.R#4#L2`, `sales.R#4é`) is not a line reference and stays unlinked.
- Erlang stack traces link the frame line: `in function a:foo/1 (src/a.erl, line 12)` and raw tuples `{a,foo,1,[{file,"src/a.hrl"},{line,9}]}`. Prose like `(notes.txt, line 3)` stays unlinked, and the tuple path is not duplicated as a line-less link.
- An unquoted path whose first folder contains a space is grown left from its second word: `My Docs/a.txt:1:hello`, `rg: My Docs/a.txt:12:needle`, `modified:   My Docs/a.txt:2`, and `ok  My Docs/a.txt:8` all link the whole path, and a spaced filename keeps a line range (`src/my file.ts:12-20`, `src/my file.ts:12:5-18:10`). Growth stops at a sibling file (`src/a.ts src/b.ts:2`), a flag (`--flag src/b.ts:4`), a file name, or a path name longer than 255 bytes.
- `ls` shell-quoted names link: `"it's.md"`, `'a!b.md'`, `'a&b.md'`, and the GNU ls escaped apostrophe shape `'it'\''s & co.md'`. A quoted glob (`"src/**/*.ts"`), markup (`"</div>"`), a URL, or a bare word is not a link. A name continued by a `$'...'` chunk is not shortened.
- `git diff` and `git show` binary lines link the unprefixed repo paths of `Binary files a/old and b/new differ`, including a `/dev/null` side.
- Plain Windows paths link from a drive root (`C:\src\a.cs`, `C:/src/a.cs`), a UNC root (`\\server\share\repo\a.cs`, `//server/share/repo/a.cs`, `\\wsl$\Ubuntu\...`), a verbatim root (`\\?\C:\...`, `\\?\UNC\srv\share\...`), a Windows relative root (`.\`, `..\`, `~\`), or a language folder (`C#\`, `C#/`, `F#/`). Compiler locations keep `:line`, `:line:column`, `#Lline`, and parenthesized `(12,25)`, `(12-14)`, `(12-14,5)`, `(12,5-9)`, and `(12,5,12,9)` shapes; route `(auth)`, `[id=int]`, and `{-$locale}` groups stay part of the path; a drive glued to a word (`psql:/a.sql`) and a candidate inside a URI scheme (`https://example.com/C:\repo\a.cs`, `file:///C:/repo/a.cs`) stay unlinked.
- Markdown link destinations (`[label]` followed by `(dest)`, and `![alt]` followed by `(dest)`) link the destination while blanking the whole link so labels and syntax cannot become separate candidates. They support `<angle destinations with spaces>`, quoted titles, balanced parentheses and escaped Windows route folders (`C:\repo\app\(auth)\page.tsx`), escaped and literal backslash readings (`src\.config\#file.md` tries `src.config` then the literal name), `?query` removal, `#Lline` / `#LlineCcol` / `#Lrange` fragments, and `:line[:column]` suffixes; URL destinations (`https:`, `mailto:`) stay unlinked, and an enclosing link masks an image label inside it.
- Git stat and rename lines link repo-root paths: `--stat` (` package.json               | 3 ++-`), tabbed and space-aligned `--numstat` (`12      3       packages/web/app.ts`), `create mode` / `delete mode` / `mode change`, `rename` / `copy` summary lines with `(NN%)`, literal ` => ` renames (both sides, or the destination for a summary), and brace renames (`src/{a => b}/app.ts` resolves `src/b/app.ts`, including nested braces and `=>` in the unchanged side). Untabbed `cksum`-style rows (`3915528286 1234 package.json`), shortened `.../` paths, and malformed brace renames are rejected, and `~/` normalizes to `./~/`.
- Git paths, including `Binary files a/... and b/... differ`, resolve from the nearest ancestor holding `.git` (a folder or a submodule/worktree file) and fall back to the thread working directory. The picker keeps the printed path as its label and opens the pre-resolved absolute file, so a repo-root path printed while the thread folder is a subfolder still opens.
- Curly-quoted paths link: “src/my dir/a.txt” and ‘src/my dir/b.txt’, a straight-quoted path inside curly prose (“Can't open 'src/my dir/c.txt'”), and a curly single-quoted path inside curly double quotes (“Can’t open ‘src/my dir/d.txt’”). A closing ’ followed by a letter stays an apostrophe.
- A route folder links with a colon, column, hash, or parenthesized line: `app/(shop)/[id]/page.tsx:12`, `app/(shop)/[id]/page.tsx:3:1`, and `[tsl] ERROR in app/(shop)/[id]/page.tsx(10,5)` resolve the whole path. SvelteKit `[[lang=lang]]/[id=int]` and TanStack `{-$locale}` folders link too, and Next.js intercepting route folders keep their `(.)`, `(..)`, and `(...)` prefix (`app/@modal/(.)photo/[id]/page.tsx:3:5`). Wrapper punctuation (`(src/a.rs:3)`), an assignment (`KEY=src/a.rs:5`), and a bracket before a path (`[src/a.rs:4]`) do not join the path.
- A remote target (`scp`, `rsync`, `ssh` `user@host:path`, an `IPv6` bracketed host, a quoted remote path, or `host:"/tmp/a b"`) is not a link, while a local path beside it still is. An email sentence (`"bob@x.com: see src/a.rs:4"`), a local `@` file name (`system/foo@bar.service:ExecStart=src/a.rs:5`), and a local package scheme (`pkg@workspace:src/a.rs:12`) keep their local link.
- A candidate must resolve to an existing regular file under the thread cwd or the repository root. The picker is the terminal form of a clickable link, and Enter opens the selected file at its line in the configured `VISUAL`/`EDITOR`.
- The empty state names the picker and says a path:line a turn printed appears here.

## Completion

- Typing `/links ` offers the thread's printed file paths with their source-line context, bounded to 40 rows; a typed prefix narrows the list before the bound applies, Tab fills `/links <path> `, and Enter opens the picker filtered to that path.
- The scan reads every stored message plus the live tool rows, so its result is cached with the thread it came from and refreshed after five seconds or when `/links` runs. Typing a filter therefore does not list the store on every keystroke.
- Proof: `links_completion_offers_transcript_paths_and_filters_by_prefix`, `links_completion_reuses_the_scan_until_the_links_command_refreshes_it`, and `.agents/skills/verify-baton/scripts/links_completion_probe.py`.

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

The probe runs a fake Codex app server on an isolated `BATON_HOME` (default provider `codex`) whose turn prints forty-two references, including en dash Markdown and colon ranges: the spaced folder, the GNU ls escaped name, a remote `scp` target, the git binary line, the email sentence, four curly-quote shapes (double, single, straight inside curly prose, and curly single inside curly double quotes), a route-folder path with a parenthesized line and column and with a colon line, an R traceback and sourced error with glued-letter decoys, Erlang stack-frame and tuple lines with a prose decoy, Git `--stat`, space-aligned `--numstat`, `create mode`, brace-rename, and `rename` summary lines, a `cksum` decoy, Markdown `docs/notes.md:7`, angle `<Space Dir/notes.md:4>`, and route destinations, spaced-filename line ranges, a pip requirement prefix, a Git config prefix, a Node stack frame under `R&D`, a fractional timestamp filename, and bare extensionless filenames (`Podfile`, `Podfile:12`, `Brewfile`, `Vagrantfile`, `Dangerfile`, `CODEOWNERS`, `ios/Podfile`) with unknown-name decoys (`Customfile`, `notPodfile`, `Fastfile`). It opens `/links`, requires the forty-two rows (`1/42`), scrolls in five-row steps to the bottom (`42/42`) to check the older rows, filters with `/links src` (twelve matches, scrolled to `src/a.rs:4` at `12/12`), opens `/links my docs` and presses Enter after the one second view-transition guard, then requires the `opened My Docs/a.txt:2` notice and a stub `vim` receiving `+2` and the resolved spaced path. It spends no model tokens.

The focused parser checks:
```sh
cargo test --locked --lib file_links::tests
```

`slash_sweep.py --only /links --fresh` keeps the empty-state picker on the whole slash surface.

## Gotchas
- The open Enter is ignored inside the one second view-transition guard after the picker opens, with `enter ignored while the view changes; release it and press again`. A probe that confirms a row must wait past that window.
- The screen also shows the transcript above the picker, so a probe must scope row checks to the picker box or the raw printed text will match.
- The picker shows ten rows at a time; press Down or `j` to reach the rest. The probe steps five rows at a time so the middle rows are captured before scrolling to row 36 and Esc.
- `/links` scans stored messages as well as live tool rows; a long thread keeps its older pages searchable.
- A path with a space inside the second folder is not grown: growth only reaches the words before the file name, and every candidate costs one host file check.
