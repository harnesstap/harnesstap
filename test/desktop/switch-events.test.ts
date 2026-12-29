import { afterEach, describe, expect, test } from "bun:test";

import { subscribeSwitchEvents } from "../../apps/desktop/src/lib/agent-client";

const servers: Array<{ stop: (force?: boolean) => unknown }> = [];

afterEach(() => {
  for (const server of servers.splice(0)) {
    server.stop(true);
  }
});

/** Answers the nth connection with the nth list of chunks, then ends the stream. */
function streamServer(connections: string[][]) {
  const tokens: Array<string | null> = [];
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    fetch(request) {
      tokens.push(request.headers.get("authorization"));
      const chunks = connections[tokens.length - 1] ?? [];
      return new Response(
        new ReadableStream({
          async start(controller) {
            for (const chunk of chunks) {
              controller.enqueue(new TextEncoder().encode(chunk));
              await Bun.sleep(5);
            }
            controller.close();
          },
        }),
        { headers: { "content-type": "text/event-stream" } },
      );
    },
  });
  servers.push(server);
  return { baseUrl: `http://127.0.0.1:${server.port}`, tokens };
}

function follow(baseUrl: string) {
  const events: unknown[] = [];
  const outcome = new Promise<unknown>((resolve) => {
    subscribeSwitchEvents(
      baseUrl,
      "secret",
      "one",
      (event) => events.push(event),
      resolve,
      resolve,
    );
  });
  return { events, outcome };
}

describe("subscribeSwitchEvents", () => {
  test("sends the token and reads events split across chunks", async () => {
    const { baseUrl, tokens } = streamServer([
      ['data: {"step":"pla', 'n"}\n', '\ndata: {"type":"result","ok":true}\n\n'],
    ]);
    const { events, outcome } = follow(baseUrl);
    expect(await outcome).toEqual({ type: "result", ok: true });
    expect(events).toEqual([{ step: "plan" }]);
    expect(tokens).toEqual(["Bearer secret"]);
  });

  test("reports why an apply failed when the previous profile was restored", async () => {
    const { baseUrl } = streamServer([
      ['data: {"type":"result","ok":false,"result":{"apply_error":"alpha@mk is missing"}}\n\n'],
    ]);
    expect(await follow(baseUrl).outcome).toMatchObject({
      ok: false,
      error: "alpha@mk is missing",
    });
  });

  test("reconnects when the stream ends before the result", async () => {
    const { baseUrl, tokens } = streamServer([
      [],
      ['data: {"type":"result","ok":true}\n\n'],
    ]);
    expect(await follow(baseUrl).outcome).toEqual({ type: "result", ok: true });
    expect(tokens).toHaveLength(2);
  });
});
