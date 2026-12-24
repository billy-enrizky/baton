import { describe, expect, test } from "bun:test";
import { anchoredReviewNotes, parseUnifiedDiff, reviewAnchorKey } from "../src/workspace/diff";

const DIFF = [
  "diff --git a/demo.txt b/demo.txt",
  "--- a/demo.txt",
  "+++ b/demo.txt",
  "@@ -1,3 +1,3 @@",
  " first",
  "-old second",
  "+new second",
  " third",
  "diff --git a/notes.md b/notes.md",
  "--- a/notes.md",
  "+++ b/notes.md",
  "@@ -10,1 +10,2 @@",
  " keep",
  "+added line",
].join("\n");

describe("unified diff rows", () => {
  test("tracks old and new line numbers per file and hunk", () => {
    const rows = parseUnifiedDiff(DIFF);
    const files = rows.filter((row) => row.kind === "file").map((row) => row.path);
    expect(files).toEqual(["demo.txt", "notes.md"]);
    const removed = rows.find((row) => row.kind === "removed");
    expect(removed).toMatchObject({ path: "demo.txt", line: 2, added: false, text: "old second" });
    const added = rows.find((row) => row.kind === "added");
    expect(added).toMatchObject({ path: "demo.txt", line: 2, added: true, text: "new second" });
    const addedLater = rows.filter((row) => row.kind === "added")[1];
    expect(addedLater).toMatchObject({ path: "notes.md", line: 11, added: true });
    const context = rows.find((row) => row.kind === "context");
    expect(context).toMatchObject({ path: "demo.txt", line: 1, text: "first" });
  });

  test("groups notes by anchor and keeps orphans visible", () => {
    const rows = parseUnifiedDiff(DIFF);
    const notes = [
      { id: 1, path: "demo.txt", line: 2, added: true, body: "rename" },
      { id: 2, path: "demo.txt", line: 2, added: true, body: "and document" },
      { id: 3, path: "gone.txt", line: 9, added: false, body: "stale" },
    ];
    const { byAnchor, orphans } = anchoredReviewNotes(notes, rows);
    expect(byAnchor.get(reviewAnchorKey({ path: "demo.txt", line: 2, added: true }))?.length).toBe(2);
    expect(orphans.map((note) => note.id)).toEqual([3]);
  });
});
