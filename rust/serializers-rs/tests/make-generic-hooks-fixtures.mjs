// Records src/platforms/generic-agents.ts writing a hooks.json outside Kiro, for
// tests/generic_agents_fixtures.rs. No harness in the registry reaches that branch today, so
// the serializer runs with a stand-in platform whose only path is a project hooks.json: a new
// file, a live file merged event by event, and a live file that does not parse.
// Run from the repo root under Node with TZ=UTC:
//   TZ=UTC node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializers-rs/tests/make-generic-hooks-fixtures.mjs
import { mkdirSync, writeFileSync, rmSync } from "node:fs";
import { GenericAgentsSerializer } from "../../../src/platforms/generic-agents.ts";
const s = new GenericAgentsSerializer("kiro");
const kiro = s.platform;
Object.defineProperty(s, "platformId", { value: "fake-hooks" });
s.platform = { ...kiro, id: "fake-hooks", projectPaths: { hooks: "hooks.json" } };
const dir = "/tmp/ht-generic-hooks-json"; rmSync(dir, { recursive: true, force: true }); mkdirSync(dir, { recursive: true });
const hook = { id: "h", type: "hook", name: "lint", description: "", content: "", source: "", metadata: { event: "PreToolUse", script: "lint.sh", matcher: "Bash" } };
const out = [];
out.push(await s.serialize([hook], dir, {}));
writeFileSync(`${dir}/hooks.json`, '{\n  // mine\n  "version": 2,\n  "hooks": { "Stop": [{ "hooks": [{ "type": "command", "command": "mine" }] }] },\n  "extra": 1\n}\n');
out.push(await s.serialize([hook], dir, {}));
writeFileSync(`${dir}/hooks.json`, "{ bad");
const w = []; out.push(await s.serialize([hook], dir, { surfaceWarnings: w })); out.push(w);
writeFileSync(new URL("./fixtures/generic-hooks-json.json", import.meta.url), `${JSON.stringify(out)}\n`);
rmSync(dir, { recursive: true, force: true });
