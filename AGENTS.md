## Working conventions

- Write code and comments in English. Reply to the user in Brazilian Portuguese (pt-BR).
- Commit only when the user requests it or a manually invoked skill explicitly requires it. Use Conventional Commits with the description in pt-BR.
- Match singular or plural to the count: `1 classe`, `2 classes`, not `classe(s)`.
- Record every significant user-facing change, including fixes, skills, and extensions, in `CHANGELOG.md` as part of the same change. Use `package.version` from `Cargo.toml` for the release heading (omit a trailing `.0` patch); create the heading if missing. Describe what changed for the user in pt-BR.

## Agent skills

### Issue tracker

Issues and specs live under `.scratch/<feature>/`. See `docs/agents/issue-tracker.md` when publishing or fetching tickets and specs.

### Triage labels

Use the default labels in `docs/agents/triage-labels.md` when reading or changing issue status.

### Domain docs

This repo uses a single-context layout. See `docs/agents/domain.md` before exploring the codebase.
