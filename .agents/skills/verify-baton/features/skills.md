# Skills picker

## Problem

A terminal user can see installed Claude Code and Codex skills, but Baton only lists them. The user still has to remember the provider syntax and retype it, there is no way to take a global skill into the project where the work belongs, and there is no way to remove a project copy without leaving the TUI. Claude also expands a skill only when `/name` starts the message, and Baton treats every leading slash as one of its own commands. A naive `/name` insertion would run `/review` instead of the skill. The old picker also marked every row as selected and could not reach a skill past the eighth row.

## Goals

- Insert a selected skill into the composer with one key.
- Install a global skill into the project's matching harness root, update it from the global source, and remove the project copy after confirmation.
- Use the portable token model: insert `$name` in the composer, then rewrite the final Claude payload to `/name` only when the harness is Claude.
- Keep the selected row visible past eight skills, sanitize row labels, and reject names that cannot form a provider token.
- Disable a skill for one repository identity root and refuse its insertion until it is enabled again.
- Keep the stored transcript in the user's `$name` form while the provider payload follows its native syntax.
- Honor Claude skill frontmatter with plain or quoted keys: hide agent-only (`user-invocable: false`) skills from the composer, and name the instructions file for an earlier `disable-model-invocation` skill.
- Resolve Claude plugin `enabledPlugins` across every Claude settings layer with the CLI's whole-file validation and non-boolean delete rule.
- Match Claude project and local plugin install records across a linked worktree's common repository, rejecting a misplaced or mismatched worktree backlink.
- Read the signed-in account's Claude synced plugin bucket and inline plugin directories, including their enablement rules.
- Keep a Claude skill's frontmatter session hooks alive across idle turns by reusing the thread's `claude` process until the launch configuration, session, or turn outcome says to close it.
- Honor a root-sourced Claude marketplace entry's own skills list.
- Refuse symlinks, non-regular files, oversized trees, unsafe destination roots, and accidental overwrites.

## Non-goals

- A remote skill marketplace or version pinning.
- Removing a global skill.
- A metadata editor.
- Skill execution inside the orchestration coordinator.
- Rewriting a Codex-only skill for Claude or a Claude-only skill for Codex.

## Proposed architecture

`src/sync.rs::scan_skill_roots` reads the global Claude and Codex skill roots, prefers Claude on duplicate names, and requires a `SKILL.md` or `skill.md` file. `skill_description` reads only the first 4 KB and the first 60 frontmatter lines, and accepts a single-line scalar. A container directory such as Codex's `.system` is scanned one level deep, so its built-in skills are listed instead of the container itself. `scan_skills_in(cwd)` adds the project roots `.claude/skills` and `.codex/skills`, and a project skill shadows a global skill with the same name.

`src/tui/mod.rs` maps those rows into `Overlay::SkillsPicker`, including the source path and whether the copy is project or global. `insert_skill` validates the name, inserts `$name ` at a token boundary, closes the picker, and reports the source. It adds a warning when the source differs from the current harness or when the thread is in orchestrate mode. `i` and `u` call `src/skills.rs::install_skill`, `p` calls `src/skills.rs::publish_skill`, and `d` opens a confirmation before `src/skills.rs::remove_skill`. `x` toggles a `project_disabled_skills` row keyed by the repository identity root; a disabled row says `off`, Enter refuses it, and the toggle writes a `skill.toggle` audit row in the same transaction.

`src/skills.rs` owns the install, update, and removal boundary. It validates the skill directory and name, refuses a project source and symlinked destination roots, copies the tree into a hidden staging directory with a file and byte cap, then renames it into place. Update first renames the existing directory to a hidden backup, swaps in the staging directory, and restores the backup if the swap fails. Removal renames the project copy to a hidden trash name, deletes it, and restores it if deletion fails. Internal `.baton-staging-*`, `.baton-backup-*`, and `.baton-trash-*` directories are hidden from discovery. Each transient name also carries the skill name after a 32-character id, so `reconcile_project_skills` can tell which project skill an interrupted run belonged to and repair it.

Claude's `skillOverrides` and plugin `enabledPlugins` maps are resolved by `claude_skill_settings` from the same settings layers the CLI uses, lowest priority first: the config dir's `settings.json`, `<cwd>/.claude/settings.json`, `<cwd>/.claude/settings.local.json`, the repository root's `.claude/settings.local.json` when the working directory is below it, and the platform managed policy file. `read_claude_skill_settings` validates each file as one unit: a malformed `skillOverrides` value or a non-object `enabledPlugins` drops every skill setting in that file, later layers replace earlier values, and a non-boolean `enabledPlugins` entry deletes the lower-layer value for that plugin key. A skill whose name resolves to `off` is dropped from the scan, so `/skills` hides it and `skill_dispatch.rs` keeps its mention literal; `on`, `name-only`, and `user-invocable-only` keep it enabled. Claude plugin skills are scanned after the native root using the resolved `enabledPlugins` map and ignore `skillOverrides`, and every other harness source is unaffected. Settings files are parsed leniently (comments and trailing commas allowed) through `harness_config::read_lenient_json`, which keeps the strict reader's symlink, owner, and size checks.

Claude plugin roots also come from the signed-in account's synced bucket and from inline plugin directories. `resolve_synced_plugin_bucket` reads `.claude.json`'s `oauthAccount` (or `CLAUDE_CODE_ORGANIZATION_UUID`, `CLAUDE_CODE_ACCOUNT_UUID`, and `CLAUDE_CODE_OAUTH_TOKEN`), validates both UUIDs, and names the `plugins/synced/<org>_<account>` bucket; the bucket is only read when its `.bucket-<org>_<account>` marker exists, its `manifest.json` row names are sanitized into folders, `generation >= 2` selects `<name>~gN`, `enabledPlugins` `<name>@synced: false` hides a row, and `syncClaudeAiPlugins: false` in any non-shared-project settings layer hides the whole bucket. Inline plugin directories come from repeatable `--plugin-dir` arguments in Baton's `commandOverrides.claude` and from `CLAUDE_CODE_PLUGIN_DIRS` in Claude's `settings.json` `env` or the process environment (relative launch arguments resolve against the working directory, relative environment entries are skipped, `~/` is expanded); a directory is either a plugin itself or a folder of manifest-bearing children, a `<name>@inline` setting or the manifest's `defaultEnabled: false` can hide it, and a managed `enabledPlugins` entry for the same name locks it out. An inline plugin claims its name first, then an installed plugin record that exists, then the first synced row, so a later source of the same name is never listed. `plugin_skill_roots` also accepts a root-sourced marketplace entry's `skills` list in place of the plugin's own roots, with a `.` entry mapping to `skills/`.

Claude plugin install records with `project` or `local` scope are matched by `PluginWorkspace`. The working directory is made absolute and symlink-resolved like the CLI's `process.cwd()`, while each record's `projectPath` stays lexical after absolute normalization. `plugin_repository_root` walks to the nearest `.git`; when that marker is a file it follows `gitdir:` only if `commondir` resolves under the common repository's `worktrees` directory and the `gitdir` backlink resolves to the worktree's own `.git` file, then returns the common repository root or the parent of its `.git` directory. An exact workspace match applies immediately; otherwise a record applies when the workspace repository root equals the repository root of the record's `projectPath`. `user` and `managed` records always apply, while an unknown scope is ignored. Relative `installPath` values resolve against the working directory.

`src/skill_dispatch.rs::prompt_for_provider_from_in` runs after the handoff or goal wrapper is built. For Claude, it finds the last known `$name` mention using the project and global scan for the turn's working directory, moves it to the start as `/name`, and keeps the rest of the payload as arguments. Earlier mentions of a `disable-model-invocation` skill or a `user-invocable-only` override become `/name` followed by `[The user invoked this skill. Follow the instructions at: <SKILL.md>]` because Claude's Skill tool refuses them. Other providers keep the prompt unchanged. The stored message remains the original `$name` text.

## Sub-features

- The Claude root is `CLAUDE_CONFIG_DIR/skills` when that variable is set, otherwise `~/.claude/skills`. The Codex root is `CODEX_HOME/skills` when set, otherwise `~/.codex/skills`.
- The project roots are `<cwd>/.claude/skills` and `<cwd>/.codex/skills`. A project skill shadows a global skill of the same name, and Claude still wins over Codex at the same level.
- Each root lists directories with `SKILL.md` or `skill.md`. A directory without either file is treated as a container and its immediate children are checked once. Deeper nesting is not scanned.
- Rows show `name (source | project|global)` and append ` | description` when the skill's frontmatter has a single-line `description:`. Rows are grouped by harness source with a count, such as `Claude (3)` and `Codex (1)`; the list sorts by source and then by name so each group stays contiguous, the count covers the whole catalog for that source, and the group header is drawn again when the window starts inside a group. The description is capped at 160 characters at scan time and truncated to the rendered row budget. Duplicate names keep the Claude row and hide the Codex duplicate. Empty discovery leaves the overlay closed and reports `no skills found in the configured Claude or Codex skill directories`.
- `/skills` opens the picker. Enter inserts `$name ` at the caret, adding a leading space when the preceding character is not whitespace. The picker closes and reports `inserted $name (source)`.
- `i` copies the selected global skill into `<cwd>/.claude/skills/<name>` or `<cwd>/.codex/skills/<name>` and reports `installed $name into <path>`. It refuses when the project already has that skill and asks for `u`.
- `u` replaces the project copy from the same harness's global source and reports `updated $name in <path>`. It refuses when the project copy is absent and asks for `i`. Selecting a project row uses the exact harness global source, not a cross-harness duplicate.
- `p` copies a project skill into the matching global root (`CLAUDE_CONFIG_DIR/skills` or `CODEX_HOME/skills`) and reports `published $name to <path>`. It never overwrites an existing global copy, and a global row is refused.
- `d` opens a confirmation for a project row. `y` removes the project copy, `n` returns to the picker, and Esc returns to the picker. A global row is refused with a message to edit its source directory. The confirmation names the relative destination, and success reports `removed $name from <path>`.
- The copier refuses a missing project directory, a source symlink, a symlink or non-directory in `.claude`, `.codex`, or `skills`, a source without `SKILL.md`, a project source, more than 2,048 files, more than 32 MiB, a tree deeper than 32 directories, and any non-regular file in the tree.
- Install, update, removal, and opening `/skills` reconcile first. A staged copy is deleted because only a rename can publish it, a trash copy finishes the removal the user asked for, a backup beside a live destination is dropped because the swap finished, and a backup with no destination restores the previous copy. A transient name without the id-and-name shape is left untouched, and a symlinked skill root is skipped rather than followed.
- Opening `/skills` after a repair reports `repaired N interrupted skill operation(s)`. The repair runs before the listing, so a skill that a crash left missing reappears in the same picker.
- Install never overwrites an existing project skill. Update replaces the project directory, so files removed from the global source are removed from the project copy. A failed swap restores the previous project copy. Removal stages the project directory before deletion, restores it on failure, and never touches the global source.
- The validator requires at least one ASCII letter, permits ASCII letters, digits, `:`, `_`, and `-`, and rejects `memories` because `$memories` is a Baton memory token. A rejected name leaves the picker open.
- The notice adds `switch to <source> before sending` when the row source differs from the current harness, and `/orchestrate off before sending` in orchestrate mode. It does not silently claim the current harness will use a different harness's skill.
- Claude receives one native skill command per payload. The last known `$name` mention becomes `/name` at the start; all other text, including a goal prefix or handoff, remains as arguments. Earlier skill mentions stay literal in the arguments.
- Claude dispatch ignores unknown names, mid-word mentions, punctuation immediately after the name, and names without an ASCII letter. That boundary prevents `$123` from becoming a command.
- Claude dispatch skips a skill mention inside a Markdown blockquote line: up to three leading spaces then `>`, including nested `> >` and `>>` lines. A quoted reply that names a skill therefore stays literal in the provider payload on both submit and steer, and a real mention after the quote still becomes `/name` at the front with the quoted text kept in the arguments. A quoted assistant reply is serialized as an assistant citation, expanded for the provider into an `<assistant_citations>` block, and never dispatches a skill from the quoted text; a mention in the citation comment or the user's prose still dispatches, as covered in `assistant-citations.md`.
- A Claude skill whose `skillOverrides` value resolves to `off` is hidden from `/skills` and its `$name` mention stays literal in the provider payload; `on`, `name-only`, and `user-invocable-only` keep the skill listed and dispatchable. The map is read from the config dir, project settings and local settings, the repository-root local settings, and managed settings, with the CLI's whole-map validation and hand-edited comments and trailing commas. Claude plugin skills and other harnesses ignore the map.
- Claude plugin `enabledPlugins` are read from the config dir, project settings and local settings, the repository-root local settings, and managed settings as one layered map. A boolean `true` enables a plugin, `false` disables it, and a non-boolean entry deletes the lower-layer value for that plugin key. A file whose `enabledPlugins` is not an object or whose `skillOverrides` is malformed is ignored as a whole, and comments and trailing commas are tolerated.
- Claude plugin install records with `project` or `local` scope apply when the record's `projectPath` matches the symlink-resolved working directory or resolves to the same repository root, including a linked worktree whose `.git` file, `commondir`, and `gitdir` backlink validate. The working directory is resolved through symlinks while the record's `projectPath` stays lexical, a worktree symlink follows the common repository, a misplaced worktree directory or a mismatched backlink leaves the record out, and a relative install path resolves against the working directory.
- The Claude synced plugin bucket is `CLAUDE_CONFIG_DIR/plugins/synced/<organization>_<account>` when `CLAUDE_CONFIG_DIR` is set, otherwise `~/.claude/plugins/synced/<organization>_<account>`. The bucket must sit behind a `.bucket-<organization>_<account>` marker and a readable `manifest.json`. Rows map `name` through the CLI's reserved-character replacement (`<>:"|?*\/` to `_`, trailing dots and spaces removed), skip empty or dot-prefixed directory names, and use `<name>~g<generation>` for an integer generation of 2 or more. The bucket is chosen from the stored `oauthAccount` (`organizationUuid`, `accountUuid`); `CLAUDE_CODE_ORGANIZATION_UUID` overrides the organization, and when `CLAUDE_CODE_OAUTH_TOKEN` is set the account comes from `CLAUDE_CODE_ACCOUNT_UUID` (or `unbound`) instead of the stored login. An invalid or missing UUID or organization means no synced bucket.
- `enabledPlugins` `<name>@synced: false` hides that synced plugin (the name is the plugin manifest name, or the row directory name when there is no manifest). `syncClaudeAiPlugins: false` hides every synced plugin; the shared project `.claude/settings.json` is ignored for this switch, matching Claude.
- Inline plugin folders come from repeatable `--plugin-dir <path>` and `--plugin-dir=<path>` arguments in `commandOverrides.claude` (a relative path resolves against the working directory and is skipped without one) and from `CLAUDE_CODE_PLUGIN_DIRS` in Claude's user or managed `settings.json` `env` (falling back to the process environment) split on the platform separator (`:` or `;`), with `~/` expanded and relative entries skipped. A directory that has `.claude-plugin/plugin.json`, `skills/`, or `SKILL.md` is one plugin; otherwise its sorted children that have `.claude-plugin/plugin.json` are plugins.
- An inline plugin is hidden by `enabledPlugins` `<name>@inline: false`, by the absence of an `<name>@inline` setting when its manifest sets `defaultEnabled: false`, or by a managed `enabledPlugins` boolean key for the same name; an `<name>@inline: true` setting wins over `defaultEnabled: false`. An enabled inline plugin claims its name first, so an installed plugin record and a synced row of the same name stay hidden; among installed and synced, an existing install record claims the name before the first synced row. A root-sourced marketplace entry (source `.`, `./`, or any all-dot path) contributes its own `skills` list instead of the plugin's `skills` folder or manifest list; an entry inside the install path that resolves to the plugin root maps to `skills/`, an entry outside the root is ignored and the plugin's own roots apply, an empty list or one with no existing declared directory also falls back to the plugin's roots, and a malformed `skills` value drops the live folder to the installed copy.
- The synced and inline bucket scan is covered by a TLA+ spec and seven mutants in `local_docs/verification/plugin-buckets-state-machine`: the enabled synced row condition, the `syncClaudeAiPlugins: false` switch, the account bucket match, the `<name>@inline: false` setting, the manifest `defaultEnabled: false` default, the managed name lock, and inline-first name claiming.
- A Claude skill's frontmatter `hooks` is read as a YAML mapping: an inline `{...}` with an entry, or an indented block whose first non-comment line is a `key:` line. A sequence, a scalar, an empty value, or a comment-only value is not a mapping. Such a skill adds session hooks unless its `context` is `fork`, because a forked skill's hooks end with its own agent. A clean turn that loaded one of those skills keeps its thread's `claude` process: the next turn in the same thread writes into it when the cwd, model, effort, permission mode, prompt-suggestion flag, auth env, and native session id all match. A `/name` submit or steer that names a hook skill, a successful top-level `Skill` tool call for one, or a reused process sets the hook flag; a failed `Skill` call does not. A changed configuration, `/compact`, a failed or interrupted turn, or a non-empty background roster closes the kept process, a pin for one thread is untouched by another thread's turn, and a `prompt_suggestion` frame buffered from the previous turn never ends the next turn. Hooks are not background work and never keep a turn open.
- Claude skill frontmatter is read for `user-invocable` and `disable-model-invocation` with YAML 1.1 boolean spellings (`true`/`false`, `yes`/`no`, `on`/`off`, `y`/`n`, `1`/`0`, and the `!!bool` tag), inline comments, and quotes. A frontmatter key at column zero may be plain or wrapped in one matching pair of single or double quotes; mismatched quotes, a space before the colon, a missing colon, a colon not followed by whitespace or end of line, and an extra key suffix do not match a key, and a quoted key reads the same inline, folded, or literal value through `key_rest` and `value_from_lines`. A Claude skill with `user-invocable: false` stays in the catalog but is hidden from `/skills` and a typed `$name` stays literal, so only the agent can invoke it. A skill with `disable-model-invocation: true` stays listed and dispatches as `/name` when it is the trailing mention; an earlier mention becomes `/name [The user invoked this skill. Follow the instructions at: <SKILL.md>]` once so Claude reads the file directly, because its Skill tool refuses the skill. The `skillOverrides` value `user-invocable-only` sets the same annotation. Claude plugin skills follow the frontmatter keys too, and other harnesses ignore them.
- The picker scrolls an eight-row window with Up and Down, wraps at both ends, and marks only the selected row with `❯`. Names are capped at 64 characters and sources at 16, with a trailing ellipsis when truncated.
- Row labels replace newline, tab, and terminal control characters before rendering. Long labels cannot add visual rows or push the selected row outside the window.

## How to get to it (user POV)

```text
/skills
Enter
Down
Enter
```

The first Enter opens the picker. Each Down moves one row, and the rows are grouped by source, so every Claude row comes before the Codex rows. The second Enter inserts the selected `$name ` into the composer. If the notice says `/orchestrate off before sending`, switch the thread to one harness before submitting. For a Claude skill, Baton converts the final provider payload from `$name` to `/name`.

To install a global skill into the project, open `/skills`, select the global row, and press `i`. To update that project copy later, change the global skill, reopen `/skills`, select the project row, and press `u`. To remove the project copy, open `/skills`, select the project row, press `d`, and confirm with `y`. The global copy stays in place. If Baton was interrupted part way through any of those steps, the next install, update, removal, or `/skills` open repairs the leftover directory before doing anything else.

## Driving it with the verification harness

```sh
.agents/skills/verify-baton/scripts/slash_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence

.agents/skills/verify-baton/scripts/skill_blockquote_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence

.agents/skills/verify-baton/scripts/skill_frontmatter_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence

.agents/skills/verify-baton/scripts/skill_overrides_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence

.agents/skills/verify-baton/scripts/plugin_settings_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence

.agents/skills/verify-baton/scripts/plugin_worktree_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence

.agents/skills/verify-baton/scripts/plugin_buckets_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence

.agents/skills/verify-baton/scripts/claude_skill_hooks_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence

uv run --no-project python scripts/skills_probe.py \
  --binary target/debug/baton \
  --evidence-dir local_docs/verification/evidence
```

The skill-frontmatter probe isolates `HOME`, `BATON_HOME`, and `CLAUDE_CONFIG_DIR`, seeds `.claude/skills/{hidden,quoted-agent,only,plain,quoted}` with `user-invocable: false # hide`, `'user-invocable': false`, `disable-model-invocation: yes`, a plain description, and a quoted `"description": "Quoted #1"`. It requires `/skills` to list `only`, `plain`, and `quoted` with its quoted description but not `hidden` or `quoted-agent`, a submitted `$hidden $quoted-agent hidden case` to reach the harness literal, an earlier mention of the manual skill to become `/only [The user invoked this skill. Follow the instructions at: <SKILL.md>]`, and the trailing manual mention to dispatch as `/only` without the annotation. The skill-overrides probe isolates `HOME`, `BATON_HOME`, and `CLAUDE_CONFIG_DIR`, seeds `.claude/skills/demo` and `.claude/skills/keeper`, and writes a commented, trailing-comma global `settings.json` with `{"skillOverrides":{"demo":"off"}}`. It requires `/skills` to show `keeper (claude, project)` and not `demo (claude, project)`, a submitted `$demo off case` to reach the harness literal, and after writing a project `.claude/settings.json` with `{"skillOverrides":{"demo":"on"}}`, a submitted `$demo on case` to become `/demo on case`. The plugin-settings probe isolates every harness home, installs a plugin skill through `plugins/installed_plugins.json`, and opens `/skills` after each settings change. It requires a project `settings.json` to enable the plugin, a local `false` and a non-boolean value to hide it, local `true` to re-enable it, a commented config `settings.json` to be read, and a malformed `enabledPlugins` file to be ignored as a whole while the lower layer stays active. The plugin-worktree probe isolates every harness home, creates a main repository with a linked worktree, nested directory, symlink, unrelated folder, and a decoy worktree with a mismatched backlink, and writes project and local plugin records for the main checkout plus a user fallback. It requires `/skills` from the worktree, nested folder, and symlinked cwd to list the project and local plugin skills and not the user fallback, while the unrelated folder and decoy list only the user fallback. The plugin-buckets probe isolates every harness home and the `CLAUDE_CODE_*` override variables, seeds the signed-in account's synced bucket with a normal and a generation-two plugin plus a decoy bucket for another account, seeds an inline plugin through `commandOverrides.claude` `--plugin-dir`, and opens `/skills` after each settings change. It requires the synced and inline skills plus the project skill to show, the other account's bucket to stay absent, `pstack@synced: false` to hide only that synced skill, `syncClaudeAiPlugins: false` to hide both synced skills while the inline skill stays, and `acme@inline: false` to hide the inline skill. The Claude skill hooks probe isolates `HOME`, `BATON_HOME`, `CLAUDE_CONFIG_DIR`, and every harness home, seeds a `guard` skill with a `hooks` mapping and a `plain` skill without one, runs a `/guard` turn and a follow-up turn in the same thread, then `/new`, a `/plain` turn and a plain follow-up, and requires the two guard turns to share one `claude` pid while the two plain turns each start a new process, three starts in all. The blockquote probe seeds `.claude/skills/demo`, drives a fake Claude stream-json process through the real TUI, and requires the exact provider prompt sequence: a blockquote-only message stays literal, a blockquote followed by a real `$demo` mention becomes `/demo` with the quote kept in the arguments, a fenced-code-only message stays literal, a message with inline and fenced `$demo` code and a real prose `$demo` becomes `/demo` with the code kept in the arguments, and a steered blockquote stays literal while the turn runs. The slash probe creates isolated `CLAUDE_CONFIG_DIR` and `CODEX_HOME` trees with one skill each and a real `SKILL.md`. It requires `Skills: 2`, `enter insert`, the install, update, and remove hints, both source rows with project/global labels, selects the Codex row with Down, presses Enter, requires the insertion notice plus the source and orchestrate warnings, and checks the composer line itself for `$codex-demo `. The skills probe starts from a global-only skill, installs it with `i`, changes the global source, reopens the picker on the project row, updates with `u`, verifies the project `SKILL.md` changed from version one to version two, then reopens the picker, removes the project copy with `d` and `y`, and verifies the global copy remains.

### Unit proof

```sh
cargo test --locked --lib tui::tests::skills_picker -- --nocapture
cargo test --locked --lib skill_dispatch::tests -- --nocapture
cargo test --locked --lib sync::tests::skill_roots -- --nocapture
cargo test --locked --lib sync::tests::project_skills -- --nocapture
cargo test --locked --lib sync::tests::skill_description -- --nocapture
cargo test --locked --lib frontmatter::tests -- --nocapture
cargo test --locked --lib sync::tests::claude_skill_session_hooks_are_read_from_frontmatter -- --nocapture
cargo test --locked --lib adapters::claude::tests::a_skill_with_session_hooks_keeps_its_claude_process_for_the_next_turn -- --nocapture
JAVA_HOME=/opt/homebrew/opt/openjdk@21 bash local_docs/verification/claude-skill-hooks-state-machine/run.sh
cargo test --locked --lib sync::tests::quoted_frontmatter_keys_set_skill_flags -- --nocapture
cargo test --locked --lib sync::tests::frontmatter_invocation_keys_set_claude_flags_only -- --nocapture
cargo test --locked --lib sync::tests::skill_overrides -- --nocapture
cargo test --locked --lib sync::tests::enabled_plugin -- --nocapture
cargo test --locked --lib sync::tests::a_malformed_claude_skill_settings_file_is_ignored_as_a_whole -- --nocapture
cargo test --locked --lib sync::tests::repository_root_local_settings_apply_to_enabled_plugins_below_the_repository -- --nocapture
cargo test --locked --lib sync::tests::a_project_plugin_record_matches_a_linked_worktree -- --nocapture
cargo test --locked --lib sync::tests::local_scope_plugin_records_follow_project_matching -- --nocapture
cargo test --locked --lib sync::tests::a_symlinked_project_path_record_stays_lexical -- --nocapture
cargo test --locked --lib sync::tests::plugin_repository_root_rejects_untrusted_worktree_metadata -- --nocapture
cargo test --locked --lib sync::tests::relative_plugin_install_paths_resolve_against_the_workspace -- --nocapture
cargo test --locked --lib sync::tests::commented_claude_settings_are_read_for_enabled_plugins -- --nocapture
cargo test --locked --lib sync::tests::synced_plugin_bucket -- --nocapture
cargo test --locked --lib sync::tests::inline_plugin -- --nocapture
cargo test --locked --lib sync::tests::inline_plugins -- --nocapture
cargo test --locked --lib sync::tests::plugin_dirs_env -- --nocapture
cargo test --locked --lib sync::tests::settings_env_plugin_dirs -- --nocapture
cargo test --locked --lib sync::tests::managed_plugin_name_locks_inline_plugin -- --nocapture
cargo test --locked --lib sync::tests::sync_claude_ai_plugins_false_hides_synced_plugins -- --nocapture
cargo test --locked --lib sync::tests::another_accounts_synced_plugin_bucket_is_ignored -- --nocapture
cargo test --locked --lib sync::tests::a_disabled_synced_plugin_is_hidden -- --nocapture
cargo test --locked --lib sync::tests::an_injected_claude_oauth_token_uses_the_environment_account -- --nocapture
cargo test --locked --lib sync::tests::claude_code_organization_uuid_overrides_the_stored_organization -- --nocapture
cargo test --locked --lib sync::tests::a_synced_plugin_bucket_needs_its_marker -- --nocapture
cargo test --locked --lib sync::tests::a_default_disabled_inline_plugin_is_hidden -- --nocapture
cargo test --locked --lib sync::tests::an_inline_plugin_replaces_an_installed_plugin_of_the_same_name -- --nocapture
cargo test --locked --lib sync::tests::plugin_manifest_skill_directories_stay_inside_the_plugin -- --nocapture
cargo test --locked --lib sync::tests::a_root_sourced_marketplace_entry_skills_list_replaces_the_plugin_skills -- --nocapture
cargo test --locked --lib sync::tests::a_non_root_source_marketplace_entry_skills_list_is_ignored -- --nocapture
cargo test --locked --lib sync::tests::a_root_sourced_marketplace_entry_dot_skills_uses_the_default_folder -- --nocapture
cargo test --locked --lib sync::tests::marketplace_entry_skills_outside_the_root_fall_back_to_the_plugin -- --nocapture
cargo test --locked --lib sync::tests::a_malformed_marketplace_entry_skills_list_drops_the_live_folder -- --nocapture
JAVA_HOME=/opt/homebrew/opt/openjdk@21 bash local_docs/verification/plugin-buckets-state-machine/run.sh
cargo test --locked --lib skill_dispatch::tests::a_skill_turned_off_in_project_settings_stays_literal -- --nocapture
cargo test --locked --lib tui::tests::skills_command_hides_a_skill_turned_off_by_claude_settings -- --nocapture
cargo test --locked --lib harness_config::tests::a_lenient_settings_reader_refuses_a_symlink -- --nocapture
cargo test --locked --lib tui::tests::skills_command_lists_project_skills -- --nocapture
cargo test --locked --lib tui::tests::skills_picker_shows_sanitized_descriptions -- --nocapture
cargo test --locked --lib tui::tests::skills_picker_groups_sources_with_counts -- --nocapture
cargo test --locked --lib skills::tests -- --nocapture
cargo test --locked --lib tui::tests::skills_command_repairs_a_crashed_swap_before_listing -- --nocapture
cargo test --locked --lib skills_picker_installs_and_updates_a_project_copy -- --nocapture
cargo test --locked --lib skills_picker_explains_a_refused_install_or_update -- --nocapture
cargo test --locked --lib skills_picker_removes_a_project_copy_after_confirmation -- --nocapture
cargo test --locked --lib skills_picker_refuses_to_remove_a_global_row -- --nocapture
cargo test --locked --lib sync::tests::internal_install_directories_are_hidden -- --nocapture
JAVA_HOME=/opt/homebrew/opt/openjdk@21 bash local_docs/verification/skill-install-state-machine/run.sh
JAVA_HOME=/opt/homebrew/opt/openjdk@21 bash local_docs/verification/skill-remove-state-machine/run.sh
```

### Coverage map

`skills_picker_inserts_skill_tokens_at_token_boundaries` proves a Codex token starts a new word at a mid-word caret and a Claude token keeps a trailing source label. `skills_picker_warns_when_source_or_mode_needs_switching` proves both warnings. `skills_picker_rejects_reserved_and_unsafe_names_and_keeps_the_picker_open` proves `$memories` refusal, control and newline rejection, one rendered line, and the picker staying open. `skills_picker_window_follows_selection_past_eight` proves the window, the single selected cursor, and Down wrapping from the last row to the first. `skills_picker_groups_sources_with_counts` proves the Claude and Codex headers carry whole-catalog counts. `skills_picker_visible_window_fits_a_short_terminal` proves the selected row stays visible when the overlay is shorter than the default eight-row window. `skill_tokens_submit_as_messages_instead_of_slash_commands` proves `$name` reaches the engine as a normal message. `skills::tests` proves copy, install refusal, update replacement, missing install, project-source refusal, missing project directory, missing `SKILL.md`, file-limit cleanup, source symlink refusal, and symlinked destination refusal. `skills_picker_installs_and_updates_a_project_copy` proves `i` and `u` from the real picker and the resulting notices and files. `skills_picker_explains_a_refused_install_or_update` proves the project-skill and missing-project-copy guidance. `skills_picker_removes_a_project_copy_after_confirmation` proves the confirmation, cancel path, real deletion, and success notice. `skills_picker_refuses_to_remove_a_global_row` proves the global refusal. `sync::tests::internal_install_directories_are_hidden` proves staging, backup, and trash directories never become picker rows. `skill-install-state-machine` proves install starts only from absent, update never loses a destination on a failed swap, update uses a backup, and terminal states clear staging and backup; two mutants are caught. `skill-remove-state-machine` proves removal starts only from a present project copy, leaves the global source unchanged, restores the project copy on failed deletion, and clears staging in terminal states; two mutants are caught. `skill_dispatch::tests` proves Claude rewriting, goal-prefix placement, last-mention precedence, ignored boundaries, digit-only rejection, handoff-history exclusion, goal-text exclusion, unchanged Codex prompts, blockquoted mention skipping (nested, indented, and CRLF lines), a real mention after a blockquote still dispatching, a blockquoted mention never hiding an earlier real mention, code mention skipping (backtick and tilde fences, a fence inside a blockquote or list item, an indented fence, an unclosed fence, a four-backtick fence holding a shorter run, indented code lines, tabs, a four-space paragraph or list continuation, and single- and double-backtick inline code with an escaped opener tick), a prose mention still dispatching after a code block, a four-space list continuation, or a lazy blockquote continuation, and a later code mention never hiding an earlier prose mention. `markdown_code_ranges` is a line-for-line port of T3's `markdownCodeRanges` at `740de3ef3a`: an ephemeral differential harness ran 20,094 curated and generated prompts through both and found zero mismatches (2027-01-01). `skill_blockquote_probe.py` proves the same through the real TUI on submit and steer, including the fenced-only and fenced-inline-mixed prompts, and logs the exact provider prompts. `runtime::tests::claude_payload_uses_native_skill_syntax_and_keeps_the_transcript_token` proves the provider payload is `/review` while the stored user message stays `$review`. `sync::tests::skill_roots_scan_flat_and_container_directories` and `claude_skills_win_duplicate_names_and_codex_adds_the_rest` prove `SKILL.md` discovery, one-level container scanning, Claude precedence, and source labels. `sync::tests::project_skills_shadow_global_skills_and_keep_their_harness`, `a_project_codex_skill_is_listed_when_no_claude_skill_exists`, `skill_dispatch::tests::project_skills_are_known_from_the_project_cwd`, `project_skills_do_not_rewrite_codex_prompts`, and `tui::tests::skills_command_lists_project_skills` prove the project roots, their precedence, the Claude rewrite, and the `/skills` listing. `sync::tests::skill_descriptions_come_from_frontmatter`, `skill_description_is_capped_and_reads_the_lowercase_file`, and `tui::tests::skills_picker_shows_sanitized_descriptions` and `tui::tests::skills_picker_toggles_a_disabled_skill_for_the_project` prove description parsing, per-project disabling, the refusal, and the audit row, the 160-character cap, the lowercase file, row rendering, truncation, and sanitization. `sync::tests::enabled_plugins_are_read_from_project_and_local_settings_layers` proves a project `settings.json` enables an installed plugin, a local `false` hides it, and a local `true` re-enables it. `sync::tests::enabled_plugin_entries_are_boolean_or_delete_lower_layers` proves a non-boolean entry deletes the lower-layer plugin key while later layers win. `sync::tests::a_malformed_claude_skill_settings_file_is_ignored_as_a_whole` proves a non-object `enabledPlugins`, a non-map `skillOverrides`, and a bad override value each drop the whole file while keeping lower valid layers. `sync::tests::repository_root_local_settings_apply_to_enabled_plugins_below_the_repository` proves the repository-root local layer applies below the repository and outranks the working directory's local layer. `sync::tests::commented_claude_settings_are_read_for_enabled_plugins` proves comments and trailing commas in plugin settings are tolerated. `plugin_settings_probe.py` proves the same enable, local disable, local delete, local re-enable, commented config, and malformed-file cases through the real TUI `/skills` picker. `sync::tests::a_project_plugin_record_matches_a_linked_worktree`, `local_scope_plugin_records_follow_project_matching`, `a_symlinked_project_path_record_stays_lexical`, `plugin_repository_root_rejects_untrusted_worktree_metadata`, and `relative_plugin_install_paths_resolve_against_the_workspace` prove linked worktree matching, local scope, lexical project paths, malformed or misplaced worktree metadata rejection, and relative install paths; `plugin_worktree_probe.py` proves the same through the real TUI picker screens. `sync::tests::synced_plugin_bucket_lists_the_signed_in_accounts_plugins`, `a_synced_plugin_bucket_needs_its_marker`, `another_accounts_synced_plugin_bucket_is_ignored`, `a_disabled_synced_plugin_is_hidden`, `sync_claude_ai_plugins_false_hides_synced_plugins`, `an_injected_claude_oauth_token_uses_the_environment_account`, and `claude_code_organization_uuid_overrides_the_stored_organization` prove the synced bucket's marker, account selection, generation folder, disabled row, and switch; `inline_plugins_come_from_claude_launch_args`, `inline_plugin_bundle_lists_manifest_bearing_children`, `settings_env_plugin_dirs_list_inline_plugins`, `plugin_dirs_env_expands_home_and_skips_relative_entries`, `a_default_disabled_inline_plugin_is_hidden`, `managed_plugin_name_locks_inline_plugin`, `an_inline_plugin_replaces_an_installed_plugin_of_the_same_name`, and `plugin_manifest_skill_directories_stay_inside_the_plugin` prove inline discovery and claiming; `a_root_sourced_marketplace_entry_skills_list_replaces_the_plugin_skills`, `a_non_root_source_marketplace_entry_skills_list_is_ignored`, `a_root_sourced_marketplace_entry_dot_skills_uses_the_default_folder`, `marketplace_entry_skills_outside_the_root_fall_back_to_the_plugin`, and `a_malformed_marketplace_entry_skills_list_drops_the_live_folder` prove the marketplace entry skills list; `plugin_buckets_probe.py` proves the synced and inline picker outcome through the real TUI; `plugin-buckets-state-machine` proves the selection rules with seven mutants caught. The PTY probes prove the real picker, project/global labels, warnings, composer insertion, install, update, and removal.

## Proof

- `skills::tests::publish_copies_a_project_skill_into_the_global_root`
- `skills::tests::publish_refuses_an_existing_global_copy`
- `skills::tests::publish_refuses_a_symlinked_global_root`
- `tui::tests::skills_picker_publishes_a_project_copy`
- `tui::tests::skills_picker_refuses_publish_for_a_global_row`
- `scripts/skills_publish_probe.py`, which opens `/skills` in a real TUI, presses `p`, and checks the global file

## Alternatives

- Insert `/name` directly into the composer. Rejected because Baton treats every leading `/` as one of its own commands, so `/review` would open Baton's review overlay and an unknown skill would produce `unknown command`.
- Insert `/name` only after a hidden mode or bypass submit. Rejected because it adds a second composer grammar and still breaks when a goal or handoff prefix is prepended.
- Insert `$name` for every source and rewrite only the final Claude payload. Chosen because it keeps the stored transcript portable and survives goal and handoff wrappers because the rewrite runs after they are built.
- Prefix the existing composer text for Claude. Rejected because `/skills` runs as a command and clears the composer before the picker opens, and a later goal or handoff wrapper can still move a leading slash away from the start.
- Keep the picker display-only. Rejected because it leaves the user to remember the invocation syntax and was the gap this slice closes.

## Risks and mitigations

- Claude expands one skill per payload. The last known mention wins; earlier mentions remain literal arguments. The feature does not promise multiple native Claude skills in one message.
- A selected token belongs to its source harness. The row and notice name that source, and the notice warns when a switch is required. Baton does not silently rewrite a Claude-only skill for Codex or the reverse.
- New threads start in orchestrate mode. The coordinator may rewrite or route the goal, so the notice says `/orchestrate off before sending`; the feature does not claim native skill dispatch through orchestration.
- `$memories` is reserved by Baton memory expansion. The validator rejects a skill named `memories`, and the notice names the collision instead of reporting a false success.
- Skill discovery is synchronous and now reads the first 4 KB of each skill file for the description. A pathological local tree can still delay the TUI. The accepted local limit is a few hundred entries; move the scan to a background task if a real tree exceeds that or lives on a slow network mount.
- A directory without `SKILL.md` is not a skill. One level of container scanning covers `.system`; deeper custom nesting is not claimed.
- Duplicate names show one row, with Claude first. A same-named Codex skill cannot be selected from this picker.
- Names and sources come from the filesystem. Rows use a single-line sanitizer and truncation, and insertion uses a validated ASCII token rather than rendered text.
- An update uses two renames, old to backup and staging to destination. A rename failure restores the backup, but a process crash between those renames can leave a hidden backup and no project skill. Removal uses a rename to a hidden trash path before deletion; a crash between those operations can leave a hidden trash copy. Discovery hides both names so neither masquerades as a skill. Automatic crash recovery remains open.
- Update replaces the whole project skill directory. It does not merge project edits into the global source.

## Completion

- Typing `/skills ` offers the scanned skill names with their descriptions, bounded to 40 rows; a typed prefix narrows the list before the bound applies, Tab fills `/skills <name> `, and Enter opens the picker with that name as its filter. Skills hidden by `user-invocable: false` or a `skillOverrides` `off` are never offered.
- The scan walks every harness skill root, so its result is cached with the project and home it came from and refreshed after five seconds or when `/skills` runs. Typing a filter therefore does not re-read the disk on every keystroke.
- Proof: `skills_completion_offers_skill_names_and_filters_by_prefix`, `skills_completion_reuses_the_scan_until_the_skills_command_refreshes_it`, and `.agents/skills/verify-baton/scripts/skills_completion_probe.py`.

## Gotchas

- `/skills` lists project skills for the current thread's working directory ahead of global skills, and shows a frontmatter description when one exists. Enter inserts, `i` installs, `u` updates, and `d` removes a project copy after confirmation, and `x` toggles a per-project disabled marker (a disabled row says `off` and Enter refuses it).
- The picker marks each row as `project` or `global`. Install is global to project; `p` publishes a project copy to the matching global root and never overwrites an existing global copy. Removal is project to absent only.
- The first Enter opens the picker; the second Enter inserts the selected row. `i` installs a global copy, `u` updates an existing project copy from its exact harness global source, and `d` removes a project copy only after the confirmation.
- The composer keeps `$name`; only the Claude provider payload becomes `/name`.
- An orchestrate-mode thread needs `/orchestrate off` before a skill can reach one harness.
- A selected row past eight entries requires Up or Down to bring it into the visible window.
- The PTY proofs cover composer insertion and local install, update, and removal, not a live provider skill execution. The dispatch rewrite is covered by Rust unit tests.
