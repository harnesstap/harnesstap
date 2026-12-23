// Dumps what shell completion reads of the original's command tree (`data/completion.json`):
// every module loaded into one root in `loadAllCommandModules`' order, as `__complete` does.
// Run after a command, an option or a description changes: bun rust/cli-rs/tests/dump-completion.ts
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import type { Command, Option } from "commander";
import { loadAllCommandModules } from "../../../src/cli/command-loaders.ts";
import { program } from "../../../src/cli/program.ts";

function option(o: Option) {
  // `optionTakesValue`: the port counts on every option passing it.
  if (!o.attributeName()) throw new Error(`${o.flags} has no attribute name`);
  return { flags: o.flags, description: o.description };
}

function node(cmd: Command): unknown {
  const description = cmd.description() as unknown;
  return {
    name: cmd.name(),
    aliases: cmd.aliases(),
    description: description || "",
    // isHiddenCommand
    hidden: (cmd as unknown as { _hidden?: boolean })._hidden === true || description === false,
    options: cmd.options.filter((o) => !o.hidden).map(option),
    commands: cmd.commands.map(node),
  };
}

await loadAllCommandModules(program);
writeFileSync(join(import.meta.dir, "..", "data", "completion.json"), `${JSON.stringify(node(program), null, 1)}\n`);
