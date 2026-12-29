/**
 * Signs the Desktop updater's files and writes `latest.json`, the manifest the
 * installed app reads (`plugins.updater.endpoints` in tauri.conf.json).
 *
 *   bun scripts/updater-manifest.ts check-key
 *   bun scripts/updater-manifest.ts publish <version> <asset-dir> <download-url> <notes-file> <out>
 *
 * The private key comes from TAURI_SIGNING_PRIVATE_KEY (and its password from
 * TAURI_SIGNING_PRIVATE_KEY_PASSWORD), read by the Tauri CLI. Every signature
 * is verified against the public key the app ships.
 */
import { createHash, createPublicKey, verify } from "node:crypto";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";

const DESKTOP = resolve(import.meta.dir, "../apps/desktop");

export interface UpdaterManifest {
  version: string;
  notes: string;
  pub_date: string;
  platforms: Record<string, { url: string; signature: string }>;
}

/** Each platform key the updater asks for, and the release file that serves it. */
export function updaterFiles(version: string): Record<string, string> {
  const name = (end: string) => `HarnessTap_${version}_${end}`;
  const files: Record<string, string> = {};
  const add = (platform: string, installer: string, file: string, isDefault = false) => {
    files[`${platform}-${installer}`] = file;
    if (isDefault) {
      files[platform] = file;
    }
  };
  add("darwin-aarch64", "app", name("aarch64.app.tar.gz"), true);
  add("darwin-x86_64", "app", name("x64.app.tar.gz"), true);
  add("windows-x86_64", "nsis", name("x64-setup.exe"), true);
  add("windows-x86_64", "msi", name("x64_en-US.msi"));
  add("windows-aarch64", "nsis", name("arm64-setup.exe"), true);
  add("windows-aarch64", "msi", name("arm64_en-US.msi"));
  add("linux-x86_64", "appimage", name("amd64.AppImage"), true);
  add("linux-aarch64", "appimage", name("aarch64.AppImage"), true);
  return files;
}

export function renderManifest(input: {
  version: string;
  signatures: Record<string, string>;
  downloadUrl: string;
  notes: string;
  date: Date;
}): UpdaterManifest {
  const platforms: UpdaterManifest["platforms"] = {};
  for (const [platform, file] of Object.entries(updaterFiles(input.version))) {
    const signature = input.signatures[file]?.trim();
    if (!signature) {
      throw new Error(`No signature for ${file}`);
    }
    platforms[platform] = { url: `${input.downloadUrl}/${file}`, signature };
  }
  return {
    version: input.version,
    notes: input.notes.trim(),
    pub_date: input.date.toISOString(),
    platforms,
  };
}

/** The public key of tauri.conf.json: base64 of a minisign public key file. */
export function updaterPublicKey(tauriConfig: string): string {
  const pubkey = JSON.parse(tauriConfig)?.plugins?.updater?.pubkey;
  if (typeof pubkey !== "string" || pubkey === "") {
    throw new Error(
      "plugins.updater.pubkey is empty in apps/desktop/src-tauri/tauri.conf.json: commit the updater public key before releasing",
    );
  }
  // The app decodes this strictly: a stray space would pass here and break every install.
  if (Buffer.from(pubkey, "base64").toString("base64") !== pubkey) {
    throw new Error("plugins.updater.pubkey is not exactly the base64 line of the .pub file");
  }
  return pubkey;
}

/** Line `index` of a base64-wrapped minisign file, as Tauri stores them. */
function minisignLine(wrapped: string, index: number): string {
  return Buffer.from(wrapped, "base64").toString("utf8").split("\n")[index]?.trim() ?? "";
}

/**
 * Throws unless `signature` is the prehashed minisign signature of `data` by
 * `pubkey` and its signed comment names `version`: what the app requires.
 */
export function verifySignature(input: {
  pubkey: string;
  signature: string;
  data: Uint8Array;
  version: string;
}): void {
  const key = Buffer.from(minisignLine(input.pubkey, 1), "base64");
  const signed = Buffer.from(minisignLine(input.signature, 1), "base64");
  const comment = minisignLine(input.signature, 2).replace(/^trusted comment: /, "");
  const commentSignature = Buffer.from(minisignLine(input.signature, 3), "base64");
  if (key.length !== 42 || signed.length !== 74 || signed.toString("latin1", 0, 2) !== "ED") {
    throw new Error("Not a minisign public key and prehashed signature");
  }
  if (!key.subarray(2, 10).equals(signed.subarray(2, 10))) {
    throw new Error(
      "The signing key does not match plugins.updater.pubkey in tauri.conf.json",
    );
  }
  const publicKey = createPublicKey({
    key: { kty: "OKP", crv: "Ed25519", x: key.subarray(10).toString("base64url") },
    format: "jwk",
  });
  const signature = signed.subarray(10);
  const digest = createHash("blake2b512").update(input.data).digest();
  if (
    !verify(null, digest, publicKey, signature) ||
    !verify(null, Buffer.concat([signature, Buffer.from(comment)]), publicKey, commentSignature)
  ) {
    throw new Error("The signature does not verify against plugins.updater.pubkey");
  }
  if (!comment.split("\t").includes(`version:${input.version}`)) {
    throw new Error(`The signature does not name version ${input.version}`);
  }
}

function run(command: string[], cwd: string): void {
  const result = Bun.spawnSync(command, { cwd, stdout: "pipe", stderr: "pipe" });
  if (result.exitCode !== 0) {
    throw new Error(`${command.join(" ")} failed:\n${result.stdout}${result.stderr}`);
  }
}

/** Signs `file`, checks the signature against the app's public key and returns it. */
function sign(file: string, version: string, pubkey: string): string {
  run(["bun", "run", "tauri", "signer", "sign", "--app-version", version, file], DESKTOP);
  const signature = readFileSync(`${file}.sig`, "utf8").trim();
  verifySignature({ pubkey, signature, data: readFileSync(file), version });
  return signature;
}

function main(args: string[]): void {
  if (!process.env.TAURI_SIGNING_PRIVATE_KEY) {
    throw new Error("The TAURI_SIGNING_PRIVATE_KEY repository secret is not set");
  }
  const pubkey = updaterPublicKey(
    readFileSync(join(DESKTOP, "src-tauri/tauri.conf.json"), "utf8"),
  );
  const work = mkdtempSync(join(tmpdir(), "ht-updater-"));
  try {
    const [command, ...rest] = args;
    switch (command) {
      case "check-key": {
        const probe = join(work, "probe");
        writeFileSync(probe, "probe");
        sign(probe, "0.0.0", pubkey);
        console.log("The updater signing key matches the app's public key.");
        return;
      }
      case "publish": {
        if (rest.length !== 5) {
          throw new Error("publish <version> <asset-dir> <download-url> <notes-file> <out>");
        }
        const [version, assetDir, downloadUrl, notesFile, out] = rest as [
          string,
          string,
          string,
          string,
          string,
        ];
        const signatures: Record<string, string> = {};
        for (const file of new Set(Object.values(updaterFiles(version)))) {
          signatures[file] = sign(resolve(assetDir, file), version, pubkey);
        }
        const manifest = renderManifest({
          version,
          signatures,
          downloadUrl,
          notes: readFileSync(notesFile, "utf8"),
          date: new Date(),
        });
        writeFileSync(out, `${JSON.stringify(manifest, null, 2)}\n`);
        console.log(`Wrote ${out} for ${Object.keys(manifest.platforms).length} platforms.`);
        return;
      }
      default:
        throw new Error(`Unknown command: ${command ?? "<none>"}`);
    }
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
}

if (import.meta.main) {
  try {
    main(process.argv.slice(2));
  } catch (error) {
    console.error(error instanceof Error ? error.message : error);
    process.exit(1);
  }
}
