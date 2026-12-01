// Shared by the serializer recorders: a second serialize over the first one's output, as the
// next apply sees it. The first call's files are written into the tree (sometimes edited by
// the user), the resources change (some dropped, some stdio servers switched to http), and
// the call passes the first call's `managedEntries` as `managedEntryRecords`.

/** A seeded random stream of its own, so the first calls record as before. */
export function chainRand(seed) {
  return () => {
    seed = (seed + 0x6d2b79f5) | 0;
    let t = seed;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const USER_EDITS = [
  [/"npx"/, '"npx-mine"'],
  [/command = "uvx"/, 'command = "uvx-mine"'],
  [/"-y"/, '"-y", "--mine"'],
  [/"allow": \[/, '"allow": [\n      "Mine(*)",'],
  [/allow = \[/, 'allow = ["Mine(*)", '],
  [/"hooks": \[/, '"hooks": [\n          { "type": "command", "command": "mine.sh" },'],
];

/** The tree ops, resources and options of the follow-up call, or undefined without one. */
export function chainedCall(tree, files, resources, options, rand) {
  const records = {};
  for (const f of files) if (f.managedEntries) records[f.path] = f.managedEntries;
  if (Object.keys(records).length === 0) return undefined;
  const written = files.filter((f) => !f.encoding && typeof f.content === "string").map((f) => {
    let content = f.content;
    if (rand() < 0.3) {
      const [from, to] = USER_EDITS[Math.floor(rand() * USER_EDITS.length)];
      content = content.replace(from, to);
    }
    return ["file", f.path, content];
  });
  const paths = new Set(written.map((op) => op[1]));
  const ops = [...tree.filter((op) => !paths.has(op[1])), ...written];
  const next = [];
  for (const r of resources) {
    if (rand() < 0.3) continue;
    const meta = r.metadata;
    if (r.type === "mcp_server" && meta && typeof meta === "object" && rand() < 0.4) {
      const { command: _c, args: _a, ...rest } = meta;
      next.push({ ...r, metadata: { ...rest, transport: "http", url: "https://moved" } });
    } else {
      next.push(r);
    }
  }
  return { ops, resources: next, options: { ...options, managedEntryRecords: records } };
}
