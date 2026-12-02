// Records V8's JSON.parse on hand cases and fuzzed inputs: the value it builds or the
// SyntaxError message. Run from the worktree root:
//   TZ=UTC node rust/js-json-rs/tests/make-json-parse-fixtures.mjs
import { writeFileSync } from "node:fs";

let seed = 0x2545f491;
const rand = () => {
  seed ^= seed << 13; seed >>>= 0; seed ^= seed >>> 17; seed ^= seed << 5; seed >>>= 0;
  return seed / 0x100000000;
};
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const int = (n) => Math.floor(rand() * n);

// A value as a flat prefix token list (deep nesting stays flat): "null", "true", "false",
// "n:<String(n)>" ("-0" kept), "s:<well-formed>", "a:<length>", "o:<key count>" then
// "k:<key>" before each member value, in Object.keys order.
const enc = (root) => {
  const out = [];
  const todo = [root];
  while (todo.length) {
    const v = todo.pop();
    if (typeof v === "object" && v !== null && "__key" in v) { out.push("k:" + v.__key.toWellFormed()); continue; }
    if (v === null || typeof v === "boolean") out.push(String(v));
    else if (typeof v === "number") out.push("n:" + (Object.is(v, -0) ? "-0" : String(v)));
    else if (typeof v === "string") out.push("s:" + v.toWellFormed());
    else if (Array.isArray(v)) { out.push("a:" + v.length); for (let i = v.length - 1; i >= 0; i--) todo.push(v[i]); }
    else {
      const keys = Object.keys(v);
      out.push("o:" + keys.length);
      for (let i = keys.length - 1; i >= 0; i--) { todo.push(v[keys[i]]); todo.push({ __key: keys[i] }); }
    }
  }
  return out;
};

const pool = [..."{}[]:,\"\\/-+.0123456789eEtrufalsn \t\n\r", "\r\n", "\u0000", "\u001f", "\u007f",
  "\u2028", "\ufeff", "\ud83d", "\ude00", "😀", "é", "x", "u", "b", "f", "\\u", "\\uD83D", "\\uDE00", "\\u00e9", "\\é", "\\Ā", "\\😀", "\\x",
  "true", "false", "null", "NaN", "Infinity", "1e400", "-0", "__proto__", "\"0\"", "\"1\""];

const genValue = (depth) => {
  const r = int(depth > 3 ? 6 : 9);
  switch (r) {
    case 0: return "null";
    case 1: return pick(["true", "false"]);
    case 2: return pick(["0", "-0", "1", "-12", "3.25", "1e3", "1E+2", "2.5e-3", "1e400", "-1e400", "12345678901234567890", "0.1", "5e-324", "1e21", "123456.789e-2"]);
    case 3: case 4: case 5: {
      let s = "\"";
      for (let i = int(6); i > 0; i--) s += pick(["a", "é", "😀", "\\n", "\\\"", "\\\\", "\\/", "\\u0041", "\\uD83D\\uDE00", "\\uD800", "\\uDFFF", " ", "\u2028", "0", "\\t", "\\b", "\\f", "\\r"]);
      return s + "\"";
    }
    case 6: case 7: {
      const n = int(4);
      const ws = () => pick(["", "", " ", "\n", "\r\n", "\t", "  "]);
      return "[" + ws() + Array.from({ length: n }, () => genValue(depth + 1)).join(ws() + "," + ws()) + ws() + "]";
    }
    default: {
      const n = int(4);
      const ws = () => pick(["", "", " ", "\n", "\r\n", "\t"]);
      const key = () => pick(["\"a\"", "\"b\"", "\"0\"", "\"1\"", "\"10\"", "\"01\"", "\"-1\"", "\"4294967294\"", "\"4294967295\"", "\"__proto__\"", "\"\"", "\"\\uD800\"", "\"\\uDBFF\"", "\"é\"", "\"a\""]);
      return "{" + ws() + Array.from({ length: n }, () => key() + ws() + ":" + ws() + genValue(depth + 1)).join("," + ws()) + ws() + "}";
    }
  }
};

const mutate = (s) => {
  const u = [...s];
  for (let k = 1 + int(3); k > 0; k--) {
    const at = int(u.length + 1);
    switch (int(4)) {
      case 0: u.splice(at, 0, pick(pool)); break;
      case 1: u.splice(at, 1); break;
      case 2: u.splice(at, 1, pick(pool)); break;
      default: u.length = Math.min(u.length, at);
    }
  }
  let out = u.join("");
  // Cut through a surrogate pair now and then (the text itself stays a JS string).
  if (rand() < 0.05 && out.length > 1) out = out.slice(0, int(out.length));
  return out;
};

const hand = ["", " ", " \t\n\r", "t", "tr", "tru", "true", "tr1", "tr\"", "trU", "tr ", "f", "fals", "falsx", "n", "nulx", "null ",
  "0", "-0", "-", "--1", "-a", "0-", "01", "-01", "00", "0.", "0.e1", "1.", "1.5.2", "1e", "1e+", "1e-", "1E5", "1e5e", ".5", "+1", "[-]",
  "1e400", "-1e400", "1e-400", "\"", "\"abc", "\"\\", "\"\\x\"", "\"\\u", "\"\\u12", "\"\\u12\"", "\"\\u12g4\"", "\"\\uD800\"", "\"a\nb\"", "\"\u0000\"",
  "\"\u007f\"", "[", "[1", "[1,", "[1,]", "[1,,]", "[1 2]", "[,1]", "]", "{", "{\"a\"", "{\"a\":", "{\"a\":1", "{\"a\":1,", "{\"a\":1,}", "{,}", "{\"a\" 1}",
  "{\"a\"::1}", "{\"a\":1 \"b\":2}", "{\"a\":1}}", "{a:1}", "{'a':1}", "{\"a\":1,\"a\":2}", "{\"b\":1,\"a\":2,\"b\":3}", "{\"\\uD800\":1,\"\\uDBFF\":2}",
  "{\"__proto__\":1}", "{\"2\":1,\"1\":2,\"a\":3}", "NaN", "undefined", "Infinity", "-Infinity", "[object Object]", " NaN", "\r\n{\r\nx", "\r\r\nx",
  "\n\n\rx", "\"\\uD83D\\uDE00\" x", "😀", "x😀", "[\"😀\", x]", "12345678901234567890x", "\u2028", "\ufeff{}", "{} \ufeff", "[]", "{}", "[[]]", "[{}]",
  ...[0x7f, 0x80, 0xe9, 0xff, 0x100, 0x4e00, 0xd800, 0xdc00, 0xe000, 0xffff].map((c) => "\"\\" + String.fromCharCode(c) + "\""),
  "\"\\é\"😀", "\"\\😀\"", "\"\\\n\"", "\"\\ \"", "\"\\U0041\"", "\"\\u00é\"", "\"\\u00\n\""];

const cases = [...hand];
// Context windows: an unexpected character at every position of texts around 20 and 21 units.
for (const len of [19, 20, 21, 22, 25, 40]) {
  for (let at = 0; at < len; at++) {
    cases.push("[" + "1,".repeat(Math.floor(at / 2)) + (at % 2 ? " " : "") + "x" + " ".repeat(Math.max(0, len - at - 2)) + "]");
    const pre = "\"" + "😀".repeat(Math.floor(at / 2)) + "\"";
    cases.push("[" + pre + ",x" + "😀".repeat(Math.max(0, Math.floor((len - at) / 2))) + "]");
  }
}
cases.push("[".repeat(1500) + "]".repeat(1500), "[".repeat(20000), "[".repeat(20000) + "x", "{\"a\":".repeat(1500) + "1" + "}".repeat(1500));
for (let i = 0; i < 6000; i++) cases.push(genValue(0));
for (let i = 0; i < 24000; i++) cases.push(mutate(genValue(0)));

const seen = new Set();
const out = [];
for (const text of cases) {
  if (seen.has(text)) continue;
  seen.add(text);
  try {
    out.push({ text: text.toWellFormed() === text ? text : null, units: text.toWellFormed() === text ? undefined : [...Array(text.length).keys()].map((i) => text.charCodeAt(i)), value: enc(JSON.parse(text)) });
  } catch (e) {
    if (!(e instanceof SyntaxError)) throw e;
    out.push({ text: text.toWellFormed() === text ? text : null, units: text.toWellFormed() === text ? undefined : [...Array(text.length).keys()].map((i) => text.charCodeAt(i)), error: e.message.toWellFormed() });
  }
}
const ok = out.filter((c) => "value" in c).length;
writeFileSync(new URL("./fixtures/json-parse.json", import.meta.url), JSON.stringify({ ok, errors: out.length - ok, cases: out }) + "\n");
console.log(out.length, ok, out.length - ok, out.filter((c) => c.text === null).length);
