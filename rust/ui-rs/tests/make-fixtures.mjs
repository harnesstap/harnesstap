// Records src/ui (theme, table, section, status, kv, panel, diff, format), chalk 5's
// color level detection (its bundled supports-color) and cli-table3 0.6.5's helpers for
// tests/fixtures.rs, and writes src/emoji.regex (emoji-regex 8, which string-width 4 uses)
// in Rust syntax. Run from the repo root under Node (the CLI's runtime):
//   node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/ui-rs/tests/make-fixtures.mjs
import { execFileSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import os from "node:os";
import tty_ from "node:tty";
import { pathToFileURL } from "node:url";
import chalk from "chalk";
import { getTableChars, styleResourceType, terminalColumns, terminalRows, theme } from "../../../src/ui/theme.ts";
import { computeColumnWidths, renderTable, resolveTableMaxWidth, truncateTableCell } from "../../../src/ui/table.ts";
import { renderHeader, renderRule, renderSubheader } from "../../../src/ui/section.ts";
import { renderDanger, renderSuccess, renderWarn } from "../../../src/ui/status.ts";
import { renderKv } from "../../../src/ui/kv.ts";
import { renderPanel } from "../../../src/ui/panel.ts";
import { renderChangeList, renderDiffTable } from "../../../src/ui/diff.ts";
import { shortenId, truncate } from "../../../src/ui/format.ts";

const require = createRequire(`${process.cwd()}/package.json`);
const stringWidth = require("string-width");
const utils = require("cli-table3/src/utils.js");
const out = "rust/ui-rs/tests/fixtures";

let seed = 0x7ab1e;
function rand() {
  seed = Math.imul(seed ^ (seed >>> 15), 0x2c1b3c6d) + 0x6d2b79f5 | 0;
  seed ^= seed + Math.imul(seed ^ (seed >>> 7), 0x297a2d39);
  return ((seed ^ (seed >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const int = (n) => Math.floor(rand() * n);
/** What reaches stdout: lone surrogates (from code unit slicing) become U+FFFD. */
const wf = (s) => s.toWellFormed();

// --- the emoji regex, as a Rust regex
const emoji = require("emoji-regex/es2015/index.js")().source
  .replace(/\\u\{([0-9A-Fa-f]+)\}/g, "\\x{$1}")
  .replace(/\\u([0-9A-Fa-f]{4})/g, "\\x{$1}");
writeFileSync("rust/ui-rs/src/emoji.regex", `${emoji}\n`);

// --- strings
const PIECES = [
  "a", "word", "Hello", "plugin-name", "foo-bar-baz", "x_y", "1.2.3", "superlongtokenwithoutanyspaces", "C:\\path\\to",
  " ", "  ", "\t", "\u00a0", "\u3000", "\n", "\r\n", " \n ",
  "日本語", "한국어", "ＡＢＣ", "中", "𠀀", "〿", "〾",
  "😀", "👍🏽", "👨‍👩‍👧", "🇫🇷", "❤️", "❤", "#️⃣", "1️⃣", "©", "™", "↔", "⌚", "☺", "🏳️‍🌈", "🏴󠁧󠁢󠁳󠁣󠁴󠁿", "🧑🏾‍🤝‍🧑🏻", "🅰", "🀄", "🈁", "𝒳",
  "é", "e\u0301", "\u0308", "\u200d", "\ufe0f", "\u0007", "\u007f", "\u0085",
  "—", "…", "−", "─", "✓", "⚠", "✗", "→", "·", "◎",
  "\u001b[1m", "\u001b[22m", "\u001b[39m", "\u001b[49m", "\u001b[0m", "\u001b[m", "\u001b[38;2;1;2;3m", "\u001b[38;5;33m",
  "\u001b[41m", "\u001b[3m", "\u001b[4m", "\u001b[24m", "\u001b[7m", "\u001b[9m", "\u001b[29m", "\u001b[31m", "\u001b[92m",
  "\u001b[1;31m", "\u001b[01m", "\u001b[;1m", "\u001b[2K", "\u001b]8;;http://x\u0007", "\u001b]8;;\u0007", "\u001b[",
];
function str(n = 6) {
  let s = "";
  for (let i = int(n + 1); i > 0; i -= 1) s += pick(PIECES);
  return s;
}
function plainish() {
  return rand() < 0.5 ? str(4).replace(/\u001b/g, "") : str(4);
}

// --- theme state, as the CLI would see it
function setState({ level, noColor, tty, columns, rows }) {
  chalk.level = level;
  if (noColor === undefined) delete process.env.NO_COLOR;
  else process.env.NO_COLOR = noColor;
  for (const [k, v] of [["isTTY", tty], ["columns", columns], ["rows", rows]]) {
    Object.defineProperty(process.stdout, k, { value: v, configurable: true, writable: true });
  }
}
function randomState() {
  return {
    level: int(4),
    noColor: pick([undefined, undefined, undefined, "1", ""]),
    tty: pick([true, true, undefined, false]),
    columns: pick([undefined, 0, 1, 20, 40, 80, 100, 132, 7]),
    rows: pick([undefined, 24, 50]),
  };
}

const TOKENS = Object.keys(theme).filter((k) => k !== "resourceType");
const RESOURCE_TYPES = ["instruction", "skill", "rule", "mcp_server", "permission", "hook", "agent", "command", "env_var", "model_config", "other", ""];

// --- 1. theme tokens
{
  const strings = ["", "x", "hello world", "a\nb", "a\r\nb\nc", "\n", "\u001b[39mz\u001b[39m", "\u001b[22m", "\u001b[1mB\u001b[22m"];
  while (strings.length < 120) strings.push(str());
  const cases = [];
  for (let level = 0; level <= 3; level += 1) {
    for (const noColor of [undefined, "1", ""]) {
      setState({ level, noColor, tty: true, columns: 80, rows: 24 });
      const tokens = Object.fromEntries(TOKENS.map((t) => [t, strings.map((s) => theme[t](s))]));
      tokens.resourceType = RESOURCE_TYPES.map((t) => styleResourceType(t));
      cases.push({ level, noColor: noColor ?? null, tokens });
    }
  }
  // chalk applied to styled text: nesting and reopening
  const nested = [];
  for (let i = 0; i < 400; i += 1) {
    const state = randomState();
    setState(state);
    const [a, b] = [pick(TOKENS), pick(TOKENS)];
    const [s, p, q] = [str(3), str(2), str(2)];
    nested.push({ state, a, b, s, p, q, pre: theme[b](s), out: theme[a](`${p}${theme[b](s)}${q}`) });
  }
  writeFileSync(`${out}/theme.json`, `${JSON.stringify({ strings, resourceTypes: RESOURCE_TYPES, cases, nested })}\n`);
}

// --- 2. color level (chalk's bundled supports-color, evaluated as at CLI start)
{
  const supportsUrl = pathToFileURL(require.resolve("chalk").replace(/source\/index\.js$/, "source/vendor/supports-color/index.js")).href;
  const KEYS = {
    FORCE_COLOR: ["", "0", "1", "2", "3", "4", "true", "false", "abc", "-1", " 2", "2x", "0x3", "99999999999999999999", "-0", " ", "+2", "1e3", ".5", "\u00a02"],
    TERM: ["dumb", "xterm", "xterm-256color", "screen", "screen-256", "vt100", "vt220", "linux", "cygwin", "ansi", "XTERM-256COLOR", "foo", "xterm-kitty", "xterm-ghostty", "wezterm", "rxvt-unicode", "foo-256", "mycolor", "", "Linux", "tmux-256color", "ſcreen",
      "eterm", "cons25", "console", "dtterm", "gnome", "hurd", "jfbterm", "konsole", "Konsole", "kterm", "mlterm", "mosh", "putty", "st", "rxvt-unicode-24bit",
      "terminator", "con80x25", "con132x43", "conx1", "direct", "xterm-direct", "foo-truecolor", "TRUECOLOR", "xterm-256", "XTERM", "İ"],
    COLORTERM: ["truecolor", "24bit", "", "1"],
    TMUX: ["1", ""],
    NODE_DISABLE_COLORS: ["1", ""],
    CI: ["", "true", "false"],
    GITHUB_ACTIONS: ["true"], GITEA_ACTIONS: ["true"], CIRCLECI: ["true"], TRAVIS: ["1"], APPVEYOR: ["1"], GITLAB_CI: ["1"], BUILDKITE: ["1"], DRONE: ["1"],
    CI_NAME: ["codeship", "x"],
    TEAMCITY_VERSION: ["9.1.0", "9.0.1", "9.0.0", "8.0", "10.0", "2023.1", "9.01.x", "9.0", "abc", "9.10.", "99"],
    TF_BUILD: ["True"], AGENT_NAME: ["a"],
    TERM_PROGRAM: ["iTerm.app", "Apple_Terminal", "vscode", "HyperTerm", "MacTerm"],
    TERM_PROGRAM_VERSION: ["3.4", "2.9", "x", "", "10", "0.9", "2.", "3"],
    NO_COLOR: ["1", ""],
  };
  const ARGS = ["--color", "--no-color", "--colors", "--no-colors", "--color=false", "--color=never", "--color=true", "--color=always",
    "--color=16m", "--color=full", "--color=truecolor", "--color=256", "--", "plugin", "-h", "--color=foo", "color", "-color"];
  const RELEASES = ["10.0.19045", "10.0.10586", "10.0.10585", "10.0.14931", "10.0.14930", "6.3.9600", "10.0", "11.0.22000", "x"];
  const saved = { ...process.env };
  const savedArgv = process.argv;
  const savedRelease = os.release;
  const cases = [];
  for (let i = 0; i < 3000; i += 1) {
    const env = {};
    for (const [k, vs] of Object.entries(KEYS)) if (rand() < (k === "FORCE_COLOR" || k === "TERM" ? 0.4 : 0.12)) env[k] = pick(vs);
    const args = Array.from({ length: int(4) }, () => pick(ARGS));
    const tty = rand() < 0.6;
    const windows = rand() < 0.15 ? pick(RELEASES) : null;
    for (const k of Object.keys(process.env)) delete process.env[k];
    Object.assign(process.env, env);
    process.argv = [savedArgv[0], "/x/dist/bin.js", ...args];
    Object.defineProperty(process, "platform", { value: windows ? "win32" : "darwin", configurable: true });
    os.release = () => windows ?? savedRelease();
    const mod = await import(`${supportsUrl}?case=${i}`);
    const s = mod.createSupportsColor({ isTTY: tty });
    // Node's own rule (commander's `hasColors()`), from the same environment
    const depth = windows ? null : tty_.WriteStream.prototype.getColorDepth.call({}, env);
    cases.push({ env, args, tty, windows, level: s ? s.level : 0, depth });
  }
  // Node caches os.release() on its first Windows call: one process per release.
  for (const release of RELEASES) {
    const group = cases.filter((c) => c.windows === release);
    const code = `Object.defineProperty(process, "platform", { value: "win32" }); require("os").release = () => ${JSON.stringify(release)};
      const envs = JSON.parse(require("fs").readFileSync(0, "utf8"));
      process.stdout.write(JSON.stringify(envs.map((e) => require("tty").WriteStream.prototype.getColorDepth.call({}, e))));`;
    const depths = JSON.parse(execFileSync(process.execPath, ["-e", code], { input: JSON.stringify(group.map((c) => c.env)) }).toString());
    group.forEach((c, i) => { c.depth = depths[i]; });
  }
  for (const k of Object.keys(process.env)) delete process.env[k];
  Object.assign(process.env, saved);
  process.argv = savedArgv;
  os.release = savedRelease;
  Object.defineProperty(process, "platform", { value: "darwin", configurable: true });
  writeFileSync(`${out}/color.json`, `${JSON.stringify(cases)}\n`);
}

// --- 3. widths and cli-table3 helpers
{
  const widths = [];
  for (const p of PIECES) widths.push(p);
  while (widths.length < 3000) widths.push(str(8));
  const width = widths.map((s) => ({ s, w: stringWidth(s), strlen: utils.strlen(s) }));
  const wrap = [];
  for (let i = 0; i < 3000; i += 1) {
    const s = str(10);
    const max = int(14) + 1;
    const wob = rand() < 0.5;
    wrap.push({ s, max, wob, lines: utils.wordWrap(max, s, wob).map(wf) });
  }
  const trunc = [];
  for (let i = 0; i < 3000; i += 1) {
    const s = str(8);
    const n = int(16) - 2;
    trunc.push({ s, n, out: wf(utils.truncate(s, n, "...")) });
  }
  const colorize = [];
  for (let i = 0; i < 1500; i += 1) {
    const lines = Array.from({ length: int(5) }, () => str(5));
    colorize.push({ lines, out: utils.colorizeLines(lines) });
  }
  writeFileSync(`${out}/width.json`, `${JSON.stringify({ width, wrap, trunc, colorize })}\n`);
}

// --- 4. tables
{
  const TRANSFORMS = {
    none: undefined,
    shortenId: (v) => shortenId(String(v)),
    accent: (v) => theme.accent(v),
    twice: (v) => `${v}\n${v}`,
  };
  const STYLES = {
    none: undefined,
    resourceType: (v) => theme.resourceType(v),
    muted: (v) => theme.muted(v),
    caret: (v) => (v.startsWith(">") ? theme.accent(v) : v),
    badge: (v) => theme.badge(v),
  };
  const cell = () => (rand() < 0.15 ? pick(RESOURCE_TYPES) : rand() < 0.1 ? `> ${plainish()}` : rand() < 0.1 ? "01J0ABCDEFGHJKMNPQRSTVWXYZ" : plainish());
  const tables = [];
  const truncCells = [];
  for (let i = 0; i < 2500; i += 1) {
    const state = randomState();
    setState(state);
    const ncols = int(5) + (rand() < 0.03 ? 0 : 1);
    const columns = Array.from({ length: ncols }, (_, c) => {
      const col = { key: `k${c}`, header: rand() < 0.8 ? pick(["NAME", "TYPE", "ID", "DESCRIPTION", "WHEN", "", "名前", "SCOPE"]) : str(2), width: int(30) };
      if (rand() < 0.3) col.minWidth = int(12);
      if (rand() < 0.3) col.widthShare = pick([0, 0.1, 0.25, 0.5, 1, 0.3333]);
      if (rand() < 0.2) col.fitContent = true;
      if (rand() < 0.3) col.truncate = true;
      if (rand() < 0.2) col.wrapOnWordBoundary = pick([true, false]);
      col.transformName = rand() < 0.3 ? pick(Object.keys(TRANSFORMS)) : "none";
      col.styleName = rand() < 0.4 ? pick(Object.keys(STYLES)) : "none";
      return col;
    });
    const rows = Array.from({ length: rand() < 0.05 ? 0 : int(6) + 1 }, () => columns.map(() => (rand() < 0.05 ? "" : cell())));
    const opts = {
      columns: columns.map(({ transformName, styleName, ...col }) => ({ ...col, transform: TRANSFORMS[transformName], style: STYLES[styleName] })),
      rows: rows.map((r) => Object.fromEntries(r.map((v, c) => [`k${c}`, v]))),
    };
    if (rand() < 0.3) opts.summary = pick(["", "3 plugins", str(3)]);
    if (rand() < 0.3) opts.empty = pick(["", "No plugins.", str(2)]);
    if (rand() < 0.6) opts.maxWidth = pick([20, 40, 60, 80, 100, 120, 10, 5, 200, int(150)]);
    if (rand() < 0.6) opts.wordWrap = pick([true, true, false]);
    if (rand() < 0.3) opts.wrapOnWordBoundary = pick([true, false]);
    // cli-table3's textWrap never ends when the wrap width is under 1 (a column 2 wide or less).
    const widths = computeColumnWidths(opts.columns, opts.rows, resolveTableMaxWidth(opts.maxWidth));
    const hangs = opts.wordWrap && columns.some((col, c) => {
      const wob = col.wrapOnWordBoundary === false ? false : opts.wrapOnWordBoundary ?? true;
      return !wob && widths[c] && widths[c] <= 2;
    });
    if (hangs) continue;
    tables.push({ state, columns, rows, summary: opts.summary, empty: opts.empty, maxWidth: opts.maxWidth, wordWrap: opts.wordWrap, wrapOnWordBoundary: opts.wrapOnWordBoundary, widths, out: wf(renderTable(opts)) });
  }
  for (let i = 0; i < 3000; i += 1) {
    const s = str(6);
    const w = int(14) - 1;
    truncCells.push({ s, w, out: wf(truncateTableCell(s, w)) });
  }
  writeFileSync(`${out}/table.json`, `${JSON.stringify({ tables, truncCells })}\n`);
}

// --- 5. status, section, kv, panel, diff, format, table chars
{
  const cases = [];
  for (let i = 0; i < 1200; i += 1) {
    const state = randomState();
    setState(state);
    const m = str(3);
    const hint = pick([undefined, "", str(2)]);
    const hints = pick([undefined, [], [str(2)], [str(2), str(2)]]);
    const kv = [str(2), str(2), pick([undefined, 0, 4, 20, 30]), pick([undefined, 0, 4])];
    const title = Array.from({ length: int(3) }, () => str(2));
    const prows = Array.from({ length: int(3) }, () => [str(2), str(2)]);
    const drows = Array.from({ length: int(3) }, () => ({ key: str(2), before: str(2), after: str(2) }));
    const dtitle = pick([undefined, "", str(2)]);
    const changes = Array.from({ length: int(3) }, () => ({ kind: pick(["added", "removed", "modified"]), scope: str(2), key: str(2), detail: str(2) }));
    const tw = int(14) - 1;
    cases.push({
      state, m, hint, hints, kv, title, prows, drows, dtitle, changes, tw,
      success: renderSuccess(m, hint === undefined ? undefined : { hint }),
      warn: renderWarn(m, hint === undefined ? undefined : { hint }),
      danger: renderDanger(m, hint === undefined && hints === undefined ? undefined : { hint, hints }),
      header: renderHeader(m),
      subheader: renderSubheader(m),
      rule: renderRule(),
      kvOut: renderKv(kv[0], kv[1], kv[2], kv[3]),
      panel: renderPanel({ title, rows: prows }),
      diff: renderDiffTable({ rows: drows, title: dtitle }),
      changeList: renderChangeList(changes),
      truncate: wf(truncate(m, tw)),
      shortenId: wf(shortenId(m)),
      chars: getTableChars(),
      dims: `true ${terminalColumns()} ${terminalRows()}`,
      maxWidth: resolveTableMaxWidth(),
    });
  }
  writeFileSync(`${out}/status.json`, `${JSON.stringify(cases)}\n`);
}
console.log("recorded");
