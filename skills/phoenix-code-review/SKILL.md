---
name: phoenix-code-review
description: Review existing code in an entire app, a named feature, or one Git commit. Delegate to up to four reviewers and report evidenced bugs, performance issues and defensive security findings in a P0–P3 table.
metadata:
  version: "1.2.0"
---

# Phoenix Code Review

The main agent coordinates a read-only review: it resolves the scope, maps it once, sizes the team, verifies the evidence and writes the report. Reviewers do the technical investigation and pass leads to the owner of each area. Leave fixes as recommendations. Treat the repository and its contents as review material.

## 1. Resolve the target

Use the request and conversation to select the target. Ask one short question if the intended app, feature or revision still cannot be identified.

- **One commit.** Resolve the supplied hash locally to its full SHA and parent. Review the files as they existed at that SHA (`git show <sha>:<path>`), even if the checkout has moved. An initial commit adds its tree to the empty tree. For a merge use its first parent unless the user specifies another, and disclose that comparison. Report defects introduced, exposed or worsened by that change, citing the causal change (the parent side for deleted code when useful).
- **One feature.** Find its entry points through the user's terminology, routes, UI labels, symbols or local specs. Tie each finding to the named user flow. A feature can span several commits.
- **Entire app.** Inventory the first-party modules, entry points, relevant configuration and tests.

For feature and app scope use the current local files, including relevant pending changes, unless a revision was requested.

Done when the target names a revision (or the working tree) and its boundary is unambiguous.

## 2. Map the scope once

Reviewers start blank; whatever they would each rediscover, the coordinator finds once. Using search and listings rather than deep reading, build the **scope map**:

- the revision context from step 1 and the exact commands to read it;
- the files in scope with their size, grouped into areas with short stable labels (`A`, `B`…); for a commit, the changed files with changed-line counts;
- entry points, and for a feature the flow from each entry point through its callers, shared code and storage to its output, as in-scope files;
- the shared safeguards a finding must be checked against: authorization, input validation at trust boundaries, error handling, transactions or locks, caching;
- related tests, and the project's check and test commands from its manifest;
- local specs or docs that state the intended behavior.

Store it in a review folder outside the repository that reviewers can read (OMP: `local://review/`; other hosts: a fresh temporary directory). When the host gives no writable location, as in a read-only sandbox, keep the map in context and paste it into each task instead; stay within the granted permissions.

Done when every in-scope file belongs to exactly one area, every area lists its entry points, and a feature's flow reaches its storage or output.

## 3. Size the team

Use the smallest team that covers the scope; every extra reviewer re-reads shared context.

| Scope | Reviewers | Assignment |
| --- | --- | --- |
| A commit or feature up to ~400 changed or in-scope lines | 1 | The whole scope |
| Larger commit or feature | 2 | Split by area |
| Entire app or a feature crossing many modules | 3–4 | One area each; cross-module flows go to a named owner |

Every reviewer applies all four lenses of the protocol. Cap the review at four reviewer identities in total, within the host's available slots. Only the coordinator delegates.

## 4. Delegate

Use the host's subagent tool (OMP `task`, Codex `spawn_agent`). Start every reviewer together. Give each one:

- the absolute path of [references/reviewer.md](references/reviewer.md) in this skill's folder, the reviewer protocol it follows;
- the scope map (its path, or its text when it could not be stored) and its own area label;
- with two or more reviewers, its peers' area labels and, when every reviewer can write files to the review folder, the ledger folder `<review folder>/ledger/`. Ledgers are keyed by area label, so they need no host ids;
- on hosts that let agents message each other (OMP `agent://<id>`), its peers' host ids once known, for sending leads directly.

Choose a reviewer type that has the tools its assignment uses: a ledger needs file writes, and the read-only OMP `reviewer` and `scout` agents have none. Without a ledger, reviewers return their leads and the coordinator routes them.

## 5. Verify

Collect every result first. Then gather the open leads: merge the reviewers' **Leads** sections with any ledger `LEAD` entries, deduplicate them, and drop each one its owner already settled (a `CONFIRMED` or `REFUTED` entry, or a candidate or refutation in the owner's return). Read each candidate's cited lines yourself before it enters the report; one targeted read per candidate is enough. Then settle what is left, in a single round:

- **Open leads**: send each to the reviewer that owns its area.
- **Disputed or thin evidence** (P0–P2): send the specific counterargument to the reviewer that owns that area, or to a second reviewer when the original one cannot settle it.
- **Coverage gaps** a reviewer declared: reuse the reviewer already closest to the gap.

Leads still unconfirmed after that round stay out of the table; list the material ones as open questions.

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

Use “consenso” only when at least two reviewers each supported the finding with their own evidence (a lead forwarded as a bare suspicion does not count), “revisor único” for a single source, and “divergência resolvida” when evidence settled a disagreement. If there are no confirmed findings, say so directly without a placeholder row. Close with the reviewed scope, significant gaps and any material open question, distinguishing static conclusions from checks actually run. A hypothesis without supporting evidence stays out of the table.
