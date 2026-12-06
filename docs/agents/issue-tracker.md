# Issue tracker: Local Markdown

Issues and specs for this repo live as Markdown files in `.scratch/`.

## Conventions

- One feature per directory: `.scratch/<feature-slug>/`
- The spec is `.scratch/<feature-slug>/spec.md`.
- File implementation tickets separately at `.scratch/<feature-slug>/issues/<NN>-<slug>.md`, numbered from `01`.
- Record triage state on a `Status:` line near the top of each issue. Use the strings in [Triage Labels](triage-labels.md).
- Append comments and conversation history under a `## Comments` heading at the bottom of the issue.

## When a skill says "publish to the issue tracker"

Create a new file under `.scratch/<feature-slug>/`, following the paths above. Create the directory if needed.

## When a skill says "fetch the relevant ticket"

Read the file at the referenced path. If given a ticket number, use it to identify the issue within the feature directory.

## Wayfinding operations

Used by `/wayfinder`. The map is a file with one child file per ticket.

- **Map**: `.scratch/<effort>/map.md` (Notes / Decisions-so-far / Fog).
- **Child ticket**: `.scratch/<effort>/issues/NN-<slug>.md`, numbered from `01`, with the question in the body. Record the ticket type on a `Type:` line (`research`, `prototype`, `grilling`, or `task`) and the state on a `Status:` line (`claimed` or `resolved`).
- **Blocking**: record `Blocked by: NN, NN` near the top. A ticket is unblocked when all listed tickets are `resolved`.
- **Frontier**: scan `.scratch/<effort>/issues/` for open, unblocked, unclaimed tickets. Pick the lowest number.
- **Claim**: set `Status: claimed` and save before starting work.
- **Resolve**: append the answer under `## Answer`, set `Status: resolved`, and add a short summary and link to the Decisions-so-far section in `map.md`.
