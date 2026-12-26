import { useEffect, useRef, useState, type FormEvent, type KeyboardEvent } from "react";
import {
  ChevronDownIcon,
  PauseIcon,
  PlayIcon,
  TargetIcon,
  TrashIcon,
} from "@radix-ui/react-icons";
import { goalChipAttribute, goalChipLabel, type GoalState } from "./goalModel";

type GoalChipProps = {
  goal: GoalState | null;
  busy?: boolean;
  open: boolean;
  onOpenChange: (open: boolean) => void;
  onSet: (objective: string) => void;
  onPause: () => void;
  onResume: () => void;
  onClear: () => void;
};

export function GoalChip({
  goal,
  busy = false,
  open,
  onOpenChange,
  onSet,
  onPause,
  onResume,
  onClear,
}: GoalChipProps) {
  const [draft, setDraft] = useState("");
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const wasOpen = useRef(false);

  useEffect(() => {
    if (open && !wasOpen.current) setDraft(goal?.objective ?? "");
    wasOpen.current = open;
  }, [open, goal?.objective]);

  useEffect(() => {
    if (open) inputRef.current?.focus();
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onPointer = (event: globalThis.PointerEvent) => {
      if (rootRef.current && !rootRef.current.contains(event.target as Node)) {
        onOpenChange(false);
      }
    };
    document.addEventListener("pointerdown", onPointer);
    return () => document.removeEventListener("pointerdown", onPointer);
  }, [open, onOpenChange]);

  function close() {
    onOpenChange(false);
    triggerRef.current?.focus();
  }

  function onPopoverKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (event.key === "Escape") {
      event.preventDefault();
      close();
    }
  }

  function submitObjective() {
    const objective = draft.trim();
    if (!objective || busy) return;
    onSet(objective);
  }

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    submitObjective();
  }

  function onInputKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      submitObjective();
    }
  }

  const label = goalChipLabel(goal);
  const state = goalChipAttribute(goal);

  return (
    <div className="goal-chip" ref={rootRef} data-goal-root>
      <button
        ref={triggerRef}
        type="button"
        className="goal-chip__trigger"
        data-action="open-goal-menu"
        data-goal={state}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={goal ? `${label}: ${goal.objective}` : "Goal: none set"}
        disabled={busy}
        onClick={() => onOpenChange(!open)}
      >
        <TargetIcon aria-hidden width={12} height={12} />
        <span>{label}</span>
        <ChevronDownIcon aria-hidden width={12} height={12} />
      </button>
      {open ? (
        <div
          className="goal-chip__menu"
          role="dialog"
          aria-label="Goal"
          data-goal-menu
          onKeyDown={onPopoverKeyDown}
        >
          <p className="goal-chip__title">{goal ? "Goal" : "Set a goal"}</p>
          <form className="goal-chip__form" onSubmit={submit}>
            <textarea
              ref={inputRef}
              className="goal-chip__input"
              data-goal-input
              rows={3}
              placeholder="Describe the done criteria"
              aria-label="Goal objective"
              value={draft}
              onChange={(event) => setDraft(event.target.value)}
              onKeyDown={onInputKeyDown}
            />
            <div className="goal-chip__form-row">
              <span className="goal-chip__hint">
                Sent with each turn until paused or cleared.
              </span>
              <button
                type="submit"
                className="goal-chip__primary"
                data-goal-action="set"
                disabled={busy || draft.trim().length === 0}
              >
                {goal ? "Update goal" : "Set goal"}
              </button>
            </div>
          </form>
          {goal ? (
            <div className="goal-chip__actions">
              {goal.paused ? (
                <button
                  type="button"
                  className="goal-chip__action"
                  data-goal-action="resume"
                  disabled={busy}
                  onClick={onResume}
                >
                  <PlayIcon aria-hidden width={12} height={12} />
                  <span>Resume goal</span>
                </button>
              ) : (
                <button
                  type="button"
                  className="goal-chip__action"
                  data-goal-action="pause"
                  disabled={busy}
                  onClick={onPause}
                >
                  <PauseIcon aria-hidden width={12} height={12} />
                  <span>Pause goal</span>
                </button>
              )}
              <button
                type="button"
                className="goal-chip__action"
                data-goal-action="clear"
                disabled={busy}
                onClick={onClear}
              >
                <TrashIcon aria-hidden width={12} height={12} />
                <span>Clear goal</span>
              </button>
            </div>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}
