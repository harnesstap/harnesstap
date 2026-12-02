// Records src/services/merge-skill-markdown.ts for tests/merge_skill_markdown_fixtures.rs:
// mergeSkillMarkdown on generated pairs of live and generated SKILL.md texts. Run from the repo
// root under Node with TZ=UTC:
//   TZ=UTC node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/serializer-services-rs/tests/make-merge-skill-markdown-fixtures.mjs
import { writeFileSync } from "node:fs";
import { mergeSkillMarkdown } from "../../../src/services/merge-skill-markdown.ts";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");

let seed = 0x3e6a11;
function rand() {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = seed;
  t = Math.imul(t ^ (t >>> 15), t | 1);
  t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const int = (n) => Math.floor(rand() * n);
const chance = (p) => rand() < p;

const VALUES = [
  "Audit", "Do the thing", "''", '""', "~", "null", "", "  ", "42", "0", "-1.5", "true", "false",
  "2024-03-01", "2024-03-01T10:20:30Z", "[a, b]", "[]", "{}", "{x: 1}", "\"quoted: colon\"",
  "'single'", "é😀", "|\n  block\n  text", ">\n  folded\n  text", "\n  - one\n  - two",
  "\n  nested: yes\n  more: [1]", "!!binary aGVsbG8=", "&a 3", "0x1F", ".inf", "1e3",
];
const KEYS = ["name", "description", "license", "allowed-tools", "metadata", "10", "2", "0", "z", "Zeta", "é", "argument-hint", "__proto__", "01", "4294967295"];
const BODIES = [
  "", "\n", "Body.\n", "\n# Title\n\nSteps here.\n", "\n\nTwo blank lines.\n", "Trailing  \n\n\n",
  "Line one\nLine two\n", "Use it well.", "  indented\n", "# Audit\n\n1. Read\n2. Fix\n",
  "Text with --- inside\n", "---\nname: inner\n---\ninner body\n", "\n---\nlooks: like\n---\n",
  "é😀 unicode\n", "ends with nbsp\u00a0", "ends with ls\u2028", "ends with bom\ufeff",
  "CRLF\r\nbody\r\n", "a\rb\n",
];

function frontmatter(keys) {
  const lines = keys.map(([k, v]) => {
    const key = /^[A-Za-z][\w-]*$/.test(k) ? k : JSON.stringify(k);
    return v.startsWith("\n") || v.startsWith("|") || v.startsWith(">") ? `${key}: ${v}` : `${key}: ${v}`;
  });
  return `---\n${lines.join("\n")}${lines.length ? "\n" : ""}---\n`;
}
function someKeys(max = 4) {
  const out = [];
  const n = int(max + 1);
  for (let i = 0; i < n; i++) {
    const k = pick(KEYS);
    if (out.some(([x]) => x === k)) continue;
    out.push([k, pick(VALUES)]);
  }
  return out;
}
const SPECIAL_FM = [
  "", "---\n---\n", "---\nfoo\n---\n", "---\n- a\n- b\n---\n", "---\n42\n---\n", "---\n'ab'\n---\n",
  "---\nname: [bad\n---\n", "---\nname: x\nno close\n", "---json\n{\"name\": \"j\", \"n\": 1}\n---\n",
  "--- not frontmatter\n", "----\nx\n----\n", "---\nname: a\nname: b\n---\n", "---\n~\n---\n",
  "---\n!!binary aGk=\n---\n", "---\n- [1]\n---\n", "---\nname: x\n---", "---yaml\nname: y\n---\n",
];
function file() {
  const fm = chance(0.2) ? pick(SPECIAL_FM) : chance(0.85) ? frontmatter(someKeys()) : "";
  return fm + pick(BODIES);
}
function crlf(text) {
  return chance(0.2) ? text.replace(/\n/g, "\r\n") : text;
}
function tailSpace() {
  return pick(["", "\n", "\n\n", "  ", "\u00a0", "\u2029", "\t\n", "\ufeff"]);
}

function relatedLive(generated) {
  const r = rand();
  const m = /^(---\n[\s\S]*?\n---\n)([\s\S]*)$/.exec(generated);
  const fm = m ? m[1] : "";
  const body = m ? m[2] : generated;
  if (r < 0.15) return generated;
  if (r < 0.25) return generated.replace(/\n/g, "\r\n");
  if (r < 0.4) return generated + pick(["More live text.\n", "\n## Extra\n\nDetails.\n", ""]);
  if (r < 0.5) return pick(["Intro.\n", "# Live\n", ""]) + generated;
  if (r < 0.7) {
    const extra = frontmatter([...someKeys(3)]);
    return extra + pick(["Live intro.\n", ""]) + body.trim() + pick(["\nLive tail.\n", "\n", ""]);
  }
  if (r < 0.8) return fm.replace(/---\n$/, `${pick(KEYS)}: ${pick(VALUES)}\n---\n`) + body + "\nKept.\n";
  if (r < 0.9) return generated.trimEnd() + tailSpace();
  return file();
}

const cases = [];
const run = (live, generated) => {
  let out;
  try {
    out = { result: mergeSkillMarkdown(live, generated) };
  } catch (error) {
    out = { error: { name: error.name, message: error.message } };
  }
  cases.push({ live: live === undefined ? { undefined: true } : live, generated, ...out });
};

for (const live of [null, undefined, ""]) run(live, file());
for (const s of SPECIAL_FM) {
  for (const b of BODIES.slice(0, 6)) {
    run(s + b, file());
    run(file(), s + b);
  }
}
while (cases.length < 3000) {
  const generated = crlf(file()) + (chance(0.2) ? tailSpace() : "");
  const live = chance(0.7) ? relatedLive(generated) : crlf(file());
  run(live, generated);
}

writeFileSync(new URL("./fixtures/merge-skill-markdown.json", import.meta.url), `${JSON.stringify(cases, null, 1)}\n`);
const errors = cases.filter((c) => c.error).length;
console.log(`${cases.length} cases, ${errors} throw, ${cases.filter((c) => c.result !== undefined && c.result === c.generated).length} return the generated text`);
