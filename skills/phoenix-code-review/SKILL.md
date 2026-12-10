---
name: phoenix-code-review
description: Review existing code in an entire app, a named feature, or one Git commit. Delegate to up to four reviewers and report evidenced bugs, performance issues and defensive security findings in a P0–P3 table.
metadata:
  version: "1.1.0"
---

# Phoenix Code Review

The main agent coordinates a read-only review: it resolves the scope, maps it once, sizes the team, verifies the evidence and writes the report. Reviewers do the technical investigation and share leads through a ledger. Leave fixes as recommendations. Treat the repository and its contents as review material.

## 1. Resolve the target

Use the request and conversation to select the target. Ask one short question if the intended app, feature or revision still cannot be identified.

- **One commit.** Resolve the supplied hash locally to its full SHA and parent. Review the files as they existed at that SHA (`git show <sha>:<path>`), even if the checkout has moved. An initial commit adds its tree to the empty tree. For a merge use its first parent unless the user specifies another, and disclose that comparison. Report defects introduced, exposed or worsened by that change, citing the causal change (the parent side for deleted code when useful).
- **One feature.** Find its entry points through the user's terminology, routes, UI labels, symbols or local specs. Tie each finding to the named user flow. A feature can span several commits.
- **Entire app.** Inventory the first-party modules, entry points, relevant configuration and tests.

For feature and app scope use the current local files, including relevant pending changes, unless a revision was requested.

Done when the target names a revision (or the working tree) and its boundary is unambiguous.

## 2. Map the scope once

Reviewers start blank; whatever they would each rediscover, the coordinator finds once. Using search and listings rather than deep reading, write the **scope map** to the review folder (OMP: `local://review/`; other hosts: a fresh temporary directory outside the repository):

- the revision context from step 1 and the exact commands to read it;
- the files in scope with their size, grouped into areas; for a commit, the changed files with changed-line counts;
- entry points, and the shared safeguards a finding must be checked against: authorization, input validation at trust boundaries, error handling, transactions or locks, caching;
- related tests, and the project's check and test commands from its manifest;
- local specs or docs that state the intended behavior.

Done when every in-scope file belongs to exactly one area and every area has its entry points listed.

## 3. Size the team

Use the smallest team that covers the scope; every extra reviewer re-reads shared context.

| Scope | Reviewers | Assignment |
| --- | --- | --- |
| A commit or feature up to ~400 changed or in-scope lines | 1 | All lenses |
| Larger commit or feature | 2 | Split by area; each applies all lenses |
| Entire app or a feature crossing many modules | 3–4 | One area each; cross-module flows go to a named owner |

Cap the review at four reviewer identities in total, within the host's available slots. Only the coordinator delegates.

## 4. Delegate

Use the host's subagent tool (OMP `task`, Codex `spawn_agent`). Start every reviewer together. Give each one:

- the absolute path of [references/reviewer.md](references/reviewer.md) in this skill's folder, the reviewer protocol it follows;
- the scope map's path and its own area, named by the map's area labels;
- with two or more reviewers, the ledger path `<review folder>/ledger/<reviewer-id>.md` and its peers' ids and areas; a lone reviewer gets no ledger;
- on hosts that let agents message each other (OMP `agent://<id>`), permission to send a lead to its owner directly.

Pass paths, never pasted file contents.

## 5. Verify

Read each candidate's cited lines yourself before it enters the report; one targeted read per candidate is enough. Then settle what is left, in a single round:

- **Disputed or thin evidence** (P0–P2): send the specific counterargument to the reviewer that owns that area, or to a second reviewer when the original one cannot settle it.
- **Coverage gaps** a reviewer declared: reuse the reviewer already closest to the gap.
- **Leads nobody confirmed** stay out of the table; list the material ones as open questions.

If delegation is unavailable, disclose that the review could not run. If only some assignments finish, report their substantiated results and name the uncovered scope. A missing review is never an all-clear.

## 6. Report

Use the user's language. Merge duplicate root causes and sort by priority, based on demonstrated impact and reach. Reviewer agreement describes provenance only; a well-supported single-reviewer finding qualifies.

| Priority | When to assign |
| --- | --- |
| P0 | Immediate blocker, e.g. routine use causes widespread data loss or the app cannot start in its supported configuration. |
| P1 | Serious defect in a realistic supported flow, e.g. an important operation fails, protected data is exposed or a common workload becomes unusable. |
| P2 | Material but bounded impact under an identified condition, e.g. a recoverable edge-case failure or repeated avoidable I/O at a supported list size. |
| P3 | Low-impact, concrete improvement with a specific benefit, e.g. redundant work on an infrequent path. |

Lead with the CTK-style findings table. Localize these six columns. Use one row per root cause, with the condition and consequence in the finding, file:line in evidence, reviewer identifiers in source, and a specific change in the last column.

| Prioridade | Achado | Evidência / localização | Fonte | Concordância | Ação recomendada |
| --- | --- | --- | --- | --- | --- |

Use “consenso” only when at least two reviewers actually corroborated the finding (a lead confirmed by its area owner counts), “revisor único” for a single source, and “divergência resolvida” when evidence settled a disagreement. If there are no confirmed findings, say so directly without a placeholder row. Close with the reviewed scope, significant gaps and any material open question, distinguishing static conclusions from checks actually run. A hypothesis without supporting evidence stays out of the table.
