import type { ReactNode } from "react";

export type SpinnerProps = {
  className?: string;
  /** Accessible label when the spinner is the only loading signal. */
  label?: string;
};

/// One calm loading ring for every async surface. The outer box stays at a
/// fixed size so swapping an icon or button label never shifts layout.
export function Spinner({ className, label }: SpinnerProps) {
  return (
    <span
      className={className ? `spinner ${className}` : "spinner"}
      role={label ? "status" : undefined}
      aria-label={label}
      aria-hidden={label ? undefined : true}
      data-spinner=""
    >
      <span className="spinner__ring" aria-hidden="true" />
    </span>
  );
}

/// Spinner plus a busy label inside a button. Callers choose this branch only
/// while the action is in flight, and keep the button width stable by keeping
/// the label text nearby.
export function BusyLabel({ children }: { children: ReactNode }) {
  return (
    <span className="spinner-label">
      <Spinner />
      {children}
    </span>
  );
}

/// One loading row for panels and inline states. The spinner is always first,
/// and the live region announces the same sentence sighted users read.
export function LoadingLine({
  className = "workspace__detail",
  children,
}: {
  className?: string;
  children: ReactNode;
}) {
  return (
    <p className={`${className} loading-line`} role="status" aria-busy="true">
      <Spinner />
      {children}
    </p>
  );
}
