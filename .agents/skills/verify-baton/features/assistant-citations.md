# Assistant citations

## Sub-features
- F7 opens keyboard transcript selection; `q` quotes the selected lines when they sit inside one assistant reply. The selection can be one cursor line or an anchored range (`v` then move). A selection that crosses replies, starts on a user message, or contains no text is refused with a notice instead of inserting anything.
- `q` inserts a serialized citation link into the composer and opens the comment overlay. Enter saves the quote (an empty comment is dropped) and closes the overlay; Esc closes the overlay and keeps the uncommented quote. The notice reads `quote and comment inserted into the composer` or `quote inserted without a comment`.
- The serialized link is an Assistant quote Markdown link on `t3-citation://v1/<environment>/<thread>/<message>` with `text`, `start`, `end`, `prefix`, `suffix`, and optional `comment` query values; it keeps the quote text, the message id, normalized UTF-16 offsets, up to 32 units of prefix and suffix context, and the comment. The composer paints one serialized link as a single token.
- On submit, steer, and drain of a queued follow-up, each distinct link becomes `[assistant-quote-N]` inline and the prompt gains one trailing `<assistant_citations>` block: a description line plus pretty JSON entries with `id` and `citation` (`version`, `environmentId`, `threadId`, `messageId`, `text`, `comment?`, `start`, `end`, `prefix`, `suffix`). `<`, `>`, and `&` are escaped as `\u003c`, `\u003e`, and `\u0026`, and the provider never receives `t3-citation://`.
- Stored messages, `UserEcho`, queued work, and rejected steers keep the raw serialized link. A queued turn and a rejected steer that gets queued expand from the saved raw link when they actually send.
- Quoted assistant text never dispatches a skill, including a `$skill` inside the quote, and no longer blocks a steer. A `$skill` in a citation comment or in the user's prose still dispatches. A comment mention becomes `/skill <prose and citation JSON block intact>`, and a prose mention becomes `/skill <prose> [assistant-quote-N] ... <assistant_citations> ...`.
- The transcript and `/export` render a user citation as an `❝ Assistant quote` block: a colored quote bar, an italic quote, and an accent `↳ Comment:` line for the comment, with the raw link omitted. Queue previews, the `/queue` picker preview, `derive_title`, and the handoff prompt use readable plain text.
- The formal machine `local_docs/verification/assistant-citation-state-machine` proves raw versus expanded prompts, escaping, skill dispatch isolation, quote refusal, comment editing, Enter and Escape, and readable rendering, and catches nine mutants.

## How to get to it (user POV)
Run one turn, press F7, move to the assistant reply with Up, Down, PageUp, PageDown, Home, or End, optionally press `v` and move to anchor a range, then press `q`. Type an optional comment and press Enter, or press Esc to keep the plain quote. Complete the composer message and send it. The provider receives `[assistant-quote-1]` plus the `<assistant_citations>` block, while the transcript renders the quote and comment as a colored blockquote and the stored row keeps the serialized link.

## Driving it with the PTY harness
```sh
uv run python .agents/skills/verify-baton/scripts/assistant_citation_probe.py --binary target/debug/baton
```

The probe drives two isolated real TUIs (a fake Claude harness and a configured ACP agent that has no steer handle) and checks 17 assertions:

- Claude scenario: F7, `v`, Up, `q`, comment, Enter inserts the quote; the first prompt carries `[assistant-quote-1]` and one `<assistant_citations>` block with `\u003c`, `\u003e`, and `\u0026` and no raw link; the quoted `$demo` never dispatches; the stored user row keeps the raw link; the transcript shows `Assistant quote` (with the comment) and no `t3-citation://`.
- Claude scenario: a `$demo` in the citation comment starts `/demo `, keeps the citation block intact, and drops the raw link; a `$demo` in the prose also starts `/demo `, keeps one citation entry, and drops the raw link.
- ACP scenario: a quote submitted with `hold the turn` to an agent with no steer handle is rejected and queued with the notice, the queued follow-up re-expands from the raw link, the provider prompt drops the raw link, and the stored message stays raw.

## Gotchas
- `q` only quotes lines inside one assistant reply; a range that crosses two replies is refused, because a citation points at one message id.
- The offsets are UTF-16 units over whitespace-normalized text, and prefix and suffix are context for re-anchoring; the stored quote text is the exact selected text.
- The `<assistant_citations>` JSON escapes `<`, `>`, and `&` so a quote containing tags or ampersands cannot close the block early. The transcript's readable form is computed from the parsed link, never by rewriting the stored text.
- The citation comment editor caps the comment at 8,000 UTF-16 units (`ASSISTANT_CITATION_MAX_COMMENT_LENGTH`), matching the text cap.
- Code fence headers, table borders, list markers, blockquote bars, and code gutters are excluded from a quoted selection; soft-wrapped paragraph rows join back into one paragraph, code rows join directly, and table cell padding collapses to one space so a quoted row reads `Name │ Value`.
