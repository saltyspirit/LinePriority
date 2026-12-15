# LinePriority

LinePriority puts blockers before the issues they block. It can check one Linear project or follow dependencies across all projects visible to your account. Issues stay in their original projects. The person or agent that creates an issue sets its base priority and records prerequisites in Linear. The Rust CLI needs no model, database or background service.

## Use with Codex, Pi or another agent

Install with stable Rust and Cargo. From a checkout of this repository, run:

```sh
cargo install --locked --path .
linepriority install-skill
linepriority --help
```

The second command installs the bundled [Agent Skill](skills/linepriority/SKILL.md) at `~/.agents/skills/linepriority/SKILL.md`. Both Codex and Pi look there. It works offline and leaves existing files alone. If your copy differs, compare the two files before replacing yours.

Start a new session with `linepriority` on the agent's `PATH`. Try an offline check first:

- Codex: `$linepriority Check the CLI with --help. Do not contact Linear.`
- Pi: `/skill:linepriority Check the CLI with --help. Do not contact Linear.`

For a project-only installation, run `linepriority install-skill --dir .agents/skills` from the project root instead of installing at user level. For other agents, pass the directory they use for skills, for example `linepriority install-skill --dir "$HOME/.claude/skills"`. The command adds the `linepriority` subdirectory. Agents with shell access can also use the CLI directly without a skill.

For live use, supply `LINEAR_API_KEY` through the agent's approved secret manager or the CLI process environment. Keep the key out of prompts and files. Allow HTTPS to `api.linear.app`. Installing a skill gives the agent instructions, not access to Linear. For a first live check, ask it to preview one project by UUID and report proposed changes without applying them.

## Build and test

Use stable Rust with Cargo, rustfmt and Clippy. The checks run offline after Cargo downloads the locked dependencies. Tests do not need a Linear key.

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
```

The executable is `target/release/linepriority`. To put it on your PATH, run `cargo install --locked --path .`.

## Preview a project

Pass `LINEAR_API_KEY` through the process environment. Use the project UUID, not the short code in the Linear URL. Verify the workspace and project before you run the command.

```sh
linepriority plan "$PROJECT_ID"
```

The JSON result shows `order`, `changes` and `digest`. Check each proposed promotion and rank change. If `changes` is empty, stop. The digest identifies the data you reviewed. It does not grant permission to edit a project.

To protect a priority that someone set explicitly, add `--lock ENG-42` to both commands. Repeat the flag for each protected issue. A lock protects the priority, not the position. LinePriority cannot infer who set a priority. It does not save locks between runs.

## Check a workspace

```sh
linepriority workspace
```

This command previews all projects visible to the current Linear account. Use it only when you have permission to read the whole workspace. It follows open `blocks` links across projects and leaves issues in their original projects. Archived projects and issues with no project stay out of the update.

When manual order and priority order disagree for issues at the same priority, check the project plan before choosing either view. For example, if the priority view already follows the agreed test and review sequence, keep that order:

```sh
linepriority workspace --prefer-priority "$PROJECT_ID"
linepriority workspace apply "$DIGEST" --prefer-priority "$PROJECT_ID"
linepriority workspace
```

Use `--prefer-manual` instead if the manual view is correct. Give each option the UUID of the project it applies to. Repeat all choices and priority locks when you apply the plan. A preference breaks ties between ready issues. It cannot put a dependent ahead of its blocker.

If neither view matches an agreed sequence, list the issue identifiers in the intended order. For a conflict, include the entire group at that priority in one list, or explicitly select the manual or priority view for the remaining issues. Repeat `--sequence` for separate lists. An issue can appear only once. The CLI does not infer a dependency from a number in an issue title.

```sh
linepriority workspace --sequence ENG-3,ENG-1,ENG-2
linepriority workspace apply "$DIGEST" --sequence ENG-3,ENG-1,ENG-2
```

Check `applicable` before `changes`. If `applicable` is false, the CLI withholds all changes. Inspect `conflicts` and review the complete order before applying a resolution. The digest covers the workspace, its projects, your choices and the proposed changes. Single-project commands never expand their own scope.

## Apply a reviewed plan

Only apply changes within the scope you have permission to edit. Use the digest from the preview, with the same project and locks.

```sh
linepriority apply "$PROJECT_ID" "$DIGEST"
linepriority plan "$PROJECT_ID"
```

A successful repeat preview has no changes. Linear updates one issue at a time. If an update fails or another editor changes the project, some writes may already have reached Linear. Inspect the affected issues and preview the project again. Never replay a failed batch blindly.

## How the order works

If `A` blocks `B` and `B` blocks `C`, making `C` High also raises `A` and `B` to at least High. They appear in that order. An unrelated Urgent issue can still come before `A`.

- Only open issues participate. Completed, canceled, duplicate and archived issues stay untouched.
- Among ready issues, urgency comes first. Unassigned priority comes last. Ties use the existing manual position, then the issue ID.
- LinePriority only raises priority. After a dependency disappears, reassess the base priority in Linear. The CLI has no record of the earlier value.
- Cycles, incompatible priority locks and incomplete responses stop the update. A single-project command also stops at an open dependency outside its project. Use a workspace preview to check both ends if you have access.
- Only `priority`, `sortOrder` and `prioritySortOrder` can change. Filters and groups in Linear can hide the stored order. Compare issues in an ungrouped manual view.

## Hermes

After creating or editing issues, save the base priorities and `blocks` links in Linear first. Run one preview per affected project, not one per issue. Check the proposed changes against the user's instructions and the profile's write permissions. If a change falls outside that scope, stop at the preview. Keep the key and project data out of logs and Git.
