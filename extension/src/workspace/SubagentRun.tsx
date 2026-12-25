import { useId, useState } from "react";
import { ChevronRightIcon } from "@radix-ui/react-icons";
import type { Subagent } from "./catalog";
import { WorkerGlyph } from "./WorkerGlyph";
import {
  subagentRunName,
  subagentRunRowTime,
  subagentRunStateWord,
  subagentRunSummary,
  type TurnSubagentRun,
} from "./subagentRunModel";
import { formatTurnDuration } from "./turnStatus";
import type { WorkerDockRow } from "./workerDockModel";

function rowWords(row: WorkerDockRow, listed: boolean) {
  const parsed = subagentRunName(row.subagent.name);
  const kind = !listed || parsed.kind !== null || parsed.name === null ? "Subagent" : null;
  const words = [kind, parsed.name].filter(Boolean).join(" ") || "Subagent";
  return { kind, name: parsed.name, words };
}

/// One subagent in the transcript: kind and name, its state until it finishes,
/// a disclosure with what it did, and the way into the existing detail sheet.
function SubagentRunRow({
  row,
  listed,
  nowMs,
  selected,
  onOpen,
}: {
  row: WorkerDockRow;
  listed: boolean;
  nowMs: number;
  selected: boolean;
  onOpen: (subagent: Subagent) => void;
}) {
  const [open, setOpen] = useState(false);
  const detailsId = useId();
  const { kind, name, words } = rowWords(row, listed);
  const stateWord = subagentRunStateWord(row);
  const time = subagentRunRowTime(row, nowMs);
  const label = [words, stateWord, row.detail, row.facts].filter(Boolean).join(" · ");
  const footer = [row.facts, time].filter(Boolean).join(" · ");

  return (
    <div className="subagent-run__item">
      <button
        type="button"
        className="subagent-run__trigger"
        data-subagent-run-row={row.key}
        data-subagent-run-state={row.state}
        data-subagent-run-selected={selected ? "true" : undefined}
        aria-expanded={open}
        aria-controls={open ? detailsId : undefined}
        aria-label={label}
        onClick={() => setOpen((value) => !value)}
      >
        <WorkerGlyph glyph={row.glyph} />
        <span className="subagent-run__words">
          {kind ? <span className="subagent-run__kind">{kind}</span> : null}
          {name ? (
            <span className="subagent-run__name" title={name}>
              {name}
            </span>
          ) : null}
          {stateWord ? (
            <span className="subagent-run__state" data-state={row.state}>
              {stateWord}
            </span>
          ) : null}
        </span>
        {row.state === "running" && time ? (
          <span className="subagent-run__time" aria-hidden="true">
            {time}
          </span>
        ) : null}
        <ChevronRightIcon
          aria-hidden
          width={12}
          height={12}
          className="subagent-run__chevron"
          data-expanded={open ? "true" : "false"}
        />
      </button>
      {open ? (
        <div
          id={detailsId}
          className="subagent-run__details"
          data-subagent-run-details={row.key}
        >
          <p className="subagent-run__detail">
            {row.detail ?? "No detail was reported for this subagent."}
          </p>
          <div className="subagent-run__footer">
            <span className="subagent-run__facts">{footer}</span>
            <button
              type="button"
              className="subagent-run__open"
              data-action="open-subagent"
              aria-label={`Open ${words}`}
              onClick={() => onOpen(row.subagent)}
            >
              Open
            </button>
          </div>
        </div>
      ) : null}
    </div>
  );
}

/// A turn's subagent roster in the transcript, following Orca: a lone child is
/// its own row; a group is one summary line, closed until the reader opens it.
export function SubagentRun({
  run,
  nowMs,
  selectedKey,
  onOpen,
}: {
  run: TurnSubagentRun;
  nowMs: number;
  selectedKey: string | null;
  onOpen: (subagent: Subagent) => void;
}) {
  const [open, setOpen] = useState(false);
  const childrenId = useId();
  if (run.rows.length === 0) return null;
  const single = run.rows.length === 1 ? run.rows[0] : null;
  const summary = single === null ? subagentRunSummary(run.rows, nowMs) : null;

  if (single) {
    return (
      <div
        className="subagent-run"
        data-subagent-run
        data-subagent-run-turn={run.turn}
      >
        <SubagentRunRow
          row={single}
          listed={false}
          nowMs={nowMs}
          selected={selectedKey === single.key}
          onOpen={onOpen}
        />
      </div>
    );
  }

  if (!summary) return null;
  const duration =
    summary.durationSeconds === null
      ? null
      : formatTurnDuration(summary.durationSeconds);
  const label = [
    summary.headline,
    summary.verdict,
    summary.alert ? `+${summary.alert}` : null,
  ]
    .filter(Boolean)
    .join(" · ");

  return (
    <div
      className="subagent-run"
      data-subagent-run
      data-subagent-run-turn={run.turn}
      data-subagent-run-group
    >
      <button
        type="button"
        className="subagent-run__summary"
        data-subagent-run-summary
        data-subagent-run-state={summary.verdictState}
        aria-expanded={open}
        aria-controls={open ? childrenId : undefined}
        aria-label={label}
        onClick={() => setOpen((value) => !value)}
      >
        <WorkerGlyph glyph={summary.glyph} />
        <span className="subagent-run__words">
          <span className="subagent-run__headline">{summary.headline}</span>
          <span className="subagent-run__sep" aria-hidden="true">
            ·
          </span>
          <span
            className="subagent-run__verdict"
            data-state={summary.verdictState}
          >
            {summary.verdict}
          </span>
          {summary.alert ? (
            <span
              className="subagent-run__alert"
              data-state={summary.alertState ?? undefined}
            >
              +{summary.alert}
            </span>
          ) : null}
          {duration ? (
            <>
              <span className="subagent-run__sep" aria-hidden="true">
                ·
              </span>
              <span className="subagent-run__time" aria-hidden="true">
                {duration}
              </span>
            </>
          ) : null}
        </span>
        <ChevronRightIcon
          aria-hidden
          width={12}
          height={12}
          className="subagent-run__chevron"
          data-expanded={open ? "true" : "false"}
        />
      </button>
      {open ? (
        <div
          id={childrenId}
          className="subagent-run__children"
          data-subagent-run-children
        >
          {run.rows.map((row) => (
            <SubagentRunRow
              key={row.key}
              row={row}
              listed
              nowMs={nowMs}
              selected={selectedKey === row.key}
              onOpen={onOpen}
            />
          ))}
        </div>
      ) : null}
    </div>
  );
}
