import { Fragment, useState } from "react";
import type { ReviewNote } from "./catalog";
import { anchoredReviewNotes, parseUnifiedDiff, reviewAnchorKey, type ReviewAnchor } from "./diff";
import { BusyLabel } from "./Spinner";

type DiffViewProps = {
  diff: string;
  notes: ReviewNote[];
  busy?: boolean;
  deletingId?: number | null;
  onAddNote: (anchor: ReviewAnchor, body: string) => Promise<void> | void;
  onDeleteNote: (id: number) => void;
};

export function DiffView({
  diff,
  notes,
  busy = false,
  deletingId = null,
  onAddNote,
  onDeleteNote,
}: DiffViewProps) {
  const [activeAnchor, setActiveAnchor] = useState<string | null>(null);
  const [draft, setDraft] = useState("");
  const rows = parseUnifiedDiff(diff);
  const { byAnchor, orphans } = anchoredReviewNotes(notes, rows);

  function closeComposer() {
    setActiveAnchor(null);
    setDraft("");
  }

  return (
    <div className="diff-view" data-latest-diff>
      {rows.map((row, index) => {
        if (row.kind === "file") {
          return (
            <div key={index} className="diff-row diff-row--file" data-diff-file={row.path}>
              {row.text}
            </div>
          );
        }
        if (row.kind === "hunk") {
          return (
            <div key={index} className="diff-row diff-row--hunk">
              {row.text}
            </div>
          );
        }
        if (row.kind === "meta") {
          return (
            <div key={index} className="diff-row diff-row--meta">
              {row.text}
            </div>
          );
        }
        const anchor: ReviewAnchor = {
          path: row.path,
          line: row.line ?? 0,
          added: row.added,
        };
        const anchorKey = reviewAnchorKey(anchor);
        const anchorNotes = byAnchor.get(anchorKey) ?? [];
        const canNote = row.kind === "added" || row.kind === "removed";
        return (
          <Fragment key={index}>
            <div
              className={`diff-row diff-row--${row.kind}`}
              data-diff-row={canNote ? anchorKey : undefined}
            >
              <span className="diff-row__num">{row.line ?? ""}</span>
              <span className="diff-row__sign" aria-hidden="true">
                {row.kind === "added" ? "+" : row.kind === "removed" ? "-" : " "}
              </span>
              <span className="diff-row__text">{row.text}</span>
              {canNote ? (
                <button
                  type="button"
                  className="diff-row__note"
                  data-action="diff-add-note"
                  data-diff-anchor={anchorKey}
                  aria-label={`Add a review note on ${anchor.path} line ${anchor.line}`}
                  onClick={() => {
                    setActiveAnchor(anchorKey);
                    setDraft("");
                  }}
                >
                  Note
                </button>
              ) : null}
            </div>
            {anchorNotes.map((note) => (
              <div key={note.id} className="diff-note" data-review-note={note.id}>
                <span className="diff-note__ref">
                  {note.path}:{note.line}
                </span>
                <span className="diff-note__body">{note.body}</span>
                <button
                  type="button"
                  data-action="delete-review-note"
                  data-note-id={note.id}
                  onClick={() => onDeleteNote(note.id)}
                  disabled={deletingId !== null}
                  aria-busy={deletingId === note.id || undefined}
                >
                  {deletingId === note.id ? (
                    <BusyLabel>Deleting...</BusyLabel>
                  ) : (
                    "Delete"
                  )}
                </button>
              </div>
            ))}
            {activeAnchor === anchorKey ? (
              <div className="diff-note-composer" data-review-note-composer={anchorKey}>
                <textarea
                  data-review-note-input
                  rows={2}
                  value={draft}
                  placeholder="Ask for a change on this line"
                  aria-label={`Review note for ${anchor.path} line ${anchor.line}`}
                  onChange={(event) => setDraft(event.target.value)}
                />
                <div className="diff-note-composer__actions">
                  <button
                    type="button"
                    data-action="save-review-note"
                    disabled={!draft.trim() || busy || deletingId !== null}
                    onClick={() => {
                      const pending = onAddNote(anchor, draft.trim());
                      if (pending && typeof pending.then === "function") {
                        void pending.finally(() => closeComposer());
                      } else {
                        closeComposer();
                      }
                    }}
                    aria-busy={busy || undefined}
                  >
                    {busy ? <BusyLabel>Saving...</BusyLabel> : "Add note"}
                  </button>
                  <button
                    type="button"
                    data-action="cancel-review-note"
                    onClick={closeComposer}
                    disabled={busy}
                  >
                    Cancel
                  </button>
                </div>
              </div>
            ) : null}
          </Fragment>
        );
      })}
      {orphans.length > 0 ? (
        <div className="diff-notes-orphan" data-review-note-orphans>
          {orphans.map((note) => (
            <div key={note.id} className="diff-note" data-review-note={note.id}>
              <span className="diff-note__ref">
                {note.path}:{note.line}
              </span>
              <span className="diff-note__body">{note.body}</span>
              <button
                type="button"
                data-action="delete-review-note"
                data-note-id={note.id}
                onClick={() => onDeleteNote(note.id)}
                disabled={deletingId !== null}
                aria-busy={deletingId === note.id || undefined}
              >
                {deletingId === note.id ? (
                  <BusyLabel>Deleting...</BusyLabel>
                ) : (
                  "Delete"
                )}
              </button>
            </div>
          ))}
        </div>
      ) : null}
    </div>
  );
}
