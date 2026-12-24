export type DiffRowKind = "file" | "hunk" | "context" | "added" | "removed" | "meta";

export type DiffRow = {
  kind: DiffRowKind;
  text: string;
  path: string;
  line: number | null;
  added: boolean;
};

export type ReviewAnchor = {
  path: string;
  line: number;
  added: boolean;
};

/// Splits a unified diff into display rows and tracks both line counters so
/// added and removed rows carry the exact line a review note anchors to.
export function parseUnifiedDiff(diff: string): DiffRow[] {
  const rows: DiffRow[] = [];
  let path = "";
  let oldLine = 0;
  let newLine = 0;
  for (const raw of diff.split("\n")) {
    if (raw.startsWith("diff --git ")) {
      const match = /^diff --git a\/(.+?) b\/(.+)$/.exec(raw);
      path = match?.[2] ?? "";
      rows.push({ kind: "file", text: path || raw, path, line: null, added: false });
      continue;
    }
    if (raw.startsWith("+++ ") || raw.startsWith("--- ")) continue;
    if (raw.startsWith("@@")) {
      const match = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(raw);
      oldLine = match?.[1] ? Number(match[1]) : 1;
      newLine = match?.[2] ? Number(match[2]) : 1;
      rows.push({ kind: "hunk", text: raw, path, line: null, added: false });
      continue;
    }
    if (raw.startsWith("+")) {
      rows.push({ kind: "added", text: raw.slice(1), path, line: newLine, added: true });
      newLine += 1;
      continue;
    }
    if (raw.startsWith("-")) {
      rows.push({ kind: "removed", text: raw.slice(1), path, line: oldLine, added: false });
      oldLine += 1;
      continue;
    }
    if (raw.startsWith(" ")) {
      rows.push({ kind: "context", text: raw.slice(1), path, line: newLine, added: false });
      oldLine += 1;
      newLine += 1;
      continue;
    }
    if (raw.startsWith("\\ No newline")) continue;
    if (raw.length > 0) rows.push({ kind: "meta", text: raw, path, line: null, added: false });
  }
  return rows;
}

export function reviewAnchorKey(anchor: ReviewAnchor) {
  return `${anchor.path}:${anchor.line}:${anchor.added ? "added" : "removed"}`;
}

/// Groups notes by the diff row they anchor to and collects notes whose row
/// is no longer in the diff so nothing is silently hidden.
export function anchoredReviewNotes<T extends ReviewAnchor>(notes: T[], rows: DiffRow[]) {
  const anchors = new Set(
    rows
      .filter((row) => row.kind === "added" || row.kind === "removed")
      .map((row) =>
        reviewAnchorKey({ path: row.path, line: row.line ?? 0, added: row.added }),
      ),
  );
  const byAnchor = new Map<string, T[]>();
  const orphans: T[] = [];
  for (const note of notes) {
    const key = reviewAnchorKey(note);
    if (!anchors.has(key)) {
      orphans.push(note);
      continue;
    }
    const list = byAnchor.get(key) ?? [];
    list.push(note);
    byAnchor.set(key, list);
  }
  return { byAnchor, orphans };
}
