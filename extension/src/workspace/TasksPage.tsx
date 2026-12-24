import {
  ExternalLinkIcon,
  GitHubLogoIcon,
  LayersIcon,
  LightningBoltIcon,
  MagnifyingGlassIcon,
} from "@radix-ui/react-icons";
import {
  filterTaskIssues,
  taskCounts,
  taskKey,
  type TaskIssue,
  type TaskReport,
  type TaskStart,
} from "./tasks";

type TasksPageProps = {
  report: TaskReport | null;
  busy: boolean;
  query: string;
  starting: string | null;
  notice: string | null;
  onQuery: (query: string) => void;
  onRefresh: () => void;
  onStart: (target: TaskStart) => void;
};

type IssueSource = "github" | "gitlab";

export function TasksPage({
  report,
  busy,
  query,
  starting,
  notice,
  onQuery,
  onRefresh,
  onStart,
}: TasksPageProps) {
  const counts = taskCounts(report);
  const linear = filterTaskIssues(report?.linear ?? [], query);

  function issuePanel(source: IssueSource) {
    const isGitlab = source === "gitlab";
    const rows: TaskIssue[] = isGitlab ? (report?.gitlab ?? []) : (report?.issues ?? []);
    const issues = filterTaskIssues(rows, query);
    const total = isGitlab ? counts.gitlab : counts.github;
    const error = isGitlab ? report?.gitlab_error : report?.github_error;
    const SourceIcon = isGitlab ? LayersIcon : GitHubLogoIcon;
    const label = isGitlab ? "GitLab" : "GitHub";
    return (
      <section
        key={source}
        className="tasks__panel"
        aria-labelledby={`tasks-${source}-heading`}
        data-task-source={source}
      >
        <div className="tasks__panel-head">
          <h3 id={`tasks-${source}-heading`}>
            <SourceIcon aria-hidden width={14} height={14} />
            {label} issues
          </h3>
          <span>
            {issues.length} of {total}
          </span>
        </div>
        {busy && !report ? (
          <p className="tasks__empty">Loading issues...</p>
        ) : error ? (
          <p className="tasks__empty" data-tasks-error={source}>
            {error}
          </p>
        ) : issues.length === 0 ? (
          <p className="tasks__empty">
            {total === 0
              ? `No open ${label} issues for this repository.`
              : "No tasks match this search."}
          </p>
        ) : (
          <ul className="tasks__list">
            {issues.map((issue) => {
              const target: TaskStart = isGitlab
                ? { gitlab: issue.number }
                : { number: issue.number };
              const key = taskKey(target);
              return (
                <li
                  key={issue.number}
                  data-task-issue={isGitlab ? undefined : issue.number}
                  data-task-gitlab={isGitlab ? issue.number : undefined}
                >
                  <div className="tasks__item-head">
                    <strong>{issue.title}</strong>
                    <span className="tasks__ref">#{issue.number}</span>
                  </div>
                  {issue.labels.length > 0 ? (
                    <div className="tasks__labels">
                      {issue.labels.map((item) => (
                        <span key={item} className="tasks__pill">
                          {item}
                        </span>
                      ))}
                    </div>
                  ) : null}
                  <div className="tasks__actions">
                    {issue.url ? (
                      <a
                        className="tasks__link"
                        href={issue.url}
                        target="_blank"
                        rel="noreferrer noopener"
                      >
                        <ExternalLinkIcon aria-hidden width={12} height={12} />
                        Open issue
                      </a>
                    ) : null}
                    <button
                      type="button"
                      data-action="start-task"
                      data-task-key={key}
                      disabled={starting !== null}
                      onClick={() => onStart(target)}
                    >
                      {starting === key ? "Starting..." : "Start task"}
                    </button>
                  </div>
                </li>
              );
            })}
          </ul>
        )}
      </section>
    );
  }

  return (
    <section className="tasks" aria-labelledby="tasks-heading" data-tasks>
      <div className="section-header">
        <h2 id="tasks-heading">Tasks</h2>
        <div className="section-header__actions">
          <button
            type="button"
            data-action="refresh-tasks"
            onClick={onRefresh}
            disabled={busy}
          >
            {busy ? "Refreshing..." : "Refresh"}
          </button>
        </div>
      </div>
      <p className="workspace__detail">
        Open GitHub, GitLab, and Linear issues for this project. Starting a task
        creates a worktree, a new thread, and fills the composer with the issue
        prompt.
      </p>
      <div
        className="tasks__summary"
        data-tasks-summary
        data-repo={report?.repo ?? ""}
        data-github-count={counts.github}
        data-gitlab-count={counts.gitlab}
        data-linear-count={counts.linear}
      >
        <div>
          <strong>{report?.repo || "No repository"}</strong>
          <span>Repository</span>
        </div>
        <div>
          <strong>{counts.github}</strong>
          <span>GitHub open</span>
        </div>
        <div>
          <strong>{counts.gitlab}</strong>
          <span>GitLab open</span>
        </div>
        <div>
          <strong>{counts.linear}</strong>
          <span>Linear assigned</span>
        </div>
      </div>
      <label className="tasks__search">
        <MagnifyingGlassIcon aria-hidden width={15} height={15} />
        <input
          name="taskQuery"
          type="search"
          value={query}
          placeholder="Search tasks"
          aria-label="Search tasks"
          onChange={(event) => onQuery(event.target.value)}
        />
        {query ? (
          <button
            type="button"
            data-action="clear-task-query"
            onClick={() => onQuery("")}
          >
            Clear
          </button>
        ) : null}
      </label>
      <div className="tasks__grid">
        {issuePanel("github")}
        {issuePanel("gitlab")}
        <section
          className="tasks__panel"
          aria-labelledby="tasks-linear-heading"
          data-task-source="linear"
        >
          <div className="tasks__panel-head">
            <h3 id="tasks-linear-heading">
              <LightningBoltIcon aria-hidden width={14} height={14} />
              Linear issues
            </h3>
            <span>
              {linear.length} of {counts.linear}
            </span>
          </div>
          {busy && !report ? (
            <p className="tasks__empty">Loading issues...</p>
          ) : report?.linear_error ? (
            <p className="tasks__empty" data-tasks-error="linear">
              {report.linear_error}
            </p>
          ) : linear.length === 0 ? (
            <p className="tasks__empty">
              {counts.linear === 0
                ? "No open Linear issues assigned to you."
                : "No tasks match this search."}
            </p>
          ) : (
            <ul className="tasks__list">
              {linear.map((issue) => {
                const target: TaskStart = { linear: issue.identifier };
                const key = taskKey(target);
                return (
                  <li key={issue.identifier} data-task-linear={issue.identifier}>
                    <div className="tasks__item-head">
                      <strong>{issue.title}</strong>
                      <span className="tasks__ref">{issue.identifier}</span>
                    </div>
                    {issue.state_name ? (
                      <div className="tasks__labels">
                        <span className="tasks__pill">{issue.state_name}</span>
                      </div>
                    ) : null}
                    <div className="tasks__actions">
                      {issue.url ? (
                        <a
                          className="tasks__link"
                          href={issue.url}
                          target="_blank"
                          rel="noreferrer noopener"
                        >
                          <ExternalLinkIcon aria-hidden width={12} height={12} />
                          Open issue
                        </a>
                      ) : null}
                      <button
                        type="button"
                        data-action="start-task"
                        data-task-key={key}
                        disabled={starting !== null}
                        onClick={() => onStart(target)}
                      >
                        {starting === key ? "Starting..." : "Start task"}
                      </button>
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </section>
      </div>
      {notice ? (
        <p className="workspace__detail" role="status" data-task-notice>
          {notice}
        </p>
      ) : null}
      <p className="tasks__footnote">
        Tasks read GitHub through the local gh CLI bound to origin, GitLab
        through glab when origin is a GitLab remote, and Linear through
        LINEAR_API_KEY. Starting a task writes a task.start audit row and
        creates the worktree at the first commit of the project.
      </p>
    </section>
  );
}
