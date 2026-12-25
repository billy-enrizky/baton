import { useEffect, useId, useRef, useState, type KeyboardEvent } from "react";
import { ChevronUpIcon } from "@radix-ui/react-icons";
import type { Subagent } from "./catalog";
import { WorkerGlyph } from "./WorkerGlyph";
import {
  latestTurnSubagents,
  workerDockPillLabel,
  workerDockRowDetail,
  workerDockRowTime,
  workerDockSummary,
} from "./workerDockModel";

/// The running-thread subagent dock, above the composer. The chip carries
/// the live count; pressing it opens the latest turn's rows above it. All
/// state comes from the host's `subagents` rows through the caller.
export function WorkerDock({
  subagents,
  threadId,
  nowMs,
  selectedKey,
  onOpen,
}: {
  subagents: Subagent[];
  threadId: string;
  nowMs: number;
  selectedKey: string | null;
  onOpen: (subagent: Subagent) => void;
}) {
  const rows = latestTurnSubagents(subagents, threadId);
  const summary = workerDockSummary(rows);
  const [expanded, setExpanded] = useState(false);
  const [motion, setMotion] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const pillRef = useRef<HTMLButtonElement>(null);
  const firstRowRef = useRef<HTMLButtonElement>(null);
  const listId = useId();
  const open = expanded && rows.length > 0;

  useEffect(() => {
    if (rows.length === 0) setExpanded(false);
  }, [rows.length]);

  useEffect(() => {
    if (!open) return;
    const press = (event: PointerEvent) => {
      if (!rootRef.current?.contains(event.target as Node)) {
        setExpanded(false);
      }
    };
    document.addEventListener("pointerdown", press, true);
    return () => document.removeEventListener("pointerdown", press, true);
  }, [open]);

  if (rows.length === 0) return null;

  const fold = (focusPill: boolean) => {
    setExpanded(false);
    if (focusPill) pillRef.current?.focus();
  };
  const onPanelKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === "Escape") {
      event.preventDefault();
      fold(true);
      return;
    }
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    const buttons = Array.from(
      event.currentTarget.querySelectorAll<HTMLButtonElement>(
        "[data-worker-dock-row]",
      ),
    );
    const current = buttons.indexOf(
      document.activeElement as HTMLButtonElement,
    );
    if (current === -1) return;
    event.preventDefault();
    const next = event.key === "ArrowDown" ? current + 1 : current - 1;
    if (next < 0) {
      pillRef.current?.focus();
    } else {
      buttons[Math.min(next, buttons.length - 1)]?.focus();
    }
  };
  const labelParts = summary.label.split(" · ");
  const [lead, ...rest] = labelParts;

  return (
    <div className="worker-dock" data-worker-dock ref={rootRef}>
      {open ? (
        <div
          id={listId}
          className="worker-dock__panel"
          data-worker-dock-panel
          data-motion={motion ? "enter" : undefined}
          role="region"
          aria-label={`${summary.label} · Subagents`}
          onKeyDown={onPanelKeyDown}
        >
          <ul className="worker-dock__list">
            {rows.map((row, index) => {
              const detail = workerDockRowDetail(row);
              const time = workerDockRowTime(row, nowMs);
              return (
                <li key={row.key}>
                  <button
                    ref={index === 0 ? firstRowRef : undefined}
                    type="button"
                    className="worker-dock__row"
                    data-worker-dock-row={row.key}
                    data-worker-dock-state={row.state}
                    data-worker-dock-expanded={
                      selectedKey === row.key ? "true" : undefined
                    }
                    data-action="open-subagent"
                    aria-label={[
                      row.title,
                      row.stateLabel,
                      row.detail,
                      row.facts,
                    ]
                      .filter(Boolean)
                      .join(" · ")}
                    onClick={() => onOpen(row.subagent)}
                  >
                    <WorkerGlyph glyph={row.glyph} />
                    <span className="worker-dock__row-body">
                      <span className="worker-dock__row-title">{row.title}</span>
                      {detail ? (
                        <span className="worker-dock__row-detail">{detail}</span>
                      ) : null}
                    </span>
                    <span className="worker-dock__row-time" aria-hidden="true">
                      {time}
                    </span>
                  </button>
                </li>
              );
            })}
          </ul>
        </div>
      ) : null}
      <button
        ref={pillRef}
        type="button"
        className="worker-dock__pill"
        data-worker-dock-pill
        aria-expanded={open}
        aria-controls={open ? listId : undefined}
        aria-label={workerDockPillLabel(summary)}
        onClick={(event) => {
          setMotion(event.detail !== 0);
          setExpanded((value) => !value);
        }}
        onKeyDown={(event) => {
          if (open && (event.key === "ArrowUp" || event.key === "ArrowDown")) {
            event.preventDefault();
            firstRowRef.current?.focus();
          }
        }}
      >
        <WorkerGlyph glyph={summary.topGlyph} chip />
        <span className="worker-dock__pill-title" data-worker-dock-pill-title>
          <span>{lead}</span>
          {rest.map((part, index) => (
            <span key={index}>{` · ${part}`}</span>
          ))}
        </span>
        <ChevronUpIcon
          aria-hidden
          width={12}
          height={12}
          className="worker-dock__chevron"
          data-expanded={open ? "true" : "false"}
        />
      </button>
    </div>
  );
}
