import { useId, useState } from "react";
import { CodeIcon, CopyIcon, EyeOpenIcon, ExternalLinkIcon } from "@radix-ui/react-icons";
import { BusyLabel } from "./Spinner";
import {
  sliderValueText,
  type UiBlock,
  type UiButton,
  type UiSpec,
} from "./uiModel";

export type RichUiHandlers = {
  onUsePrompt?: (prompt: string) => void;
  onOpenUrl?: (url: string) => unknown;
};

/// What an open-URL button handler returns. A plain boolean keeps the short
/// notice path; an object adds the plain failure and the Try again that
/// replays the stored action payload.
export type RichOpenUrlResult =
  | boolean
  | {
      ok: boolean;
      message?: string;
      retry?: () => Promise<RichOpenUrlResult> | RichOpenUrlResult;
    };

type RichOpenUrlOutcome = {
  ok: boolean;
  message: string;
  retry: (() => Promise<RichOpenUrlResult> | RichOpenUrlResult) | null;
};

function readOpenUrlResult(value: unknown): RichOpenUrlOutcome {
  if (value !== null && typeof value === "object" && "ok" in value) {
    const outcome = value as {
      ok?: unknown;
      message?: unknown;
      retry?: unknown;
    };
    const ok = outcome.ok === true;
    return {
      ok,
      message:
        typeof outcome.message === "string" && outcome.message.trim() !== ""
          ? outcome.message
          : ok
            ? "Opened in a new tab"
            : "Could not open the tab",
      retry:
        !ok && typeof outcome.retry === "function"
          ? (outcome.retry as () => Promise<RichOpenUrlResult> | RichOpenUrlResult)
          : null,
    };
  }
  return {
    ok: value !== false,
    message: value === false ? "Could not open the tab" : "Opened in a new tab",
    retry: null,
  };
}

function colorVar(index: number): string {
  return `var(--chart-${(index % 8) + 1})`;
}

/// One declared `ui` card: stats, checklist, progress, slider, callout, and
/// button blocks rendered with native controls. State (checked items, slider
/// positions) lives in this component, not in the model output.
export function RichUiBlock({
  spec,
  source,
  onUsePrompt,
  onOpenUrl,
}: { spec: UiSpec; source: string } & RichUiHandlers) {
  const baseId = useId();
  const [showCode, setShowCode] = useState(false);
  const [checked, setChecked] = useState<Record<string, boolean>>({});
  const [sliders, setSliders] = useState<Record<number, number>>({});
  const [notice, setNotice] = useState("");
  const [busyButton, setBusyButton] = useState<string | null>(null);
  const [retry, setRetry] = useState<{
    run: () => Promise<RichOpenUrlResult> | RichOpenUrlResult;
  } | null>(null);

  const showOpenUrlResult = (value: unknown) => {
    const outcome = readOpenUrlResult(value);
    setNotice(outcome.message);
    setRetry(outcome.retry ? { run: outcome.retry } : null);
  };

  const retryOpenUrl = async () => {
    if (!retry || busyButton !== null) return;
    const action = retry;
    setBusyButton("retry");
    setNotice("");
    setRetry(null);
    try {
      showOpenUrlResult(await action.run());
    } catch {
      setNotice("Could not open the tab");
      setRetry(action);
    } finally {
      setBusyButton(null);
    }
  };

  const updateSlider = (index: number, raw: string) => {
    const next = Number(raw);
    if (!Number.isFinite(next)) return;
    setSliders((current) => (current[index] === next ? current : { ...current, [index]: next }));
  };

  const runButton = async (button: UiButton, key: string) => {
    if (busyButton !== null) return;
    setBusyButton(key);
    setNotice("");
    setRetry(null);
    try {
      if (button.action === "prompt") {
        if (!onUsePrompt) return;
        onUsePrompt(button.value);
        setNotice("Added to the composer");
        return;
      }
      if (button.action === "url") {
        if (!onOpenUrl) return;
        showOpenUrlResult(await onOpenUrl(button.value));
        return;
      }
      if (!navigator.clipboard) {
        setNotice("Copy unavailable");
        return;
      }
      await navigator.clipboard.writeText(button.value);
      setNotice("Copied");
    } catch {
      setNotice(button.action === "url" ? "Could not open the tab" : "Copy failed");
      setRetry(null);
    } finally {
      setBusyButton(null);
    }
  };

  const renderBlock = (block: UiBlock, blockIndex: number) => {
    if (block.type === "stats") {
      return (
        <div className="rich-stats" data-rich-ui="stats">
          {block.title ? <h4 className="rich-ui__title">{block.title}</h4> : null}
          <div className="rich-stats__grid">
            {block.items.map((item, index) => (
              <div key={`${item.label}-${index}`} className="rich-stat">
                <span className="rich-stat__label">
                  <span
                    className="rich-stat__swatch"
                    style={{ background: colorVar(index) }}
                    aria-hidden="true"
                  />
                  {item.label}
                </span>
                <strong className="rich-stat__value">{item.value}</strong>
                {item.hint ? <span className="rich-stat__hint">{item.hint}</span> : null}
              </div>
            ))}
          </div>
        </div>
      );
    }
    if (block.type === "checklist") {
      const done = block.items.filter((item, index) => checked[`${blockIndex}:${index}`] ?? item.done).length;
      return (
        <div className="rich-checklist" data-rich-ui="checklist">
          <div className="rich-ui__head">
            {block.title ? <h4 className="rich-ui__title">{block.title}</h4> : <span />}
            <span className="rich-ui__meta" data-rich-checklist-count>
              {done} of {block.items.length} done
            </span>
          </div>
          <ul className="rich-checklist__list">
            {block.items.map((item, index) => {
              const key = `${blockIndex}:${index}`;
              const isDone = checked[key] ?? item.done;
              return (
                <li key={key}>
                  <label className="rich-check" data-rich-check-row data-checked={isDone ? "true" : "false"}>
                    <input
                      type="checkbox"
                      className="rich-check__input"
                      data-rich-check={key}
                      checked={isDone}
                      onChange={() =>
                        setChecked((current) => ({ ...current, [key]: !isDone }))
                      }
                    />
                    <span className="rich-check__label">{item.label}</span>
                  </label>
                </li>
              );
            })}
          </ul>
        </div>
      );
    }
    if (block.type === "progress") {
      const total = block.segments.reduce((sum, segment) => sum + segment.value, 0) || 1;
      return (
        <div className="rich-progress" data-rich-ui="progress">
          {block.title ? <h4 className="rich-ui__title">{block.title}</h4> : null}
          <div
            className="rich-progress__bar"
            role="img"
            aria-label={`${block.title || "Breakdown"}: ${block.segments
              .map((segment) => `${segment.label} ${Math.round((segment.value / total) * 100)}%`)
              .join(", ")}`}
          >
            {block.segments.map((segment, index) => (
              <span
                key={`${segment.label}-${index}`}
                className="rich-progress__segment"
                style={{
                  width: `${(segment.value / total) * 100}%`,
                  background: colorVar(index),
                }}
              />
            ))}
          </div>
          <ul className="rich-progress__legend">
            {block.segments.map((segment, index) => (
              <li key={`${segment.label}-${index}`}>
                <span
                  className="rich-progress__swatch"
                  style={{ background: colorVar(index) }}
                  aria-hidden="true"
                />
                <span className="rich-progress__label">{segment.label}</span>
                <span className="rich-progress__value">
                  {Math.round((segment.value / total) * 100)}%
                </span>
              </li>
            ))}
          </ul>
        </div>
      );
    }
    if (block.type === "slider") {
      const value = sliders[blockIndex] ?? block.value;
      const stopLabels = block.labels;
      return (
        <div className="rich-slider" data-rich-ui="slider">
          <div className="rich-ui__head">
            <label className="rich-ui__title" htmlFor={`${baseId}-slider-${blockIndex}`}>
              {block.title || block.label}
            </label>
            <output className="rich-slider__value" data-rich-slider-value>
              {sliderValueText(block, value)}
            </output>
          </div>
          <input
            id={`${baseId}-slider-${blockIndex}`}
            type="range"
            className="rich-slider__input"
            data-rich-slider
            min={block.min}
            max={block.max}
            step={block.step}
            value={value}
            aria-label={block.label}
            aria-valuetext={sliderValueText(block, value)}
            onChange={(event) => updateSlider(blockIndex, event.target.value)}
            onInput={(event) => updateSlider(blockIndex, event.currentTarget.value)}
          />
          {stopLabels.length > 0 ? (
            <div className="rich-slider__scale" aria-hidden="true">
              <span>{stopLabels[0]?.text}</span>
              <span>{stopLabels[stopLabels.length - 1]?.text}</span>
            </div>
          ) : null}
          {block.caption ? <p className="rich-ui__caption">{block.caption}</p> : null}
        </div>
      );
    }
    if (block.type === "callout") {
      return (
        <div className={`rich-callout rich-callout--${block.tone}`} data-rich-ui="callout" data-rich-callout={block.tone}>
          <span className="rich-callout__mark" aria-hidden="true" />
          <div className="rich-callout__body">
            {block.title ? <h4 className="rich-callout__title">{block.title}</h4> : null}
            <p className="rich-callout__text">{block.text}</p>
          </div>
        </div>
      );
    }
    return (
      <div className="rich-buttons" data-rich-ui="buttons">
        {block.title ? <h4 className="rich-ui__title">{block.title}</h4> : null}
        <div className="rich-buttons__row">
          {block.items.map((button, index) => {
            const key = `${blockIndex}:${index}`;
            const unavailable =
              (button.action === "prompt" && !onUsePrompt) ||
              (button.action === "url" && !onOpenUrl);
            const busy = busyButton === key;
            return (
              <button
                key={`${button.label}-${index}`}
                type="button"
                className="rich-button"
                data-rich-action={button.action}
                data-rich-value={button.value}
                disabled={unavailable || busyButton !== null}
                aria-busy={busy || undefined}
                onClick={() => void runButton(button, key)}
              >
                {busy ? (
                  <BusyLabel>{button.label}</BusyLabel>
                ) : (
                  <>
                    {button.action === "url" ? (
                      <ExternalLinkIcon aria-hidden width={12} height={12} />
                    ) : button.action === "copy" ? (
                      <CopyIcon aria-hidden width={12} height={12} />
                    ) : null}
                    <span>{button.label}</span>
                  </>
                )}
              </button>
            );
          })}
        </div>
      </div>
    );
  };

  return (
    <figure className="rich-block rich-block--ui" data-rich-block="ui">
      <div className="rich-block__header">
        <span className="rich-block__label">Interactive</span>
        {spec.title ? <span className="rich-block__title">{spec.title}</span> : null}
        <button
          type="button"
          className="rich-block__toggle"
          data-action="toggle-rich-code"
          aria-expanded={showCode}
          onClick={() => setShowCode((value) => !value)}
        >
          {showCode ? (
            <EyeOpenIcon aria-hidden width={12} height={12} />
          ) : (
            <CodeIcon aria-hidden width={12} height={12} />
          )}
          {showCode ? "Show blocks" : "Show code"}
        </button>
      </div>
      {showCode ? (
        <pre className="rich-block__code">
          <code>{source}</code>
        </pre>
      ) : (
        <div className="rich-ui">
          {spec.blocks.map((block, index) => (
            <div key={index} className="rich-ui__block">
              {renderBlock(block, index)}
            </div>
          ))}
          <p
            className="rich-ui__notice"
            role="status"
            data-rich-notice
            data-tone={retry ? "error" : undefined}
          >
            <span>{notice}</span>
            {retry ? (
              <button
                type="button"
                className="session-error__retry"
                data-action="retry-rich-url"
                disabled={busyButton !== null}
                aria-busy={busyButton === "retry" || undefined}
                onClick={() => void retryOpenUrl()}
              >
                {busyButton === "retry" ? (
                  <BusyLabel>Opening...</BusyLabel>
                ) : (
                  "Try again"
                )}
              </button>
            ) : null}
          </p>
        </div>
      )}
    </figure>
  );
}
