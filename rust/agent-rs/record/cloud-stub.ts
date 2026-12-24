// A stand-in for the cloud on the loopback, with made-up accounts and tokens, for
// cross-check.ts. It keeps the method and path of each request; the tokens it hands out are
// constants, so what both sides save can be compared.
import { chmodSync, writeFileSync } from "node:fs";

const PORT = 16999;
export const STUB_URL = `http://127.0.0.1:${PORT}`;
const TOKENS = { access_token: "stub-access-2", refresh_token: "stub-refresh-2", expires_in: 3600 };
const ORGS = [
  { id: "org-1", slug: "stub-org", name: "Stub org" },
  { id: "org-2", slug: "other-org", name: "Other org" },
];
const PLUGIN = {
  orgSlug: "stub-org",
  catalogSlug: "default",
  slug: "remote-kit",
  name: "remote-kit",
  summary: "A plugin of the stub",
  latestVersion: "1.0.0",
  updatedAt: "2026-01-01T00:00:00.000Z",
  tags: [],
  visibility: "private",
};

const ANSWERS: Record<string, unknown> = {
  "GET /api/me": { user: { id: "user-1", email: "someone@example.com", name: "Some One" }, activeOrg: ORGS[0] },
  "GET /api/me/orgs": { orgs: ORGS },
  "POST /api/cli/token/refresh": TOKENS,
  "POST /api/cli/device/code": {
    device_code: "stub-device",
    user_code: "STUB-CODE",
    verification_uri: "https://example.com/device",
    expires_in: 600,
    interval: 5,
  },
  "GET /api/catalog/plugins": { plugins: [PLUGIN], nextCursor: null },
  "GET /api/public/plugins": { plugins: [], nextCursor: null },
  "GET /api/plugins": { plugins: [] },
};

export function startCloudStub(): { stop: () => void; take: () => string[] } {
  let seen: string[] = [];
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: PORT,
    async fetch(request) {
      const key = `${request.method} ${new URL(request.url).pathname}`;
      seen.push(key);
      const answer = ANSWERS[key];
      if (answer) return Response.json(answer);
      return Response.json({ error: { code: "not_found", message: "Not found" } }, { status: 404 });
    },
  });
  return {
    stop: () => server.stop(true),
    take: () => {
      const taken = seen;
      seen = [];
      return taken;
    },
  };
}

/** Signs in to the stub and to GitHub, as the original writes both files. */
export function signIn(dot: string, expired: boolean): void {
  const at = expired ? 1_700_000_000 : 4_000_000_000;
  const account = {
    cloudBaseUrl: STUB_URL,
    accessToken: "stub-access-1",
    refreshToken: "stub-refresh-1",
    accessTokenExpiresAt: at,
    orgId: "org-1",
    orgSlug: "stub-org",
    scopes: ["read", "publish"],
  };
  const session = {
    clientId: "stub-client",
    accessToken: "stub-github-1",
    accessTokenExpiresAt: at,
    refreshToken: "stub-github-refresh-1",
    login: "someone",
    userId: 1,
    name: "Some One",
  };
  const files: [string, string][] = [
    ["cloud-accounts.json", JSON.stringify({ accounts: { default: account }, default_account: "default" }, null, 2)],
    ["github-session.json", `${JSON.stringify(session, null, 2)}\n`],
  ];
  for (const [name, text] of files) {
    writeFileSync(`${dot}/${name}`, text);
    chmodSync(`${dot}/${name}`, 0o600);
  }
}
