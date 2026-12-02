// Records src/services/unicode-scan.ts for tests/unicode_scan_fixtures.rs: scanUnicodeText,
// scanUnicodeBuffer, stripHiddenUnicode, summarizeUnicodeFindings,
// formatUnicodeFinding and assertUnicodeAllowed, plus the code points the scanner's
// emoji test (`/\p{Extended_Pictographic}/u || /\p{So}/u`) accepts under this Node.
// Run from the repo root under Node:
//   TZ=UTC node --import ./rust/apm-rs/tests/ts-resolve.mjs rust/apm-rs/tests/make-unicode-scan-fixtures.mjs
import { writeFileSync } from "node:fs";
import {
  assertUnicodeAllowed,
  clearUnicodeScanCache,
  formatUnicodeFinding,
  scanUnicodeBuffer,
  scanUnicodeText,
  stripHiddenUnicode,
  summarizeUnicodeFindings,
} from "../../../src/services/unicode-scan.ts";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");

let seed = 0x0c0de5;
function rand() {
  seed = Math.imul(seed ^ (seed >>> 15), 0x2c1b3c6d) + 0x6d2b79f5 | 0;
  seed ^= seed + Math.imul(seed ^ (seed >>> 7), 0x297a2d39);
  return ((seed ^ (seed >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const int = (n) => Math.floor(rand() * n);

// Every code point in a suspicious range, its neighbours, and the emoji context.
const suspicious = [];
for (const [a, b] of [[0xe0001, 0xe007f], [0x202a, 0x202e], [0x2066, 0x2069], [0xe0100, 0xe01ef], [0x200b, 0x200f], [0x2060, 0x2064],
  [0xfe00, 0xfe0f], [0x00ad, 0x00ad], [0x061c, 0x061c], [0xfff9, 0xfffb], [0x206a, 0x206f], [0x00a0, 0x00a0], [0x2000, 0x200a],
  [0x205f, 0x205f], [0x3000, 0x3000], [0x180e, 0x180e], [0xfeff, 0xfeff]]) {
  for (let cp = a - 1; cp <= b + 1; cp++) suspicious.push(String.fromCodePoint(cp));
}
const emoji = ["😀", "👍", "👩", "❤", "☺", "©", "®", "™", "⌚", "🏳", "🌈", "🧑", "💻", "🦰", "#", "1", "a", "é", "日", "€", "♀", "♂", "⚕", "🏻", "🏿", "\uFE0F", "\u200D", "\u2640", "\u00A9"];
const plain = ["a", "b", " ", "\t", "\r", "\n", "\n", "é", "日本", "x", "ß", "Ω", "—", "\u0301", "\uFFFD", "🎉"];
const pieces = [...suspicious, ...emoji, ...plain];
function randomText() {
  const n = int(40);
  let s = "";
  for (let i = 0; i < n; i++) {
    const k = int(10);
    if (k < 3) s += pick(plain);
    else if (k < 6) s += pick(emoji);
    else if (k < 8) s += pick(suspicious);
    else s += `${pick(emoji)}\u200D${pick(emoji)}`;
  }
  return s;
}

const enc = (f) => ({ ...f });
const texts = ["", "plain ascii\nonly", "\uFEFF", "\uFEFFstart", "a\uFEFF", "\n\uFEFF", "\u200D", "😀\u200D", "\u200D😀", "😀\u200D😀", "😀\uFE0F\u200D😀",
  "😀🏻\u200D👍", "😀\uFE0F🏿\uFE0F\u200D👍", "a\u200D😀", "😀\u200Da", "😀\u200D\u200D😀", "\u202E evil", "x\u{E0041}y", "line1\nline2\u200Bz\n\u3000"];
for (const p of pieces) texts.push(`${p}`, `x${p}\n${p}y`);
for (let i = 0; i < 2500; i++) texts.push(randomText());

function capture(text, filename) {
  const findings = scanUnicodeText(text, filename).map(enc);
  let assert;
  try {
    assertUnicodeAllowed(findings);
    assert = null;
  } catch (e) {
    assert = { name: e.name, message: e.message };
  }
  let forced;
  try {
    assertUnicodeAllowed(findings, true);
    forced = null;
  } catch (e) {
    forced = { name: e.name, message: e.message };
  }
  const strip = stripHiddenUnicode(text);
  return {
    findings,
    summary: summarizeUnicodeFindings(findings),
    formatted: findings.map(formatUnicodeFinding),
    assert,
    forced,
    strip,
  };
}
const filenames = ["", "skills/a/SKILL.md", "plugin.json", "é/x.md"];
const textCases = texts.map((text) => {
  clearUnicodeScanCache();
  const filename = pick(filenames);
  return { text, filename, ...capture(text, filename) };
});

const bufferCases = [];
const bufs = [Buffer.alloc(0), Buffer.from([0]), Buffer.from("a\0b"), Buffer.from([0xff]), Buffer.from([0xef, 0xbb, 0xbf, 0x61]),
  Buffer.from("\uFFFD"), Buffer.from("ok\uFFFD"), Buffer.from([0xe2, 0x80]), Buffer.from([0x61, 0xe2, 0x80, 0xae]), Buffer.from([0xed, 0xa0, 0x80]),
  Buffer.from([0xf0, 0x9f, 0x98]), Buffer.from([0xc0, 0x80]), Buffer.from("\u202E"), Buffer.from("\u202E\uFFFD"), Buffer.from("\uFFFDx\u200B"), Buffer.from("\u200B\n\uFFFD"), Buffer.from([0xe2, 0x80, 0xae, 0xff])];
for (const t of texts.slice(0, 600)) {
  const b = Buffer.from(t);
  bufs.push(b);
  if (b.length > 0 && rand() < 0.3) { const c = Buffer.from(b); c[int(c.length)] = int(256); bufs.push(c); }
  if (rand() < 0.1) bufs.push(Buffer.concat([b, Buffer.from([0])]));
}
for (const b of bufs) {
  clearUnicodeScanCache();
  bufferCases.push({ buffer: b.toString("base64"), findings: scanUnicodeBuffer(b, "f.md").map(enc) });
}

const isEmoji = (ch) => /\p{Extended_Pictographic}/u.test(ch) || /\p{So}/u.test(ch);
const emojiRanges = [];
for (let cp = 0; cp <= 0x10ffff; cp++) {
  if (cp >= 0xd800 && cp <= 0xdfff) continue;
  if (isEmoji(String.fromCodePoint(cp))) {
    const last = emojiRanges[emojiRanges.length - 1];
    if (last && last[1] === cp - 1) last[1] = cp;
    else emojiRanges.push([cp, cp]);
  }
}

writeFileSync(
  new URL("./fixtures/unicode-scan.json", import.meta.url),
  `${JSON.stringify({ unicode: process.versions.unicode, texts: textCases, buffers: bufferCases, emojiRanges })}\n`,
);
console.log(`unicode ${process.versions.unicode}: ${textCases.length} texts (${textCases.filter((c) => c.findings.length).length} with findings), ${bufferCases.length} buffers, ${emojiRanges.length} emoji ranges`);
