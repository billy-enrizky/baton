import { useId, useState } from "react";
import { ChevronRightIcon, MagicWandIcon } from "@radix-ui/react-icons";
import { MessageBody } from "./MessageBody";

/// Orca's reasoning headlines: an open block claims nothing, an ended block
/// with no host-measured span reads `Thought`, and a live block is `Reasoning`.
export function reasoningHeadline(live: boolean) {
  return live ? "Reasoning" : "Thought";
}

/// One collapsible reasoning row. The trigger is a quiet muted line with the
/// disclosure chevron; the body reuses the transcript markdown renderer. A
/// live row starts open and streams plain text like the live answer.
export function ReasoningRow({
  messageId,
  text,
  live = false,
  sanitize,
  anchorKey,
}: {
  messageId?: number;
  text: string;
  live?: boolean;
  sanitize?: (html: string) => string;
  anchorKey?: string;
}) {
  const [open, setOpen] = useState(live);
  const bodyId = useId();
  const headline = reasoningHeadline(live);
  return (
    <div
      className="reasoning-row"
      data-reasoning-row={messageId}
      data-reasoning-live={live ? "true" : undefined}
      data-anchor-key={anchorKey}
    >
      <button
        type="button"
        className="reasoning-row__trigger"
        data-action="toggle-reasoning"
        aria-expanded={open}
        aria-controls={open ? bodyId : undefined}
        onClick={() => setOpen((value) => !value)}
      >
        <MagicWandIcon aria-hidden width={12} height={12} className="reasoning-row__icon" />
        <span className="reasoning-row__headline">{headline}</span>
        <ChevronRightIcon
          aria-hidden
          width={12}
          height={12}
          className="reasoning-row__chevron"
          data-expanded={open ? "true" : "false"}
        />
      </button>
      {open ? (
        <div id={bodyId} className="reasoning-row__body" data-reasoning-body>
          <MessageBody text={text} role="reasoning" live={live} sanitize={sanitize} />
        </div>
      ) : null}
    </div>
  );
}
