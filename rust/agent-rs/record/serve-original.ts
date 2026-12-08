// Starts the original sidecar (src/agent/serve.ts) for `rust-anything app record --http`:
// the real startAgentServer on $PORT, with the one difference that the bearer token is the
// fixed REPLAY_TOKEN, so recorded requests can carry it. Run through record.sh, which gives
// every start a fresh HOME the way rust/run-sandboxed.sh does.
//
// A group's optional setup (cases/<group>/setup/, mirrored by tests/replay.rs): home/ is
// copied into HOME and projects/ to /tmp/ht-agent-projects/<group>/ before the start, and
// seed.sql runs on the library once the boot is through, before the first request.
import { cpSync, existsSync, readFileSync, rmSync } from "node:fs";
import { spyOn } from "bun:test";
import { getDb } from "../../../src/db/connection.ts";
import * as token from "../../../src/agent/token.ts";
import { startAgentServer } from "../../../src/agent/serve.ts";

export const REPLAY_TOKEN = "ht-replay-token";

spyOn(token, "generateAgentToken").mockImplementation(() => REPLAY_TOKEN);

const port = Number.parseInt(process.env.PORT ?? "", 10);
if (!Number.isInteger(port)) {
  console.error("PORT is not set");
  process.exit(2);
}
const group = process.env.AGENT_GROUP ?? "";
const setup = `${import.meta.dir}/../cases/${group}/setup`;
if (group && existsSync(`${setup}/projects`)) {
  const projects = `/tmp/ht-agent-projects/${group}`;
  rmSync(projects, { recursive: true, force: true });
  cpSync(`${setup}/projects`, projects, { recursive: true });
}
if (group && existsSync(`${setup}/home`)) {
  cpSync(`${setup}/home`, process.env.HOME ?? "", { recursive: true });
}
const server = await startAgentServer({ port });
if (group && existsSync(`${setup}/seed.sql`)) {
  getDb().exec(readFileSync(`${setup}/seed.sql`, "utf8"));
}
console.error(`listening on ${server.url} (token: ${server.token})`);
const shutdown = () => {
  server.stop();
  process.exit(0);
};
process.on("SIGINT", shutdown);
process.on("SIGTERM", shutdown);
