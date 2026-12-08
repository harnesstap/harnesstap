import { mkdirSync, readFileSync, readlinkSync } from "node:fs";
import { basename, dirname, join, relative } from "node:path";
import { ulid } from "ulid";
import type { SerializedFile } from "../types.js";
import { materializeFromSource, replaceWithRelativeSymlink } from "./link-materialize.js";
import type { PluginResourceMode } from "./plugin-resource-mode.js";
import { classifyManagedPathOwnership, leafLinkLeavesRoot } from "./safe-file-removal.js";
import {
  clearForReplace,
  type LeftAlone,
  type LeftAloneReason,
  lstatOrNull,
} from "./sync-replace-guard.js";

const INSTRUCTION_BASENAMES = new Set(["AGENTS.md", "CLAUDE.md"]);

export interface InstructionLink {
  path: string;
  target: string;
}

export interface PairedInstructionFiles {
  files: SerializedFile[];
  links: InstructionLink[];
}

function posixPath(path: string): string {
  return path.replace(/\\/g, "/");
}

function instructionBasename(path: string): string {
  return basename(posixPath(path));
}

function isInstructionFile(path: string): boolean {
  return INSTRUCTION_BASENAMES.has(instructionBasename(path));
}

function normalizeInstructionContent(content: string): string {
  return content.replace(/\r\n/g, "\n").replace(/\n+$/, "");
}

function pickCanonical(group: readonly SerializedFile[]): SerializedFile {
  const agents = group.find((file) => instructionBasename(file.path) === "AGENTS.md");
  if (agents) return agents;
  const first = group[0];
  if (!first) {
    throw new Error("instruction group is empty");
  }
  return first;
}

/**
 * When CLAUDE.md and AGENTS.md would hold the same text, keep AGENTS.md as
 * the real file. Claude Code 2.1.277+ reads CLAUDE.md when that path exists
 * and ignores AGENTS.md by default, so a CLAUDE.md → AGENTS.md link gives
 * Claude the shared text without a second load. OpenCode reads AGENTS.md.
 *
 * `copy` keeps independent files. `symlink` links CLAUDE.md at AGENTS.md.
 * `clone` uses copy-on-write (falls back to copy).
 */
export function pairInstructionFiles(
  files: readonly SerializedFile[],
  mode: PluginResourceMode,
): PairedInstructionFiles {
  if (mode === "copy") {
    return { files: [...files], links: [] };
  }

  const instruction = files.filter((file) => isInstructionFile(file.path));
  if (instruction.length < 2) {
    return { files: [...files], links: [] };
  }

  const rest = files.filter((file) => !isInstructionFile(file.path));
  const groups = new Map<string, SerializedFile[]>();
  for (const file of instruction) {
    const key = normalizeInstructionContent(file.content);
    const group = groups.get(key) ?? [];
    group.push(file);
    groups.set(key, group);
  }

  const filesOut: SerializedFile[] = [...rest];
  const links: InstructionLink[] = [];
  for (const group of groups.values()) {
    if (group.length === 1) {
      const only = group[0];
      if (only) filesOut.push(only);
      continue;
    }
    const canonical = pickCanonical(group);
    filesOut.push(canonical);
    for (const file of group) {
      if (posixPath(file.path) === posixPath(canonical.path)) continue;
      links.push({
        path: posixPath(file.path),
        target: posixPath(canonical.path),
      });
    }
  }

  return { files: filesOut, links };
}

export interface AppliedInstructionLinks {
  /** Links this call made (new, or in place of a copy HarnessTap wrote). */
  linked: InstructionLink[];
  /** Links left alone because the path holds something HarnessTap does not own. */
  left: LeftAlone[];
}

type LinkPlace = "free" | "identical" | LeftAloneReason | "replace";

function holdsSameBytes(path: string, otherPath: string): boolean {
  try {
    return readFileSync(path).equals(readFileSync(otherPath));
  } catch {
    return false;
  }
}

function whatIsAt(
  rootPath: string,
  link: InstructionLink,
  mode: PluginResourceMode,
  relativeTarget: string,
): LinkPlace {
  const dest = join(rootPath, link.path);
  const stat = lstatOrNull(dest);
  if (!stat) return "free";
  if (mode === "symlink" && stat.isSymbolicLink() && readlinkSync(dest) === relativeTarget) {
    return "identical";
  }
  if (stat.isDirectory() || leafLinkLeavesRoot(rootPath, dest)) return "unowned";
  // A plain file that already holds the bytes of the canonical file.
  const sameBytes = stat.isFile() && holdsSameBytes(dest, join(rootPath, link.target));
  // HarnessTap's own file: the manifest has it and the hash still matches.
  const ownership = classifyManagedPathOwnership(rootPath, link.path);
  if (ownership === "owned") return mode === "clone" && sameBytes ? "identical" : "replace";
  if (ownership === "unowned" && sameBytes) return "identical";
  return ownership;
}

/**
 * Make the links the pairing planned. Nothing is removed unless the manifest
 * says HarnessTap wrote it and its hash still matches; that is backed up first.
 * A link that already points where planned stays, and anything else at the
 * path (the user's file, or one changed since HarnessTap wrote it) is left as
 * it is and reported.
 */
export function applyInstructionLinks(
  rootPath: string,
  links: readonly InstructionLink[],
  mode: PluginResourceMode,
  options: { applyId?: string } = {},
): AppliedInstructionLinks {
  const result: AppliedInstructionLinks = { linked: [], left: [] };
  if (mode === "copy" || links.length === 0) return result;
  const applyId = options.applyId ?? ulid();

  for (const link of links) {
    const dest = join(rootPath, link.path);
    const canonical = join(rootPath, link.target);
    const relativeTarget = relative(dirname(dest), canonical) || basename(canonical);
    mkdirSync(dirname(dest), { recursive: true });
    const place = whatIsAt(rootPath, link, mode, relativeTarget);
    if (place === "identical") continue;
    if (place === "unowned" || place === "modified" || place === "unverified") {
      result.left.push({ path: link.path, reason: place });
      continue;
    }
    if (place === "replace" && !clearForReplace(rootPath, link.path, applyId)) {
      result.left.push({ path: link.path, reason: "modified" });
      continue;
    }
    switch (mode) {
      case "symlink":
        replaceWithRelativeSymlink(dest, relativeTarget);
        break;
      case "clone":
        materializeFromSource(dest, canonical, "clone");
        break;
      default: {
        const exhaustive: never = mode;
        throw new Error(`Unsupported instruction link mode: ${exhaustive}`);
      }
    }
    result.linked.push(link);
  }
  return result;
}
