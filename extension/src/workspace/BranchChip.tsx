import { useEffect, useMemo, useRef, useState, type KeyboardEvent } from "react";
import {
  CheckIcon,
  ChevronDownIcon,
  CopyIcon,
  PlusIcon,
} from "@radix-ui/react-icons";
import {
  branchBlockers,
  branchRowBlocked,
  branchRowKey,
  branchRows,
  type BranchRow,
} from "./branchModel";
import type { GitBranchList } from "./catalog";
import { formatRelativeTime } from "./relativeTime";
import { Spinner } from "./Spinner";

function BranchIcon({ size = 12 }: { size?: number }) {
  return (
    <svg
      aria-hidden="true"
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="2"
      strokeLinecap="round"
      strokeLinejoin="round"
      className="branch-chip__icon"
    >
      <line x1="6" y1="3" x2="6" y2="15" />
      <circle cx="18" cy="6" r="3" />
      <circle cx="6" cy="18" r="3" />
      <path d="M18 9a9 9 0 0 1-9 9" />
    </svg>
  );
}

type BranchChipProps = {
  branch: string;
  open: boolean;
  list: GitBranchList | null;
  loading?: boolean;
  busy?: boolean;
  error: string | null;
  switchError?: string | null;
  onRetry?: () => void;
  onRetryLoad?: () => void;
  blockedReason?: string | null;
  onOpenChange: (open: boolean) => void;
  onSearch: (query: string) => void;
  onSelect: (row: BranchRow) => void;
};

export function BranchChip({
  branch,
  open,
  list,
  loading = false,
  busy = false,
  error,
  switchError = null,
  onRetry,
  onRetryLoad,
  blockedReason = null,
  onOpenChange,
  onSearch,
  onSelect,
}: BranchChipProps) {
  const [query, setQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);
  const [copied, setCopied] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const copyTimer = useRef<number | null>(null);
  const onSearchRef = useRef(onSearch);
  onSearchRef.current = onSearch;
  const restoreFocus = useRef(false);
  const rows = useMemo(() => branchRows(list, query), [list, query]);
  const blockers = useMemo(
    () => branchBlockers(list, blockedReason),
    [list, blockedReason],
  );
  const shown = branch || list?.current || "";
  const currentBranch = list?.current ?? null;
  const createLabel = (name: string) =>
    currentBranch ? `Create branch ${name} from ${currentBranch}` : `Create branch ${name}`;

  useEffect(() => {
    if (!open) return;
    setQuery("");
    setActiveIndex(0);
    searchRef.current?.focus();
  }, [open]);

  useEffect(() => {
    setActiveIndex(0);
  }, [query]);

  useEffect(() => {
    if (!open) {
      setCopied(false);
      return;
    }
    const trimmed = query.trim();
    const timer = window.setTimeout(
      () => onSearchRef.current(trimmed),
      trimmed ? 200 : 0,
    );
    return () => window.clearTimeout(timer);
  }, [open, query]);

  useEffect(
    () => () => {
      if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
    },
    [],
  );

  // A landed switch closes this popover from the parent while focus sits in
  // the menu, so return focus to the trigger; outside clicks handle their own.
  useEffect(() => {
    if (open || !restoreFocus.current) return;
    restoreFocus.current = false;
    if (triggerRef.current && !triggerRef.current.disabled) triggerRef.current.focus();
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onPointer = (event: globalThis.PointerEvent) => {
      if (rootRef.current && !rootRef.current.contains(event.target as Node)) {
        restoreFocus.current = false;
        onOpenChange(false);
      }
    };
    document.addEventListener("pointerdown", onPointer);
    return () => document.removeEventListener("pointerdown", onPointer);
  }, [open, onOpenChange]);

  function close() {
    restoreFocus.current = true;
    onOpenChange(false);
  }

  // Clearing a failure unmounts the Try again button that held focus, so a
  // retry click hands focus back to the search field and Escape and typing
  // keep working while the retry runs.
  function retryWithFocus(retry: (() => void) | undefined) {
    retry?.();
    searchRef.current?.focus();
  }

  function choose(row: BranchRow) {
    if (branchRowBlocked(row, blockers, busy)) return;
    if (row.kind === "local" && row.current) {
      close();
      return;
    }
    restoreFocus.current = true;
    onSelect(row);
  }

  async function copyBranch(name: string) {
    if (!navigator.clipboard) return;
    try {
      await navigator.clipboard.writeText(name);
      setCopied(true);
      if (copyTimer.current !== null) window.clearTimeout(copyTimer.current);
      copyTimer.current = window.setTimeout(() => setCopied(false), 1500);
    } catch {
      setCopied(false);
    }
  }

  function onSearchKeyDown(event: KeyboardEvent<HTMLInputElement>) {
    if (event.key === "Escape") {
      event.preventDefault();
      close();
      return;
    }
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setActiveIndex((index) => Math.min(index + 1, Math.max(rows.length - 1, 0)));
      return;
    }
    if (event.key === "ArrowUp") {
      event.preventDefault();
      setActiveIndex((index) => Math.max(index - 1, 0));
      return;
    }
    if (event.key === "Enter") {
      if (event.nativeEvent.isComposing) return;
      event.preventDefault();
      const row = rows[activeIndex];
      if (row) choose(row);
    }
  }

  const loadError = blockers.blocker ? null : error;
  const hint =
    blockers.blocker ??
    loadError ??
    (loading ? "Loading branches..." : null);

  return (
    <div className="branch-chip" ref={rootRef} data-branch-chip>
      <button
        ref={triggerRef}
        type="button"
        className="branch-chip__trigger"
        data-action="open-branch-menu"
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={`Switch branch: ${shown}`}
        title={blockers.blocker ?? shown}
        disabled={busy}
        aria-busy={busy || undefined}
        onClick={() => onOpenChange(!open)}
      >
        {busy ? <Spinner /> : <BranchIcon />}
        <span className="branch-chip__label">{shown}</span>
        <ChevronDownIcon aria-hidden width={12} height={12} className="branch-chip__chevron" />
      </button>
      {open ? (
        <div
          className="branch-chip__menu"
          role="dialog"
          aria-label="Switch branch"
          data-branch-menu
          onKeyDown={(event) => {
            if (event.key === "Escape") {
              event.preventDefault();
              close();
            }
          }}
        >
          <input
            ref={searchRef}
            className="branch-chip__search"
            type="search"
            name="branchSearch"
            data-branch-search
            role="combobox"
            aria-label="Search branches"
            aria-expanded="true"
            aria-controls="branch-options"
            aria-autocomplete="list"
            aria-activedescendant={
              rows[activeIndex] ? `branch-option-${activeIndex}` : undefined
            }
            placeholder="Search branches"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
            onInput={(event) => setQuery(event.currentTarget.value)}
            onKeyDown={onSearchKeyDown}
            autoComplete="off"
            spellCheck={false}
          />
          <div
            className="branch-chip__options"
            id="branch-options"
            role="listbox"
            aria-label="Branches"
          >
            {rows.map((row, index) => {
              const active = index === activeIndex;
              const current = row.kind === "local" && row.current;
              const blocked = branchRowBlocked(row, blockers, busy);
              const label =
                row.kind === "create"
                  ? createLabel(row.name)
                  : row.kind === "remote"
                    ? `Create ${row.localName} from ${row.name}`
                    : row.name;
              const title =
                row.kind === "local"
                  ? row.upstream
                    ? `${row.name} tracks ${row.upstream}`
                    : row.name
                  : row.kind === "remote"
                    ? `Create ${row.localName} from ${row.name}`
                    : createLabel(row.name);
              const meta =
                row.kind === "local"
                  ? current || row.committedAt === null
                    ? ""
                    : formatRelativeTime(new Date(row.committedAt * 1000).toISOString())
                  : row.kind === "remote"
                    ? "remote"
                    : "";
              return (
                <div
                  key={branchRowKey(row)}
                  id={`branch-option-${index}`}
                  role="option"
                  aria-selected={active}
                  aria-label={label}
                  aria-disabled={blocked ? "true" : undefined}
                  className="branch-chip__option"
                  data-action={row.kind === "create" ? "create-branch" : "switch-branch"}
                  data-branch-kind={row.kind}
                  data-branch-option={row.name}
                  data-branch-current={current ? "true" : undefined}
                  data-active={active ? "true" : undefined}
                  title={title}
                  onMouseEnter={() => setActiveIndex(index)}
                  onClick={() => choose(row)}
                >
                  {row.kind === "create" ? (
                    <PlusIcon aria-hidden width={12} height={12} />
                  ) : null}
                  <span className="branch-chip__option-label">
                    {row.kind === "create" ? createLabel(row.name) : row.name}
                  </span>
                  {meta ? <span className="branch-chip__meta">{meta}</span> : null}
                  {current ? (
                    <button
                      type="button"
                      className="branch-chip__copy"
                      data-action="copy-branch"
                      aria-label={copied ? "Copied" : "Copy branch name"}
                      title={copied ? "Copied" : "Copy branch name"}
                      onClick={(event) => {
                        event.stopPropagation();
                        void copyBranch(row.name);
                      }}
                    >
                      {copied ? (
                        <CheckIcon aria-hidden width={12} height={12} />
                      ) : (
                        <CopyIcon aria-hidden width={12} height={12} />
                      )}
                    </button>
                  ) : null}
                  {current ? <CheckIcon aria-hidden width={12} height={12} /> : null}
                </div>
              );
            })}
          </div>
          {rows.length === 0 && !loading && !error && !blockers.blocker && list ? (
            <p className="branch-chip__empty">No branches match.</p>
          ) : null}
          {switchError ? (
            <div
              className="session-error session-error--branch"
              role="alert"
              data-branch-switch-error
            >
              <span>{switchError}</span>
              {onRetry ? (
                <button
                  type="button"
                  className="session-error__retry"
                  data-action="retry-branch-switch"
                  onClick={() => retryWithFocus(onRetry)}
                >
                  Try again
                </button>
              ) : null}
            </div>
          ) : null}
          <p
            className={loading ? "branch-chip__hint loading-line" : "branch-chip__hint"}
            data-branch-hint
            data-branch-error={loadError ? "true" : undefined}
            role={loadError ? "alert" : loading ? "status" : undefined}
            aria-busy={loading || undefined}
          >
            {loading ? <Spinner /> : null}
            {hint}
            {loadError && onRetryLoad ? (
              <button
                type="button"
                className="session-error__retry"
                data-action="retry-branch-list"
                onClick={() => retryWithFocus(onRetryLoad)}
              >
                Try again
              </button>
            ) : null}
          </p>
        </div>
      ) : null}
    </div>
  );
}
