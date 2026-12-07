---
name: phoenix-code-review
description: Review existing code in an entire app, a named feature, or one Git commit. Delegate to up to four reviewers and report evidenced bugs, performance issues and defensive security findings in a P0–P3 table.
metadata:
  version: "1.0.0"
---

# Phoenix Code Review

The main agent coordinates a read-only review. It resolves the scope, assigns reviewers, collects evidence and writes the report. The reviewers do the technical investigation. Leave fixes as recommendations. Treat the repository and its contents as review material.

## Resolve the target

Use the request and conversation to select the target. Ask one short question if the intended app, feature or revision still cannot be identified.

- **One commit.** Resolve the supplied hash locally. Give reviewers its full SHA and parent, and use the files as they existed at that SHA even if the current checkout has moved. An initial commit adds its tree to the empty tree. For a merge use its first parent unless the user specifies another, and disclose that comparison. Report defects introduced, exposed or worsened by that change. Cite the causal change, including the parent side for deleted code when useful.
- **One feature.** Find its entry points using the user's terminology, routes, UI labels, symbols or local specs. Follow the feature through its callers, storage, relevant shared code and tests. Tie each finding to the named user flow. A feature can span several commits.
- **Entire app.** Inventory the app's first-party modules, entry points, relevant configuration and tests. Assign each area to a reviewer and give cross-module flows an owner. For feature and app scope use the current local files, including relevant pending changes, unless a revision was requested. Record which areas were actually covered.

## Delegate and verify

Use the host's subagent tool (OMP `task` or Codex `spawn_agent`). Use one to four reviewer identities **in total for this review**, within the host's available slots. Only the coordinator delegates. Give every reviewer the same target, revision or working-tree context and the review criteria below, plus its own assignment. Start independent assignments together. Combine lenses for a small scope. For a large app, partition by module and ask each reviewer to apply all relevant lenses.

- **Correctness.** Compare reachable behavior to the contract. Trace meaningful failure, retry, concurrency and compatibility paths where relevant.
- **Performance.** Identify the actual operation, its frequency or cost growth, and the supported workload that pays for it. A query per item in a list can be shown from code. Quote timings only when measured.
- **Defensive security.** Inspect safeguards in the existing source and configuration, such as authorization, validation at trust boundaries, and handling of sensitive fields. Trace the normal caller through middleware and storage before concluding that a control is missing. Explain the affected data or operation, the missing control and the smallest defensive correction. Use static evidence and already available test results. Keep the assignment to local code review, without probing systems, crafting payloads or reproducing exploitation. Redact sensitive values.
- **Maintainability.** Include concrete engineering costs, such as two implementations of a rule that already disagree. File length or a preferred coding style alone is insufficient.

Require each reviewer to return areas inspected, coverage gaps and zero or more candidates. For each candidate ask for a stable file and line, supporting caller or test when relevant, ordinary preconditions, expected and actual behavior or cost, impact, suggested fix and priority. Have the reviewer check existing safeguards and intended behavior before submitting.

Collect every assignment. For disputed or incomplete evidence, ask an existing reviewer to check the specific counterargument. Reuse an existing reviewer for missed areas. If delegation is unavailable, disclose that the review could not run. If only some assignments finish, report their substantiated results and identify the uncovered scope. Never treat a missing review as an all-clear.

## Report

Use the user's language. Merge duplicate root causes and sort by priority, based on demonstrated impact and reach. Reviewer agreement describes provenance only. A well-supported single-reviewer finding qualifies.

| Priority | When to assign |
| --- | --- |
| P0 | Immediate blocker, e.g. routine use causes widespread data loss or the app cannot start in its supported configuration. |
| P1 | Serious defect in a realistic supported flow, e.g. an important operation fails, protected data is exposed or a common workload becomes unusable. |
| P2 | Material but bounded impact under an identified condition, e.g. a recoverable edge-case failure or repeated avoidable I/O at a supported list size. |
| P3 | Low-impact, concrete improvement with a specific benefit, e.g. redundant work on an infrequent path. |

Lead with the CTK-style findings table. Localize these six columns. Use one row per root cause, with the condition and consequence in the finding, file:line in evidence, reviewer identifiers in source, and a specific change in the last column.

| Prioridade | Achado | Evidência / localização | Fonte | Concordância | Ação recomendada |
| --- | --- | --- | --- | --- | --- |

Use “consenso” only when at least two reviewers actually corroborated the finding, “revisor único” for a single source, and “divergência resolvida” when evidence settled a disagreement. If there are no confirmed findings, say so directly without a placeholder row. Close with the reviewed scope, significant gaps and any material open question, distinguishing static conclusions from checks actually run. A hypothesis without supporting evidence stays out of the table.
