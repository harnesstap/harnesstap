// Records src/cli/print-apply-summary.ts for tests/apply_summary_fixtures.rs: printApplyPayload
// over random payloads and host plugin refresh state, and printApplyDryRun with each header
// form. Each case keeps the lines in order (console.log and ui.warn) and the four values the
// summary reads from the refresh state, which the port takes as input. Record on Linux, under
// Node, as a user who is not root, from the main checkout (node_modules linked as
// ./node_modules in the worktree):
//   docker run --rm --user node -e TZ=UTC -v "$PWD":/w -w /w/<worktree> node:24 sh -c 'unset SHELL; \
//     node --experimental-transform-types --import ./rust/apm-rs/tests/ts-resolve.mjs rust/cli-rs/tests/make-apply-summary-fixtures.mjs'
import { writeFileSync } from "node:fs";

if (process.env.TZ !== "UTC") throw new Error("run with TZ=UTC");
if (process.env.SHELL) throw new Error("run with SHELL unset");

// applier.ts loads the modules in an order that avoids an import cycle.
await import("../../../src/services/applier.ts");
const summary = await import("../../../src/cli/print-apply-summary.ts");
const policy = await import("../../../src/services/package-cache/host-plugin-view-policy.ts");
const { ui } = await import("../../../src/ui/index.ts");

let seed = 0xa991e5;
function rand() {
  seed = Math.imul(seed ^ (seed >>> 15), 0x2c1b3c6d) + 0x6d2b79f5 | 0;
  seed ^= seed + Math.imul(seed ^ (seed >>> 7), 0x297a2d39);
  return ((seed ^ (seed >>> 14)) >>> 0) / 4294967296;
}
const pick = (xs) => xs[Math.floor(rand() * xs.length)];
const int = (n) => Math.floor(rand() * n);
const chance = (p) => rand() < p;

const FOLDER = ".claude/plugins/cache/acme/tool";
const PATHS = [
  "AGENTS.md", ".claude/skills/a/SKILL.md", ".claude/plugins/installed_plugins.json",
  ".claude\\plugins\\known_marketplaces.json", ".claude/plugins/known_marketplaces.json",
  `${FOLDER}/a.md`, `${FOLDER}/b.md`, `${FOLDER}/c.js`, ".claude/plugins/x.json", ".cursor/rules/é.mdc", "",
];
const REASONS = ["modified", "unmanaged", "preexisting", "missing", "outside-root", "other"];
const NAMES = ["default", "my setup", "é\"quoted\"", ""];

function capture(fn) {
  const lines = [];
  const log = console.log;
  const warn = ui.warn;
  console.log = (...args) => lines.push(["log", args.map(String).join(" ")]);
  ui.warn = (message) => lines.push(["warn", String(message)]);
  try {
    fn();
  } finally {
    console.log = log;
    ui.warn = warn;
  }
  return lines;
}

function resetView() {
  policy.takeKeptHostPluginViewFiles();
  policy.takeReplacedHostPluginViewFiles();
  policy.takeBlockedHostPluginViewFiles();
  policy.setHostPluginViewForceReplace(false);
}

function seedView() {
  policy.setHostPluginViewForceReplace(chance(0.3));
  for (let i = int(3); i > 0; i--) {
    const root = pick(["/h", "/h/", "/h//"]);
    const hostView = pick([`/h/${FOLDER}`, `/h/${FOLDER}/`, `/h/.claude/plugins/cache/other/p`, `/elsewhere/${FOLDER}`]);
    policy.recordKeptHostPluginViewFiles({
      homeRoot: root,
      hostView,
      canonicalDir: "/canon",
      files: ["a.md", "b.md", "c.js", "d\\e.md"].filter(() => chance(0.5)).map((path) => ({ path, reason: pick(["modified", "unmanaged"]) })),
      ...(chance(0.5) ? { alreadyReported: chance(0.6) } : {}),
    });
  }
  for (let i = int(3); i > 0; i--) {
    const files = ["x", "y", "z", "w"].filter(() => chance(0.5));
    policy.recordReplacedHostPluginViewFiles({
      hostView: `/h/${FOLDER}`,
      backupId: "b1",
      files,
      notWrittenByHarnessTap: [],
      ...(chance(0.5) ? { removed: files.filter(() => chance(0.5)) } : {}),
    });
  }
  if (chance(0.4)) policy.recordAddedHostPluginViewFiles(pick(["/h/a", "/h/b"]), ["p", "q", "r"].filter(() => chance(0.6)));
  if (chance(0.2)) policy.recordAddedHostPluginViewFiles("/h/a", ["p", "s"]);
  const counts = policy.hostPluginViewChangeCounts();
  return {
    ...counts,
    pending_kept: policy.pendingKeptHostPluginViewPaths(),
    all_kept: policy.allKeptHostPluginViewPaths(),
    force_replace: policy.hostPluginViewForceReplace(),
  };
}

function payload() {
  const files = Array.from({ length: int(6) }, (_, i) => `f${i}`);
  const p = {
    profile_name: pick(NAMES),
    harnesses: Array.from({ length: int(4) }, (_, i) => `h${i}`),
    files,
    written_files: files.filter(() => chance(0.5)),
  };
  if (chance(0.15)) p.written_files.push("extra-a", "extra-b", "extra-c", "extra-d", "extra-e", "extra-f", "extra-g");
  if (chance(0.6)) p.removed_files = PATHS.filter(() => chance(0.2));
  if (chance(0.7)) {
    p.skipped_removals = Array.from({ length: int(5) }, () => {
      const entry = { path: pick(PATHS), reason: pick(REASONS) };
      if (chance(0.6)) entry.message = pick(["", "Kept it.", "Skipped removing x (a folder above it links outside your home)."]);
      if (chance(0.4)) entry.forceable = chance(0.5);
      return entry;
    });
  }
  if (chance(0.5)) p.snapshot_id = pick(["", "01HSNAP", "snap 2"]);
  if (chance(0.3)) p.dry_run = chance(0.7);
  return p;
}

const payloads = [];
for (let i = 0; i < 500; i++) {
  resetView();
  const view = seedView();
  const p = payload();
  const lines = capture(() => summary.printApplyPayload(p));
  payloads.push({ payload: p, view, lines });
}
resetView();

const dryRuns = [];
for (let i = 0; i < 60; i++) {
  const input = {
    wouldWrite: PATHS.filter(() => chance(0.3)),
    wouldRemove: PATHS.filter(() => chance(0.2)),
    wouldKeep: Array.from({ length: int(3) }, () => ({ path: pick(PATHS), reason: pick(["modified", "unmanaged"]) })),
    unchanged: int(4),
  };
  const roll = rand();
  if (roll < 0.25) input.header = false;
  else if (roll < 0.4) input.header = "";
  else if (roll < 0.6) input.header = "Preview only.";
  dryRuns.push({ input, lines: capture(() => summary.printApplyDryRun(input)) });
}

writeFileSync(new URL("./fixtures/apply-summary.json", import.meta.url), `${JSON.stringify({ payloads, dryRuns })}\n`);
const warns = payloads.filter((c) => c.lines.some(([k]) => k === "warn")).length;
console.log(`${payloads.length} payloads (${warns} with warnings), ${dryRuns.length} dry runs`);
