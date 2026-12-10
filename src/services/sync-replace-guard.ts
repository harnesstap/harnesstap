import { createHash } from "node:crypto";
import {
  type Stats,
  lstatSync,
  readdirSync,
  readFileSync,
  readlinkSync,
  rmdirSync,
} from "node:fs";
import { join, resolve } from "node:path";
import { removeFileOrLink } from "../utils/remove-file-or-link.js";
import { backupFileForRemoval } from "./safe-file-removal.js";

/**
 * Why harness sync left a path as it was:
 * - `unowned`: HarnessTap did not write it, so it is the user's.
 * - `modified`: HarnessTap wrote it, and it has changed since.
 * - `unverified`: HarnessTap wrote it in an older version that kept no record
 *   to tell whether it has changed since.
 */
export type LeftAloneReason = "unowned" | "modified" | "unverified";

export interface LeftAlone {
  path: string;
  reason: LeftAloneReason;
}

export function leftAloneMessage(item: LeftAlone): string {
  switch (item.reason) {
    case "modified":
      return `${item.path} changed after HarnessTap wrote it. Left it as it is.`;
    case "unverified":
      return `${item.path} was written by an older HarnessTap, which kept no record to tell whether you changed it. Left it as it is.`;
    case "unowned":
      return `${item.path} is already there and HarnessTap did not write it. Left it as it is.`;
    default: {
      const exhaustive: never = item.reason;
      return exhaustive;
    }
  }
}

export function lstatOrNull(fullPath: string): Stats | null {
  try {
    return lstatSync(fullPath);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return null;
    throw error;
  }
}

const FOLDER_HASH_SKIPPED = ".harnesstap";

function folderHashLines(fullPath: string, prefix: string, lines: string[]): void {
  for (const name of readdirSync(fullPath).sort()) {
    if (prefix === "" && name === FOLDER_HASH_SKIPPED) continue;
    const child = join(fullPath, name);
    const label = `${prefix}${name}`;
    const stat = lstatSync(child);
    if (stat.isSymbolicLink()) {
      lines.push(`l ${label} ${readlinkSync(child)}`);
    } else if (stat.isDirectory()) {
      lines.push(`d ${label}`);
      folderHashLines(child, `${label}/`, lines);
    } else {
      const bytes = createHash("sha256").update(readFileSync(child)).digest("hex");
      lines.push(`f ${label} ${bytes}`);
    }
  }
}

/**
 * Hash of a folder's names and bytes, links by their target. The top-level
 * `.harnesstap` marker is left out: it holds this hash.
 */
export function hashFolder(fullPath: string): string {
  const lines: string[] = [];
  folderHashLines(fullPath, "", lines);
  return createHash("sha256").update(lines.join("\n")).digest("hex");
}

function clearFolder(rootPath: string, relativePath: string, applyId: string): void {
  const fullPath = resolve(rootPath, relativePath);
  for (const name of readdirSync(fullPath)) {
    const childRelative = `${relativePath}/${name}`;
    if (lstatSync(join(fullPath, name)).isDirectory()) {
      clearFolder(rootPath, childRelative, applyId);
    } else {
      backupFileForRemoval({ rootPath, relativePath: childRelative, applyId });
      removeFileOrLink(join(fullPath, name));
    }
  }
  // Only an empty folder goes; one that gained a file in the meantime stays.
  try {
    rmdirSync(fullPath);
  } catch {
    // Not empty: left in place.
  }
}

/**
 * Take what sync is about to replace out of the way, never without a backup:
 * each file or link goes through the same removal backup the config merges use
 * (a backup row and a copy in `.harnesstap/trash`), and a folder is emptied
 * file by file and removed only once it is empty. Returns false when the path
 * is still there afterwards.
 */
export function clearForReplace(rootPath: string, relativePath: string, applyId: string): boolean {
  const fullPath = resolve(rootPath, relativePath);
  const stat = lstatOrNull(fullPath);
  if (!stat) return true;
  if (stat.isDirectory()) {
    clearFolder(rootPath, relativePath, applyId);
  } else {
    backupFileForRemoval({ rootPath, relativePath, applyId });
    removeFileOrLink(fullPath);
  }
  return lstatOrNull(fullPath) === null;
}
