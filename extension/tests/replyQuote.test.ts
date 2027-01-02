import { describe, expect, test } from "bun:test";
import {
  beginReplyClaim,
  forgetReplyClaim,
  INITIAL_REPLY_CLAIMS,
  releaseReplyClaim,
  REPLY_EXCERPT_MAX,
  REPLY_OWN_HEAD,
  replyChipLabel,
  replyExcerpt,
  replyFirstLine,
  replyHasMoreLines,
  replyQuoteOf,
  replyStripLabel,
  withReplyQuote,
} from "../src/workspace/replyQuote";

describe("reply excerpt", () => {
  const cases: [string, string, string][] = [
    [
      "CRLF code followed by a prose heading",
      "```env\r\n# DEBUG=true\r\n```\r\n## Next",
      "# DEBUG=true\nNext",
    ],
    [
      "a list item whose unclosed fence ends with the item",
      "- Config\n  ```env\n  # DEBUG=true\n\n## After\n- item",
      "Config\n  # DEBUG=true\n\nAfter\nitem",
    ],
    [
      "a traceback underline that is not a fence",
      "Traceback:\n    run()\n    ~~~^^\n## Tried\n- reinstall",
      "Traceback:\n    run()\n    ~~~^^\nTried\nreinstall",
    ],
    ["an indented first code line", "\n```py\n\n    return 1\n```\n", "    return 1"],
    ["an indented first prose line", "\n    Hello\n  there", "Hello\n  there"],
  ];

  for (const [name, source, excerpt] of cases) {
    test(`keeps code as written and cleans prose with ${name}`, () => {
      expect(replyExcerpt(source)).toBe(excerpt);
    });
  }

  test("caps a long excerpt within its character budget", () => {
    const excerpt = replyExcerpt("x".repeat(REPLY_EXCERPT_MAX + 40));
    expect(Array.from(excerpt).length).toBe(REPLY_EXCERPT_MAX);
    expect(excerpt.endsWith("…")).toBe(true);
  });

  test("reads a reply's own words, dropping the earlier quote", () => {
    const sent = withReplyQuote(
      "## Follow up\n- second point",
      { author: "user", excerpt: "Original words" },
      "Claude",
    );
    expect(replyExcerpt(sent)).toBe("Follow up\nsecond point");
  });
});

describe("reply quote format", () => {
  test("reads quoted code back unchanged, with its indentation and leading > lines", () => {
    const excerpt = replyExcerpt("```diff\n    > old\n\n> new\n>\n>> nested\n```");
    expect(excerpt).toBe("    > old\n\n> new\n>\n>> nested");
    const sent = withReplyQuote(
      "Why?",
      { author: "user", excerpt, label: null },
      "Claude",
    );
    expect(replyQuoteOf(sent)).toMatchObject({ excerpt, rest: "Why?" });
  });

  test("writes the owner heading for a user quote and the agent name for an agent quote", () => {
    const own = withReplyQuote(
      "Why blue?",
      { author: "user", excerpt: "Old message", label: null },
      "Codex",
    );
    expect(own).toBe(`${REPLY_OWN_HEAD}\n> Old message\n\nWhy blue?`);
    expect(replyQuoteOf(own)).toEqual({
      author: "user",
      label: null,
      excerpt: "Old message",
      rest: "Why blue?",
    });

    const agent = withReplyQuote(
      "Why blue?",
      { author: "agent", excerpt: "Updated the cards.", label: "Claude Code" },
      "Codex",
    );
    expect(agent).toBe(
      "> Replying to the earlier message from Claude Code:\n> Updated the cards.\n\nWhy blue?",
    );
    expect(replyQuoteOf(agent)).toEqual({
      author: "agent",
      label: "Claude Code",
      excerpt: "Updated the cards.",
      rest: "Why blue?",
    });
  });

  test("falls back to the current agent label when the target names none", () => {
    const agent = withReplyQuote(
      "Why?",
      { author: "agent", excerpt: "Earlier.", label: null },
      "Codex",
    );
    expect(agent.startsWith("> Replying to the earlier message from Codex:")).toBe(true);
  });

  test("keeps the user's words exactly as typed, including code indentation and CRLF", () => {
    const target = { author: "agent" as const, excerpt: "Updated the cards.", label: "Claude" };
    const sent = withReplyQuote("    first()\n    second()", target, "Codex");
    expect(replyQuoteOf(sent)?.rest).toBe("    first()\n    second()");
    const crlf = withReplyQuote("first\r\nsecond", target, "Codex");
    expect(replyQuoteOf(crlf)?.rest).toBe("first\r\nsecond");
  });

  test("reads text as a reply only with a quote line", () => {
    expect(replyQuoteOf("> Replying to my earlier message:\n\nWhy?")).toBeNull();
    expect(replyQuoteOf("> Replying to something else:\n> quoted")).toBeNull();
    expect(replyQuoteOf("plain message")).toBeNull();
    const empty = withReplyQuote(
      "Why?",
      { author: "user", excerpt: "", label: null },
      "Claude",
    );
    expect(empty).toContain("\n>\n\nWhy?");
    expect(replyQuoteOf(empty)?.rest).toBe("Why?");
  });

  test("keeps multi-line excerpts and blank lines as bare quote markers", () => {
    const sent = withReplyQuote(
      "Then?",
      { author: "agent", excerpt: "Line one\n\nLine two", label: "Codex" },
      "Codex",
    );
    expect(sent).toBe(
      "> Replying to the earlier message from Codex:\n> Line one\n>\n> Line two\n\nThen?",
    );
    const quote = replyQuoteOf(sent);
    expect(quote?.excerpt).toBe("Line one\n\nLine two");
    expect(replyHasMoreLines(quote?.excerpt ?? "")).toBe(true);
    expect(replyFirstLine(quote?.excerpt ?? "")).toBe("Line one");
  });

  test("labels the strip and the sent quote chip like Orca", () => {
    expect(replyStripLabel({ author: "user", label: null })).toBe("Replying to your message");
    expect(replyStripLabel({ author: "agent", label: "Codex" })).toBe("Replying to Codex");
    expect(replyStripLabel({ author: "agent", label: null })).toBe("Replying to Agent");
    expect(replyChipLabel({ author: "user", label: null })).toBe("Replied to your message");
    expect(replyChipLabel({ author: "agent", label: "Claude Code" })).toBe("Replied to Claude Code");
  });
});

describe("reply claim ownership", () => {
  test("a send claims the displayed reply target under a new id", () => {
    const none = beginReplyClaim(INITIAL_REPLY_CLAIMS, "thread-a", null);
    expect(none.reply).toBeNull();
    expect(none.state).toBe(INITIAL_REPLY_CLAIMS);

    const first = beginReplyClaim(INITIAL_REPLY_CLAIMS, "thread-a", { id: "reply-1" });
    expect(first.reply).toEqual({ scope: "thread-a", id: "reply-1", claim: 1 });
    expect(first.state).toEqual({ owners: { "thread-a": 1 }, seq: 1 });

    const second = beginReplyClaim(first.state, "thread-a", { id: "reply-1" });
    expect(second.reply).toEqual({ scope: "thread-a", id: "reply-1", claim: 2 });
    expect(second.state).toEqual({ owners: { "thread-a": 2 }, seq: 2 });
  });

  test("only the newest claim releases the strip; an older send clears nothing", () => {
    const first = beginReplyClaim(INITIAL_REPLY_CLAIMS, "thread-a", { id: "reply-1" });
    const second = beginReplyClaim(first.state, "thread-a", { id: "reply-1" });
    const stale = releaseReplyClaim(second.state, first.reply!);
    expect(stale.owned).toBe(false);
    expect(stale.state).toBe(second.state);
    const owned = releaseReplyClaim(second.state, second.reply!);
    expect(owned.owned).toBe(true);
    expect(owned.state).toEqual({ owners: {}, seq: 2 });
    const again = releaseReplyClaim(owned.state, second.reply!);
    expect(again.owned).toBe(false);
  });

  test("cancelling or replacing the strip drops its claim", () => {
    const claimed = beginReplyClaim(INITIAL_REPLY_CLAIMS, "thread-a", { id: "reply-1" });
    const forgotten = forgetReplyClaim(claimed.state, "thread-a");
    expect(forgotten).toEqual({ owners: {}, seq: 1 });
    const late = releaseReplyClaim(forgotten, claimed.reply!);
    expect(late.owned).toBe(false);
    expect(forgetReplyClaim(forgotten, "thread-a")).toBe(forgotten);
  });

  test("claims on different scopes do not release each other", () => {
    const first = beginReplyClaim(INITIAL_REPLY_CLAIMS, "thread-a", { id: "reply-1" });
    const second = beginReplyClaim(first.state, "thread-b", { id: "reply-2" });
    const released = releaseReplyClaim(second.state, first.reply!);
    expect(released.owned).toBe(true);
    expect(released.state).toEqual({ owners: { "thread-b": 2 }, seq: 2 });
  });
});
