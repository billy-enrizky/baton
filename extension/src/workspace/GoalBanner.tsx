import { useState } from "react";
import {
  ChevronDownIcon,
  ChevronUpIcon,
  ExclamationTriangleIcon,
  PauseIcon,
  PlayIcon,
  TargetIcon,
  TrashIcon,
} from "@radix-ui/react-icons";
import {
  goalCheckCountLabel,
  goalStatusChange,
  type GoalAction,
  type GoalBannerModel,
} from "./goalModel";
import { Spinner } from "./Spinner";

type GoalBannerProps = {
  model: GoalBannerModel;
  busy?: boolean;
  busyAction?: GoalAction | null;
  error?: string | null;
  onRetry?: () => void;
  onPause: () => void;
  onResume: () => void;
  onClear: () => void;
};

export function GoalBanner({
  model,
  busy = false,
  busyAction = null,
  error = null,
  onRetry,
  onPause,
  onResume,
  onClear,
}: GoalBannerProps) {
  const actionBusy = (action: GoalAction) =>
    busy && (busyAction === null || busyAction === action);
  const [expanded, setExpanded] = useState(false);
  const expandLabel = expanded ? "Hide full goal" : "Show full goal";
  const statusChange = goalStatusChange(model.status);
  const checksLabel = goalCheckCountLabel(model.checks);
  const lastCheck = model.lastCheck;
  return (
    <section
      className="goal-banner"
      data-goal-banner
      data-goal-state={model.status}
      aria-label="Thread goal"
      aria-busy={busy || undefined}
    >
      <div className="goal-banner__line">
        {busy ? (
          <Spinner className="goal-banner__icon" />
        ) : (
          <TargetIcon aria-hidden width={14} height={14} className="goal-banner__icon" />
        )}
        <p
          className={expanded ? "goal-banner__text goal-banner__text--expanded" : "goal-banner__text"}
        >
          <span className="goal-banner__label">{model.label}</span>{" "}
          <span className="goal-banner__objective" data-goal-objective>
            {model.objective}
          </span>
          {model.elapsed ? (
            <span className="goal-banner__elapsed" data-goal-elapsed>
              {` • ${model.elapsed}`}
            </span>
          ) : null}
        </p>
        {checksLabel ? (
          <span className="goal-banner__checks" data-goal-checks>
            {checksLabel}
          </span>
        ) : null}
        <div className="goal-banner__actions">
          <button
            type="button"
            className="goal-banner__action"
            data-goal-action="clear"
            aria-label="Clear goal"
            title="Clear goal"
            disabled={busy}
            aria-busy={actionBusy("clear") || undefined}
            onMouseDown={(event) => event.preventDefault()}
            onClick={onClear}
          >
            {actionBusy("clear") ? (
              <Spinner />
            ) : (
              <TrashIcon aria-hidden width={14} height={14} />
            )}
          </button>
          {statusChange === "resume" ? (
            <button
              type="button"
              className="goal-banner__action"
              data-goal-action="resume"
              aria-label="Resume goal"
              title="Resume goal"
              disabled={busy}
              aria-busy={actionBusy("resume") || undefined}
              onMouseDown={(event) => event.preventDefault()}
              onClick={onResume}
            >
              {actionBusy("resume") ? (
                <Spinner />
              ) : (
                <PlayIcon aria-hidden width={14} height={14} />
              )}
            </button>
          ) : statusChange === "pause" ? (
            <button
              type="button"
              className="goal-banner__action"
              data-goal-action="pause"
              aria-label="Pause goal"
              title="Pause goal"
              disabled={busy}
              aria-busy={actionBusy("pause") || undefined}
              onMouseDown={(event) => event.preventDefault()}
              onClick={onPause}
            >
              {actionBusy("pause") ? (
                <Spinner />
              ) : (
                <PauseIcon aria-hidden width={14} height={14} />
              )}
            </button>
          ) : null}
          <button
            type="button"
            className="goal-banner__action"
            data-goal-action="expand"
            aria-label={expandLabel}
            title={expandLabel}
            aria-expanded={expanded}
            onMouseDown={(event) => event.preventDefault()}
            onClick={() => setExpanded((value) => !value)}
          >
            {expanded ? (
              <ChevronUpIcon aria-hidden width={14} height={14} />
            ) : (
              <ChevronDownIcon aria-hidden width={14} height={14} />
            )}
          </button>
        </div>
      </div>
      {error ? (
        <div
          className="session-error session-error--goal"
          role="alert"
          data-goal-action-error
        >
          <span>{error}</span>
          {onRetry ? (
            <button
              type="button"
              className="session-error__retry"
              data-action="retry-goal-action"
              onMouseDown={(event) => event.preventDefault()}
              onClick={onRetry}
            >
              Try again
            </button>
          ) : null}
        </div>
      ) : null}
      {expanded && lastCheck ? (
        <div className="goal-banner__last-check" data-goal-last-check>
          <p className="goal-banner__last-check-label">Last goal check</p>
          <p className="goal-banner__last-check-reason">{lastCheck}</p>
        </div>
      ) : null}
    </section>
  );
}

type GoalActionErrorProps = {
  error: string;
  onRetry?: () => void;
};

/// Plain failure for a thread with no goal banner, so a failed first set stays
/// visible with Try again after the goal menu closes.
export function GoalActionError({ error, onRetry }: GoalActionErrorProps) {
  return (
    <div className="composer__retry" role="alert" data-goal-action-error>
      <ExclamationTriangleIcon
        aria-hidden
        width={14}
        height={14}
        className="composer__retry-icon"
      />
      <span className="composer__retry-text">{error}</span>
      {onRetry ? (
        <button
          type="button"
          data-action="retry-goal-action"
          onMouseDown={(event) => event.preventDefault()}
          onClick={onRetry}
        >
          Try again
        </button>
      ) : null}
    </div>
  );
}
