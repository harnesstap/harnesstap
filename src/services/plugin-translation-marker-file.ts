import { existsSync, lstatSync, readFileSync } from "node:fs";
import {
  PLUGIN_TRANSLATION_SCHEMA,
  type PluginTranslationMarkerEntry,
  type PluginTranslationMarkerFile,
} from "./plugin-translation-source.js";

function parseMarkerFile(raw: string): PluginTranslationMarkerFile | null {
  try {
    const parsed = JSON.parse(raw) as Partial<PluginTranslationMarkerFile>;
    if (parsed.schema !== PLUGIN_TRANSLATION_SCHEMA) return null;
    if (!Array.isArray(parsed.entries)) return null;
    return {
      schema: PLUGIN_TRANSLATION_SCHEMA,
      entries: parsed.entries.filter(
        (entry): entry is PluginTranslationMarkerEntry =>
          typeof entry === "object"
          && entry !== null
          && typeof entry.type === "string"
          && typeof entry.name === "string"
          && typeof entry.plugin === "string"
          && typeof entry.marketplace === "string"
          && typeof entry.origin_ref === "string",
      ),
    };
  } catch {
    return null;
  }
}

/** The marker at `markerPath`, or null when it is missing, not a plain file, or not a HarnessTap marker. */
export function readPluginTranslationMarker(
  markerPath: string,
): PluginTranslationMarkerFile | null {
  if (!existsSync(markerPath)) return null;
  try {
    if (!lstatSync(markerPath).isFile()) return null;
    return parseMarkerFile(readFileSync(markerPath, "utf8"));
  } catch {
    return null;
  }
}
