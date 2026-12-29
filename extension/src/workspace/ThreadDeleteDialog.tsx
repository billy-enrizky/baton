import { useEffect, useRef, type MouseEvent, type SyntheticEvent } from "react";
import {
  deleteButtonLabel,
  shortThreadId,
  threadDeleteTitle,
  THREAD_DELETE_BODY,
  THREAD_DELETE_RUNNING_WARNING,
  type ThreadDeleteBusy,
  type ThreadDeleteTarget,
} from "./threadDeleteModel";
import { BusyLabel } from "./Spinner";

type ThreadDeleteDialogProps = {
  target: ThreadDeleteTarget;
  busy: ThreadDeleteBusy;
  error: string | null;
  onCancel: () => void;
  onConfirm: () => void;
};

/// Native modal confirmation for irreversible thread deletion. Cancel starts
/// focused, Escape and the backdrop dismiss only while idle, and the confirm
/// path owns the interrupt, settle wait, and host delete.
export function ThreadDeleteDialog({
  target,
  busy,
  error,
  onCancel,
  onConfirm,
}: ThreadDeleteDialogProps) {
  const dialogRef = useRef<HTMLDialogElement>(null);
  const cancelRef = useRef<HTMLButtonElement>(null);
  const idle = busy === null;

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;
    if (!dialog.open) {
      if (typeof dialog.showModal === "function") dialog.showModal();
      else dialog.setAttribute("open", "");
    }
    cancelRef.current?.focus();
    return () => {
      if (!dialog.open) return;
      if (typeof dialog.close === "function") dialog.close();
      else dialog.removeAttribute("open");
    };
  }, []);

  function onCancelEvent(event: SyntheticEvent<HTMLDialogElement>) {
    event.preventDefault();
    if (idle) onCancel();
  }

  function onBackdrop(event: MouseEvent<HTMLDialogElement>) {
    if (event.target !== event.currentTarget || !idle) return;
    onCancel();
  }

  return (
    <dialog
      ref={dialogRef}
      className="thread-delete"
      role="alertdialog"
      aria-modal="true"
      aria-labelledby="thread-delete-title"
      aria-describedby="thread-delete-body"
      data-thread-delete-dialog
      onCancel={onCancelEvent}
      onClick={onBackdrop}
    >
      <div className="thread-delete__panel">
        <h2 id="thread-delete-title">{threadDeleteTitle(target.title)}</h2>
        <p className="thread-delete__identity">
          <code title={target.id}>{shortThreadId(target.id)}</code>
          <span>{target.project}</span>
        </p>
        <p id="thread-delete-body" className="thread-delete__body">
          {THREAD_DELETE_BODY}
        </p>
        {target.running ? (
          <p className="thread-delete__warning" role="note">
            {THREAD_DELETE_RUNNING_WARNING}
          </p>
        ) : null}
        {error ? (
          <p className="thread-delete__error" role="alert">
            {error}
          </p>
        ) : null}
        <div className="thread-delete__actions">
          <button
            ref={cancelRef}
            type="button"
            className="thread-delete__cancel"
            data-action="cancel-delete-thread"
            onClick={onCancel}
            disabled={!idle}
          >
            Cancel
          </button>
          <button
            type="button"
            className="thread-delete__confirm"
            data-action="confirm-delete-thread"
            onClick={onConfirm}
            disabled={!idle}
            aria-busy={!idle || undefined}
          >
            {idle ? (
              deleteButtonLabel(busy)
            ) : (
              <BusyLabel>{deleteButtonLabel(busy)}</BusyLabel>
            )}
          </button>
        </div>
      </div>
    </dialog>
  );
}
