// Records which collections the original's `parse` value reaches at more than one path (an
// alias is the anchored object itself), as fixtures for tests/shared_fixtures.rs. Run from the
// repository root: node rust/yaml-rs/tests/make-shared-fixtures.mjs
import { writeFileSync } from "node:fs";
import { parse } from "yaml";

let seed = 0x5aed;
const random = () => {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
};
const pick = (list) => list[Math.floor(random() * list.length)];
const chance = (p) => random() < p;

// A block document with anchors on some collections and scalars and aliases to earlier ones.
function documentText() {
  const anchors = [];
  let n = 0;
  const lines = [];
  const scalar = () => pick(["1", "x", "two words", "null", "''", "true"]);
  const node = (indent, depth, inline) => {
    const pad = " ".repeat(indent);
    if (anchors.length && chance(0.25)) return { inline: `*${pick(anchors)}` };
    const anchor = chance(0.35) ? `an${++n}` : null;
    const props = anchor ? `&${anchor} ` : "";
    const r = random();
    if (depth > 3 || r < 0.35) {
      if (anchor) anchors.push(anchor);
      return { inline: `${props}${scalar()}` };
    }
    if (r < 0.45) {
      if (anchor) anchors.push(anchor);
      return { inline: `${props}${pick(["{}", "[]", "{a: 1}", "[1, x]"])}` };
    }
    const block = [];
    const count = 1 + Math.floor(random() * 3);
    const seq = r < 0.7;
    // An alias inside its own node is circular in the original.
    if (anchor && chance(0.05)) anchors.push(anchor);
    for (let i = 0; i < count; i++) {
      const child = node(indent + 2, depth + 1);
      const lead = seq ? `${pad}-` : `${pad}${pick(["a", "b", "k", "name", "envs"])}${i}:`;
      if (child.inline !== undefined) block.push(`${lead} ${child.inline}`);
      else block.push(lead, ...child.block);
    }
    if (anchor && !anchors.includes(anchor)) anchors.push(anchor);
    if (anchor) return { inline: undefined, block, anchorLine: props.trim() };
    return { inline: undefined, block };
  };
  const top = 1 + Math.floor(random() * 4);
  for (let i = 0; i < top; i++) {
    const child = node(2, 1);
    if (child.inline !== undefined) lines.push(`t${i}: ${child.inline}`);
    else lines.push(`t${i}:${child.anchorLine ? ` ${child.anchorLine}` : ""}`, ...child.block);
  }
  return `${lines.join("\n")}\n`;
}

const pathsOf = (root) => {
  const seen = new Map();
  const onPath = new Set();
  let circular = false;
  const walk = (v, path) => {
    if (!v || typeof v !== "object") return;
    if (onPath.has(v)) { circular = true; return; }
    if (!seen.has(v)) seen.set(v, []);
    seen.get(v).push(path);
    onPath.add(v);
    if (Array.isArray(v)) v.forEach((item, i) => walk(item, [...path, ["i", i]]));
    else for (const k of Object.keys(v)) walk(v[k], [...path, ["k", k]]);
    onPath.delete(v);
  };
  walk(root, []);
  return { circular, groups: [...seen.values()].filter((paths) => paths.length > 1) };
};

// Around `maxAliasCount` (100): many aliases, and aliases inside aliased nodes.
const counted = [];
for (const n of [49, 50, 99, 100, 101]) {
  counted.push(`a: &s x\nb: [${Array(n).fill("*s").join(", ")}]\n`);
  counted.push(`a: &m {k: 1}\nb: [${Array(n).fill("*m").join(", ")}]\n`);
  counted.push(`a: &e []\nb: [${Array(n).fill("*e").join(", ")}]\n`);
}
for (const [inner, outer] of [[5, 20], [10, 10], [10, 9], [9, 10], [3, 33], [4, 25], [2, 50], [1, 99], [2, 51], [2, 90], [3, 34], [4, 26], [5, 21], [11, 10]]) {
  counted.push(`a: &i {k: 1}\nb: &o [${Array(inner).fill("*i").join(", ")}]\nc: [${Array(outer).fill("*o").join(", ")}]\n`);
}
counted.push("a: &i {k: 1}\nb: &o {x: *i, y: [*i, *i]}\nc: &p [*o, *o, *i]\nd: [*p, *p, *o]\n");
// A grid around the threshold, so the counts that multiply land on both sides of it.
for (let inner = 1; inner <= 6; inner++) {
  for (let outer = 2; outer <= 60; outer += 2) {
    counted.push(`a: &i {k: [1]}\nb: &o [${Array(inner).fill("*i").join(", ")}]\nc: [${Array(outer).fill("*o").join(", ")}]\n`);
  }
}
const cases = [];
for (let i = 0; i < 4000 + counted.length; i++) {
  const source = i < counted.length ? counted[i] : documentText();
  let value;
  try {
    value = parse(source);
  } catch (e) {
    cases.push({ source, error: e.message });
    continue;
  }
  const { circular, groups } = pathsOf(value);
  if (circular) cases.push({ source, circular: true });
  else cases.push({ source, value, groups });
}
writeFileSync(new URL("./fixtures/shared.json", import.meta.url), `${JSON.stringify(cases)}\n`);
const shared = cases.filter((c) => c.groups?.length).length;
console.log(`${cases.length} documents, ${shared} with shared collections, ${cases.filter((c) => c.circular).length} circular, ${cases.filter((c) => c.error).length} errors`);
