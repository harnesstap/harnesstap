// Records editYamlPreservingComments (src/services/yaml-preserving-edit.ts) with the
// emitter Goose and DeepSeek pass (`stringify(value)`, default options), as fixtures for
// tests/edit_fixtures.rs. Run from the repository root:
//   node --experimental-transform-types rust/yaml-rs/tests/make-edit-fixtures.mjs
import { writeFileSync } from "node:fs";
import { parse, stringify } from "yaml";
import { editYamlPreservingComments } from "../../../src/services/yaml-preserving-edit.ts";

let seed = 0xed17;
const random = () => {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
};
const pick = (list) => list[Math.floor(random() * list.length)];
const chance = (p) => random() < p;

const KEYS = ["name", "cmd", "args", "envs", "enabled", "type", "uri", "timeout", "a", "b", "1", "01", "10", "key with space", "x:y", "GOOSE_MODEL", "extensions", "developer", "mine"];
const SCALARS = ["v", "two words", "npx", "", "true", "1.5", "42", "null", "a: b", "# not a comment", "x #y", "line\nbreak", "  lead", "trail ", "'q'", '"dq"', "é", "w ".repeat(50).trim(), "-", "--flag", "${HOME}/bin", "https://example.com/a?b=c#d"];
const scalarValue = () => (chance(0.65) ? pick(SCALARS) : pick([0, 1, -1, 300, 2.5, true, false, null]));
const value = (depth) => {
  const r = random();
  if (depth > 3 || r < 0.45) return scalarValue();
  const n = Math.floor(random() * 4);
  if (r < 0.75) {
    const o = {};
    for (let i = 0; i < n; i++) o[pick(KEYS)] = value(depth + 1);
    return o;
  }
  return Array.from({ length: n }, () => value(depth + 1));
};

// YAML text for a value, with comments, blank lines and the layouts users write.
const comment = () => (chance(0.15) ? `# ${pick(["note", "keep me", "TODO: x", ""])}` : null);
const keyText = (k) => (chance(0.1) ? JSON.stringify(k) : chance(0.05) ? `'${k.replace(/'/g, "''")}'` : stringify({ [k]: null }, { lineWidth: 0 }).replace(/: null\n$/, "").replace(/:\n$/, ""));
const scalarText = (v) => {
  const t = stringify(v, { lineWidth: 0 }).replace(/\n$/, "");
  if (typeof v === "string" && /^[a-z]/.test(v) && !/[:#\n]/.test(v) && chance(0.15)) return `"${v}"`;
  return t;
};
function render(v, indent, out) {
  const pad = " ".repeat(indent);
  if (v && typeof v === "object" && !Array.isArray(v)) {
    for (const [k, child] of Object.entries(v)) {
      const c = comment();
      if (c) out.push(pad + c);
      if (chance(0.06)) out.push("");
      const tail = chance(0.08) ? `  ${pick(["# inline", "#x"])}` : "";
      if (child && typeof child === "object" && (Array.isArray(child) ? child.length : Object.keys(child).length)) {
        if (chance(0.12)) {
          out.push(`${pad}${keyText(k)}: ${JSON.stringify(child)}${tail}`);
        } else {
          out.push(`${pad}${keyText(k)}:${tail}`);
          const indentless = Array.isArray(child) && chance(0.3);
          render(child, indentless ? indent : indent + pick([2, 2, 4]), out);
        }
      } else if (typeof child === "string" && child.includes("\n") && chance(0.5)) {
        out.push(`${pad}${keyText(k)}: |-`);
        for (const line of child.split("\n")) out.push(line ? `${pad}  ${line}` : "");
      } else {
        out.push(`${pad}${keyText(k)}: ${child && typeof child === "object" ? JSON.stringify(child) : scalarText(child)}${tail}`);
      }
    }
    return;
  }
  for (const item of v) {
    const c = comment();
    if (c) out.push(pad + c);
    if (item && typeof item === "object" && !Array.isArray(item) && Object.keys(item).length && chance(0.7)) {
      const sub = [];
      render(item, indent + 2, sub);
      const firstContent = sub.findIndex((l) => l.trim() && !l.trim().startsWith("#"));
      if (firstContent >= 0) {
        out.push(...sub.slice(0, firstContent));
        out.push(`${pad}- ${sub[firstContent].slice(indent + 2)}`);
        out.push(...sub.slice(firstContent + 1));
        continue;
      }
    }
    if (item && typeof item === "object" && (Array.isArray(item) ? item.length : Object.keys(item).length) && chance(0.5)) {
      out.push(`${pad}-`);
      render(item, indent + 2, out);
    } else {
      out.push(`${pad}- ${item && typeof item === "object" ? JSON.stringify(item) : scalarText(item)}`);
    }
  }
}
const documentText = (v) => {
  const out = [];
  if (chance(0.1)) out.push("# top comment");
  if (chance(0.08)) out.push("---");
  if (chance(0.03)) out.push("%YAML 1.2", "---");
  if (v && typeof v === "object") render(v, 0, out);
  else out.push(scalarText(v));
  if (chance(0.1)) out.push("# trailing");
  let text = out.join("\n") + (chance(0.9) ? "\n" : "");
  if (chance(0.03)) text = text.replace(/\n/g, "\r\n");
  if (chance(0.03)) text = text.replace(/^(\w+):/m, "? $1\n:");
  if (chance(0.03)) text = text.replace(/: (\w+)$/m, ": &anc $1");
  return text;
};

// `next`: the parsed value with a few changes.
const clone = (v) => (v === undefined ? v : JSON.parse(JSON.stringify(v)));
function mutate(v, depth) {
  if (!v || typeof v !== "object") return chance(0.5) ? scalarValue() : value(depth);
  const r = random();
  if (Array.isArray(v)) {
    const out = [...v];
    if (r < 0.3 && out.length) { const i = Math.floor(random() * out.length); out[i] = mutate(out[i], depth + 1); }
    else if (r < 0.5) out.push(value(depth + 1));
    else if (r < 0.65 && out.length) out.pop();
    else if (r < 0.75 && out.length > 1) out.reverse();
    else if (r < 0.85) out.splice(0, 0, value(depth + 1));
    else return chance(0.5) ? value(depth) : out;
    return out;
  }
  const keys = Object.keys(v);
  const out = { ...v };
  if (r < 0.4 && keys.length) { const k = pick(keys); out[k] = mutate(out[k], depth + 1); return out; }
  if (r < 0.55) { out[pick(KEYS)] = value(depth + 1); return out; }
  if (r < 0.7 && keys.length) { delete out[pick(keys)]; return out; }
  if (r < 0.8 && keys.length > 1) { const rev = {}; for (const k of keys.reverse()) rev[k] = v[k]; return rev; }
  if (r < 0.88 && keys.length) { const k = pick(keys); const mid = {}; for (const kk of keys) { if (kk === k) mid.inserted = value(depth + 1); mid[kk] = v[kk]; } return mid; }
  if (r < 0.95) return out;
  return value(depth);
}

const GOOSE = [
  "# Goose config\nGOOSE_PROVIDER: openai\nGOOSE_MODEL: gpt-4o  # my model\n\nextensions:\n  developer:\n    bundled: true\n    enabled: true\n    name: developer\n    timeout: 300\n    type: builtin\n  # mine\n  mine:\n    cmd: my-server\n    args:\n    - --port\n    - '8080'\n    enabled: true\n    envs: {}\n    type: stdio\n",
  "extensions:\n  one:\n    name: one\n    type: stdio\n    cmd: npx\n    args: [\"-y\", \"pkg\"]\n    envs:\n      A: '1'\n    env_keys:\n      - A\n    enabled: true\n    description: ''\n    timeout: 300\n",
];

const cases = [];
const record = (source, next) => {
  const output = editYamlPreservingComments(source, next, (v) => stringify(v), () => `FALLBACK\n${stringify(next)}`);
  cases.push({ source, next, output });
};
for (const source of GOOSE) {
  const old = parse(source);
  for (let i = 0; i < 60; i++) {
    const next = clone(old);
    const ext = next.extensions;
    const name = pick(["one", "mine", "developer", "new-one"]);
    const r = random();
    if (r < 0.3) ext[name] = { ...(ext[name] ?? {}), name, type: "streamable_http", uri: "https://x", enabled: true, description: "", timeout: 300 };
    else if (r < 0.5) { if (ext[name]) { delete ext[name].cmd; delete ext[name].args; } }
    else if (r < 0.7) ext[name] = { name, type: "stdio", cmd: "npx", args: ["-y", "w ".repeat(Math.floor(random() * 60)).trim()], envs: {}, env_keys: [], enabled: true, description: "", timeout: 300 };
    else next[pick(["GOOSE_MODEL", "NEW_KEY"])] = scalarValue();
    record(source, next);
  }
}
let unparsed = 0;
for (let i = 0; i < 3000; i++) {
  const v = value(0);
  const source = documentText(chance(0.8) && (!v || typeof v !== "object") ? { k: v } : v);
  let old;
  try { old = parse(source); } catch { unparsed += 1; record(source, value(0)); continue; }
  record(source, chance(0.05) ? clone(old) : mutate(clone(old), 0));
}
// Written by hand: keys with a space after their first character, items whose mapping
// starts on the line after a bare `-`, and the invalid documents `parse` reads where the
// original throws (the port refuses those).
for (const [source, next] of [
  ["k: 1\na b: 2\n", { k: 5, "a b": 2 }],
  ["k: 1\nx : 2\n", { k: 5, x: 2 }],
  ["a b: 1\nk:\n  c d: 2\n  e: 3\n", { "a b": 1, k: { "c d": 2, e: 4 } }],
  ["-\n a: 1\n", [{ a: 2 }]],
  ["- \n  a: 1\n  b: 2\n", [{ a: 1, b: 3 }]],
  ["- x\n-\n  a: 1\n", ["x", { a: 2 }]],
  ["{ |pipe: v }\n", { "|pipe": "w" }],
  [": c: value\n", { "": { c: "w" } }],
  ["\t: value\n", { "": "w" }],
]) record(source, next);
writeFileSync(new URL("./fixtures/edit.json", import.meta.url), `${JSON.stringify(cases)}\n`);
const kept = cases.filter((c) => !c.output.startsWith("FALLBACK\n")).length;
console.log(`${cases.length} cases, ${kept} edited in place, ${cases.length - kept} fell back, ${unparsed} sources the original cannot parse`);

// `next` with keys whose value is `undefined` (Goose's http server with no url leaves
// `uri: undefined` in its entry): written with `null` in their place and their paths, steps
// as `["k", key]` or `["i", position]`, for tests/edit_fixtures.rs.
const undefinedCases = [];
function mappingPaths(v, path, out) {
  if (!v || typeof v !== "object") return;
  if (!Array.isArray(v)) out.push(path);
  for (const [k, child] of Object.entries(v)) {
    mappingPaths(child, [...path, Array.isArray(v) ? ["i", Number(k)] : ["k", k]], out);
  }
}
const at = (v, path) => path.reduce((o, [, k]) => (o == null ? undefined : o[k]), v);
function withUndefined(next) {
  const paths = [];
  mappingPaths(next, [], paths);
  if (paths.length === 0) return undefined;
  const undef = [];
  const n = 1 + Math.floor(random() * 3);
  for (let j = 0; j < n; j++) {
    const path = pick(paths);
    const map = at(next, path);
    if (!map || typeof map !== "object" || Array.isArray(map)) continue;
    const keys = Object.keys(map);
    const r = random();
    let key;
    if (r < 0.4 && keys.length) {
      key = pick(keys);
      map[key] = undefined;
    } else if (r < 0.7 || keys.length === 0) {
      key = pick(KEYS);
      map[key] = undefined;
    } else {
      // A new key in the middle.
      const before = pick(keys);
      key = `${pick(KEYS)}-u`;
      const rebuilt = {};
      for (const k of keys) {
        if (k === before) rebuilt[key] = undefined;
        rebuilt[k] = map[k];
      }
      for (const k of keys) delete map[k];
      Object.assign(map, rebuilt);
    }
    undef.push([...path, ["k", key]]);
  }
  // Only the keys still `undefined`, once each.
  const seen = new Set();
  const paths2 = undef.filter((p) => {
    const text = JSON.stringify(p);
    const parent = at(next, p.slice(0, -1));
    if (seen.has(text) || !parent || typeof parent !== "object" || parent[p[p.length - 1][1]] !== undefined) return false;
    seen.add(text);
    return true;
  });
  return paths2;
}
const recordUndefined = (source, next, paths) => {
  const output = editYamlPreservingComments(source, next, (v) => stringify(v), () => `FALLBACK\n${stringify(next)}`);
  const placed = JSON.parse(JSON.stringify(next, (_, v) => (v === undefined ? null : v)));
  undefinedCases.push({ source, next: placed, undefined: paths, output });
};
for (const source of GOOSE) {
  const old = parse(source);
  for (let i = 0; i < 100; i++) {
    const next = clone(old);
    const ext = next.extensions;
    const name = pick(["one", "mine", "developer", "new-one"]);
    // Goose's merge: the live entry spread, then HarnessTap's with `uri: undefined`.
    ext[name] = { ...(ext[name] ?? {}), name, type: "streamable_http", uri: undefined, enabled: true, description: "", timeout: 300, ...(chance(0.3) ? { headers: { A: "b" } } : {}) };
    const paths = [[["k", "extensions"], ["k", name], ["k", "uri"]]];
    if (chance(0.2)) next[pick(["GOOSE_MODEL", "NEW_KEY"])] = scalarValue();
    recordUndefined(source, next, paths);
  }
}
for (let i = 0; i < 2000; i++) {
  const v = value(0);
  const source = documentText(chance(0.8) && (!v || typeof v !== "object") ? { k: v } : v);
  let old;
  try { old = parse(source); } catch { continue; }
  const next = chance(0.3) ? clone(old) : mutate(clone(old), 0);
  const paths = withUndefined(next);
  if (!paths || paths.length === 0) continue;
  recordUndefined(source, next, paths);
}
writeFileSync(new URL("./fixtures/edit-undefined.json", import.meta.url), `${JSON.stringify(undefinedCases)}\n`);
const keptU = undefinedCases.filter((c) => !c.output.startsWith("FALLBACK\n")).length;
console.log(`${undefinedCases.length} cases with undefined keys, ${keptU} edited in place`);

// `next` whose collections are the same object at several paths, as Goose's merge into a file
// with aliases leaves them: the source written with anchors, read back (an alias is the same
// object), then changed in place, so every path of a changed object shows the change. The
// emitter writes a collection met twice with an anchor. Each case carries its `groups`, the
// paths of each collection reached more than once, for tests/edit_fixtures.rs.
const sharedCases = [];
const isCollection = (v) => v !== null && typeof v === "object";
function pathsOf(root) {
  const paths = new Map();
  const walk = (v, path) => {
    if (!isCollection(v)) return;
    if (!paths.has(v)) paths.set(v, []);
    paths.get(v).push(path);
    for (const [k, child] of Object.entries(v)) walk(child, [...path, Array.isArray(v) ? ["i", Number(k)] : ["k", k]]);
  };
  walk(root, []);
  return paths;
}
const reaches = (from, to) => from === to || (isCollection(from) && Object.values(from).some((c) => reaches(c, to)));
function sharedValue() {
  let v;
  do v = value(0); while (!isCollection(v));
  const pool = [];
  for (let i = 0; i < 1 + Math.floor(random() * 2); i++) {
    let c;
    do c = value(2); while (!isCollection(c));
    pool.push(c);
  }
  const containers = [...pathsOf(v).keys()];
  for (let i = 0; i < 2 + Math.floor(random() * 3); i++) {
    const into = pick(containers);
    const item = pick(pool);
    if (Array.isArray(into)) into.splice(Math.floor(random() * (into.length + 1)), 0, item);
    else into[pick(KEYS)] = item;
  }
  return v;
}
function changeShared(next) {
  for (let i = 0; i < 1 + Math.floor(random() * 3); i++) {
    const containers = [...pathsOf(next).keys()];
    const at = pick(containers);
    const keys = Object.keys(at);
    const r = random();
    if (Array.isArray(at)) {
      if (r < 0.3) at.push(value(2));
      else if (r < 0.5 && keys.length) at.pop();
      else if (r < 0.7 && keys.length) at[Math.floor(random() * at.length)] = scalarValue();
      else if (keys.length && isCollection(at[0])) at[0] = Array.isArray(at[0]) ? [...at[0]] : { ...at[0] };
      else at.unshift(value(2));
    } else {
      const k = keys.length && chance(0.6) ? pick(keys) : pick(KEYS);
      if (r < 0.3) at[k] = value(2);
      else if (r < 0.45) delete at[k];
      else if (r < 0.6 && isCollection(at[k])) at[k] = Array.isArray(at[k]) ? [...at[k]] : { ...at[k] };
      else if (r < 0.8) {
        // Another collection of the value, reached here too (never one that holds `at`).
        const other = pick(containers);
        if (other !== next && !reaches(other, at)) at[k] = other;
      } else at[k] = scalarValue();
    }
  }
}
for (let i = 0; i < 2500; i++) {
  const source = `${chance(0.3) ? "# shared\n" : ""}${stringify(sharedValue())}`;
  const next = parse(source);
  if (!isCollection(next)) continue;
  if (chance(0.8)) changeShared(next);
  // Every own key that holds `undefined`, at each path of its mapping.
  if (chance(0.25)) withUndefined(next);
  const undef = [];
  for (const [map, paths] of pathsOf(next)) {
    if (Array.isArray(map)) continue;
    for (const [k, v] of Object.entries(map)) if (v === undefined) for (const q of paths) undef.push([...q, ["k", k]]);
  }
  const groups = [...pathsOf(next).values()].filter((g) => g.length > 1);
  let output;
  try {
    output = editYamlPreservingComments(source, next, (v) => stringify(v), () => `FALLBACK\n${stringify(next)}`);
  } catch {
    continue;
  }
  const placed = JSON.parse(JSON.stringify(next, (_, v) => (v === undefined ? null : v)));
  sharedCases.push({ source, next: placed, undefined: undef, groups, output });
}
writeFileSync(new URL("./fixtures/edit-shared.json", import.meta.url), `${JSON.stringify(sharedCases)}\n`);
const keptS = sharedCases.filter((c) => !c.output.startsWith("FALLBACK\n")).length;
const anchored = sharedCases.filter((c) => !c.output.startsWith("FALLBACK\n") && /&a\d/.test(c.output) && c.groups.length).length;
console.log(`${sharedCases.length} cases with shared collections, ${keptS} edited in place, ${anchored} of those written with anchors`);
