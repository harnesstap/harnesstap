// Starts the original sidecar (src/agent/serve.ts) for `rust-anything app record --http`:
// the real startAgentServer on $PORT, with the one difference that the bearer token is the
// fixed REPLAY_TOKEN, so recorded requests can carry it. Run through record.sh, which gives
// every start a fresh HOME the way rust/run-sandboxed.sh does.
import { spyOn } from "bun:test";
import * as token from "../../../src/agent/token.ts";
import { startAgentServer } from "../../../src/agent/serve.ts";

export const REPLAY_TOKEN = "ht-replay-token";

spyOn(token, "generateAgentToken").mockImplementation(() => REPLAY_TOKEN);

const port = Number.parseInt(process.env.PORT ?? "", 10);
if (!Number.isInteger(port)) {
  console.error("PORT is not set");
  process.exit(2);
}
const server = await startAgentServer({ port });
console.error(`listening on ${server.url} (token: ${server.token})`);
const shutdown = () => {
  server.stop();
  process.exit(0);
};
process.on("SIGINT", shutdown);
process.on("SIGTERM", shutdown);
