import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type FormEvent,
  type KeyboardEvent,
} from "react";
import {
  ChevronDownIcon,
  PauseIcon,
  PlayIcon,
  TargetIcon,
  TrashIcon,
} from "@radix-ui/react-icons";
import {
  goalChipAttribute,
  goalChipLabel,
  goalObjectiveError,
  goalStatusChange,
  type GoalAction,
  type GoalState,
} from "./goalModel";
import { BusyLabel, Spinner } from "./Spinner";

const useIsomorphicLayoutEffect =
  typeof window === "undefined" ? useEffect : useLayoutEffect;

const MENU_GAP = 8;
const VIEWPORT_MARGIN = 12;

type GoalChipProps = {
  goal: GoalState | null;
  busy?: boolean;
  busyAction?: GoalAction | null;
  actionError?: string | null;
  onRetry?: () => void;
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
  busyAction = null,
  actionError = null,
  onRetry,
  open,
  onOpenChange,
  onSet,
  onPause,
  onResume,
  onClear,
}: GoalChipProps) {
  const [draft, setDraft] = useState("");
  const [menuPosition, setMenuPosition] = useState<{ left: number; top: number } | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const wasOpen = useRef(false);
  const restoreFocus = useRef(false);

  const objectiveError = goalObjectiveError(draft);
  const showError = objectiveError !== null && draft.trim().length > 0;

  useEffect(() => {
    if (open && !wasOpen.current) setDraft(goal?.objective ?? "");
    wasOpen.current = open;
  }, [open, goal?.objective]);

  useEffect(() => {
    if (open) inputRef.current?.focus();
  }, [open]);

  // A successful action closes this popover from the parent while focus sits
  // inside it, so the unmount drops focus to the body. Return it to the
  // trigger; outside clicks and Escape handle their own focus.
  useEffect(() => {
    if (open || !restoreFocus.current) return;
    restoreFocus.current = false;
    if (triggerRef.current && !triggerRef.current.disabled) triggerRef.current.focus();
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onPointer = (event: globalThis.PointerEvent) => {
      if (rootRef.current && !rootRef.current.contains(event.target as Node)) {
        restoreFocus.current = false;
        onOpenChange(false);
      }
    };
    document.addEventListener("pointerdown", onPointer);
    return () => document.removeEventListener("pointerdown", onPointer);
  }, [open, onOpenChange]);

  // Pin the popover above the trigger and clamp it to the viewport, so the
  // menu stays visible at narrow widths where the chip sits mid-row.
  useIsomorphicLayoutEffect(() => {
    if (!open) {
      setMenuPosition(null);
      return;
    }
    const place = () => {
      const trigger = triggerRef.current;
      const menu = menuRef.current;
      if (!trigger || !menu) return;
      const triggerRect = trigger.getBoundingClientRect();
      const menuRect = menu.getBoundingClientRect();
      const maxLeft = Math.max(
        VIEWPORT_MARGIN,
        window.innerWidth - menuRect.width - VIEWPORT_MARGIN,
      );
      const left = Math.min(Math.max(triggerRect.left, VIEWPORT_MARGIN), maxLeft);
      let top = triggerRect.top - menuRect.height - MENU_GAP;
      if (top < VIEWPORT_MARGIN) top = triggerRect.bottom + MENU_GAP;
      const maxTop = Math.max(
        VIEWPORT_MARGIN,
        window.innerHeight - menuRect.height - VIEWPORT_MARGIN,
      );
      top = Math.min(Math.max(top, VIEWPORT_MARGIN), maxTop);
      setMenuPosition((current) =>
        current && current.left === left && current.top === top ? current : { left, top },
      );
    };
    place();
    window.addEventListener("resize", place);
    window.addEventListener("scroll", place, true);
    // Dragging the textarea resize handle changes the menu height without
    // resizing the window, so re-place on any menu size change.
    const observer =
      typeof ResizeObserver === "undefined" ? null : new ResizeObserver(place);
    if (menuRef.current) observer?.observe(menuRef.current);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", place);
      window.removeEventListener("scroll", place, true);
    };
  }, [open, draft]);

  function close() {
    restoreFocus.current = false;
    onOpenChange(false);
    triggerRef.current?.focus();
  }

  function runAction(action: () => void) {
    restoreFocus.current = true;
    action();
  }

  function onPopoverKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (event.key === "Escape") {
      event.preventDefault();
      close();
    }
  }

  function submitObjective() {
    if (objectiveError || busy) return;
    restoreFocus.current = true;
    onSet(draft.trim());
  }

  function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    submitObjective();
  }

  function onInputKeyDown(event: KeyboardEvent<HTMLTextAreaElement>) {
    if (event.key === "Enter") {
      event.preventDefault();
      submitObjective();
    }
  }

  const label = goalChipLabel(goal);
  const state = goalChipAttribute(goal);
  const statusChange = goal ? goalStatusChange(goal.status) : null;
  const actionBusy = (action: GoalAction) =>
    busy && (busyAction === null || busyAction === action);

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
        aria-busy={busy || undefined}
        onClick={() => {
          restoreFocus.current = false;
          onOpenChange(!open);
        }}
      >
        {busy ? <Spinner /> : <TargetIcon aria-hidden width={12} height={12} />}
        <span>{label}</span>
        <ChevronDownIcon aria-hidden width={12} height={12} />
      </button>
      {open ? (
        <div
          ref={menuRef}
          className="goal-chip__menu"
          role="dialog"
          aria-label="Goal"
          data-goal-menu
          style={menuPosition ? { left: menuPosition.left, top: menuPosition.top } : undefined}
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
              aria-invalid={showError ? "true" : undefined}
              aria-describedby={showError ? "goal-chip-error" : undefined}
              value={draft}
              onChange={(event) => setDraft(event.target.value)}
              onKeyDown={onInputKeyDown}
            />
            {showError ? (
              <p className="goal-chip__error" id="goal-chip-error" role="alert" data-goal-error>
                {objectiveError}
              </p>
            ) : null}
            <div className="goal-chip__form-row">
              <span className="goal-chip__hint">
                One line, sent with each turn until paused or cleared.
              </span>
              <button
                type="submit"
                className="goal-chip__primary"
                data-goal-action="set"
                disabled={busy || objectiveError !== null}
                aria-busy={actionBusy("set") || undefined}
              >
                {actionBusy("set") ? (
                  <BusyLabel>{goal ? "Updating..." : "Setting..."}</BusyLabel>
                ) : goal ? (
                  "Update goal"
                ) : (
                  "Set goal"
                )}
              </button>
            </div>
          </form>
          {goal ? (
            <div className="goal-chip__actions">
              {statusChange === "resume" ? (
                <button
                  type="button"
                  className="goal-chip__action"
                  data-goal-action="resume"
                  disabled={busy}
                  aria-busy={actionBusy("resume") || undefined}
                  onClick={() => runAction(onResume)}
                >
                  {actionBusy("resume") ? (
                    <BusyLabel>Resuming...</BusyLabel>
                  ) : (
                    <>
                      <PlayIcon aria-hidden width={12} height={12} />
                      <span>Resume goal</span>
                    </>
                  )}
                </button>
              ) : statusChange === "pause" ? (
                <button
                  type="button"
                  className="goal-chip__action"
                  data-goal-action="pause"
                  disabled={busy}
                  aria-busy={actionBusy("pause") || undefined}
                  onClick={() => runAction(onPause)}
                >
                  {actionBusy("pause") ? (
                    <BusyLabel>Pausing...</BusyLabel>
                  ) : (
                    <>
                      <PauseIcon aria-hidden width={12} height={12} />
                      <span>Pause goal</span>
                    </>
                  )}
                </button>
              ) : null}
              <button
                type="button"
                className="goal-chip__action"
                data-goal-action="clear"
                disabled={busy}
                aria-busy={actionBusy("clear") || undefined}
                onClick={() => runAction(onClear)}
              >
                {actionBusy("clear") ? (
                  <BusyLabel>Clearing...</BusyLabel>
                ) : (
                  <>
                    <TrashIcon aria-hidden width={12} height={12} />
                    <span>Clear goal</span>
                  </>
                )}
              </button>
            </div>
          ) : null}
          {actionError ? (
            <div
              className="session-error session-error--goal-menu"
              role="alert"
              data-goal-menu-error
            >
              <span>{actionError}</span>
              {onRetry ? (
                <button
                  type="button"
                  className="session-error__retry"
                  data-action="retry-goal-action"
                  onClick={() => runAction(onRetry)}
                >
                  Try again
                </button>
              ) : null}
            </div>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}
