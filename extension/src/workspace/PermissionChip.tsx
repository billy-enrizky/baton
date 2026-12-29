import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import {
  CheckIcon,
  ChevronDownIcon,
  EyeOpenIcon,
  LockClosedIcon,
  LockOpen1Icon,
  Pencil2Icon,
} from "@radix-ui/react-icons";
import {
  permissionHint,
  permissionOption,
  permissionOptionsForCeiling,
  type PermissionMode,
} from "./permissions";
import { Spinner } from "./Spinner";

const permissionIcons = {
  plan: EyeOpenIcon,
  default: LockClosedIcon,
  acceptEdits: Pencil2Icon,
  bypassPermissions: LockOpen1Icon,
} as const;

type PermissionChipProps = {
  mode: string;
  ceiling: string;
  busy?: boolean;
  onSelect: (mode: PermissionMode) => void;
};

export function PermissionChip({ mode, ceiling, busy = false, onSelect }: PermissionChipProps) {
  const [open, setOpen] = useState(false);
  const [preview, setPreview] = useState<string | null>(null);
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const current = permissionOption(mode);
  const options = permissionOptionsForCeiling(ceiling);
  const CurrentIcon = permissionIcons[current.mode];
  const shown = preview ?? current.mode;

  useEffect(() => {
    if (!open) return;
    const selected = menuRef.current?.querySelector<HTMLButtonElement>(
      `[data-permission-option="${current.mode}"]:not([disabled])`,
    );
    const first = menuRef.current?.querySelector<HTMLButtonElement>(
      "[data-permission-option]:not([disabled])",
    );
    (selected ?? first)?.focus();
  }, [open, current.mode]);

  useEffect(() => {
    if (!open) return;
    const onPointer = (event: globalThis.PointerEvent) => {
      if (rootRef.current && !rootRef.current.contains(event.target as Node)) {
        setOpen(false);
        setPreview(null);
      }
    };
    document.addEventListener("pointerdown", onPointer);
    return () => document.removeEventListener("pointerdown", onPointer);
  }, [open]);

  function close() {
    setOpen(false);
    setPreview(null);
    triggerRef.current?.focus();
  }

  function onMenuKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (event.key === "Escape") {
      event.preventDefault();
      close();
      return;
    }
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    const items = Array.from(
      event.currentTarget.querySelectorAll<HTMLButtonElement>(
        "[data-permission-option]:not([disabled])",
      ),
    );
    if (items.length === 0) return;
    const index = items.indexOf(document.activeElement as HTMLButtonElement);
    const step = event.key === "ArrowDown" ? 1 : items.length - 1;
    event.preventDefault();
    items[(index + step) % items.length]?.focus();
  }

  return (
    <div className="permission-chip" ref={rootRef} data-permission-root>
      <button
        ref={triggerRef}
        type="button"
        className="permission-chip__trigger"
        data-action="open-permission-menu"
        data-permission={current.mode}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={`Permissions: ${current.label}. ${current.description}`}
        disabled={busy}
        aria-busy={busy || undefined}
        onClick={() => setOpen((value) => !value)}
      >
        {busy ? <Spinner /> : <CurrentIcon aria-hidden width={12} height={12} />}
        <span>{current.label}</span>
        <ChevronDownIcon aria-hidden width={12} height={12} />
      </button>
      {open ? (
        <div
          ref={menuRef}
          className="permission-chip__menu"
          role="dialog"
          aria-label="Permissions"
          data-permission-menu
          onKeyDown={onMenuKeyDown}
        >
          <p className="permission-chip__title">Permissions</p>
          <div className="permission-chip__options" role="radiogroup" aria-label="Permissions">
            {options.map((option) => {
              const OptionIcon = permissionIcons[option.mode];
              const disabled = Boolean(option.disabledReason);
              return (
                <button
                  key={option.mode}
                  type="button"
                  role="radio"
                  aria-checked={option.mode === current.mode}
                  aria-label={option.label}
                  className="permission-chip__option"
                  data-permission-option={option.mode}
                  data-disabled-reason={option.disabledReason}
                  disabled={disabled}
                  onMouseEnter={() => setPreview(option.mode)}
                  onMouseLeave={() => setPreview(null)}
                  onFocus={() => setPreview(option.mode)}
                  onBlur={() => setPreview(null)}
                  onClick={() => {
                    if (option.mode !== current.mode) onSelect(option.mode);
                    close();
                  }}
                >
                  <OptionIcon aria-hidden width={14} height={14} />
                  <span className="permission-chip__option-label">{option.label}</span>
                  {option.mode === current.mode ? (
                    <CheckIcon aria-hidden width={12} height={12} />
                  ) : null}
                </button>
              );
            })}
          </div>
          <p className="permission-chip__hint" data-permission-hint>
            {permissionHint(options, shown)}
          </p>
        </div>
      ) : null}
    </div>
  );
}
