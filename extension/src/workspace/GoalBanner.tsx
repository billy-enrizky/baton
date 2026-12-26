import { useState } from "react";
import {
  ChevronDownIcon,
  ChevronUpIcon,
  PauseIcon,
  PlayIcon,
  TargetIcon,
  TrashIcon,
} from "@radix-ui/react-icons";
import { goalStatusChange, type GoalBannerModel } from "./goalModel";

type GoalBannerProps = {
  model: GoalBannerModel;
  busy?: boolean;
  onPause: () => void;
  onResume: () => void;
  onClear: () => void;
};

export function GoalBanner({ model, busy = false, onPause, onResume, onClear }: GoalBannerProps) {
  const [expanded, setExpanded] = useState(false);
  const expandLabel = expanded ? "Hide full goal" : "Show full goal";
  const statusChange = goalStatusChange(model.status);
  return (
    <section
      className="goal-banner"
      data-goal-banner
      data-goal-state={model.status}
      aria-label="Thread goal"
    >
      <TargetIcon aria-hidden width={14} height={14} className="goal-banner__icon" />
      <p className={expanded ? "goal-banner__text goal-banner__text--expanded" : "goal-banner__text"}>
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
      <div className="goal-banner__actions">
        <button
          type="button"
          className="goal-banner__action"
          data-goal-action="clear"
          aria-label="Clear goal"
          title="Clear goal"
          disabled={busy}
          onClick={onClear}
        >
          <TrashIcon aria-hidden width={14} height={14} />
        </button>
        {statusChange === "resume" ? (
          <button
            type="button"
            className="goal-banner__action"
            data-goal-action="resume"
            aria-label="Resume goal"
            title="Resume goal"
            disabled={busy}
            onClick={onResume}
          >
            <PlayIcon aria-hidden width={14} height={14} />
          </button>
        ) : statusChange === "pause" ? (
          <button
            type="button"
            className="goal-banner__action"
            data-goal-action="pause"
            aria-label="Pause goal"
            title="Pause goal"
            disabled={busy}
            onClick={onPause}
          >
            <PauseIcon aria-hidden width={14} height={14} />
          </button>
        ) : null}
        <button
          type="button"
          className="goal-banner__action"
          data-goal-action="expand"
          aria-label={expandLabel}
          title={expandLabel}
          aria-expanded={expanded}
          onClick={() => setExpanded((value) => !value)}
        >
          {expanded ? (
            <ChevronUpIcon aria-hidden width={14} height={14} />
          ) : (
            <ChevronDownIcon aria-hidden width={14} height={14} />
          )}
        </button>
      </div>
    </section>
  );
}
