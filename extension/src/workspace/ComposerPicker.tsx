import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { CheckIcon, CubeIcon, MagnifyingGlassIcon } from "@radix-ui/react-icons";
import type { Harness } from "./catalog";
import { composerTriggerLabel, filterModelOptions } from "./composer";

type ComposerPickerProps = {
  harnesses: Harness[];
  harness: string;
  model: string;
  models: string[];
  effort: string;
  efforts: string[];
  effortSupported: boolean;
  onHarness: (harness: Harness) => void;
  onModel: (model: string) => void;
  onEffort: (effort: string) => void;
};

export function ComposerPicker({
  harnesses,
  harness,
  model,
  models,
  effort,
  efforts,
  effortSupported,
  onHarness,
  onModel,
  onEffort,
}: ComposerPickerProps) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);

  const harnessLabel = harnesses.find((entry) => entry.id === harness)?.name ?? harness;
  const labels = composerTriggerLabel({ harness: harnessLabel, model, effort });
  const visibleModels = useMemo(() => filterModelOptions(models, query), [models, query]);

  useEffect(() => {
    if (!open) return;
    searchRef.current?.focus();
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onPointer = (event: globalThis.PointerEvent) => {
      if (rootRef.current && !rootRef.current.contains(event.target as Node)) {
        setOpen(false);
        setQuery("");
      }
    };
    document.addEventListener("pointerdown", onPointer);
    return () => document.removeEventListener("pointerdown", onPointer);
  }, [open]);

  function close() {
    setOpen(false);
    setQuery("");
    setActiveIndex(0);
    triggerRef.current?.focus();
  }

  function chooseModel(next: string) {
    onModel(next);
    close();
  }

  function chooseEffort(next: string) {
    onEffort(next);
    close();
  }

  function onSearchKeyDown(event: KeyboardEvent<HTMLInputElement>) {
    if (event.key === "Escape") {
      event.preventDefault();
      close();
      return;
    }
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setActiveIndex((index) =>
        Math.min(index + 1, Math.max(visibleModels.length - 1, 0)),
      );
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      setActiveIndex((index) => Math.max(index - 1, 0));
      return;
    }
    if (event.key === "Enter") {
      const choice = visibleModels[activeIndex] ?? visibleModels[0];
      if (choice) {
        event.preventDefault();
        chooseModel(choice);
      }
    }
  }

  return (
    <div className="composer-picker" ref={rootRef} data-composer-picker-root>
      <button
        ref={triggerRef}
        type="button"
        className="composer-picker__trigger"
        data-action="open-composer-picker"
        data-harness={harness}
        data-model={model}
        data-effort={effort}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={`Harness ${labels.harness}, model ${labels.model}, effort ${labels.effort || "default"}`}
        onClick={() => setOpen((value) => !value)}
      >
        <CubeIcon aria-hidden width={12} height={12} />
        <span className="composer-picker__trigger-harness">{labels.harness}</span>
        <span className="composer-picker__trigger-model">{labels.model}</span>
        {labels.effort ? (
          <span className="composer-picker__trigger-effort">{labels.effort}</span>
        ) : null}
      </button>
      {open ? (
        <div
          className="composer-picker__popover"
          role="dialog"
          aria-label="Harness, model, and effort"
          data-composer-picker
          onKeyDown={(event) => {
            if (event.key === "Escape") {
              event.preventDefault();
              close();
            }
          }}
        >
          <div
            className="composer-picker__column composer-picker__harnesses"
            role="listbox"
            aria-label="Harness"
          >
            {harnesses.length === 0 ? (
              <p className="composer-picker__empty">Loading harnesses...</p>
            ) : (
              harnesses.map((entry) => (
                <button
                  key={entry.id}
                  type="button"
                  role="option"
                  aria-selected={entry.id === harness}
                  data-picker-harness={entry.id}
                  className="composer-picker__row"
                  onClick={() => {
                    onHarness(entry);
                    setQuery("");
                    setActiveIndex(0);
                  }}
                >
                  <span className="composer-picker__row-label">{entry.name}</span>
                  {entry.id === harness ? (
                    <CheckIcon aria-hidden width={12} height={12} />
                  ) : null}
                </button>
              ))
            )}
          </div>
          <div className="composer-picker__column composer-picker__models">
            <label className="composer-picker__search">
              <MagnifyingGlassIcon aria-hidden width={13} height={13} />
              <input
                ref={searchRef}
                type="search"
                name="composerModelQuery"
                placeholder="Search models..."
                aria-label="Search models"
                value={query}
                onChange={(event) => {
                  setQuery(event.target.value);
                  setActiveIndex(0);
                }}
                onKeyDown={onSearchKeyDown}
              />
            </label>
            {models.length === 0 ? (
              <p className="composer-picker__empty">Loading models...</p>
            ) : visibleModels.length === 0 ? (
              <p className="composer-picker__empty">No models match this search.</p>
            ) : (
              <ul className="composer-picker__list" role="listbox" aria-label="Model">
                {visibleModels.map((entry, index) => (
                  <li key={entry}>
                    <button
                      type="button"
                      role="option"
                      aria-selected={entry === model}
                      data-picker-model={entry}
                      data-active={index === activeIndex ? "true" : undefined}
                      className="composer-picker__row"
                      onMouseEnter={() => setActiveIndex(index)}
                      onClick={() => chooseModel(entry)}
                    >
                      <span className="composer-picker__row-label">{entry}</span>
                      {entry === model ? (
                        <CheckIcon aria-hidden width={12} height={12} />
                      ) : null}
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </div>
          <div className="composer-picker__column composer-picker__efforts">
            <div className="composer-picker__effort-head">
              <span>Effort</span>
              <span className="composer-picker__effort-model">{model || "default"}</span>
            </div>
            {effortSupported ? (
              <div
                className="composer-picker__effort-list"
                role="listbox"
                aria-label="Effort"
              >
                {efforts.map((entry) => (
                  <button
                    key={entry}
                    type="button"
                    role="option"
                    aria-selected={entry === effort}
                    data-picker-effort={entry}
                    className="composer-picker__row"
                    onClick={() => chooseEffort(entry)}
                  >
                    <span className="composer-picker__row-label">{entry}</span>
                    {entry === effort ? (
                      <CheckIcon aria-hidden width={12} height={12} />
                    ) : null}
                  </button>
                ))}
              </div>
            ) : (
              <p className="composer-picker__empty">No effort levels</p>
            )}
          </div>
        </div>
      ) : null}
    </div>
  );
}
