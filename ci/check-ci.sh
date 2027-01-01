#!/usr/bin/env bash
set -euo pipefail

workflow=
base_workflow=
allow_change=false
bootstrap=false

while [[ $# -gt 0 ]]; do
  case "$1" in
    --base)
      base_workflow=${2:?--base requires a workflow}
      shift 2
      ;;
    --allow-change)
      allow_change=true
      shift
      ;;
    --bootstrap)
      bootstrap=true
      shift
      ;;
    *)
      workflow=$1
      shift
      ;;
  esac
done

if [[ -z "$workflow" ]]; then
  echo "usage: ci/check-ci.sh [--base <base-workflow>] [--allow-change] [--bootstrap] <workflow>" >&2
  exit 2
fi

ruby -ryaml -e '
def fail!(rule, message)
  warn "ERROR: #{rule} #{message}"
  exit 1
end

def events(document)
  on = document["on"] || document[true]
  on.is_a?(Hash) ? on.keys.map(&:to_s) : Array(on).map(&:to_s)
end

def canonical_steps(job)
  Array(job["steps"]).map do |step|
    {
      "uses" => step["uses"],
      "run" => step["run"],
      "with" => step["with"],
      "if" => step["if"],
      "continue-on-error" => step["continue-on-error"],
      "env" => step["env"],
      "shell" => step["shell"],
      "working-directory" => step["working-directory"],
    }
  end.uniq
end

def canonical_job_shell(job)
  {
    "needs" => job["needs"],
    "if" => job["if"],
    "timeout-minutes" => job["timeout-minutes"],
    "runs-on" => job["runs-on"],
    "strategy" => job["strategy"],
    "outputs" => job["outputs"],
    "with" => job["with"],
    "secrets" => job["secrets"],
  }
end

def canonical_job(job)
  canonical_job_shell(job).merge("steps" => canonical_steps(job))
end

# The Windows cross-check may be push-only or selected by a Rust pull request.
# Both shapes run the same command and still run on every non-PR event; the
# selection form adds `needs: changes` and reads build_needed so a docs-only
# pull request skips it. Any other condition is wiring drift.
WINDOWS_PUSH_ONLY_IF = "github.event_name != pull_request".freeze
WINDOWS_PR_SELECTED_IF =
  "github.event_name != pull_request || needs.changes.outputs.build_needed == true".freeze
WINDOWS_SELECTION_TOKEN = "<windows-selection>".freeze

def windows_selection_form(job)
  if_value = job["if"].to_s.delete("\x27\x22").gsub(/\s+/, " ").strip
  needs = Array(job["needs"]).map(&:to_s)
  if if_value == WINDOWS_PUSH_ONLY_IF && needs.empty?
    "push_only"
  elsif if_value == WINDOWS_PR_SELECTED_IF && needs == ["changes"]
    "pr_selected"
  end
end

def normalize_windows_selection(job)
  return job unless windows_selection_form(job)
  job.merge("if" => WINDOWS_SELECTION_TOKEN, "needs" => WINDOWS_SELECTION_TOKEN)
end

# The Verify job names the Windows result once the job can be selected by a
# pull request. The line is validated below and taken out of the comparison so
# the added gate is the only admitted step change.
WINDOWS_GATE = "check_gate windows".freeze

def without_windows_gate(steps)
  Array(steps).map do |step|
    run = step["run"].to_s
    next step unless run.include?(WINDOWS_GATE)
    step.merge("run" => run.lines.reject { |line| line.include?(WINDOWS_GATE) }.join)
  end
end

# The extension gates run Bun-native typecheck, lint, and tests over the
# extension tree. The job is selected by the docs_only output the rest of the
# workflow reads: every non-PR event reports docs_only=false, so the job runs on
# every non-PR event, and a docs-only pull request skips it. The condition must
# compare against the quoted string literal: an unquoted false is a boolean and
# the runner never evaluates a string output equal to it. The guard admits this
# shape before the workflow uses it because the trusted base linter runs on a
# pull request.
EXTENSION_SELECTED_IF = "needs.changes.outputs.docs_only == \x27false\x27".freeze
EXTENSION_SELECTED_IF_ALT = "needs.changes.outputs.docs_only == \"false\"".freeze
EXTENSION_COMMANDS = [
  "bun install --frozen-lockfile",
  "bun run typecheck",
  "bun run lint",
  "bun run test",
].freeze
EXTENSION_GATE = "check_gate extension".freeze
EXTENSION_GATE_IF =
  "if [ \x27${{ needs.changes.outputs.docs_only }}\x27 = \"false\" ]; then extension_selected=true; else extension_selected=false; fi".freeze
EXTENSION_GATE_CALL =
  "check_gate extension \"$extension_selected\" \x27${{ needs.extension.result }}\x27".freeze
EXTENSION_SCRIPT_LINES = ["set -euo pipefail", "export BATON_NO_STORE_OPEN=1"].freeze
EXTENSION_BUDGET_LINE = /\A(?:"?\$RUNNER_TEMP\/trusted-ci\/budget\.sh"?|"?base\/ci\/budget\.sh"?)\s+\d+\s+(.+)\z/.freeze

def extension_condition(job)
  job["if"].to_s.gsub(/\s+/, " ").strip
end

def extension_selected?(job)
  condition = extension_condition(job)
  quoted = condition == EXTENSION_SELECTED_IF || condition == EXTENSION_SELECTED_IF_ALT
  quoted && Array(job["needs"]).map(&:to_s) == ["changes"]
end

def extension_budget_command(line)
  match = line.match(EXTENSION_BUDGET_LINE)
  match && match[1]
end

# A required extension command only counts as its own executable budgeted line
# in a straight-line step script. A comment, a quoted string, a dead branch, or
# any other line in the same step could let the job stay green while the gate
# never runs, so every line of a command step must be an allowed script line or
# an extension gate invocation, and each gate must appear exactly once.
def validate_extension_job!(job)
  unless extension_selected?(job)
    fail!("CI013", "extension job must be selected by changes.outputs.docs_only == \x27false\x27")
  end
  commands = []
  Array(job["steps"]).each do |step|
    run = step["run"].to_s
    next if run.empty?
    lines = run.lines.map(&:strip).reject(&:empty?)
    next unless lines.any? { |line| line.include?("budget.sh") || line.match?(/\bbun\s+(install|run)\b/) }
    fail!("CI013", "extension command step has a step-level if") if step.key?("if")
    in_extension = false
    lines.each do |line|
      if line == "cd extension"
        in_extension = true
        next
      end
      next if EXTENSION_SCRIPT_LINES.include?(line)
      command = extension_budget_command(line)
      if command.nil?
        if EXTENSION_COMMANDS.include?(line)
          fail!("CI017", "extension runs #{line} outside ci/budget.sh")
        end
        fail!("CI013", "extension command step has an unrecognized line: #{line}")
      end
      unless EXTENSION_COMMANDS.include?(command)
        fail!("CI013", "extension job runs a command that is not an extension gate: #{command}")
      end
      unless in_extension
        fail!("CI013", "extension command step must cd into extension before #{command}")
      end
      commands << command
    end
  end
  EXTENSION_COMMANDS.each do |command|
    count = commands.count(command)
    fail!("CI013", "extension job must run #{command} once under budget.sh") unless count == 1
  end
end

# The two Verify gate lines are matched as full stripped lines, so a comment or
# a line that only mentions extension cannot stand in for the gate.
def verify_extension_gate?(text)
  lines = text.lines.map(&:strip)
  lines.count(EXTENSION_GATE_IF) == 1 && lines.count(EXTENSION_GATE_CALL) == 1
end

def without_extension_gate(steps)
  Array(steps).map do |step|
    run = step["run"].to_s
    next step unless run.include?("extension_selected") || run.include?(EXTENSION_GATE)
    kept = run.lines.reject do |line|
      stripped = line.strip
      stripped == EXTENSION_GATE_IF || stripped == EXTENSION_GATE_CALL
    end.join
    step.merge("run" => kept)
  end
end

head_path, base_path, allow_change, bootstrap = ARGV
allow_change = allow_change == "true"
bootstrap = bootstrap == "true"
head = YAML.load_file(head_path)
jobs = head["jobs"]
fail!("CI001", "workflow has no jobs") unless jobs.is_a?(Hash)

trigger_events = events(head)
%w[pull_request push merge_group workflow_dispatch].each do |event|
  fail!("CI001", "missing trigger #{event}") unless trigger_events.include?(event)
end
on = head["on"] || head[true]
push = on.is_a?(Hash) ? on["push"] : nil
branches = push.is_a?(Hash) ? Array(push["branches"]).map(&:to_s) : []
fail!("CI001", "push trigger must target main") unless branches.include?("main")
if on.is_a?(Hash)
  %w[pull_request push merge_group].each do |event|
    config = on[event]
    next unless config.is_a?(Hash)
    %w[paths paths-ignore].each do |filter|
      fail!("CI001", "#{event} must not use #{filter}; a filtered trigger can skip the required run") if config.key?(filter)
    end
    fail!("CI001", "#{event} must not use branches-ignore; a filtered trigger can skip the required run") if config.key?("branches-ignore")
  end
end

fail!("CI015", "top-level env is not allowed; a head-controlled env can shadow cargo on PATH") if head.key?("env")
fail!("CI015", "top-level defaults is not allowed") if head.key?("defaults")

jobs.each do |name, job|
  fail!("CI002", "job #{name} has no timeout-minutes") unless job.key?("timeout-minutes")
  fail!("CI015", "job #{name} sets env; a head-controlled env can shadow cargo on PATH") if job.key?("env")
  fail!("CI015", "job #{name} sets defaults") if job.key?("defaults")
  fail!("CI015", "job #{name} sets container") if job.key?("container")
  fail!("CI015", "job #{name} sets services") if job.key?("services")
  fail!("CI015", "job #{name} runs a reusable workflow") if job.key?("uses")
  fail!("CI006", "job #{name} sets permissions") if job.key?("permissions")
  continue_on_error = job["continue-on-error"]
  if job.key?("continue-on-error") && continue_on_error.to_s != "false"
    fail!("CI003", "job #{name} sets continue-on-error")
  end
  fail!("CI002", "job #{name} has no runs-on") unless job.key?("runs-on")
  timeout = job["timeout-minutes"]
  fail!("CI002", "job #{name} timeout must be numeric and below 360") unless timeout.is_a?(Numeric) && timeout.positive? && timeout < 360

  steps = Array(job["steps"])
  steps.each do |step|
    uses = step["uses"].to_s
    fail!("CI003", "job #{name} uses a retry action") if uses.match?(/retry/i)
    if step.key?("continue-on-error") && step["continue-on-error"].to_s != "false"
      fail!("CI003", "job #{name} uses continue-on-error")
    end
    fail!("CI015", "job #{name} sets a step env") if step.key?("env")
    fail!("CI015", "job #{name} sets a step shell") if step.key?("shell")
    fail!("CI015", "job #{name} sets a step working-directory") if step.key?("working-directory")
    run = step["run"].to_s
    fail!("CI004", "job #{name} masks a shell failure with || true") if run.include?("|| true")
    fail!("CI004", "job #{name} masks a shell failure with set +e") if run.include?("set +e") || run.include?("set +o errexit")

    if !uses.empty? && !uses.start_with?("./") && !uses.match?(/@[0-9a-f]{40}\z/)
      fail!("CI011", "job #{name} action is not pinned by a 40-character SHA: #{uses}")
    end

    if !run.empty? && step.key?("if") && run.match?(/cargo (check|build|test)|budget\.sh|fmt-debt\.sh|clippy-debt\.sh/)
      fail!("CI012", "required command step in #{name} has a step-level if")
    end
  end
end

fail!("CI006", "workflow permissions must be contents: read") unless head.dig("permissions", "contents") == "read"
permissions = head["permissions"].is_a?(Hash) ? head["permissions"] : {}
permissions.each do |name, value|
  fail!("CI006", "permission #{name} must be read") unless value.to_s == "read"
end
fail!("CI008", "pull_request_target is not allowed") if trigger_events.include?("pull_request_target")

group = head.dig("concurrency", "group").to_s
cancel = head.dig("concurrency", "cancel-in-progress").to_s
fail!("CI007", "concurrency must key by PR number or commit") unless group.include?("pull_request.number") && group.include?("github.sha")
fail!("CI007", "pull requests must cancel superseded runs") unless cancel.include?("pull_request")

verify = jobs["verify"]
fail!("CI005", "missing verify job") unless verify.is_a?(Hash)
fail!("CI005", "verify must use if: always()") unless verify["if"].to_s.include?("always()")
needs = Array(verify["needs"]).map(&:to_s)
expected = jobs.keys.map(&:to_s) - ["verify"]
missing_needs = expected - needs
fail!("CI005", "verify is missing needs: #{missing_needs.join(", ")}") unless missing_needs.empty?
unknown_needs = needs - expected
fail!("CI005", "verify needs jobs that do not exist: #{unknown_needs.join(", ")}") unless unknown_needs.empty?

changes = jobs["changes"]
fail!("CI009", "missing changes job") unless changes.is_a?(Hash)
changes_text = Array(changes["steps"]).map { |step| step["run"].to_s }.join("\n")
outputs = changes["outputs"].is_a?(Hash) ? changes["outputs"].keys.map(&:to_s) : []
required_outputs = %w[check_needed build_needed test_needed debt_needed full_suite_reason has_tests docs_only]
if changes_text.include?("select-tests.sh")
  required_outputs += %w[test_scope test_group test_lib_filter test_integration_targets test_plan_reason]
end
required_outputs.each do |output|
  fail!("CI009", "changes is missing output #{output}") unless outputs.include?(output)
end

# The debt ratchet may run as its own job or inside the check job. Both shapes
# are accepted so the merge can land in two steps: first this acceptance, then
# the workflow. The linter always runs from the trusted base, so a workflow that
# merges them cannot pass until this file on the base already allows it.
DEBT_COMMANDS = ["fmt-debt.sh", "clippy-debt.sh", "debt-selftest.sh"].freeze

{
  "check" => "check_needed",
  "build" => "build_needed",
  "test" => "test_needed",
}.each do |job_name, output|
  job = jobs[job_name]
  fail!("CI010", "missing #{job_name} job") unless job.is_a?(Hash)
  condition = job["if"].to_s
  fail!("CI010", "#{job_name} must read changes.outputs.#{output}") unless condition.include?(output)
end

debt_job = jobs["debt"]
if debt_job.is_a?(Hash)
  condition = debt_job["if"].to_s
  fail!("CI010", "debt must read changes.outputs.debt_needed") unless condition.include?("debt_needed")
else
  # No debt job: `check` must run the ratchet commands (CI014 enforces that) and
  # keep reading only check_needed. Requiring it to read debt_needed as well would
  # be a job-level wiring change, and CI013 forbids wiring drift even with
  # --allow-change, so the two rules together would make the merge impossible.
  check_condition = jobs["check"]["if"].to_s
  unless check_condition.include?("check_needed")
    fail!("CI010", "without a debt job, check must read changes.outputs.check_needed")
  end
end

classify_text = Array(changes["steps"])
  .select { |step| step["run"].to_s.include?("classify-paths.sh") }
  .map { |step| step["run"].to_s }
  .join("\n")
if classify_text.include?("--files")
  unless classify_text.include?("github.event.pull_request.head.sha")
    fail!("CI018", "changes classifies a file list without the immutable event head SHA")
  end
  if classify_text.include?("refs/pull/")
    fail!("CI018", "changes reads refs/pull/, which is refreshed asynchronously and can name the previous head")
  end
end

# A job may be added only when it moves an existing gate into a parallel job
# without changing what that gate proves. The Windows cross-check is the one
# accepted addition: it runs the same target check outside pull requests.
# The test-target command compiles cfg(test) code on the same target, which the
# release job compiles before it runs any Windows test.
WINDOWS_COMMAND = "cargo check --locked --target x86_64-pc-windows-gnu".freeze
WINDOWS_TEST_COMMAND = "cargo check --locked --tests --lib --target x86_64-pc-windows-gnu".freeze
WINDOWS_COMMANDS = [WINDOWS_COMMAND, WINDOWS_TEST_COMMAND].freeze

# Both Windows cross-checks must be present and budgeted. Release run
# 52114945699 failed the Windows lib test compile on a Unix-only test item that
# no pull-request gate had compiled, so a changed windows job that drops or
# unbudgets either command is refused.
def windows_cross_check_text!(text)
  fail!("CI013", "windows job lost the cross-check") unless text.include?(WINDOWS_COMMAND)
  fail!("CI013", "windows job lost the test-target cross-check") unless text.include?(WINDOWS_TEST_COMMAND)
  WINDOWS_COMMANDS.each do |command|
    budgeted = Regexp.new("budget\\.sh\"?\\s+\\d+\\s+\\S*" + Regexp.escape(command))
    fail!("CI013", "windows job runs #{command} outside ci/budget.sh") unless text.match?(budgeted)
  end
end

SELECT_TESTS = "select-tests.sh".freeze
SELECTION_OUTPUTS = %w[test_scope test_group test_lib_filter test_integration_targets test_plan_reason].freeze

def without_selection_outputs(job)
  outputs = job["outputs"]
  return job unless outputs.is_a?(Hash)
  job.merge("outputs" => outputs.reject { |key, _| SELECTION_OUTPUTS.include?(key.to_s) })
end

def selection_steps(steps)
  Array(steps).select { |step| step["run"].to_s.include?(SELECT_TESTS) }
end

def without_selection_steps(steps)
  Array(steps).reject { |step| step["run"].to_s.include?(SELECT_TESTS) }
end

def focused_test_steps(steps)
  Array(steps).select do |step|
    name = step["name"].to_s
    name == "Test" || name.start_with?("Test inventory")
  end
end

def without_focused_test_steps(steps)
  Array(steps).reject do |step|
    name = step["name"].to_s
    run = step["run"].to_s
    name == "Test" ||
      name.start_with?("Test inventory") ||
      run.include?("cargo test --locked") ||
      run.include?("test-inventory.sh")
  end
end


# Steps that only carry the Windows cross-checks. They may move from Check into
# the allowed windows job without counting as a Check wiring change.
def without_windows_steps(steps)
  Array(steps).reject do |step|
    step["name"].to_s.start_with?("Windows cross-check") ||
      WINDOWS_COMMANDS.any? { |command| step["run"].to_s.include?(command) }
  end
end

# The windows job may change its cross-compiler setup (for example from a
# warned skip to a fail-closed step) while keeping the same two cross-checks.
def without_windows_job_steps(steps)
  Array(steps).reject do |step|
    step["name"].to_s.start_with?("Windows cross-compiler", "Windows cross-check") ||
      WINDOWS_COMMANDS.any? { |command| step["run"].to_s.include?(command) }
  end
end

# The trusted base tree may arrive as a second checkout or as one fetch of the
# immutable base commit into the same clone. Both deliver the same content, so
# the acquisition step is validated and compared apart from the rest of the job.
TRUSTED_BASE_STEPS = ["Checkout trusted base tools", "Fetch trusted base tools"].freeze

def trusted_base_steps(steps)
  Array(steps).select do |step|
    TRUSTED_BASE_STEPS.any? { |prefix| step["name"].to_s.start_with?(prefix) }
  end
end

def without_trusted_base_steps(steps)
  Array(steps).reject do |step|
    TRUSTED_BASE_STEPS.any? { |prefix| step["name"].to_s.start_with?(prefix) }
  end
end

# A cache save step that runs only from the main branch publishes a cache a
# later run restores; it proves no gate. Its condition may name a shard once a
# job splits, so that condition is taken out of the comparison while the action,
# inputs, and every other key stay frozen. Both sides must still name the main
# branch, so a head cannot widen a save onto a pull request or a merge group.
CACHE_SAVE_PREFIX = "actions/cache/save@".freeze

def main_branch_cache_save?(step)
  step["uses"].to_s.start_with?(CACHE_SAVE_PREFIX) &&
    step["if"].to_s.include?("refs/heads/main")
end

def without_main_branch_cache_condition(steps)
  Array(steps).map do |step|
    if main_branch_cache_save?(step)
      step.merge("if" => "<main-branch-cache-save-condition>")
    else
      step
    end
  end
end


# A debt ratchet may read the head baseline file while the counting logic
# stays trusted. The base and head forms of that path normalize to one token, so
# the path swap is the only change CI013 admits inside a debt command.
DEBT_BASELINE = %r{(?:\$RUNNER_TEMP/trusted-ci/|base/ci/|(?<![\w./-])ci/)(clippy|fmt)-baseline\.txt}.freeze

def without_debt_baseline_paths(steps)
  Array(steps).map do |step|
    run = step["run"].to_s
    next step unless run.include?("clippy-debt.sh") || run.include?("fmt-debt.sh")
    step.merge("run" => run.gsub(DEBT_BASELINE) { "<head-#{Regexp.last_match(1)}-baseline>" })
  end
end

# The two debt gates may run beside each other or one after the other inside
# their step. The layout is not a proof: both commands still run under their
# own budget with their own baseline, and the global checks above already
# refuse a masked failure. rustfmt on the largest source file peaks near
# 9.5 GB, so a cold Clippy compile beside it can push a four-vCPU runner into
# a memory-pressure kill. The serial layout is the same two gates with a
# lower peak, so both layouts normalize to one token. A step that adds a
# third budgeted command, drops a baseline, or changes a budget stays visible
# to CI013.
CHECK_DEBT_STEP = "Check, format debt, and Clippy debt".freeze

def normalize_check_debt_layout(steps)
  Array(steps).map do |step|
    next step unless step["name"].to_s == CHECK_DEBT_STEP
    lines = step["run"].to_s.lines.map(&:strip)
      .reject { |line| line.empty? || line.start_with?("#") }
    invocations = lines.select { |line| line.include?("budget.sh") }
    clippy = invocations.select { |line| line.include?("clippy-debt.sh") }
    fmt = invocations.select { |line| line.include?("fmt-debt.sh") }
    next step unless invocations.length == 2 && clippy.length == 1 && fmt.length == 1
    unless clippy.first.match?(/budget\.sh"?\s+300\s+\S*clippy-debt\.sh/) &&
        fmt.first.match?(/budget\.sh"?\s+60\s+\S*fmt-debt\.sh/) &&
        clippy.first.include?("clippy-baseline") &&
        fmt.first.include?("fmt-baseline")
      next step
    end
    step.merge("run" => "<check-debt>")
  end
end

# The baseline guard may move from an inline shell block into the trusted
# ci/baseline-guard.sh. That one call, under budget.sh, is the only body that
# normalizes the base and head step; any other replacement stays visible to
# CI013 and fails.
BASELINE_GUARD_RUN = %r{\A\s*set -euo pipefail\s*\n\s*"\$RUNNER_TEMP/trusted-ci/budget\.sh" 30 "\$RUNNER_TEMP/trusted-ci/baseline-guard\.sh" \. base\s*\z}.freeze
BASELINE_GUARD_STEP = "Baselines may only tighten".freeze

def baseline_guard_step(steps)
  Array(steps).find { |step| step["name"].to_s == BASELINE_GUARD_STEP }
end

def without_baseline_guard_body(steps)
  Array(steps).map do |step|
    if step["name"].to_s == BASELINE_GUARD_STEP
      step.merge("run" => "<baseline-guard>")
    else
      step
    end
  end
end

# The selection job may recompute the same immutable base and head SHAs that
# `changes` read. The old shape diffed the refreshed `refs/pull` merge checkout
# against the event base, which a shallow checkout can no longer resolve after
# main advances. Both shapes classify the same event and compare the result
# with the changed outputs, so only the classification prefix normalizes; the
# expected block and every guard after it stay exactly comparable.
SELECTION_GATES_STEP = "Recompute gates and guard commands".freeze
SELECTION_PLAN_STEP = "Recompute test plan".freeze

def selection_step(steps, name)
  Array(steps).find { |step| step["name"].to_s == name }
end

def normalize_selection_classification(steps)
  gates = selection_step(steps, SELECTION_GATES_STEP)
  immutable_pair = !gates.nil? && gates["run"].to_s.include?("event-files.txt")
  Array(steps).map do |step|
    case step["name"].to_s
    when SELECTION_GATES_STEP
      run = step["run"].to_s
      prefix = run[/\A.*?(?=^expected=)/m]
      next step if prefix.nil?
      unless prefix.include?("classify-paths.sh") && prefix.match?(/budget\.sh"? 30/)
        fail!("CI020", "selection must classify changed paths under its budget")
      end
      if prefix.include?("--files")
        unless prefix.include?("github.event.pull_request.base.sha") &&
               prefix.include?("github.event.pull_request.head.sha")
          fail!("CI020", "selection classifies a file list without the immutable event pair")
        end
        if prefix.include?("refs/pull/")
          fail!("CI020", "selection reads refs/pull/, which is refreshed asynchronously")
        end
      elsif !prefix.include?("--event")
        fail!("CI020", "selection must name its file list or event")
      end
      step.merge("run" => run.sub(/\A.*?(?=^expected=)/m, "<selection-classify>\n"))
    when SELECTION_PLAN_STEP
      run = step["run"].to_s
      prefix = run[/\A.*?(?=^expected_plan=)/m]
      next step if prefix.nil?
      unless prefix.include?("select-tests.sh") && prefix.match?(/budget\.sh"? 30/)
        fail!("CI020", "selection must recompute the test plan under its budget")
      end
      if prefix.include?("--files")
        needs = immutable_pair ? "event-files.txt" : "plan-files.txt"
        unless prefix.include?(needs)
          fail!("CI020", "selection must plan from the same file list it classified")
        end
      elsif !prefix.include?("--event")
        fail!("CI020", "selection must name its file list or event")
      end
      step.merge("run" => run.sub(/\A.*?(?=^expected_plan=)/m, "<selection-plan>\n"))
    else
      step
    end
  end
end

def validate_fetch_step(name, step)
  return unless step["name"].to_s.start_with?("Fetch trusted base tools")
  run = step["run"].to_s
  unless run.include?("steps.base.outputs.ref")
    fail!("CI019", "#{name} fetches a base tree without the resolved trusted base ref")
  end
  unless run.include?("git fetch")
    fail!("CI019", "#{name} does not fetch the base commit")
  end
  unless run.include?("git archive")
    fail!("CI019", "#{name} does not archive the base tree")
  end
  if run.include?("head.sha") || run.include?("github.ref")
    fail!("CI019", "#{name} fetches a mutable or head-controlled ref")
  end
end

ALLOWED_ADDED_JOBS = {
  "windows" => {
    "commands" => WINDOWS_COMMANDS,
    "if" => "github.event_name != pull_request",
  },
  "extension" => {
    "commands" => EXTENSION_COMMANDS,
    "if" => EXTENSION_SELECTED_IF,
  },
}.freeze

# Every job name the linter knows, and what it must run, independent of which
# shape the head workflow uses. `required_commands` below is the subset that must
# exist in this workflow; `known_commands` also answers for a job that a head
# workflow removed.
known_commands = {
  "changes" => ["classify-paths.sh"],
  "selection" => ["classify-paths.sh", "check-ci.sh", "--base", "selftest.sh", "gate-integrity.sh"],
  # clippy-debt.sh runs cargo clippy --all-targets -- -D warnings, which
  # compiles every target with the same compiler and fails on compiler errors,
  # so the old cargo check command proved the same thing twice.
  "check" => [],
  "build" => ["cargo build --locked"],
  "test" => ["cargo test --locked"],
  "debt" => DEBT_COMMANDS,
  "verify" => ["check_gate"],
}
if changes_text.include?(SELECT_TESTS)
  known_commands["changes"] << SELECT_TESTS
  known_commands["selection"] << SELECT_TESTS
end
if Array(jobs["selection"]["steps"]).any? { |step| step["run"].to_s.include?("baseline-guard.sh") }
  known_commands["selection"] << "baseline-guard.sh"
end
if jobs["extension"].is_a?(Hash)
  known_commands["extension"] = EXTENSION_COMMANDS
  validate_extension_job!(jobs["extension"])
end
verify_text = Array(verify["steps"]).map { |step| step["run"].to_s }.join("\n")
if jobs["extension"].is_a?(Hash)
  unless verify_extension_gate?(verify_text)
    fail!("CI013", "verify must gate the extension result once the extension job exists")
  end
elsif verify_text.include?("extension_selected") || verify_text.include?(EXTENSION_GATE)
  fail!("CI013", "verify must not gate extension while the job does not exist")
end
required_commands = known_commands.dup
required_commands["check"] = required_commands["check"] + DEBT_COMMANDS unless jobs["debt"].is_a?(Hash)
required_commands.delete("debt") unless jobs["debt"].is_a?(Hash)
job_text = {}
required_commands.each do |job_name, commands|
  job = jobs[job_name]
  fail!("CI014", "missing #{job_name} job") unless job.is_a?(Hash)
  text = Array(job["steps"]).map { |step| step["run"].to_s }.join("\n")
  job_text[job_name] = text
  commands.each do |command|
    fail!("CI014", "#{job_name} is missing required command #{command}") unless text.include?(command)
  end
end
required_commands.each do |job_name, commands|
  text = job_text[job_name]
  commands.each do |command|
    next if command == "check_gate" || command.start_with?("--")
    budgeted = Regexp.new("budget\\.sh\"?\\s+\\d+\\s+\\S*" + Regexp.escape(command))
    fail!("CI017", "#{job_name} runs #{command} outside ci/budget.sh") unless text.match?(budgeted)
  end
end

if base_path.to_s.empty? || !File.file?(base_path)
  fail!("CI013", "base workflow is missing and --bootstrap was not set") unless bootstrap
  puts "CI013 skipped: bootstrap workflow"
elsif File.file?(base_path)
  base = YAML.load_file(base_path)
  base_jobs = base["jobs"]
  fail!("CI013", "base workflow has no jobs") unless base_jobs.is_a?(Hash)

  head_jobs = jobs.keys.map(&:to_s).sort
  base_keys = base_jobs.keys.map(&:to_s).sort
  # A job may be removed only when every command it was required to run still
  # runs in the head workflow. Removing a job to skip its checks stays forbidden,
  # and adding a job is always forbidden, so the guard keeps its purpose while a
  # merge of two compile jobs into one stays possible.
  added = head_jobs - base_keys
  added.each do |name|
    spec = ALLOWED_ADDED_JOBS[name]
    fail!("CI013", "job added: #{name}") unless spec
    job = jobs[name]
    unless name == "extension"
      if_value = job["if"].to_s.delete("\x27\x22")
      fail!("CI013", "added job #{name} lost its selection condition") unless if_value.include?(spec["if"])
    end
    text = Array(job["steps"]).map { |step| step["run"].to_s }.join("\n")
    spec["commands"].each do |command|
      budgeted = Regexp.new("budget\\.sh\"?\\s+\\d+\\s+\\S*" + Regexp.escape(command))
      unless text.match?(budgeted)
        fail!("CI013", "added job #{name} must run #{command} under budget.sh")
      end
    end
  end
  allowed_added = added
  removed = base_keys - head_jobs
  removed_with_surviving_checks = []
  unless removed.empty?
    surviving = head_jobs.map { |name| job_text[name].to_s }.join("\n")
    removed.each do |name|
      commands = known_commands[name]
      fail!("CI013", "job #{name} was removed and is not a known job") if commands.nil?
      still_run = commands.reject do |command|
        command == "check_gate" || command.start_with?("--") || surviving.include?(command)
      end
      unless still_run.empty?
        fail!("CI013", "job #{name} was removed and its commands are gone: #{still_run.join(", ")}")
      end
      removed_with_surviving_checks << name
      puts "CI013 job #{name} removed; its required commands still run in the head workflow"
    end
  end

  changed = []
  head_jobs.each do |name|
    next unless base_jobs.key?(name)
    # Verify must stop requiring a job that no longer exists, but only for a
    # removal the rule above already proved. Dropping a job that still exists
    # from verify.needs stays a wiring change and still fails.
    base_job = base_jobs[name]
    if name == "verify" && !removed_with_surviving_checks.empty?
      base_job = base_job.merge(
        "needs" => Array(base_job["needs"]).map(&:to_s) - removed_with_surviving_checks,
      )
    end
    head_job = jobs[name]
    if name == "verify" && !allowed_added.empty?
      head_job = head_job.merge(
        "needs" => Array(head_job["needs"]).map(&:to_s) - allowed_added,
      )
    end
    if name == "check" && allowed_added.include?("windows")
      windows_text = Array(jobs["windows"]["steps"]).map { |step| step["run"].to_s }.join("\n")
      windows_cross_check_text!(windows_text)
      head_job = head_job.merge("steps" => without_windows_steps(head_job["steps"]))
      base_job = base_job.merge("steps" => without_windows_steps(base_job["steps"]))
    end
    if name == "windows" && canonical_steps(head_job) != canonical_steps(base_job)
      # The Windows job may move from a warned skip to a fail-closed setup.
      # An unchanged job keeps its current shape; only a change must be
      # fail-closed and keep the cross-check.
      # It must keep the cross-check command and must not keep an exit-0 skip.
      windows_steps = Array(head_job["steps"])
      windows_text = windows_steps.map { |step| step["run"].to_s }.join("\n")
      windows_cross_check_text!(windows_text)
      if windows_steps.any? { |step| step["run"].to_s.lines.any? { |line| line.match?(/^\s*exit\s+0\s*$/) } }
        fail!("CI013", "windows job still contains an exit-0 skip")
      end
      head_job = head_job.merge("steps" => without_windows_job_steps(windows_steps))
      base_job = base_job.merge("steps" => without_windows_job_steps(base_job["steps"]))
    end
    if changes_text.include?(SELECT_TESTS) && %w[changes selection].include?(name)
      plan_steps = selection_steps(head_job["steps"])
      fail!("CI013", "job #{name} does not run #{SELECT_TESTS}") if plan_steps.empty?
      plan_text = plan_steps.map { |step| step["run"].to_s }.join("\n")
      budgeted = Regexp.new("budget\\.sh\"?\\s+\\d+\\s+\\S*" + Regexp.escape(SELECT_TESTS))
      unless plan_text.match?(budgeted)
        fail!("CI013", "job #{name} runs #{SELECT_TESTS} outside ci/budget.sh")
      end
      head_job = without_selection_outputs(head_job)
      base_job = without_selection_outputs(base_job)
      head_job = head_job.merge("steps" => without_selection_steps(head_job["steps"]))
      base_job = base_job.merge("steps" => without_selection_steps(base_job["steps"]))
    end
    if changes_text.include?(SELECT_TESTS) && name == "test"
      test_steps = Array(head_job["steps"]).select { |step| step["name"].to_s == "Test" }
      base_test_steps = Array(base_job["steps"]).select { |step| step["name"].to_s == "Test" }
      # A shadow-mode PR adds the selector without touching the test job.
      # Only a job that names a Test step, now or in the base, is wired for
      # the focused plan and must keep its contract.
      unless test_steps.empty? && base_test_steps.empty?
        fail!("CI013", "test job has no Test step") if test_steps.empty?
        test_text = test_steps.map { |step| step["run"].to_s }.join("\n")
        fail!("CI013", "test job lost cargo test --locked") unless test_text.include?("cargo test --locked")
        fail!("CI013", "test job does not read the focused plan") unless test_text.include?("test_scope")
        inventory_steps = Array(head_job["steps"]).select { |step| step["name"].to_s.start_with?("Test inventory") }
        fail!("CI013", "test job has no Test inventory step") if inventory_steps.empty?
        inventory_text = inventory_steps.map { |step| step["run"].to_s }.join("\n")
        inventory_budgeted = Regexp.new("budget\\.sh\"?\\s+\\d+\\s+\\S*test-inventory\\.sh")
        unless inventory_text.match?(inventory_budgeted)
          fail!("CI013", "test inventory runs outside ci/budget.sh")
        end
        head_job = head_job.merge("steps" => without_focused_test_steps(head_job["steps"]))
        base_job = base_job.merge("steps" => without_focused_test_steps(base_job["steps"]))
      end
    end
    base_trusted = trusted_base_steps(base_job["steps"])
    head_trusted = trusted_base_steps(head_job["steps"])
    unless base_trusted.empty?
      unless head_trusted.size == 1
        fail!("CI019", "job #{name} dropped the trusted base tools")
      end
    end
    head_trusted.each { |step| validate_fetch_step(name, step) }
    head_job = head_job.merge("steps" => without_trusted_base_steps(head_job["steps"]))
    base_job = base_job.merge("steps" => without_trusted_base_steps(base_job["steps"]))
    head_job = head_job.merge(
      "steps" => without_main_branch_cache_condition(head_job["steps"]),
    )
    base_job = base_job.merge(
      "steps" => without_main_branch_cache_condition(base_job["steps"]),
    )
    if %w[check debt].include?(name)
      head_job = head_job.merge("steps" => without_debt_baseline_paths(head_job["steps"]))
      base_job = base_job.merge("steps" => without_debt_baseline_paths(base_job["steps"]))
      head_job = head_job.merge("steps" => normalize_check_debt_layout(head_job["steps"]))
      base_job = base_job.merge("steps" => normalize_check_debt_layout(base_job["steps"]))
    end
    if name == "selection"
      head_job = head_job.merge("steps" => normalize_selection_classification(head_job["steps"]))
      base_job = base_job.merge("steps" => normalize_selection_classification(base_job["steps"]))
      head_guard = baseline_guard_step(head_job["steps"])
      if head_guard && head_guard["run"].to_s.match?(BASELINE_GUARD_RUN)
        head_job = head_job.merge("steps" => without_baseline_guard_body(head_job["steps"]))
        base_job = base_job.merge("steps" => without_baseline_guard_body(base_job["steps"]))
      end
    end
    if name == "windows"
      form = windows_selection_form(head_job)
      fail!("CI013", "windows job must be push-only or selected by a Rust pull request") if form.nil?
      head_job = normalize_windows_selection(head_job)
      base_job = normalize_windows_selection(base_job)
    end
    if name == "verify"
      verify_text = Array(head_job["steps"]).map { |step| step["run"].to_s }.join("\n")
      if jobs["windows"].is_a?(Hash) && windows_selection_form(jobs["windows"]) == "pr_selected"
        gate = "check_gate windows \x27${{ needs.changes.outputs.build_needed }}\x27 \x27${{ needs.windows.result }}\x27"
        unless verify_text.include?(gate)
          fail!("CI013", "verify must gate the windows result once a pull request can select it")
        end
      elsif verify_text.include?(WINDOWS_GATE)
        fail!("CI013", "verify must not gate windows while the job is push-only")
      end
      head_job = head_job.merge("steps" => without_windows_gate(head_job["steps"]))
      base_job = base_job.merge("steps" => without_windows_gate(base_job["steps"]))
      head_job = head_job.merge("steps" => without_extension_gate(head_job["steps"]))
      base_job = base_job.merge("steps" => without_extension_gate(base_job["steps"]))
    end
    head_shell = canonical_job_shell(head_job)
    base_shell = canonical_job_shell(base_job)
    if name == "test"
      # The test job may split into recorded-time shards. A matrix and its
      # outputs are data about how the same gates run, so take them from the
      # head while every other wiring key stays frozen.
      base_shell = base_shell.merge(
        "strategy" => head_shell["strategy"],
        "outputs" => head_shell["outputs"],
      )
      head_job = head_job.merge(
        "strategy" => base_job["strategy"],
        "outputs" => base_job["outputs"],
      )
    end
    unless head_shell == base_shell
      fail!("CI013", "job #{name} wiring changed; job wiring is never allowed to drift")
    end
    next if canonical_job(head_job) == canonical_job(base_job)
    changed << name
  end
  if !changed.empty? && !allow_change
    fail!("CI013", "workflow commands, needs, if, timeout, or runner changed without --allow-change: #{changed.join(", ")}")
  elsif !changed.empty?
    puts "CI013 allowed by local --allow-change: #{changed.join(", ")}"
  end
end

puts "workflow checks passed"
' "$workflow" "$base_workflow" "$allow_change" "$bootstrap"
