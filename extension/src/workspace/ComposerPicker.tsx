import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { CheckIcon, MagnifyingGlassIcon } from "@radix-ui/react-icons";
import { BrandLogo } from "./BrandLogo";
import { Spinner } from "./Spinner";
import type { Harness, HarnessProfile } from "./catalog";
import { composerTriggerLabel, filterModelOptions } from "./composer";

type ComposerPickerProps = {
  harnesses: Harness[];
  harness: string;
  profiles: HarnessProfile[];
  profile: string;
  profileBusy?: boolean;
  profilesLoading?: boolean;
  model: string;
  models: string[];
  modelsLoading?: boolean;
  effort: string;
  efforts: string[];
  effortSupported: boolean;
  onOpen?: () => void;
  onHarness: (harness: Harness) => void;
  onProfile: (profile: string) => void;
  onModel: (model: string) => void;
  onEffort: (effort: string) => void;
};

function profileSubtext(entry: HarnessProfile): string {
  const parts: string[] = [];
  if (entry.codex_profile && entry.codex_profile !== entry.name) {
    parts.push(`codex: ${entry.codex_profile}`);
  }
  if (entry.status === "signed_out") parts.push("signed out");
  else if (entry.status === "cooling") parts.push("cooling");
  return parts.join(", ");
}

export function ComposerPicker({
  harnesses,
  harness,
  profiles,
  profile,
  profileBusy = false,
  profilesLoading = false,
  model,
  models,
  modelsLoading = false,
  effort,
  efforts,
  effortSupported,
  onOpen,
  onHarness,
  onProfile,
  onModel,
  onEffort,
}: ComposerPickerProps) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const onOpenRef = useRef(onOpen);
  onOpenRef.current = onOpen;

  const harnessLabel = harnesses.find((entry) => entry.id === harness)?.name ?? harness;
  const activeProfile = profile || "default";
  const labels = composerTriggerLabel({
    harness: harnessLabel,
    profile: activeProfile,
    model,
    effort,
  });
  const visibleModels = useMemo(() => filterModelOptions(models, query), [models, query]);

  useEffect(() => {
    if (!open) return;
    onOpenRef.current?.();
    searchRef.current?.focus();
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onPointer = (event: globalThis.PointerEvent) => {
      if (rootRef.current && !rootRef.current.contains(event.target as Node)) {
        setOpen(false);
        setQuery("");
        setActiveIndex(0);
      }
    };
    const onKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        setOpen(false);
        setQuery("");
        setActiveIndex(0);
        triggerRef.current?.focus();
      }
    };
    document.addEventListener("pointerdown", onPointer);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointer);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  function close() {
    setOpen(false);
    setQuery("");
    setActiveIndex(0);
    triggerRef.current?.focus();
  }

  function chooseModel(next: string) {
    onModel(next);
    if (!effortSupported) {
      close();
    }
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

  const ariaSummary = [
    `Harness ${labels.harness}`,
    labels.profile ? `profile ${labels.profile}` : "profile default",
    `model ${labels.model}`,
    `effort ${labels.effort || "default"}`,
  ].join(", ");

  return (
    <div className="composer-picker" ref={rootRef} data-composer-picker-root>
      <button
        ref={triggerRef}
        type="button"
        className="composer-picker__trigger"
        data-action="open-composer-picker"
        data-harness={harness}
        data-profile={activeProfile}
        data-model={model}
        data-effort={effort}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={ariaSummary}
        aria-busy={modelsLoading || profileBusy || profilesLoading || undefined}
        title={
          effortSupported && efforts.length > 1
            ? "Shift+Up or Shift+Down changes effort"
            : undefined
        }
        onClick={() => setOpen((value) => !value)}
      >
        {modelsLoading || profileBusy || profilesLoading ? (
          <Spinner />
        ) : (
          <BrandLogo id={harness} size={12} />
        )}
        <span className="composer-picker__trigger-harness">{labels.harness}</span>
        {labels.profile ? (
          <span className="composer-picker__trigger-profile" data-picker-trigger-profile>
            {labels.profile}
          </span>
        ) : null}
        <span className="composer-picker__trigger-model">{labels.model}</span>
        {labels.effort ? (
          <span className="composer-picker__trigger-effort">{labels.effort}</span>
        ) : null}
      </button>
      {open ? (
        <div
          className="composer-picker__popover"
          role="dialog"
          aria-label="Harness, profile, model, and effort"
          data-composer-picker
          onKeyDown={(event) => {
            if (event.key === "Escape") {
              event.preventDefault();
              close();
            }
          }}
        >
          <div className="composer-picker__column composer-picker__harnesses">
            <div className="composer-picker__col-head">
              <span>Harness</span>
            </div>
            <div className="composer-picker__list" role="listbox" aria-label="Harness">
              {harnesses.length === 0 ? (
                <p
                  className="composer-picker__empty loading-line"
                  role="status"
                  aria-busy="true"
                >
                  <Spinner />
                  Loading harnesses...
                </p>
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
                    <span className="composer-picker__row-label">
                      <BrandLogo id={entry.id} size={12} />
                      {entry.name}
                    </span>
                    {entry.id === harness ? (
                      <CheckIcon aria-hidden width={12} height={12} />
                    ) : null}
                  </button>
                ))
              )}
            </div>
          </div>
          <div className="composer-picker__column composer-picker__profiles">
            <div className="composer-picker__col-head">
              <span>Profile</span>
              {profileBusy ? (
                <span
                  className="composer-picker__col-meta loading-line"
                  role="status"
                  aria-busy="true"
                >
                  <Spinner />
                  Switching...
                </span>
              ) : profilesLoading ? (
                <span
                  className="composer-picker__col-meta loading-line"
                  role="status"
                  aria-busy="true"
                >
                  <Spinner />
                  Loading...
                </span>
              ) : null}
            </div>
            <div className="composer-picker__list" role="listbox" aria-label="Profile">
              {profilesLoading && profiles.length === 0 ? (
                <p
                  className="composer-picker__empty loading-line"
                  role="status"
                  aria-busy="true"
                >
                  <Spinner />
                  Loading profiles...
                </p>
              ) : profiles.length === 0 ? (
                <p className="composer-picker__empty">Default profile</p>
              ) : (
                profiles.map((entry) => {
                  const selected = entry.name === activeProfile;
                  const subtext = profileSubtext(entry);
                  const cooling = entry.status === "cooling";
                  const blocked = profileBusy || cooling;
                  return (
                    <button
                      key={entry.name}
                      type="button"
                      role="option"
                      aria-selected={selected}
                      aria-disabled={blocked ? "true" : undefined}
                      data-picker-profile={entry.name}
                      data-profile-status={entry.status}
                      disabled={cooling}
                      title={entry.description || entry.name}
                      className="composer-picker__row composer-picker__row--profile"
                      onClick={() => {
                        if (selected || blocked) return;
                        onProfile(entry.name);
                        setQuery("");
                        setActiveIndex(0);
                        searchRef.current?.focus();
                      }}
                    >
                      <span className="composer-picker__row-stack">
                        <span className="composer-picker__row-label">{entry.name}</span>
                        {subtext ? (
                          <span className="composer-picker__row-sub">{subtext}</span>
                        ) : null}
                      </span>
                      {selected ? (
                        <CheckIcon aria-hidden width={12} height={12} />
                      ) : null}
                    </button>
                  );
                })
              )}
            </div>
          </div>
          <div className="composer-picker__column composer-picker__models">
            <div className="composer-picker__col-head">
              <span>Model</span>
              <span className="composer-picker__col-meta">{activeProfile}</span>
            </div>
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
            {modelsLoading || models.length === 0 ? (
              <p
                className="composer-picker__empty loading-line"
                role="status"
                aria-busy="true"
              >
                <Spinner />
                Loading models...
              </p>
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
            <div className="composer-picker__col-head">
              <span>Effort</span>
              <span className="composer-picker__col-meta" title={model || "default"}>
                {model || "default"}
              </span>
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
