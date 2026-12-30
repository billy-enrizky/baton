import {
  useEffect,
  useRef,
  useState,
  type MouseEvent,
  type SyntheticEvent,
} from "react";
import { CheckIcon, Cross2Icon, LayersIcon, MagnifyingGlassIcon, PlusIcon } from "@radix-ui/react-icons";
import {
  request,
  type FolderPickStart,
  type FolderPickStatus,
  type ProjectCreateResult,
  type ProjectListRow,
  type Worktree,
  type WorktreeCreateResult,
} from "./catalog";
import { transportDetailMessage } from "./hostHealth";
import { branchNameProblem, newThreadActionLabel, worktreeOptions } from "./newThreadModel";
import { filterProjects, projectFolderName, projectInitials, projectParentPath } from "./projects";
import { BusyLabel, LoadingLine } from "./Spinner";

type NewThreadDialogProps = {
  initialProject: string;
  recentProjects: ProjectListRow[];
  onClose: () => void;
  onStart: (cwd: string, projectRoot?: string) => void;
};

type Busy = "folder" | "scratch" | "project" | "worktree" | null;

function rowFromPath(root: string, name?: string): ProjectListRow {
  return {
    root,
    name: name?.trim() || projectFolderName(root),
    threads: 0,
    last_active: "",
    latest_thread: null,
    latest_title: null,
    trusted: true,
  };
}

/// New thread dialog: a project is chosen first, then the worktree inside that
/// project. The dialog stays open on any failure, ignores late replies after
/// close, and offers the same project folder picker and scratch workspace as
/// the first-run chooser.
export function NewThreadDialog({
  initialProject,
  recentProjects,
  onClose,
  onStart,
}: NewThreadDialogProps) {
  const dialogRef = useRef<HTMLDialogElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const alive = useRef(true);
  const worktreeSeq = useRef(0);
  const initialRoot = initialProject.trim();
  const [projects, setProjects] = useState<ProjectListRow[]>(() =>
    initialRoot && !recentProjects.some((entry) => entry.root === initialRoot)
      ? [rowFromPath(initialRoot), ...recentProjects]
      : recentProjects,
  );
  const [projectsLoading, setProjectsLoading] = useState(recentProjects.length === 0);
  const [projectQuery, setProjectQuery] = useState("");
  const [project, setProject] = useState(
    initialRoot || recentProjects[0]?.root || "",
  );
  const [worktrees, setWorktrees] = useState<Worktree[]>([]);
  const [worktreesFor, setWorktreesFor] = useState("");
  const [worktreesLoading, setWorktreesLoading] = useState(false);
  const [worktreesError, setWorktreesError] = useState<string | null>(null);
  const [selectedPath, setSelectedPath] = useState(
    initialRoot || recentProjects[0]?.root || "",
  );
  const [newWorktree, setNewWorktree] = useState(false);
  const [branch, setBranch] = useState("");
  const [busy, setBusy] = useState<Busy>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;
    if (!dialog.open) {
      if (typeof dialog.showModal === "function") dialog.showModal();
      else dialog.setAttribute("open", "");
    }
    searchRef.current?.focus();
    return () => {
      if (!dialog.open) return;
      if (typeof dialog.close === "function") dialog.close();
      else dialog.removeAttribute("open");
    };
  }, []);

  useEffect(() => {
    let cancelled = false;
    void request<{ projects: ProjectListRow[] }>("project-list", { limit: 16 })
      .then((page) => {
        if (cancelled || !alive.current) return;
        setProjects((current) => {
          const seen = new Set<string>();
          const merged: ProjectListRow[] = [];
          for (const entry of [...page.projects, ...current]) {
            if (seen.has(entry.root)) continue;
            seen.add(entry.root);
            merged.push(entry);
          }
          return merged;
        });
      })
      .catch(() => {
        // The recent list is optional; the folder picker still works.
      })
      .finally(() => {
        if (!cancelled && alive.current) setProjectsLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    const root = project.trim();
    setWorktrees([]);
    setWorktreesFor("");
    setWorktreesError(null);
    if (!root) {
      setWorktreesLoading(false);
      return;
    }
    const seq = ++worktreeSeq.current;
    setWorktreesLoading(true);
    void request<{ worktrees: Worktree[] }>("worktrees", { cwd: root })
      .then((result) => {
        if (!alive.current || seq !== worktreeSeq.current) return;
        setWorktrees(result.worktrees);
        setWorktreesFor(root);
      })
      .catch(() => {
        if (alive.current && seq === worktreeSeq.current) {
          setWorktrees([]);
          setWorktreesFor(root);
          setWorktreesError("Could not check worktrees for this folder.");
        }
      })
      .finally(() => {
        if (alive.current && seq === worktreeSeq.current) setWorktreesLoading(false);
      });
  }, [project]);

  const visibleProjects = filterProjects(
    projects.map((entry) => ({
      cwd: entry.root,
      label: entry.name || projectFolderName(entry.root) || entry.root,
      count: entry.threads,
    })),
    projectQuery,
  );
  const query = projectQuery.trim();
  const queryMatchesProject = projects.some((entry) => entry.root === query);
  const showCreateRow =
    query.length > 0 && visibleProjects.length === 0 && !queryMatchesProject;
  const queryLooksLikePath =
    query.startsWith("/") || query.startsWith("~") || /[\\/]/.test(query);
  const options = worktreeOptions(
    project,
    worktreesFor === project.trim() ? worktrees : [],
  );
  const worktreesSettled = worktreesFor === project.trim() && !worktreesLoading;
  const notGitRepo = worktreesSettled && !worktreesError && worktrees.length === 0;
  const gitRepo = worktreesSettled && !worktreesError && worktrees.length > 0;

  function chooseProject(root: string) {
    if (busy !== null) return;
    setProject(root);
    setSelectedPath(root);
    setNewWorktree(false);
    setBranch("");
    setError(null);
  }

  function rememberProject(root: string, name?: string) {
    setProjects((current) =>
      current.some((entry) => entry.root === root)
        ? current
        : [rowFromPath(root, name), ...current],
    );
  }

  function createProject(input: string) {
    if (busy !== null) return;
    const value = input.trim();
    if (!value) return;
    setBusy("project");
    setError(null);
    void (async () => {
      try {
        const created = await request<ProjectCreateResult>("project-create", {
          input: value,
        });
        if (!alive.current) return;
        rememberProject(created.path, created.name);
        setProjectQuery("");
        setProject(created.path);
        setSelectedPath(created.path);
        setNewWorktree(false);
        setBranch("");
      } catch (caught) {
        if (alive.current) setError(transportDetailMessage(String(caught)));
      } finally {
        if (alive.current) setBusy(null);
      }
    })();
  }

  function pickFolder() {
    if (busy !== null) return;
    setBusy("folder");
    setError(null);
    void (async () => {
      try {
        const started = await request<FolderPickStart>("project-pick-folder", {});
        const deadline = Date.now() + 9 * 60 * 1000;
        for (;;) {
          await new Promise((resolve) => setTimeout(resolve, 250));
          if (!alive.current) return;
          let status: FolderPickStatus;
          try {
            status = await request<FolderPickStatus>("project-pick-status", {
              pick_id: started.pick_id,
            });
          } catch (caught) {
            if (alive.current) setError(transportDetailMessage(String(caught)));
            break;
          }
          if (status.state === "pending") {
            if (Date.now() > deadline) {
              if (alive.current) setError("The folder picker did not answer in time.");
              break;
            }
            continue;
          }
          if (status.state === "done") {
            if (alive.current) {
              rememberProject(status.path);
              setProjectQuery("");
              setProject(status.path);
              setSelectedPath(status.path);
              setNewWorktree(false);
              setBranch("");
            }
          } else if (status.state === "error") {
            if (alive.current) setError(status.message ?? "The folder picker failed.");
          }
          break;
        }
      } catch (caught) {
        if (alive.current) setError(transportDetailMessage(String(caught)));
      } finally {
        if (alive.current) setBusy(null);
      }
    })();
  }

  function startScratch() {
    if (busy !== null) return;
    setBusy("scratch");
    setError(null);
    void (async () => {
      try {
        const created = await request<ProjectCreateResult>("project-scratch", {});
        if (!alive.current) return;
        onStart(created.path, created.path);
      } catch (caught) {
        if (alive.current) {
          setError(transportDetailMessage(String(caught)));
          setBusy(null);
        }
      }
    })();
  }

  function startThread() {
    if (busy !== null) return;
    const root = project.trim();
    if (!root) {
      setError("Choose a project first.");
      return;
    }
    if (newWorktree) {
      const problem = branchNameProblem(branch);
      if (problem) {
        setError(problem);
        return;
      }
      const name = branch.trim();
      setBusy("worktree");
      setError(null);
      void (async () => {
        try {
          const created = await request<WorktreeCreateResult>("worktree-create", {
            cwd: root,
            branch: name,
          });
          if (!alive.current) return;
          onStart(created.path, root);
        } catch (caught) {
          if (alive.current) {
            setError(transportDetailMessage(String(caught)));
            setBusy(null);
          }
        }
      })();
      return;
    }
    setError(null);
    onStart(selectedPath || root, root);
  }

  function onCancelEvent(event: SyntheticEvent<HTMLDialogElement>) {
    event.preventDefault();
    if (busy === null) onClose();
  }

  function onBackdrop(event: MouseEvent<HTMLDialogElement>) {
    if (event.target !== event.currentTarget || busy !== null) return;
    onClose();
  }

  const startingBusy = busy === "worktree";
  const startDisabled = busy !== null || !project.trim();

  return (
    <dialog
      ref={dialogRef}
      className="new-thread"
      aria-modal="true"
      aria-labelledby="new-thread-title"
      data-new-thread-dialog
      onCancel={onCancelEvent}
      onClick={onBackdrop}
    >
      <div className="new-thread__panel">
        <header className="new-thread__header">
          <h2 id="new-thread-title">New thread</h2>
          <button
            type="button"
            className="new-thread__close"
            data-action="close-new-thread"
            aria-label="Close"
            title="Close"
            onClick={() => busy === null && onClose()}
            disabled={busy !== null}
          >
            <Cross2Icon aria-hidden width={14} height={14} />
          </button>
        </header>
        <div className="new-thread__scroll">
          <section className="new-thread__section" aria-labelledby="new-thread-project">
            <h3 id="new-thread-project">Project</h3>
            <label className="new-thread__search">
              <MagnifyingGlassIcon aria-hidden width={14} height={14} />
              <input
                ref={searchRef}
                type="search"
                name="newThreadProjectQuery"
                placeholder="Search projects"
                aria-label="Search projects"
                value={projectQuery}
                disabled={busy !== null}
                onChange={(event) => setProjectQuery(event.target.value)}
                onInput={(event) => setProjectQuery(event.currentTarget.value)}
                onKeyDown={(event) => {
                  if (event.key === "Enter") {
                    event.preventDefault();
                    if (visibleProjects[0]) chooseProject(visibleProjects[0].cwd);
                    else if (query) createProject(query);
                  } else if (event.key === "Escape" && projectQuery) {
                    event.preventDefault();
                    setProjectQuery("");
                  }
                }}
              />
            </label>
            {projectsLoading && projects.length === 0 ? (
              <LoadingLine className="new-thread__hint">Loading projects...</LoadingLine>
            ) : visibleProjects.length === 0 && !showCreateRow ? (
              <p className="new-thread__hint">
                {query ? "No projects match." : "No projects yet."}
              </p>
            ) : (
              <ul className="new-thread__list">
                {visibleProjects.map((entry) => (
                  <li key={entry.cwd}>
                    <button
                      type="button"
                      className="new-thread__row"
                      data-action="choose-new-thread-project"
                      data-project-root={entry.cwd}
                      aria-current={project.trim() === entry.cwd ? "true" : undefined}
                      disabled={busy !== null}
                      onClick={() => chooseProject(entry.cwd)}
                    >
                      <span className="project-mark" aria-hidden="true">
                        {projectInitials(entry.label)}
                      </span>
                      <span className="new-thread__row-body">
                        <span className="new-thread__row-title">{entry.label}</span>
                        <span className="new-thread__row-detail">
                          {projectParentPath(entry.cwd)}
                        </span>
                      </span>
                      {project.trim() === entry.cwd ? (
                        <CheckIcon className="new-thread__check" aria-hidden width={13} height={13} />
                      ) : null}
                    </button>
                  </li>
                ))}
                {showCreateRow ? (
                  <li>
                    <button
                      type="button"
                      className="new-thread__row"
                      data-action="create-new-thread-project"
                      disabled={busy !== null}
                      aria-busy={busy === "project" || undefined}
                      onClick={() => createProject(query)}
                    >
                      <PlusIcon aria-hidden width={14} height={14} />
                      <span className="new-thread__row-body">
                        <span className="new-thread__row-title">
                          {busy === "project" ? (
                            <BusyLabel>
                              {queryLooksLikePath ? "Opening folder..." : "Creating project..."}
                            </BusyLabel>
                          ) : queryLooksLikePath ? (
                            "Open folder"
                          ) : (
                            "Create project"
                          )}
                        </span>
                        <span className="new-thread__row-detail">{query}</span>
                      </span>
                    </button>
                  </li>
                ) : null}
              </ul>
            )}
            <div className="new-thread__pickers">
              <button
                type="button"
                className="new-thread__secondary"
                data-action="new-thread-pick-folder"
                onClick={() => pickFolder()}
                disabled={busy !== null}
                aria-busy={busy === "folder" || undefined}
              >
                {busy === "folder" ? (
                  <BusyLabel>Waiting for folder...</BusyLabel>
                ) : (
                  "Select folder"
                )}
              </button>
              <button
                type="button"
                className="new-thread__secondary"
                data-action="new-thread-scratch"
                onClick={() => startScratch()}
                disabled={busy !== null}
                aria-busy={busy === "scratch" || undefined}
              >
                {busy === "scratch" ? (
                  <BusyLabel>Preparing...</BusyLabel>
                ) : (
                  "Start without a folder"
                )}
              </button>
            </div>
          </section>
          {project.trim() ? (
            <section className="new-thread__section" aria-labelledby="new-thread-worktree">
              <h3 id="new-thread-worktree">Worktree</h3>
              {worktreesLoading ? (
                <LoadingLine className="new-thread__hint">Loading worktrees...</LoadingLine>
              ) : null}
              <ul className="new-thread__list">
                {options.map((option) => (
                  <li key={option.path}>
                    <button
                      type="button"
                      className="new-thread__row"
                      data-action="choose-new-thread-worktree"
                      data-worktree-path={option.path}
                      aria-current={
                        !newWorktree && selectedPath === option.path ? "true" : undefined
                      }
                      disabled={busy !== null}
                      onClick={() => {
                        setNewWorktree(false);
                        setSelectedPath(option.path);
                        setError(null);
                      }}
                    >
                      <LayersIcon aria-hidden width={14} height={14} />
                      <span className="new-thread__row-body">
                        <span className="new-thread__row-title">{option.label}</span>
                        <span className="new-thread__row-detail">{option.detail}</span>
                      </span>
                      {!newWorktree && selectedPath === option.path ? (
                        <CheckIcon className="new-thread__check" aria-hidden width={13} height={13} />
                      ) : null}
                    </button>
                  </li>
                ))}
                {gitRepo ? (
                  <li>
                    <button
                      type="button"
                      className="new-thread__row"
                      data-action="new-thread-new-worktree"
                      aria-current={newWorktree ? "true" : undefined}
                      title="A separate checkout on its own branch"
                      disabled={busy !== null}
                      onClick={() => {
                        setNewWorktree(true);
                        setError(null);
                      }}
                    >
                      <PlusIcon aria-hidden width={14} height={14} />
                      <span className="new-thread__row-body">
                        <span className="new-thread__row-title">New worktree</span>
                      </span>
                      {newWorktree ? (
                        <CheckIcon className="new-thread__check" aria-hidden width={13} height={13} />
                      ) : null}
                    </button>
                    {newWorktree ? (
                      <label className="new-thread__branch">
                        <span className="sr-only">Branch name</span>
                        <input
                          name="newThreadBranch"
                          type="text"
                          value={branch}
                          placeholder="Branch name"
                          autoComplete="off"
                          spellCheck={false}
                          disabled={busy !== null}
                          autoFocus
                          onChange={(event) => setBranch(event.target.value)}
                          onInput={(event) => setBranch(event.currentTarget.value)}
                          onKeyDown={(event) => {
                            if (event.key === "Enter") {
                              event.preventDefault();
                              startThread();
                            }
                          }}
                        />
                      </label>
                    ) : null}
                  </li>
                ) : null}
              </ul>
              {worktreesError ? (
                <p className="new-thread__hint">{worktreesError}</p>
              ) : notGitRepo ? (
                <p className="new-thread__hint">
                  This folder is not a git repository. The thread runs in the folder.
                </p>
              ) : null}
            </section>
          ) : null}
          {error ? (
            <p className="new-thread__error" role="alert">
              {error}
            </p>
          ) : null}
        </div>
        <footer className="new-thread__actions">
          <button
            type="button"
            className="new-thread__cancel"
            data-action="cancel-new-thread"
            onClick={() => busy === null && onClose()}
            disabled={busy !== null}
          >
            Cancel
          </button>
          <button
            type="button"
            className="new-thread__start"
            data-action="start-new-thread"
            onClick={() => startThread()}
            disabled={startDisabled}
            aria-busy={startingBusy || undefined}
          >
            {startingBusy ? (
              <BusyLabel>
                {newThreadActionLabel({ newWorktree, busy: true })}
              </BusyLabel>
            ) : (
              newThreadActionLabel({ newWorktree, busy: false })
            )}
          </button>
        </footer>
      </div>
    </dialog>
  );
}
