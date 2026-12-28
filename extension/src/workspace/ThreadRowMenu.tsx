import { useEffect, useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import { createPortal } from "react-dom";
import { DotsHorizontalIcon, TrashIcon } from "@radix-ui/react-icons";

const MENU_WIDTH = 164;
const MENU_HEIGHT = 38;
const VIEWPORT_MARGIN = 8;

type ThreadRowMenuProps = {
  title: string;
  onDelete: (opener: HTMLElement) => void;
};

/// The row overflow menu. It portals a fixed-position popover so the sidebar
/// scroll container cannot clip it.
export function ThreadRowMenu({ title, onDelete }: ThreadRowMenuProps) {
  const [open, setOpen] = useState(false);
  const [position, setPosition] = useState({ left: 0, top: 0 });
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);

  function place() {
    const trigger = triggerRef.current;
    if (!trigger) return;
    const rect = trigger.getBoundingClientRect();
    const viewportWidth = window.innerWidth || 0;
    const viewportHeight = window.innerHeight || 0;
    const left = Math.max(
      VIEWPORT_MARGIN,
      Math.min(viewportWidth - MENU_WIDTH - VIEWPORT_MARGIN, rect.right - MENU_WIDTH),
    );
    const below = rect.bottom + 6;
    const top =
      below + MENU_HEIGHT > viewportHeight - VIEWPORT_MARGIN
        ? Math.max(VIEWPORT_MARGIN, rect.top - MENU_HEIGHT - 6)
        : below;
    setPosition({ left, top });
  }

  useLayoutEffect(() => {
    if (open) place();
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onPointer = (event: globalThis.PointerEvent) => {
      const target = event.target as Node;
      if (triggerRef.current?.contains(target) || menuRef.current?.contains(target)) return;
      setOpen(false);
    };
    const onDismiss = () => setOpen(false);
    document.addEventListener("pointerdown", onPointer);
    window.addEventListener("resize", onDismiss);
    window.addEventListener("scroll", onDismiss, true);
    return () => {
      document.removeEventListener("pointerdown", onPointer);
      window.removeEventListener("resize", onDismiss);
      window.removeEventListener("scroll", onDismiss, true);
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    menuRef.current?.querySelector<HTMLButtonElement>("[role='menuitem']")?.focus();
  }, [open]);

  function close() {
    setOpen(false);
    triggerRef.current?.focus();
  }

  function onTriggerKeyDown(event: KeyboardEvent<HTMLButtonElement>) {
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setOpen(true);
    } else if (event.key === "Escape" && open) {
      event.preventDefault();
      close();
    }
  }

  function onMenuKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    if (event.key === "Escape") {
      event.preventDefault();
      close();
    } else if (event.key === "Tab") {
      setOpen(false);
    }
  }

  return (
    <span className="thread-actions">
      <button
        ref={triggerRef}
        type="button"
        className="thread-actions__trigger"
        data-action="thread-actions"
        aria-label={`Thread actions for ${title}`}
        aria-haspopup="menu"
        aria-expanded={open}
        title="Thread actions"
        onClick={() => setOpen((current) => !current)}
        onKeyDown={onTriggerKeyDown}
      >
        <DotsHorizontalIcon aria-hidden width={14} height={14} />
      </button>
      {open
        ? createPortal(
            <div
              ref={menuRef}
              className="thread-actions-menu"
              role="menu"
              aria-label="Thread actions"
              data-thread-menu
              style={{
                left: `${position.left}px`,
                top: `${position.top}px`,
                width: `${MENU_WIDTH}px`,
              }}
              onKeyDown={onMenuKeyDown}
            >
              <button
                type="button"
                role="menuitem"
                className="thread-actions-menu__delete"
                data-action="delete-thread"
                onClick={() => {
                  setOpen(false);
                  if (triggerRef.current) onDelete(triggerRef.current);
                }}
              >
                <TrashIcon aria-hidden width={13} height={13} />
                Delete thread
              </button>
            </div>,
            document.body,
          )
        : null}
    </span>
  );
}
