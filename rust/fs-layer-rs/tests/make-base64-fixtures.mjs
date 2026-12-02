// Records Node's Buffer.from(text, "base64") on fuzzed texts. Run from the worktree root:
//   node rust/fs-layer-rs/tests/make-base64-fixtures.mjs
import { writeFileSync } from "node:fs";

let seed = 0x9e3779b9;
const rand = () => {
  seed ^= seed << 13; seed >>>= 0; seed ^= seed >>> 17; seed ^= seed << 5; seed >>>= 0;
  return seed / 0x100000000;
};
const int = (n) => Math.floor(rand() * n);
const pick = (xs) => xs[int(xs.length)];

const noise = ["=", "==", " ", "\n", "\r\n", "\t", "-", "_", "+", "/", "\u0000", "\u0080", "\u00e9", "\u00ff", "\u0100",
  "\u0161", "\u0147", "\u016b", "\u013d", "\u4e61", "\u4e3d", "\u4e2b", "\u4e2f", "\u4e2d", "\u4e5f", "😀", "€", "\u3d3d",
  "\uff41", "\u2028", "*", ".", ",", "%", "A", "z", "9", "0"];
const alphabet = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const cases = new Set(["", "aGk=", "aGk", "😀aGk", "aGk😀", "乡乇乫", "aÇkĀ", "YQ==YQ", "YQ=x", "====", "-_-_", "+/+/", "a", "ab", "abc"]);
for (let i = 0; i < 3000; i++) {
  const bytes = Buffer.from(Array.from({ length: int(200) }, () => int(256)));
  let text = rand() < 0.5 ? bytes.toString("base64") : bytes.toString("base64url");
  if (rand() < 0.3) text = text.replace(/=+$/, "");
  const chars = [...text];
  for (let k = int(4); k > 0; k--) chars.splice(int(chars.length + 1), 0, pick(noise));
  cases.add(chars.join(""));
}
for (let i = 0; i < 4000; i++) {
  let text = "";
  for (let k = int(24); k > 0; k--) text += rand() < 0.6 ? alphabet[int(64)] : pick(noise);
  cases.add(text);
}
const out = [...cases].map((text) => [text, Buffer.from(text, "base64").toString("hex")]);
writeFileSync(new URL("./fixtures/base64.json", import.meta.url), JSON.stringify(out) + "\n");
console.log(out.length);
