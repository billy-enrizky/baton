import { ArrowTopRightIcon, Cross2Icon, QuoteIcon } from "@radix-ui/react-icons";
import {
  replyChipLabel,
  replyFirstLine,
  replyStripLabel,
  type ReplyQuote,
  type ReplyTarget,
} from "./replyQuote";

const showOriginalLabel = (snippet: string) =>
  snippet ? `Show the original message: ${snippet}` : "Show the original message";

/// "Replying to …" at the top of the message box: names the message the next
/// send answers, offers a jump back to it, and cancels the reply.
export function ReplyStrip({
  target,
  available,
  onReveal,
  onCancel,
}: {
  target: ReplyTarget;
  available: boolean;
  onReveal: (fromKeyboard: boolean) => void;
  onCancel: () => void;
}) {
  const label = replyStripLabel(target);
  const snippet = replyFirstLine(target.excerpt);
  return (
    <div className="reply-strip" data-reply-strip role="group" aria-label={label}>
      <QuoteIcon aria-hidden width={12} height={12} className="reply-strip__icon" />
      <span className="reply-strip__label">{label}</span>
      {available ? (
        <button
          type="button"
          className="reply-strip__excerpt"
          data-action="reveal-reply-target"
          title={showOriginalLabel(snippet)}
          aria-label={showOriginalLabel(snippet)}
          onMouseDown={(event) => event.preventDefault()}
          onClick={(event) => onReveal(event.detail === 0)}
        >
          {snippet ? <span className="reply-strip__snippet">{snippet}</span> : null}
          <ArrowTopRightIcon aria-hidden width={11} height={11} />
        </button>
      ) : (
        <span
          className="reply-strip__excerpt reply-strip__excerpt--unavailable"
          data-reply-unavailable
          title={snippet ? `Message unavailable: ${snippet}` : "Message unavailable"}
        >
          <span className="reply-strip__unavailable">Message unavailable</span>
          {snippet ? <span className="reply-strip__snippet">{snippet}</span> : null}
        </span>
      )}
      <button
        type="button"
        className="reply-strip__cancel"
        data-action="cancel-reply"
        aria-label="Cancel reply"
        title="Cancel reply"
        onMouseDown={(event) => event.preventDefault()}
        onClick={onCancel}
      >
        <Cross2Icon aria-hidden width={12} height={12} />
      </button>
    </div>
  );
}

/// The quote the agent received, shown to the user as one compact, muted line
/// beside their words.
export function ReplyQuoteChip({
  quote,
  className,
}: {
  quote: ReplyQuote;
  className?: string;
}) {
  const label = replyChipLabel(quote);
  const line = replyFirstLine(quote.excerpt);
  return (
    <div
      className={className ? `reply-quote ${className}` : "reply-quote"}
      data-reply-quote
      title={quote.excerpt || label}
    >
      <QuoteIcon aria-hidden width={11} height={11} className="reply-quote__icon" />
      <span className="reply-quote__label">{label}</span>
      {line ? <span className="reply-quote__excerpt">{line}</span> : null}
    </div>
  );
}
