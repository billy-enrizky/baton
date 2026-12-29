import { Spinner } from "./Spinner";

/// Layout-matched thread loading placeholder. The three rows match the final
/// thread row geometry so the list does not jump when the response arrives.
export function SidebarSkeleton() {
  return (
    <div
      className="sidebar__skeleton"
      role="status"
      aria-label="Loading threads"
      aria-busy="true"
      data-sidebar-skeleton
    >
      <Spinner className="sidebar__skeleton-spinner" />
      {[0, 1, 2].map((index) => (
        <span key={index} className="sidebar__skeleton-row" aria-hidden="true">
          <span className="sidebar__skeleton-line sidebar__skeleton-line--meta" />
          <span className="sidebar__skeleton-line sidebar__skeleton-line--title" />
          <span className="sidebar__skeleton-line sidebar__skeleton-line--provider" />
        </span>
      ))}
    </div>
  );
}
