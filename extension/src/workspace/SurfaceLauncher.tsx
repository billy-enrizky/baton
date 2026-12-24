import { useEffect, useRef } from "react";
import {
  ActivityLogIcon,
  BarChartIcon,
  ChatBubbleIcon,
  CodeIcon,
  FileIcon,
  InputIcon,
  LayersIcon,
} from "@radix-ui/react-icons";

export type SurfaceLauncherEntry = {
  id: string;
  label: string;
  badge: string;
};

function SurfaceIcon({ id }: { id: string }) {
  const props = { "aria-hidden": true, width: 14, height: 14 } as const;
  switch (id) {
    case "files":
      return <FileIcon {...props} />;
    case "changes":
      return <CodeIcon {...props} />;
    case "terminal":
      return <InputIcon {...props} />;
    case "worktrees":
      return <LayersIcon {...props} />;
    case "usage":
      return <BarChartIcon {...props} />;
    case "activity":
      return <ActivityLogIcon {...props} />;
    default:
      return <ChatBubbleIcon {...props} />;
  }
}

type SurfaceLauncherProps = {
  entries: SurfaceLauncherEntry[];
  onSelect: (id: string) => void;
  onClose: () => void;
};

/// T3 Code's right-panel empty state: a centered "Open a surface" list with
/// one key badge per surface. Escape closes it, and a badge key opens that
/// surface.
export function SurfaceLauncher({ entries, onSelect, onClose }: SurfaceLauncherProps) {
  const rootRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    rootRef.current?.focus();
  }, []);

  return (
    <div
      ref={rootRef}
      className="surface-launcher"
      tabIndex={-1}
      role="dialog"
      aria-label="Open a surface"
      data-surface-launcher
      onKeyDown={(event) => {
        if (event.key === "Escape") {
          event.preventDefault();
          onClose();
          return;
        }
        if (event.metaKey || event.ctrlKey || event.altKey) return;
        const key = event.key.toUpperCase();
        const match = entries.find((entry) => entry.badge === key);
        if (match) {
          event.preventDefault();
          onSelect(match.id);
        }
      }}
    >
      <h2 className="surface-launcher__heading">Open a surface</h2>
      <ul className="surface-launcher__list">
        {entries.map((entry) => (
          <li key={entry.id}>
            <button
              type="button"
              data-surface-entry={entry.id}
              onClick={() => onSelect(entry.id)}
            >
              <SurfaceIcon id={entry.id} />
              <span>{entry.label}</span>
              <kbd>{entry.badge}</kbd>
            </button>
          </li>
        ))}
      </ul>
    </div>
  );
}
