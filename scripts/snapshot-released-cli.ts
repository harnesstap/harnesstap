import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { stripVTControlCharacters } from "node:util";
import type { CliSurface, SurfaceNode } from "./readme-guard.ts";

/**
 * Writes scripts/released-cli-surface.json from the command table the CLI
 * parses with (rust/cli-rs/data/tree.json). `--version` also installs that
 * release from npm and checks that each of its commands prints the help text of
 * this checkout's table, so a snapshot can never describe another build.
 */
const repoRoot = resolve(import.meta.dir, "..");
const SNAPSHOT_PATH = join(repoRoot, "scripts", "released-cli-surface.json");
const TREE_PATH = join(repoRoot, "rust", "cli-rs", "data", "tree.json");

/** Answered before the command table is read, so the table does not list them. */
const VERSION_FLAGS = ["--version", "--harnesstap-version", "-V"];

interface TreeCommand {
  name: string;
  aliases: string[];
  options: { long: string | null; short: string | null }[];
  arguments?: unknown[];
  commands?: TreeCommand[];
  help: string;
}

function describe(command: TreeCommand, children: TreeCommand[]): SurfaceNode {
  const subcommands: Record<string, SurfaceNode> = {};
  for (const child of [...children].sort((a, b) => a.name.localeCompare(b.name))) {
    subcommands[child.name] = describe(child, child.commands ?? []);
  }
  const flags = command.options.flatMap((option) => [option.long, option.short].filter((flag): flag is string => !!flag));
  return {
    aliases: [...command.aliases].sort(),
    flags: [...new Set(flags)].sort(),
    args: command.arguments?.length ?? 0,
    subcommands,
  };
}

function usage(message: string): never {
  console.error(message);
  console.error("Usage: bun scripts/snapshot-released-cli.ts [--version <x.y.z> | --from-source] [--check]");
  process.exit(1);
}

function sleep(ms: number): void {
  Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, ms);
}

function installPublished(version: string, dir: string): string {
  for (let attempt = 1; attempt <= 4; attempt++) {
    const result = spawnSync(
      "npm",
      ["install", "--prefix", dir, "--no-audit", "--no-fund", "--loglevel=error", `harnesstap@${version}`],
      { encoding: "utf-8" },
    );
    if (result.status === 0) return join(dir, "node_modules", "harnesstap", "dist", "bin.js");
    if (attempt === 4) usage(`npm install harnesstap@${version} failed:\n${result.stderr}`);
    sleep(15_000);
  }
  return usage("unreachable");
}

/** What the installed package answers differently from the table, one line each. */
function differences(entry: string, version: string, commands: TreeCommand[]): string[] {
  const home = mkdtempSync(join(tmpdir(), "ht-surface-home-"));
  const env = {
    ...process.env,
    HOME: home,
    USERPROFILE: home,
    NO_COLOR: "1",
    HARNESSTAP_TELEMETRY: "0",
    HARNESSTAP_UPDATE_CHECK: "0",
  };
  const run = (args: string[]): string => {
    const result = spawnSync("node", [entry, ...args], { encoding: "utf-8", env });
    return result.status === 0 ? result.stdout : `exit ${result.status}: ${result.stderr}`;
  };
  const found: string[] = [];
  for (const flag of VERSION_FLAGS) {
    if (run([flag]).trim() !== version) found.push(`ht ${flag} does not print ${version}`);
  }
  const walk = (command: TreeCommand, parents: string[]): void => {
    const path = [...parents, command.name];
    if (run([...path, "--help"]) !== stripVTControlCharacters(command.help)) {
      found.push(`ht ${path.join(" ")} --help differs from rust/cli-rs/data/tree.json`);
    }
    for (const child of command.commands ?? []) walk(child, path);
  };
  for (const command of commands) walk(command, []);
  return found;
}

const args = process.argv.slice(2);
const check = args.includes("--check");
const fromSource = args.includes("--from-source");
const versionFlag = args.indexOf("--version");
const requested = versionFlag >= 0 ? args[versionFlag + 1]?.replace(/^v/, "") : undefined;
if (fromSource && requested) usage("Pass either --version or --from-source.");
if (versionFlag >= 0 && !requested) usage("--version needs a value.");

const tree = JSON.parse(readFileSync(TREE_PATH, "utf-8")) as {
  root: TreeCommand;
  loaders: Record<string, TreeCommand[]>;
};
const commands = Object.values(tree.loaders).flat();

let version: string;
if (fromSource) {
  version = (JSON.parse(readFileSync(join(repoRoot, "package.json"), "utf-8")) as { version: string }).version;
} else {
  const lookedUp = requested ?? spawnSync("npm", ["view", "harnesstap", "version"], { encoding: "utf-8" }).stdout.trim();
  if (!lookedUp) usage("Could not resolve the latest published version from npm.");
  version = lookedUp;
  const entry = installPublished(version, mkdtempSync(join(tmpdir(), "ht-surface-pkg-")));
  const found = differences(entry, version, commands);
  if (found.length > 0) {
    console.error(`harnesstap@${version} is not the CLI of this checkout. Check out v${version} first.`);
    for (const line of found) console.error(`  ${line}`);
    process.exit(1);
  }
}

const root = describe(tree.root, commands);
root.flags = [...new Set([...root.flags, ...VERSION_FLAGS])].sort();
const surface: CliSurface = { version, root };
const next = `${JSON.stringify(surface, null, 2)}\n`;

if (check) {
  if (readFileSync(SNAPSHOT_PATH, "utf-8") !== next) {
    console.error(
      `scripts/released-cli-surface.json does not match harnesstap@${version}. ` +
        "Run `bun run snapshot:released-cli` and commit the result.",
    );
    process.exit(1);
  }
  console.log(`released CLI surface matches harnesstap@${version}`);
} else {
  writeFileSync(SNAPSHOT_PATH, next);
  console.log(`wrote ${SNAPSHOT_PATH} from harnesstap@${version}`);
}
