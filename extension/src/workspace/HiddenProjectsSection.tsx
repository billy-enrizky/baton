import { useId, useState } from "react";
import { ChevronRightIcon } from "@radix-ui/react-icons";
import { projectInitials } from "./projects";

export type HiddenProjectView = {
  cwd: string;
  label: string;
};

/// A collapsed list of hidden projects at the bottom of the sidebar. Each row
/// restores its project and threads; the section disappears when none remain.
export function HiddenProjectsSection({
  projects,
  onShow,
}: {
  projects: HiddenProjectView[];
  onShow: (cwd: string) => void;
}) {
  const [expanded, setExpanded] = useState(false);
  const listId = useId();
  if (projects.length === 0) return null;
  const summary =
    projects.length === 1 ? "Hiding 1 project" : `Hiding ${projects.length} projects`;
  return (
    <section className="sidebar-hidden-projects" data-hidden-projects>
      <button
        type="button"
        className="sidebar-hidden-projects__toggle"
        data-action="toggle-hidden-projects"
        aria-expanded={expanded}
        aria-controls={expanded ? listId : undefined}
        onClick={() => setExpanded((open) => !open)}
      >
        <span className="sidebar-hidden-projects__summary">{summary}</span>
        <ChevronRightIcon
          aria-hidden
          width={12}
          height={12}
          className="sidebar-hidden-projects__chevron"
        />
      </button>
      {expanded ? (
        <ul
          id={listId}
          className="sidebar-hidden-projects__list"
          aria-label="Hidden projects"
        >
          {projects.map((project) => (
            <li
              key={project.cwd}
              className="sidebar-hidden-project"
              data-hidden-project={project.cwd}
            >
              <span className="project-mark" aria-hidden="true">
                {projectInitials(project.label)}
              </span>
              <span className="sidebar-hidden-project__label" title={project.cwd}>
                {project.label}
              </span>
              <span className="sidebar-hidden-project__action">
                <button
                  type="button"
                  className="sidebar-hidden-project__show"
                  data-action="show-project"
                  aria-label={`Show ${project.label} in the sidebar`}
                  onClick={() => onShow(project.cwd)}
                >
                  Show
                </button>
              </span>
            </li>
          ))}
        </ul>
      ) : null}
    </section>
  );
}
