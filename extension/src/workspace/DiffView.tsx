import { Fragment, useState } from "react";
import type { ReviewNote } from "./catalog";
import { anchoredReviewNotes, parseUnifiedDiff, reviewAnchorKey, type ReviewAnchor } from "./diff";
import { transportDetailMessage } from "./hostHealth";
import { REVIEW_COMPOSER_KEY, reviewActionRow, reviewNoteKey } from "./reviewNotes";
import type { ReviewActionState } from "./reviewNotes";
import { BusyLabel } from "./Spinner";

type DiffViewProps = {
  diff: string;
  notes: ReviewNote[];
  actions: ReviewActionState;
  onAddNote: (anchor: ReviewAnchor, body: string) => Promise<boolean> | void;
  onDeleteNote: (id: number) => void;
  onRetryDeleteNote: (id: number) => void;
};

export function DiffView({
  diff,
  notes,
  actions,
  onAddNote,
  onDeleteNote,
  onRetryDeleteNote,
}: DiffViewProps) {
  const [activeAnchor, setActiveAnchor] = useState<string | null>(null);
  const [draft, setDraft] = useState("");
  const rows = parseUnifiedDiff(diff);
  const { byAnchor, orphans } = anchoredReviewNotes(notes, rows);
  const composer = reviewActionRow(actions, REVIEW_COMPOSER_KEY);

  function closeComposer() {
    setActiveAnchor(null);
    setDraft("");
  }

  function submitNote(anchor: ReviewAnchor) {
    const pending = onAddNote(anchor, draft.trim());
    if (pending && typeof pending.then === "function") {
      void pending.then((ok) => {
        if (ok) closeComposer();
      });
    } else {
      closeComposer();
    }
  }

  function renderNote(note: ReviewNote) {
    const row = reviewActionRow(actions, reviewNoteKey(note.id));
    return (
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
          disabled={row.busy}
          aria-busy={row.busy || undefined}
        >
          {row.busy ? <BusyLabel>Deleting...</BusyLabel> : "Delete"}
        </button>
        {row.failure ? (
          <div
            className="session-error diff-note__error"
            role="alert"
            data-review-note-error={note.id}
          >
            <span>{transportDetailMessage(row.failure.message)}</span>
            <button
              type="button"
              className="session-error__retry"
              data-action="retry-delete-review-note"
              onClick={() => onRetryDeleteNote(note.id)}
            >
              Try again
            </button>
          </div>
        ) : null}
      </div>
    );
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
            {anchorNotes.map((note) => renderNote(note))}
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
                    disabled={!draft.trim() || composer.busy}
                    onClick={() => submitNote(anchor)}
                    aria-busy={composer.busy || undefined}
                  >
                    {composer.busy ? <BusyLabel>Saving...</BusyLabel> : "Add note"}
                  </button>
                  <button
                    type="button"
                    data-action="cancel-review-note"
                    onClick={closeComposer}
                    disabled={composer.busy}
                  >
                    Cancel
                  </button>
                </div>
                {composer.failure ? (
                  <div
                    className="session-error"
                    role="alert"
                    data-review-note-composer-error
                  >
                    <span>{transportDetailMessage(composer.failure.message)}</span>
                    <button
                      type="button"
                      className="session-error__retry"
                      data-action="retry-save-review-note"
                      onClick={() => submitNote(anchor)}
                      disabled={!draft.trim() || composer.busy}
                    >
                      Try again
                    </button>
                  </div>
                ) : null}
              </div>
            ) : null}
          </Fragment>
        );
      })}
      {orphans.length > 0 ? (
        <div className="diff-notes-orphan" data-review-note-orphans>
          {orphans.map((note) => renderNote(note))}
        </div>
      ) : null}
    </div>
  );
}
