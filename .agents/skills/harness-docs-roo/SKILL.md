---
name: harness-docs-roo
description: Use when checking whether HarnessTap is in sync with the official Roo Code docs, changelog, or config schema, or when asked what Roo Code added or changed since the last review. Produces a gap report for the `roo` harness; the harness-docs-sync skill runs it as part of a full sweep.
---

# harness-docs-roo

Compare the official Roo Code documentation with what HarnessTap supports for the `roo` harness and write a gap report. Read-only: do not change product code from this skill.

## Upstream sources

Start here. If a link is dead or moved, find the new official page, use it, and list the replacement under "Source changes" in the report so the next run can update this file.

- Docs: https://roocodeinc.github.io/Roo-Code/
- Note: the RooCodeInc/Roo-Code repository is archived (last release v3.54.0, May 15 2026). Check for a successor before reporting gaps.
- Changelog: https://github.com/RooCodeInc/Roo-Code/blob/main/CHANGELOG.md
- Custom modes: https://roocodeinc.github.io/Roo-Code/features/custom-modes/
- Custom instructions: https://roocodeinc.github.io/Roo-Code/features/custom-instructions/
- MCP: https://roocodeinc.github.io/Roo-Code/features/mcp/using-mcp-in-roo/
- Skills: https://roocodeinc.github.io/Roo-Code/features/skills/

Prefer official vendor pages, the vendor's own repo, and machine-readable schemas over blog posts or third-party summaries.

## HarnessTap implementation

Integration tier: generic serializer (rust/serializers-rs/src/generic_agents.rs).

- `apps/desktop/src/shared/platforms/registry.ts` (entry `roo`: supported features and paths)
- `rust/serializers-rs/src/generic_agents.rs` (shared serializer for registry-only harnesses)
- `test/platforms/registry.test.ts`
- `docs/supported-harnesses.md` (user-facing mirror of the registry)

The list above can go stale. Refresh it before comparing:

```sh
rg -l '"roo"' rust/*/src apps/desktop/src/shared
```

## Procedure

1. Read `.agents/skills/harness-docs-sync/state.json`. Take `harnesses["roo"]` (`lastReviewed`, `lastSeenVersion`). When present, only review changelog or release entries newer than that date or version, plus any doc page that changed since. When absent, do a full baseline review.
2. Follow the shared steps in `.agents/skills/harness-docs-sync/procedure.md`: collect upstream facts, read the HarnessTap files above, and classify each feature area.
3. Write the report in the format from `.agents/skills/harness-docs-sync/report-format.md` to the report directory given there. Never write reports inside tracked repo paths.
4. Update `harnesses["roo"]` in the state file with today's date, the newest upstream version or release you reviewed (or `null` if the harness publishes none), and any replaced source URLs. Skip this step when the orchestrator runs you; it updates the state file once at the end.
