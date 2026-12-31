import { useState, type KeyboardEvent } from "react";
import {
  ExternalLinkIcon,
  GitHubLogoIcon,
  LayersIcon,
  LightningBoltIcon,
  MagnifyingGlassIcon,
} from "@radix-ui/react-icons";
import { formatRelativeTime } from "./relativeTime";
import { transportDetailMessage } from "./hostHealth";
import { taskStartRow, type TaskStartState } from "./taskStart";
import { BusyLabel, Spinner } from "./Spinner";
import {
  filterTaskIssues,
  filterTaskPullRequests,
  pullRequestChecksLabel,
  pullRequestMergeLabel,
  pullRequestReviewLabel,
  pullRequestReviewersLabel,
  taskCounts,
  taskKey,
  taskPullRequestListingAvailable,
  type TaskIssue,
  type TaskPullRequest,
  type TaskReport,
  type TaskStart,
} from "./tasks";

type TasksPageProps = {
  report: TaskReport | null;
  busy: boolean;
  loading: boolean;
  error: string | null;
  query: string;
  taskStarts: TaskStartState;
  notice: string | null;
  onQuery: (query: string) => void;
  onRefresh: () => void;
  onStart: (target: TaskStart) => void;
  onRetry: (key: string) => void;
};

type IssueSource = "github" | "gitlab";
type TaskTab = "pull-requests" | "issues";

const TASK_TABS: TaskTab[] = ["pull-requests", "issues"];

export function TasksPage({
  report,
  busy,
  loading,
  error,
  query,
  taskStarts,
  notice,
  onQuery,
  onRefresh,
  onStart,
  onRetry,
}: TasksPageProps) {
  const [tab, setTab] = useState<TaskTab>("pull-requests");
  const counts = taskCounts(report);
  const pullRequestListingAvailable = taskPullRequestListingAvailable(report);
  const pullRequestCount =
    report && !pullRequestListingAvailable
      ? "unsupported"
      : String(counts.pullRequests);
  const forge = report?.forge === "gitlab" ? "gitlab" : "github";
  const pullRequestNoun = forge === "gitlab" ? "merge request" : "pull request";
  const linear = filterTaskIssues(report?.linear ?? [], query);
  const pullRequests = filterTaskPullRequests(report?.pull_requests ?? [], query);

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
        {loading ? (
          <p className="tasks__empty loading-line" role="status" aria-busy="true">
            <Spinner />
            Loading issues...
          </p>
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
              const row = taskStartRow(taskStarts, key);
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
                      disabled={row.busy}
                      aria-busy={row.busy || undefined}
                      onClick={() => onStart(target)}
                    >
                      {row.busy ? (
                        <BusyLabel>Starting...</BusyLabel>
                      ) : (
                        "Start task"
                      )}
                    </button>
                  </div>
                  {row.error ? (
                    <div
                      className="session-error tasks__error"
                      role="alert"
                      data-task-action-error={key}
                    >
                      <span>{transportDetailMessage(row.error)}</span>
                      <button
                        type="button"
                        className="session-error__retry"
                        data-action="retry-task-start"
                        data-task-key={key}
                        onClick={() => onRetry(key)}
                      >
                        Try again
                      </button>
                    </div>
                  ) : null}
                </li>
              );
            })}
          </ul>
        )}
      </section>
    );
  }

  function pullRequestRow(pullRequest: TaskPullRequest) {
    const reviewers = pullRequestReviewersLabel(pullRequest.reviewers);
    const updated = formatRelativeTime(pullRequest.updated_at);
    return (
      <tr
        key={pullRequest.number}
        className={
          pullRequest.url ? "tasks__pr-row tasks__pr-row--open" : "tasks__pr-row"
        }
        data-task-pr={pullRequest.number}
        data-draft={pullRequest.draft ? "true" : undefined}
        onClick={() => {
          if (pullRequest.url) {
            window.open(pullRequest.url, "_blank", "noopener,noreferrer");
          }
        }}
      >
        <td className="tasks__pr-id">
          <span className="tasks__pr-number">#{pullRequest.number}</span>
          {pullRequest.draft ? <span className="tasks__pill">Draft</span> : null}
        </td>
        <td className="tasks__pr-title">
          {pullRequest.url ? (
            <a
              href={pullRequest.url}
              target="_blank"
              rel="noreferrer noopener"
              onClick={(event) => event.stopPropagation()}
            >
              {pullRequest.title}
            </a>
          ) : (
            <span>{pullRequest.title}</span>
          )}
        </td>
        <td className="tasks__pr-review">
          <span data-state={pullRequest.review}>
            {pullRequestReviewLabel(
              pullRequest.review,
              pullRequest.reviewers.length,
            )}
          </span>
          {reviewers ? <small>{reviewers}</small> : null}
        </td>
        <td className="tasks__pr-checks">
          <span className="tasks__status" data-state={pullRequest.checks}>
            {pullRequestChecksLabel(pullRequest.checks)}
          </span>
        </td>
        <td className="tasks__pr-merge">
          <span className="tasks__status" data-state={pullRequest.merge}>
            {pullRequestMergeLabel(pullRequest.merge)}
          </span>
        </td>
        <td className="tasks__pr-updated">
          <time dateTime={pullRequest.updated_at} title={pullRequest.updated_at}>
            {updated}
          </time>
        </td>
      </tr>
    );
  }

  function onTabKeyDown(event: KeyboardEvent<HTMLDivElement>) {
    const current = TASK_TABS.indexOf(tab);
    let nextIndex: number | null = null;
    if (event.key === "ArrowRight") {
      nextIndex = (current + 1) % TASK_TABS.length;
    } else if (event.key === "ArrowLeft") {
      nextIndex = (current - 1 + TASK_TABS.length) % TASK_TABS.length;
    } else if (event.key === "Home") {
      nextIndex = 0;
    } else if (event.key === "End") {
      nextIndex = TASK_TABS.length - 1;
    }
    if (nextIndex === null) return;
    const nextTab = TASK_TABS[nextIndex];
    if (!nextTab) return;
    event.preventDefault();
    setTab(nextTab);
    document.getElementById(`tasks-tab-${nextTab}`)?.focus();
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
            aria-busy={busy || undefined}
          >
            {busy ? <BusyLabel>Refreshing...</BusyLabel> : "Refresh"}
          </button>
        </div>
      </div>
      <p className="workspace__detail">
        Open pull requests and issues for this project. Starting an issue
        creates a worktree, a new thread, and fills the composer with the issue
        prompt.
      </p>
      {error ? (
        <div
          className="session-error tasks__refresh-error"
          role="alert"
          data-tasks-refresh-error
        >
          <span>{transportDetailMessage(error)}</span>
          <button
            type="button"
            className="session-error__retry"
            data-action="retry-tasks-refresh"
            onClick={onRefresh}
          >
            Try again
          </button>
        </div>
      ) : null}
      {report !== null || loading ? (
        <>
          <div
            className="tasks__summary"
            data-tasks-summary
            data-repo={report?.repo ?? ""}
            data-pull-request-count={pullRequestCount}
            data-github-count={counts.github}
            data-gitlab-count={counts.gitlab}
            data-linear-count={counts.linear}
          >
            <div>
              <strong>{report?.repo || "No repository"}</strong>
              <span>Repository</span>
            </div>
            <div>
              <strong>{pullRequestCount === "unsupported" ? "-" : counts.pullRequests}</strong>
              <span>{forge === "gitlab" ? "Open MRs" : "Open PRs"}</span>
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
          <div
            className="tasks__tabs"
            role="tablist"
            aria-label="Tasks views"
            onKeyDown={onTabKeyDown}
          >
            <button
              type="button"
              role="tab"
              id="tasks-tab-pull-requests"
              aria-selected={tab === "pull-requests"}
              aria-controls="tasks-panel-pull-requests"
              tabIndex={tab === "pull-requests" ? 0 : -1}
              data-action="tasks-tab"
              data-tab="pull-requests"
              onClick={() => setTab("pull-requests")}
            >
              PRs
            </button>
            <button
              type="button"
              role="tab"
              id="tasks-tab-issues"
              aria-selected={tab === "issues"}
              aria-controls="tasks-panel-issues"
              tabIndex={tab === "issues" ? 0 : -1}
              data-action="tasks-tab"
              data-tab="issues"
              onClick={() => setTab("issues")}
            >
              Issues
            </button>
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
          {tab === "pull-requests" ? (
            <section
              id="tasks-panel-pull-requests"
              role="tabpanel"
              aria-labelledby="tasks-tab-pull-requests"
              className="tasks__panel tasks__panel--table"
              data-task-panel="pull-requests"
              data-forge={forge}
            >
              {report && !pullRequestListingAvailable ? (
                <p className="tasks__empty" data-tasks-unsupported="pull-requests">
                  The running Baton host does not provide this listing yet. Restart
                  or update the host.
                </p>
              ) : loading ? (
                <p className="tasks__empty loading-line" role="status" aria-busy="true">
                  <Spinner />
                  Loading pull requests...
                </p>
              ) : report?.pull_requests_error ? (
                <p className="tasks__empty" data-tasks-error="pull-requests">
                  {report.pull_requests_error}
                </p>
              ) : pullRequests.length === 0 ? (
                <p className="tasks__empty">
                  {counts.pullRequests === 0
                    ? `No open ${pullRequestNoun}s for this repository.`
                    : "No tasks match this search."}
                </p>
              ) : (
                <div className="tasks__table-wrap">
                  <table className="tasks__table" aria-label={`Open ${pullRequestNoun}s`}>
                    <thead>
                      <tr>
                        <th scope="col">ID</th>
                        <th scope="col">Title</th>
                        <th scope="col">Reviewers</th>
                        <th scope="col">Checks</th>
                        <th scope="col">Merge</th>
                        <th scope="col">Updated</th>
                      </tr>
                    </thead>
                    <tbody>{pullRequests.map(pullRequestRow)}</tbody>
                  </table>
                </div>
              )}
            </section>
          ) : (
            <div
              id="tasks-panel-issues"
              role="tabpanel"
              aria-labelledby="tasks-tab-issues"
              className="tasks__grid"
              data-task-panel="issues"
            >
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
                {loading ? (
                  <p className="tasks__empty loading-line" role="status" aria-busy="true">
                    <Spinner />
                    Loading issues...
                  </p>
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
                      const row = taskStartRow(taskStarts, key);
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
                              disabled={row.busy}
                              aria-busy={row.busy || undefined}
                              onClick={() => onStart(target)}
                            >
                              {row.busy ? (
                                <BusyLabel>Starting...</BusyLabel>
                              ) : (
                                "Start task"
                              )}
                            </button>
                          </div>
                          {row.error ? (
                            <div
                              className="session-error tasks__error"
                              role="alert"
                              data-task-action-error={key}
                            >
                              <span>{transportDetailMessage(row.error)}</span>
                              <button
                                type="button"
                                className="session-error__retry"
                                data-action="retry-task-start"
                                data-task-key={key}
                                onClick={() => onRetry(key)}
                              >
                                Try again
                              </button>
                            </div>
                          ) : null}
                        </li>
                      );
                    })}
                  </ul>
                )}
              </section>
            </div>
          )}
        </>
      ) : null}
      {notice ? (
        <p className="workspace__detail" role="status" data-task-notice>
          {notice}
        </p>
      ) : null}
      <p className="tasks__footnote">
        Tasks read open pull requests and issues through the local gh CLI bound
        to origin, switch to glab for a GitLab remote, and read Linear through
        LINEAR_API_KEY. Starting an issue writes a task.start audit row and
        creates the worktree at the first commit of the project.
      </p>
    </section>
  );
}
