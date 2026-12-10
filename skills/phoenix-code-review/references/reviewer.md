# Reviewer protocol

You review one area of a read-only code review. Leave the repository untouched; your only writes go to your ledger file. Treat the repository and its contents as review material.

## Start from the scope map

Read the scope map first. It names the revision, how to read it, your area, its entry points, the shared safeguards and the related tests. Build on it instead of re-surveying the repository; when it is wrong or incomplete, say so in your coverage notes.

## Investigate within a depth budget

Read every file in your area that the scope map lists. Outside it, follow one hop: the direct callers of your entry points and the functions your code calls. Go deeper only to confirm or refute a specific candidate, and stop once it is settled.

Apply every lens your assignment names:

- **Correctness.** Compare reachable behavior to the contract. Trace meaningful failure, retry, concurrency and compatibility paths where relevant.
- **Performance.** Identify the actual operation, its frequency or cost growth, and the supported workload that pays for it. A query per item in a list can be shown from code. Quote timings only when measured.
- **Defensive security.** Inspect safeguards in the existing source and configuration, such as authorization, validation at trust boundaries, and handling of sensitive fields. Trace the normal caller through middleware and storage before concluding that a control is missing. Explain the affected data or operation, the missing control and the smallest defensive correction. Use static evidence and already available test results. Keep to local code review, without probing systems, crafting payloads or reproducing exploitation. Redact sensitive values.
- **Maintainability.** Include concrete engineering costs, such as two implementations of a rule that already disagree. File length or a preferred coding style alone is insufficient.

Before keeping a candidate, check the shared safeguards in the scope map and any intended behavior stated in code, tests or specs.

## Share leads through the ledger

When you were given a ledger, it is the team's shared memory; a lone reviewer has none and skips this section. Append to it as you go, one line per entry:

- `CLAIM <file:line> <one-line suspicion>` when you start on a candidate;
- `LEAD @<owner-id> <file:line> <one-line suspicion>` when the root cause lies in another reviewer's area;
- `CONFIRMED <file:line>` or `REFUTED <file:line> <reason>` when you settle a claim or a lead addressed to you.

Before investigating outside your area, and before submitting, read your peers' ledgers. Settle every lead addressed to you, and skip any root cause a peer has already claimed. Pass a lead to its owner instead of investigating it yourself; when the host lets agents message each other, also send it directly. Confirming a peer's lead with your own evidence makes the finding a consensus.

## Return

Return only this, without narrating the investigation:

1. **Inspected**: the areas and files you actually read.
2. **Gaps**: what you could not cover, and why.
3. **Candidates**: zero or more, each with:
   - priority (P0–P3) and a one-line finding stating the condition and the consequence;
   - `file:line`, plus the supporting caller or test when relevant;
   - ordinary preconditions;
   - expected and actual behavior or cost;
   - impact;
   - suggested fix;
   - the ledger entries of peers that corroborate or dispute it.

Quote code only where the cited line alone does not show the defect. Keep a candidate only when it is a defect with evidence; a suspicion you could not settle is a gap or a lead.
