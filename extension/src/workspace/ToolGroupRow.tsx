import { useId, useState } from "react";
import { ChevronRightIcon } from "@radix-ui/react-icons";
import {
  toolGroupSummary,
  toolStatusWord,
  type ToolGroup,
  type ToolParts,
} from "./toolGroupModel";

/// One collapsed turn run of tool calls, the Codex app's
/// `17 tool calls · Terminal · /bin/zsh -c "..."` row. The group opens on
/// click or Ctrl+T, and each tool call inside starts collapsed.
export function ToolGroupRow({
  group,
  expanded,
  onToggle,
}: {
  group: ToolGroup;
  expanded: boolean;
  onToggle: () => void;
}) {
  const bodyId = useId();
  const summary = toolGroupSummary(group);
  return (
    <div
      className="tool-group"
      data-tool-group={group.key}
      data-tool-group-expanded={expanded ? "true" : "false"}
    >
      <button
        type="button"
        className="tool-group__trigger"
        data-action="toggle-tool-group"
        aria-expanded={expanded}
        aria-controls={expanded ? bodyId : undefined}
        title="Toggle tool calls (Ctrl+T or Alt+Shift+T)"
        onClick={onToggle}
      >
        <ChevronRightIcon
          aria-hidden
          width={12}
          height={12}
          className="tool-group__chevron"
          data-expanded={expanded ? "true" : "false"}
        />
        <span className="tool-group__count">{summary.countLabel}</span>
        <span className="tool-group__sep" aria-hidden="true">
          ·
        </span>
        <span className="tool-group__tool">{summary.tool}</span>
        {summary.preview ? (
          <>
            <span className="tool-group__sep" aria-hidden="true">
              ·
            </span>
            <span className="tool-group__preview">{summary.preview}</span>
          </>
        ) : null}
        {summary.failed > 0 ? (
          <span className="tool-group__failed">
            {summary.failed} failed
          </span>
        ) : null}
        <kbd className="tool-group__hint" aria-hidden="true">
          Ctrl+T
        </kbd>
      </button>
      {expanded ? (
        <div id={bodyId} className="tool-group__body" data-tool-group-body>
          {group.calls.map((call) => (
            <ToolCallRow
              key={call.message.id}
              messageId={call.message.id}
              parts={call.parts}
            />
          ))}
        </div>
      ) : null}
    </div>
  );
}

/// One tool call inside an open run. It starts collapsed as a single line
/// (`✓ Terminal /bin/zsh -c "..."`); clicking it opens the wrapped detail
/// box with the status word at the right of the header.
export function ToolCallRow({
  messageId,
  parts,
  defaultOpen = false,
}: {
  messageId: number;
  parts: ToolParts;
  defaultOpen?: boolean;
}) {
  const [open, setOpen] = useState(defaultOpen);
  const bodyId = useId();
  const status = toolStatusWord(parts.status);
  return (
    <div
      className="tool-call"
      data-tool-call={messageId}
      data-tool-status={parts.status}
      data-tool-call-expanded={open ? "true" : "false"}
    >
      <button
        type="button"
        className="tool-call__trigger"
        data-action="toggle-tool-call"
        aria-expanded={open}
        aria-controls={open ? bodyId : undefined}
        onClick={() => setOpen((value) => !value)}
      >
        <ChevronRightIcon
          aria-hidden
          width={11}
          height={11}
          className="tool-call__chevron"
          data-expanded={open ? "true" : "false"}
        />
        <span className="tool-call__marker" aria-hidden="true">
          {parts.marker}
        </span>
        {open ? null : <span className="sr-only">{status}.</span>}
        <span className="tool-call__name">{parts.displayName}</span>
        {open ? (
          <span className="tool-call__status">{status}</span>
        ) : parts.preview ? (
          <span className="tool-call__preview">{parts.preview}</span>
        ) : null}
      </button>
      {open ? (
        <pre id={bodyId} className="tool-call__body" data-tool-call-body>
          {parts.detail || parts.displayName}
        </pre>
      ) : null}
    </div>
  );
}
