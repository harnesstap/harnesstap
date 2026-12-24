// Records the original on a real terminal: every run of the recordings below, from the same
// files and rows, with stdin, stdout and stderr on one terminal (pty-run.py) and without the
// sandbox's NO_COLOR, FORCE_COLOR, TERM, CI and HARNESSTAP_NO_INTERACTIVE. The first setting
// takes every run, the others one run in five.
//
// tests/fixtures/tty/<name>.json: { run, tty } points at run `run` of <name>-runs.json under
// setting `tty`; `after` is there when the run changed files or rows, "plain" when it left what
// the piped run did. A run that waits for an answer has `prompted` and no output. How often a
// spinner turns depends on the machine: only its first frame is kept.
//
// Needs dist/ (`HT_RELEASE=1 bun run build`) and Linux node_modules:
//   docker run --rm --user node -v "$PWD":/w -v <volume>:/w/node_modules -w /w node:24 \
//     sh -c 'umask 022; unset SHELL; node rust/cli-rs/tests/make-tty-fixtures.mjs [name...]'
import { execFile } from "node:child_process";
import { cpSync, existsSync, lstatSync, mkdirSync, readdirSync, readFileSync, readlinkSync, realpathSync, rmSync, statSync, symlinkSync, utimesSync, writeFileSync } from "node:fs";
import { availableParallelism } from "node:os";
import { join, resolve } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { promisify } from "node:util";

const exec = promisify(execFile);
const here = import.meta.dirname;
const repo = resolve(here, "../../..");
const sandbox = join(repo, "rust/run-sandboxed.sh");
const bin = join(repo, "dist/bin.js");
// The replay uses the same paths: tables fit their columns to them.
const BASE = "/tmp/ht-cli-tty";
const IDLE_SECONDS = "4";

const NAMES = [
  "plugin", "environment", "marketplace", "profile", "resource", "status", "harness", "scan", "history",
  "init", "create", "plugin-write", "refusal", "apply", "manifest-apply", "apply-local", "status-tracked",
  "revert", "mirror", "small", "environment-write", "harness-sync",
];
const terminal = { NO_COLOR: null, FORCE_COLOR: null, CI: null, HARNESSTAP_NO_INTERACTIVE: null };
const settings = [
  { columns: 80, env: { ...terminal, TERM: "xterm-256color" } },
  { columns: 140, env: { ...terminal, TERM: "xterm-256color", COLORTERM: "truecolor" } },
  { columns: 100, env: { ...terminal, TERM: "xterm-256color", NO_COLOR: "1" } },
  { columns: 60, env: { ...terminal, TERM: "dumb" } },
];

const normHome = (text, home) => text.split(home).join("$HOME");
const normAll = (text, home) => normHome(text, home)
  .replace(/\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z/g, "<ts>")
  .replace(/\b[0-9A-HJKMNP-TV-Z]{26}\b/g, "<id>")
  .replace(/\/sessions\/\d+\//g, "/sessions/<ppid>/");

const firstFrame = (text) => text.replace(
  /(\x1b\[\?2026h.*?\x1b\[\?2026l)(?:\x1b\[\?2026h.*?\x1b\[\?2026l)+/gs, "$1");

function snapshot(home) {
  const files = {};
  const walk = (dir, rel) => {
    for (const name of readdirSync(dir).sort()) {
      const full = join(dir, name);
      const at = `${rel}${name}`;
      if (lstatSync(full).isSymbolicLink()) files[at] = { $link: readlinkSync(full) };
      else if (statSync(full).isDirectory()) {
        files[`${at}/`] = true;
        walk(full, `${at}/`);
      } else if (/\.db(-wal|-shm|-journal)?$/.test(name)) files[at] = "<db>";
      else {
        const bytes = readFileSync(full);
        const text = bytes.toString("utf8");
        files[at] = Buffer.from(text).equals(bytes) ? text : { $hex: bytes.toString("hex") };
      }
    }
  };
  walk(home, "");
  const tables = {};
  const dbPath = join(home, ".harnesstap", "harnesstap.db");
  if (existsSync(dbPath)) {
    const db = new DatabaseSync(dbPath);
    const names = db.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name").all();
    for (const { name } of names) {
      const rows = db.prepare(`SELECT * FROM "${name}"`).all().map((row) =>
        Object.fromEntries(Object.entries(row).map(([k, v]) => [k, v instanceof Uint8Array ? { $blob: Buffer.from(v).toString("hex") } : v])));
      if (rows.length) tables[name] = rows;
    }
    db.close();
  }
  return JSON.parse(normAll(JSON.stringify({ files, tables }), home));
}

async function sandboxed(home, setting, extra, args) {
  const entries = Object.entries({ ...setting.env, ...extra });
  const assign = [...entries.filter(([, v]) => v === null).flatMap(([k]) => ["-u", k]),
    ...entries.filter(([, v]) => v !== null).map(([k, v]) => `${k}=${v}`)];
  const { stdout } = await exec("python3", [
    join(here, "pty-run.py"), String(setting.columns), IDLE_SECONDS,
    "bash", sandbox, "env", ...assign, process.execPath, bin, ...args,
  ], {
    timeout: 120000, maxBuffer: 1 << 28, cwd: join(home, "proj"),
    env: { ...process.env, HARNESSTAP_SKIP_UPDATE_CHECK: "1", HT_SANDBOX_HOME: home },
  });
  return JSON.parse(stdout);
}

/** What `rebuild` in fixtures.rs does: the recorded files, then the rows in a fresh database. */
function rebuild(home, state) {
  const before = JSON.parse(JSON.stringify(state).split("$HOME").join(home));
  mkdirSync(join(home, "proj"), { recursive: true });
  for (const [path, content] of Object.entries(before.files)) {
    const full = join(home, path);
    if (content === true) mkdirSync(full, { recursive: true });
    else if (typeof content === "string") content === "<db>" || writeFileSync(full, content);
    else if (content.$hex !== undefined) writeFileSync(full, Buffer.from(content.$hex, "hex"));
    else symlinkSync(content.$link, full);
  }
  for (const [n, [path, content]] of Object.entries(before.files).entries()) {
    if (typeof content === "string" && content !== "<db>") utimesSync(join(home, path), 1700000000 + n, 1700000000 + n);
  }
  if (Object.keys(before.tables).length === 0) return;
  cpSync(join(BASE, "template.db"), join(home, ".harnesstap", "harnesstap.db"));
  const db = new DatabaseSync(join(home, ".harnesstap", "harnesstap.db"));
  db.exec("PRAGMA foreign_keys = OFF; BEGIN");
  for (const [table, rows] of Object.entries(before.tables)) {
    db.exec(`DELETE FROM "${table}"`);
    for (const row of rows) {
      const keys = Object.keys(row);
      db.prepare(`INSERT INTO "${table}" (${keys.map((k) => `"${k}"`).join(", ")}) VALUES (${keys.map(() => "?").join(", ")})`)
        .run(...Object.values(row).map((v) => (v?.$blob !== undefined ? Buffer.from(v.$blob, "hex") : v)));
    }
  }
  db.exec("COMMIT");
  db.close();
}

function sorted(snap) {
  for (const rows of Object.values(snap.tables)) rows.sort((a, b) => (JSON.stringify(a) < JSON.stringify(b) ? -1 : 1));
  return JSON.stringify(snap);
}

rmSync(BASE, { recursive: true, force: true });
const setup = join(BASE, "setup");
mkdirSync(join(setup, "proj"), { recursive: true });
await sandboxed(setup, settings[0], {}, ["plugin", "list", "--format", "json"]);
{
  const db = new DatabaseSync(join(setup, ".harnesstap", "harnesstap.db"));
  db.exec(`VACUUM INTO '${join(BASE, "template.db")}'`);
  db.close();
}

mkdirSync(join(here, "fixtures", "tty"), { recursive: true });
const wanted = process.argv.slice(2);
for (const name of wanted.length ? wanted : NAMES) {
  const source = JSON.parse(readFileSync(join(here, "fixtures", `${name}-runs.json`), "utf8"));
  const runs = Array.isArray(source) ? source : source.runs;
  const cases = [];
  for (const [tty] of settings.entries()) {
    for (const [run] of runs.entries()) if (tty === 0 || run % 5 === tty) cases.push({ run, tty });
  }
  const results = new Array(cases.length);
  let next = 0;
  const worker = async () => {
    while (next < cases.length) {
      const i = next++;
      const { run, tty } = cases[i];
      const recorded = runs[run];
      const home = join(BASE, String(i).padStart(5, "0"));
      mkdirSync(home);
      if (realpathSync(home) !== home) throw new Error(`${home} is behind a link`);
      rebuild(home, recorded.before ?? source.states[recorded.state]);
      const before = sorted(snapshot(home));
      const out = await sandboxed(home, settings[tty], recorded.env ?? {}, recorded.args);
      const left = snapshot(home);
      const after = sorted(left);
      results[i] = { run, tty };
      if (out.prompted) results[i].prompted = true;
      else {
        Object.assign(results[i], { output: normAll(firstFrame(out.output), home), code: out.code });
        const plain = recorded.after && sorted(structuredClone(recorded.after));
        if (after !== before) results[i].after = after === plain ? "plain" : left;
      }
      rmSync(home, { recursive: true, force: true });
    }
  };
  await Promise.all(Array.from({ length: Math.max(4, availableParallelism() - 4) }, worker));
  writeFileSync(join(here, "fixtures", "tty", `${name}.json`), `${JSON.stringify(results, null, 1)}\n`);
  const prompted = results.filter((r) => r.prompted).length;
  console.log(`${name}: ${results.length} runs, ${prompted} prompted, ${results.filter((r) => r.after && r.after !== "plain").length} own after`);
}
writeFileSync(join(here, "fixtures", "tty", "settings.json"), `${JSON.stringify(settings, null, 1)}\n`);
rmSync(BASE, { recursive: true, force: true });
