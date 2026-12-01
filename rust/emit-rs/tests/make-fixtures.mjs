// Records what the original's emitters print, as fixtures for tests/fixtures.rs.
// Run from the repository root: node rust/emit-rs/tests/make-fixtures.mjs
import { readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { Document, Scalar, parse, stringify, visit } from "yaml";

const YAML_OPTIONS = { indent: 2, lineWidth: 0, defaultKeyType: "PLAIN" };
const here = "rust/emit-rs/tests/fixtures";

// mulberry32: a fixed seed keeps the fixtures stable between runs
let seed = 0x5eed;
const random = () => {
  seed = (seed + 0x6d2b79f5) | 0;
  let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
};
const pick = (list) => list[Math.floor(random() * list.length)];

const TOKENS = [
  "a", "b", "Z", "0", "1", "42", " ", "  ", "\t", "\n", "\n\n", "\r", ":", "-", "?", "#", '"', "'",
  "%", ".", "!", "&", "*", "[", "]", "{", "}", ",", "|", ">", "@", "`", "~", "\\", "e", "x", "o",
  "é", "€", "😀", "\u0000", "\u0007", "\u000b", "\u001b", "\u001f", "\u007f", "\u0085", "\u00a0",
  "\u2028", "\u2029", "\ufeff", "true", "null", "NULL", "---", "...", "0x1F", "0o7", "1e3", ".5",
  "-1.5", ".inf", ".NaN", "word", "two words", "https://example.com/a?b=c#d", "sha256:abc",
];
const randomString = () => {
  const n = Math.floor(random() * 7);
  let s = "";
  for (let i = 0; i < n; i++) s += pick(TOKENS);
  return random() < 0.1 ? s.repeat(8) : s;
};
// -0 is left out: the fixture file itself is JSON, which drops the sign
const NUMBERS = [0, 1, -1, 42, 1.5, -2.25, 0.1, 1e21, 1e-7, 123456789012, 2 ** 53, 1e300, 5e-324];
const randomKey = () => (random() < 0.15 ? pick(["0", "1", "10", "2", "01", "-1", "4294967294"]) : randomString());
const randomValue = (depth) => {
  const r = random();
  if (depth > 3 || r < 0.45) {
    const s = random();
    if (s < 0.6) return randomString();
    if (s < 0.8) return pick(NUMBERS);
    if (s < 0.9) return random() < 0.5;
    return null;
  }
  const n = Math.floor(random() * 4);
  if (r < 0.7) {
    const obj = {};
    for (let i = 0; i < n; i++) obj[randomKey()] = randomValue(depth + 1);
    return obj;
  }
  return Array.from({ length: n }, () => randomValue(depth + 1));
};

const values = [];
// every token alone, as a value, a key, a list item, and long
for (const t of TOKENS) {
  values.push(t, { [t]: t }, [t], { k: [t, { [t]: t }] }, t.repeat(30), { k: `${t.repeat(25)}\n${t}` });
}
values.push(
  {}, [], null, true, 42, "", { "": "" }, { a: {}, b: [], c: [[]], d: [{}] },
  { long: "x".repeat(1100) }, { ["k".repeat(1030)]: 1 }, { ["k".repeat(1030)]: { a: 1 } },
  "line one\nline two\n", "  lead\nnext", "\n\nlead\ntrail\n\n", "trail \n", "a\n  \n", "tab\t\nx",
  { s: "a long double quoted value with a \u0007 bell\nand then more text\n\n and a space" },
);
// around doubleQuotedMinMultiLineLength (40)
for (let n = 30; n < 46; n++) values.push({ k: `\u0007${"x".repeat(n)}\ny` }, [`${"x".repeat(n)}\n\n z \u0001`]);
for (let i = 0; i < 3000; i++) values.push(randomValue(0));

// documents the recorded cases read or write
const docs = [];
const walk = (dir) => {
  for (const name of readdirSync(dir)) {
    const p = join(dir, name);
    if (statSync(p).isDirectory()) walk(p);
    else if (/\.(ya?ml|json)$/.test(name)) docs.push(p);
  }
};
walk("rust/app-cases");
docs.sort();
const jsonValues = [...values];
for (const p of docs) {
  const text = readFileSync(p, "utf8");
  try {
    if (p.endsWith(".json")) jsonValues.push(JSON.parse(text));
    else values.push(parse(text));
  } catch {
    // not every file parses; the recorded cases cover those
  }
}

const lines = (list, emit, key = "output") =>
  list.map((input) => JSON.stringify({ input, [key]: emit(input) })).join("\n") + "\n";
writeFileSync(`${here}/yaml.jsonl`, lines(values, (v) => stringify(v, YAML_OPTIONS)));
writeFileSync(
  `${here}/json.jsonl`,
  lines(jsonValues, (v) => JSON.stringify(v, null, 2)) +
    lines(values.slice(0, 500), (v) => JSON.stringify(v), "compact"),
);

// `stringify(value)` with the default options (`lineWidth: 80`): every value
// above, then values made to fold: long text with single and double spaces,
// tabs, escapes and long words, at many key lengths and depths, and multiline
// text with more-indented lines for folded blocks.
seed = 0xf01d;
const WORDS = [
  "a", "word", "longer-word", "x".repeat(19), "y".repeat(45), "z".repeat(90), " ", "  ", "\t", "\n",
  "\n\n", "\n  indented", "\n\tindented", "#", ":", "'", '"', "\\", "\u0007", "\u0001", "é", "😀",
  "\u00a0", "\u2028", "---", "-", "https://example.com/a/b/c?d=e", "--flag=value", "${HOME}/bin",
];
const foldText = () => {
  const target = Math.floor(random() * 260);
  let s = "";
  while (s.length < target) s += pick(WORDS) + (random() < 0.7 ? " " : "");
  return s;
};
const KEYS = ["k", "key", "cmd", "description", "a".repeat(20), "b".repeat(50), "c".repeat(62), "d".repeat(75), "e".repeat(90)];
const foldValue = (depth) => {
  const r = random();
  if (depth > 4 || r < 0.5) return random() < 0.9 ? foldText() : pick(NUMBERS);
  const n = 1 + Math.floor(random() * 3);
  if (r < 0.8) {
    const obj = {};
    for (let i = 0; i < n; i++) obj[random() < 0.8 ? pick(KEYS) : Array.from(foldText()).slice(0, 40).join("")] = foldValue(depth + 1);
    return obj;
  }
  return Array.from({ length: n }, () => foldValue(depth + 1));
};
const defaultValues = [...values];
for (let n = 60; n < 100; n++) {
  defaultValues.push("w ".repeat(n), { k: "w ".repeat(n) }, ["w ".repeat(n)], { k: `\u0007${"w ".repeat(n)}` });
  defaultValues.push({ k: `${"v".repeat(n)} ${"w".repeat(n)}` }, { k: `"${"q ".repeat(n)}` }, { k: `${"t".repeat(n)}\\x` });
}
for (let i = 0; i < 4000; i++) defaultValues.push(foldValue(0));
// A block whose first line is more indented starts its width count after it.
for (let n = 30; n < 70; n += 3) {
  const w = "w ".repeat(n);
  defaultValues.push(`  lead ${w}\nnext ${w}`, { k: `\tlead\n${w}x` }, [` x\n  y ${w}\nz ${w}`], { k: ["  a", `  ${w}\n${w}`] });
}
// Past 60 columns of indent the minimum content width sets the line length.
for (let depth = 28; depth < 40; depth += 2) {
  for (const text of [`${"w ".repeat(40)}\n${"w ".repeat(40)}`, `x\n  ${"w ".repeat(30)}\ny`, "v ".repeat(40)]) {
    let v = text;
    for (let d = 0; d < depth; d++) v = d % 3 === 2 ? [v] : { k: v };
    defaultValues.push(v);
  }
}
// A fold can split a surrogate pair. The fixture keeps the bytes the file gets
// (each lone surrogate written as U+FFFD), which is also what JSON can carry.
const asWritten = (text) => Buffer.from(text, "utf8").toString("utf8");
let splitPairs = 0;
writeFileSync(
  `${here}/yaml-default.jsonl`,
  lines(defaultValues, (v) => {
    const out = stringify(v);
    if (asWritten(out) !== out) splitPairs += 1;
    return asWritten(out);
  }),
);
console.log(`yaml default: ${splitPairs} outputs with a split surrogate pair`);

// `stringifyYaml` in `deepseek-harness-home.ts`: a `Document` whose string
// scalars holding white space (keys too) are set to `QUOTE_DOUBLE`, written with
// the default options. Every default value above, then keys with white space.
const quoteWhitespace = (v) => {
  const document = new Document(v);
  visit(document, {
    Scalar(_key, node) {
      if (typeof node.value === "string" && /\s/.test(node.value)) node.type = Scalar.QUOTE_DOUBLE;
    },
  });
  return document.toString();
};
seed = 0x0d5e;
const quoteValues = [...defaultValues];
const SPACES = [" ", "\t", "\n", "\r", "\u000b", "\u000c", "\u00a0", "\u1680", "\u2000", "\u200a", "\u2028", "\u2029", "\u202f", "\u205f", "\u3000", "\ufeff", "\u200b", "\u0085"];
for (const sp of SPACES) {
  quoteValues.push(`a${sp}b`, { [`k${sp}`]: "v" }, { k: `x${sp}` }, [`${sp}`], { [`${sp}`]: [`${sp}lead`] });
}
for (let i = 0; i < 1500; i++) {
  const obj = {};
  for (let k = 0; k < 1 + Math.floor(random() * 3); k++) obj[`${pick(KEYS)}${random() < 0.5 ? pick(SPACES) : ""}${pick(["", "x"])}`] = foldValue(1);
  quoteValues.push(random() < 0.5 ? obj : [{ insert: [{ id: "harnesstap-mcp-a", name: "@deepseek-ai/dsh-mcp-client", config: obj }] }]);
}
writeFileSync(`${here}/yaml-quote-ws.jsonl`, lines(quoteValues, (v) => asWritten(quoteWhitespace(v))));
console.log(`yaml quote whitespace: ${quoteValues.length} cases`);
console.log(`yaml: ${values.length} cases, yaml default: ${defaultValues.length} cases, json: ${jsonValues.length + 500} cases`);

// `stringify(value)` with the default options where collections are reached more than once
// (`aliasDuplicateObjects`: anchors and aliases), DeepSeek's `stringifyYaml` of it (`quoted`) and `stringify(value, YAML_OPTIONS)` (`zero`). Each case keeps the value as JSON and the
// paths each shared collection is reached at, steps as `["k", key]` or `["i", position]`.
seed = 0xa11a5;
const sharedCases = [];
const pathsOf = (root) => {
  const seen = new Map();
  const walkPaths = (v, path) => {
    if (!v || typeof v !== "object") return;
    if (!seen.has(v)) seen.set(v, []);
    seen.get(v).push(path);
    if (Array.isArray(v)) v.forEach((item, i) => walkPaths(item, [...path, ["i", i]]));
    else for (const k of Object.keys(v)) walkPaths(v[k], [...path, ["k", k]]);
  };
  walkPaths(root, []);
  return [...seen.values()].filter((paths) => paths.length > 1);
};
const collection = (depth) => {
  for (;;) {
    const v = random() < 0.5 ? foldValue(depth) : randomValue(depth);
    if (v && typeof v === "object") return v;
  }
};
const sharedValue = (pool, depth) => {
  const r = random();
  if (pool.length && r < 0.3) return pick(pool);
  if (depth > 3 || r < 0.55) return random() < 0.5 ? foldText() : pick([1, true, null, "x", [], {}]);
  const n = Math.floor(random() * 4);
  if (r < 0.8) {
    const obj = {};
    for (let i = 0; i < n; i++) obj[random() < 0.8 ? pick(KEYS) : randomKey()] = sharedValue(pool, depth + 1);
    return obj;
  }
  return Array.from({ length: n }, () => sharedValue(pool, depth + 1));
};
for (let i = 0; i < 9000; i++) {
  const pool = [];
  for (let k = 0; k < 1 + Math.floor(random() * 3); k++) {
    // A later pool member may hold an earlier one.
    pool.push(random() < 0.3 && pool.length ? { inner: pick(pool), k: foldText() } : random() < 0.15 ? pick([[], {}]) : collection(2));
  }
  const v = random() < 0.2 ? Array.from({ length: 2 + Math.floor(random() * 3) }, () => sharedValue(pool, 1)) : sharedValue(pool, 0);
  if (!v || typeof v !== "object") continue;
  const groups = pathsOf(v);
  if (groups.length === 0) continue;
  sharedCases.push({ input: v, groups, output: asWritten(stringify(v)), quoted: asWritten(quoteWhitespace(v)), zero: asWritten(stringify(v, YAML_OPTIONS)) });
}
// By hand: the DeepSeek preset with a collection description, long keys, and a sequence
// whose later scalars fold after an anchored item.
for (const d of [["a"], { k: "v" }, [], {}, ["w ".repeat(50)], { k: ["x", { y: "z ".repeat(45) }] }]) {
  const v = { name: d, description: d };
  sharedCases.push({ input: v, groups: pathsOf(v), output: stringify(v), quoted: quoteWhitespace(v), zero: stringify(v, YAML_OPTIONS) });
}
{
  const o = { z: 1 };
  for (const v of [
    [o, "w ".repeat(45), o, "v ".repeat(45)],
    { ["k".repeat(1030)]: o, b: o },
    { a: [o, ["w ".repeat(42)]], b: o },
    { a: [[o, "w ".repeat(39)], o] },
  ]) sharedCases.push({ input: v, groups: pathsOf(v), output: stringify(v), quoted: quoteWhitespace(v), zero: stringify(v, YAML_OPTIONS) });
}
writeFileSync(`${here}/yaml-shared.jsonl`, sharedCases.map((c) => JSON.stringify(c)).join("\n") + "\n");
console.log(`yaml shared: ${sharedCases.length} cases, ${sharedCases.filter((c) => c.output.includes("&a2")).length} with two anchors`);
