# LinePriority

LinePriority orders open issues in one Linear project. The person or agent that creates an issue sets its priority and records its prerequisites. The Rust CLI puts those prerequisites first. It makes no model calls and needs no database or background service.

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
- Cycles, incompatible priority locks, incomplete responses and open dependencies across project boundaries stop planning.
- Only `priority`, `sortOrder` and `prioritySortOrder` can change. Filters and groups in Linear can hide the stored order. Compare issues in an ungrouped manual view.

## Hermes

After creating or editing issues, save the base priorities and `blocks` links in Linear first. Run one preview per affected project, not one per issue. Check the proposed changes against the user's instructions and the profile's write permissions. If a change falls outside that scope, stop at the preview. Keep the key and project data out of logs and Git.
