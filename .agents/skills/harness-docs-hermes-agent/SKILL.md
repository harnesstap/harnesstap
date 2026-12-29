---
name: harness-docs-hermes-agent
description: Use when checking whether HarnessTap is in sync with the official Hermes Agent docs, changelog, or config schema, or when asked what Hermes Agent added or changed since the last review. Produces a gap report for the `hermes-agent` harness; the harness-docs-sync skill runs it as part of a full sweep.
---

# harness-docs-hermes-agent

Compare the official Hermes Agent documentation with what HarnessTap supports for the `hermes-agent` harness and write a gap report. Read-only: do not change product code from this skill.

## Upstream sources

Start here. If a link is dead or moved, find the new official page, use it, and list the replacement under "Source changes" in the report so the next run can update this file.

- Docs: https://hermesagent.com/docs
- Configuration: https://hermesagent.com/docs/user-guide/configuration
- Skills: https://hermesagent.com/docs/user-guide/features/skills
- MCP: https://hermesagent.com/docs/user-guide/features/mcp
- MCP config reference: https://hermesagent.com/docs/reference/mcp-config-reference
- Context files: https://hermesagent.com/docs/user-guide/features/context-files
- Environment variables: https://hermesagent.com/docs/reference/environment-variables
- Installation: https://hermesagent.com/docs/getting-started/installation
- Repo: https://github.com/NousResearch/hermes-agent
- Releases: https://github.com/NousResearch/hermes-agent/releases

Prefer official vendor pages, the vendor's own repo, and machine-readable schemas over blog posts or third-party summaries.

## HarnessTap implementation

Integration tier: dedicated serializer.

- `apps/desktop/src/shared/platforms/registry.ts` (entry `hermes-agent`: supported features and paths)
- `rust/serializers-rs/src/platform_serializers.rs` (serializer dispatch)
- `rust/serializers-rs/src/hermes_agent.rs`
- `docs/supported-harnesses.md` (user-facing mirror of the registry)

The list above can go stale. Refresh it before comparing:

```sh
rg -l '"hermes-agent"' rust/*/src apps/desktop/src/shared
```

## Procedure

1. Read `.agents/skills/harness-docs-sync/state.json`. Take `harnesses["hermes-agent"]` (`lastReviewed`, `lastSeenVersion`). When present, only review changelog or release entries newer than that date or version, plus any doc page that changed since. When absent, do a full baseline review.
2. Follow the shared steps in `.agents/skills/harness-docs-sync/procedure.md`: collect upstream facts, read the HarnessTap files above, and classify each feature area.
3. Write the report in the format from `.agents/skills/harness-docs-sync/report-format.md` to the report directory given there. Never write reports inside tracked repo paths.
4. Update `harnesses["hermes-agent"]` in the state file with today's date, the newest upstream version or release you reviewed (or `null` if the harness publishes none), and any replaced source URLs. Skip this step when the orchestrator runs you; it updates the state file once at the end.
