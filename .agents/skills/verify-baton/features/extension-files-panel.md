# Extension Files panel auto-list and viewer

## Sub-features

- `extension/src/workspace/fileTree.ts` builds a folder-first tree (`buildFileTree`) from the host file list, collects every folder path (`directoryPaths`), and filters loaded paths with case-insensitive AND tokens (`filterFilePaths`). Collapsing a folder hides its descendants; an active filter expands every folder.
- `extension/src/workspace/fileView.ts` maps a path to a file-kind icon (`fileIconKind`), a highlight.js language (`languageForPath`), and line-numbered highlighted HTML (`buildFileViewHtml`, syntax highlighting capped at 60,000 characters and spans reopened per line). `escapeHtml` and `splitHighlightedLines` are unit-tested apart from the DOM.
- `extension/src/workspace/markdown.ts` registers the additional highlight.js languages used by the viewer (C, C++, C#, CSS, Dockerfile, Go, Java, Kotlin, Lua, Makefile, Markdown, PHP, Ruby, shell, SQL, Swift, XML) and exports `highlightCode(text, language)`.
- `extension/src/workspace/FileViewer.tsx` renders the preview: a back button (`data-action="file-preview-close"`), the path, the line count, a Markdown source/preview toggle (`data-action="file-markdown-toggle"`), Wrap (`data-action="file-wrap-toggle"`), copy (`data-action="file-copy"`), reload (`data-action="file-reload"`), a truncation notice when the host cut the file at 256 KiB, the line-numbered source (`data-file-lines`) or sanitized Markdown (`data-file-markdown`), and `data-file-preview` on the root.
- `extension/src/workspace/App.tsx` replaces the old search-only form. `fileScopeArgs()` returns `{ thread }` for the open thread or `{ cwd }` for the chosen project before the first turn. `loadFiles(force)` fills `fileListing` and `filesLoadedKey`; `searchFiles()` asks the host for the whole project (`FILE_LIST_LIMIT = 2000`); `openFile(path)` loads the preview under its own `fileOpenSeq` epoch, so it runs while a listing, search, or grep request is still in flight and supersedes an earlier open; `closeFilePreview()` bumps only `fileOpenSeq`; `searchGrep()` keeps content search behind the `Search contents` disclosure. An effect auto-loads the listing whenever the Files surface or Files right-panel tab opens, keyed by thread or cwd, and a project change resets the listing, filter, collapsed folders, preview, and grep results.
- The Files panel header has Collapse all / Expand all folders (`data-action="toggle-folders"`) and Refresh (`data-action="refresh-files"`). The filter bar (`input[name="fileQuery"]`, `data-action="file-search"`) narrows the loaded tree as you type and Search queries the host; `p[data-files-summary]` shows the count and any truncation. Folder rows use `data-action="file-toggle"` and file rows use `data-action="file-open"` with a file-kind icon and `aria-current` for the open file.
- `src/serve.rs` adds `project_root_or_cwd`, which keeps the `thread` path through `project_root` and otherwise resolves `args.cwd` (or the current directory), requires a directory (`wrong_project`), and checks the grant `project_allowlist` (`not_permitted`). `files_request`, `grep_request`, and `file_read_request` use it, and the `files` limit clamp is raised from 500 to 5000. Existing thread-scoped callers are unchanged.

## How to get to it (user POV)

Open a project and a thread, then open Files from the rail, the right-panel Files tab, `Ctrl/Cmd+Shift+E`, or the command palette. The panel lists every file in the project at once, grouped into collapsible folders with file icons and a count. Type in Filter files to narrow the tree, press Search to query the whole project, and click a file to open the viewer: line numbers, syntax colors, Wrap, Copy, Reload, a Markdown preview for `.md`/`.mdx` files, and Back to return to the tree. `Search contents` stays collapsed until opened.

## Driving it in real Chrome

```sh
cd extension
bun run check
bun run build && bun run pack
BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
BATON_HEADFUL=1 BATON_BIN=../target/debug/baton bun run tests/e2e/extension.e2e.ts
```

The packed e2e opens Files and asserts `demo.txt` is listed before any query, the summary carries a count, the filter narrows the tree, Search returns the host match, clicking the file shows line numbers 1 and 2 and `probe line 001`, Wrap adds `.file-viewer__lines--wrap`, Back detaches the preview, and Content search returns `demo.txt:2` for `probe line 002`. `BATON_E2E_FILES_SCREENSHOT` captures the open viewer. Rust proof: `cargo test --locked --lib files_search_and_read` (`serve::tests::files_search_and_read_accept_a_cwd_without_a_thread` and the existing thread-scoped test).

## Gotchas

- The listing is capped by `FILE_LIST_LIMIT = 2000` and the host clamps `limit` to 5000; `fileListing.truncated` tells the summary to ask for Search instead of claiming the tree is complete.
- `filesLoadedKey` keys the cache by `thread:<id>` or `cwd:<path>`; switching project or thread resets the listing and clears the preview, and `filesLoadSeq` drops stale listing responses. Listing/search/grep share `filesAction` for their busy controls; `openFile` tracks its own `fileOpening` and `fileOpenSeq` so a row click is never dropped while search or refresh is busy. Closing the preview invalidates only the open request, leaving an in-flight search to finish.
- The host validates `cwd` against the grant allowlist, so a project outside a scoped grant shows the host `not_permitted` message in the panel error state with Retry instead of an empty tree.
- `FileViewer` has no markdown or highlight work above the 60,000 character cap for source highlighting; the Markdown preview still renders the full text that the host returned (256 KiB max).
- The viewer never edits files. Reload re-reads through `file-read`; Copy uses the clipboard API and silently does nothing when it is unavailable.
- UI copy avoids em dashes. Buttons are icon-only only when they carry an `aria-label` and `title`.
