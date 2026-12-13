// Starts the original sidecar (src/agent/serve.ts) for `rust-anything app record --http`:
// the real startAgentServer on $PORT, with the one difference that the bearer token is the
// fixed REPLAY_TOKEN, so recorded requests can carry it. Run through record.sh, which gives
// every start a fresh HOME the way rust/run-sandboxed.sh does.
//
// A group's optional setup (cases/<group>/setup/, mirrored by tests/replay.rs): home/ is
// copied into HOME and projects/ to /tmp/ht-agent-projects/<group>/ before the start, and
// seed.sql runs on the library once the boot is through, before the first request, and
// env.json's variables are set before the start.
//
// A group with setup/reverse-disk-order runs on a tmpfs HOME (record.sh) and gets its home/
// copied so that every folder lists its names in reverse byte order: the sidecar runs on Bun,
// whose readdirSync returns the file system's order, so those cases pin a listing order that is
// not the sorted one. tests/replay.rs builds the same order before replaying.
import {
  copyFileSync,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { dirname, join } from "node:path";
import { spyOn } from "bun:test";
import { getDb } from "../../../src/db/connection.ts";
import * as token from "../../../src/agent/token.ts";
import * as routes from "../../../src/agent/routes.ts";
import { startAgentServer } from "../../../src/agent/serve.ts";
import { replayState, STATE_PATH } from "./state.ts";

export const REPLAY_TOKEN = "ht-replay-token";

spyOn(token, "generateAgentToken").mockImplementation(() => REPLAY_TOKEN);

// `GET /__replay/state` answers what the requests so far left on disk and in the library
// (state.ts); every other request goes to the original's handler.
const createHandler = routes.createAgentFetchHandler;
spyOn(routes, "createAgentFetchHandler").mockImplementation((...args) => {
  const handler = createHandler(...args);
  return (request: Request) =>
    new URL(request.url).pathname === STATE_PATH
      ? new Response(replayState(process.env.HOME ?? "", projectsFor(request)), {
          headers: { "content-type": "application/json" },
        })
      : handler(request);
});

function projectsFor(request: Request): string | undefined {
  const group = process.env.AGENT_GROUP ?? "";
  return new URL(request.url).searchParams.has("projects")
    ? `/tmp/ht-agent-projects/${group}`
    : undefined;
}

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
const byBytes = (a: string, b: string) => Buffer.compare(Buffer.from(a), Buffer.from(b));

// Whether this file system lists a folder's names newest first (tmpfs on recent kernels) or
// oldest first.
function listsNewestFirst(parent: string): boolean {
  const probe = mkdtempSync(join(parent, ".ht-order-probe-"));
  writeFileSync(join(probe, "a"), "");
  writeFileSync(join(probe, "b"), "");
  const names = readdirSync(probe);
  rmSync(probe, { recursive: true, force: true });
  if (names.join() === "b,a") return true;
  if (names.join() === "a,b") return false;
  throw new Error(`cannot set a listing order on this file system (${names.join()})`);
}

function copyInReverseByteOrder(from: string, to: string, newestFirst: boolean): void {
  mkdirSync(to, { recursive: true });
  const want = readdirSync(from).sort(byBytes).reverse();
  const create = newestFirst ? [...want].reverse() : want;
  for (const name of create) {
    const source = join(from, name);
    if (statSync(source).isDirectory()) mkdirSync(join(to, name));
    else copyFileSync(source, join(to, name));
  }
  for (const name of want) {
    if (statSync(join(from, name)).isDirectory()) {
      copyInReverseByteOrder(join(from, name), join(to, name), newestFirst);
    }
  }
  // Only the copied names: HOME may already hold Bun's own cache folder.
  const got = readdirSync(to)
    .filter((name) => want.includes(name))
    .join("/");
  if (got !== want.join("/")) throw new Error(`${to} lists ${got}, not ${want.join("/")}`);
}

/** The statements of a SQL script: split on `;` outside quotes, `--` comments dropped. */
function sqlStatements(sql: string): string[] {
  const statements: string[] = [];
  let current = "";
  let quote = "";
  for (let i = 0; i < sql.length; i++) {
    const c = sql[i];
    if (quote) {
      current += c;
      if (c === quote) quote = "";
    } else if (c === "-" && sql[i + 1] === "-") {
      const end = sql.indexOf("\n", i);
      i = end === -1 ? sql.length : end;
      current += "\n";
    } else if (c === ";") {
      statements.push(current);
      current = "";
    } else {
      if (c === "'" || c === '"') quote = c;
      current += c;
    }
  }
  statements.push(current);
  return statements.map((s) => s.trim()).filter((s) => s.length > 0);
}

if (group && existsSync(`${setup}/home`)) {
  const home = process.env.HOME ?? "";
  if (existsSync(`${setup}/reverse-disk-order`)) {
    copyInReverseByteOrder(`${setup}/home`, home, listsNewestFirst(dirname(home)));
  } else {
    cpSync(`${setup}/home`, home, { recursive: true });
  }
}
// setup/env.json: variables the group's routes read. None may override one already set (the
// sandbox's HOME, proxies, service URLs...).
if (group && existsSync(`${setup}/env.json`)) {
  const own = JSON.parse(readFileSync(`${setup}/env.json`, "utf8")) as Record<string, string>;
  for (const key of Object.keys(own)) {
    if (key in process.env) throw new Error(`env.json may not override ${key}`);
  }
  Object.assign(process.env, own);
}
const server = await startAgentServer({ port });
if (group && existsSync(`${setup}/seed.sql`)) {
  // Bun's `exec` on several statements reports only the last one's error (a trailing newline
  // counts as one), so a seed that breaks a constraint would record an empty library. Each
  // statement runs on its own instead, and the start fails on the first error.
  try {
    for (const statement of sqlStatements(readFileSync(`${setup}/seed.sql`, "utf8"))) {
      getDb().exec(statement);
    }
  } catch (error) {
    console.error(`${setup}/seed.sql: ${error instanceof Error ? error.message : error}`);
    process.exit(2);
  }
}
console.error(`listening on ${server.url} (token: ${server.token})`);
const shutdown = () => {
  server.stop();
  process.exit(0);
};
process.on("SIGINT", shutdown);
process.on("SIGTERM", shutdown);
