# Design notes

Why shipped features are the way they are: decisions, constraints and the traps found on the way.
The code is the authority; a newer change may have moved a detail. This page is for the moment a
change looks wrong and you need to know whether the oddness is on purpose.

Procedures are not here. They live in the repository's skills
([`.agents/skills/`](../.agents/skills)) and in [`development.md`](./development.md) and
[`operations.md`](./operations.md).

## Format

Each entry names the decision, the reason it exists, and the trap it prevents:

- **Decision** — what is done this way, with the file or surface it affects.
- **Why** — the constraint, incident or product choice that forced it.
- **Trap** — what breaks when someone "fixes" it without knowing the reason.

## Decisions

<!-- Fill from the repo as features land. One bullet per decision; no chronological logs. -->
