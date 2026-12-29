import { describe, expect, test } from "bun:test";
import { createHash, generateKeyPairSync, sign } from "node:crypto";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import {
  renderManifest,
  updaterFiles,
  updaterPublicKey,
  verifySignature,
} from "../../scripts/updater-manifest";

const root = join(import.meta.dir, "../..");
const read = (path: string) => readFileSync(join(root, path), "utf8");
const files = [...new Set(Object.values(updaterFiles("2.1.0")))];
const signatures = Object.fromEntries(files.map((file) => [file, `signed ${file}\n`]));

/** A key pair and a signature in the files Tauri writes, made from a fresh key. */
function signed(data: string, version: string) {
  const { publicKey, privateKey } = generateKeyPairSync("ed25519");
  const id = Buffer.from("12345678");
  const raw = Buffer.from(String(publicKey.export({ format: "jwk" }).x), "base64url");
  const signature = sign(null, createHash("blake2b512").update(data).digest(), privateKey);
  const comment = `timestamp:1\tfile:app\tversion:${version}`;
  const global = sign(null, Buffer.concat([signature, Buffer.from(comment)]), privateKey);
  const wrap = (...lines: string[]) => Buffer.from(`${lines.join("\n")}\n`).toString("base64");
  const line = (algorithm: string, bytes: Buffer) =>
    Buffer.concat([Buffer.from(algorithm), id, bytes]).toString("base64");
  return {
    pubkey: wrap("untrusted comment: key", line("Ed", raw)),
    signature: wrap(
      "untrusted comment: signature",
      line("ED", signature),
      `trusted comment: ${comment}`,
      global.toString("base64"),
    ),
  };
}

describe("updater signature check", () => {
  const good = signed("app", "2.1.0");
  const check = (over: Partial<Parameters<typeof verifySignature>[0]>) => () =>
    verifySignature({ ...good, data: Buffer.from("app"), version: "2.1.0", ...over });

  test("accepts a signature by the app's key for that version", () => {
    expect(check({})).not.toThrow();
  });

  test("refuses another key, other bytes or another version", () => {
    expect(check({ pubkey: signed("app", "2.1.0").pubkey })).toThrow("does not verify");
    expect(check({ data: Buffer.from("tampered") })).toThrow("does not verify");
    expect(check({ version: "2.2.0" })).toThrow("does not name version");
  });
});

describe("updater manifest", () => {
  test("serves every released platform from a signed file", () => {
    const manifest = renderManifest({
      version: "2.1.0",
      signatures,
      downloadUrl: "https://example.test/v2.1.0",
      notes: "  Notes\n",
      date: new Date("2026-01-02T03:04:05Z"),
    });
    expect(manifest.notes).toBe("Notes");
    expect(manifest.pub_date).toBe("2026-01-02T03:04:05.000Z");
    expect(files).toHaveLength(8);
    expect(manifest.platforms["darwin-aarch64"]).toEqual({
      url: "https://example.test/v2.1.0/HarnessTap_2.1.0_aarch64.app.tar.gz",
      signature: "signed HarnessTap_2.1.0_aarch64.app.tar.gz",
    });
    expect(manifest.platforms["windows-x86_64-msi"]?.url).toEndWith("_x64_en-US.msi");
    expect(manifest.platforms["windows-aarch64"]?.url).toEndWith("_arm64-setup.exe");
    expect(manifest.platforms["linux-x86_64-appimage"]?.url).toEndWith("_amd64.AppImage");
  });

  test("refuses a missing signature", () => {
    const [first] = files;
    expect(() =>
      renderManifest({
        version: "2.1.0",
        signatures: { ...signatures, [first as string]: " " },
        downloadUrl: "https://example.test",
        notes: "",
        date: new Date(),
      }),
    ).toThrow(`No signature for ${first}`);
  });

  test("refuses to release without a public key", () => {
    const config = (pubkey: string) => JSON.stringify({ plugins: { updater: { pubkey } } });
    expect(updaterPublicKey(config("YWJj"))).toBe("YWJj");
    expect(() => updaterPublicKey(config("YWJj\n"))).toThrow("not exactly the base64");
    expect(() => updaterPublicKey(config(""))).toThrow("pubkey is empty");
    expect(() => updaterPublicKey("{}")).toThrow("pubkey is empty");
  });

  test("keeps signature verification on in the app", () => {
    const updater = JSON.parse(read("apps/desktop/src-tauri/tauri.conf.json")).plugins.updater;
    expect(updater.requireSignedVersion).toBe(true);
    expect(updater.endpoints).toEqual([
      "https://github.com/harnesstap/harnesstap/releases/latest/download/latest.json",
    ]);
  });

  test("the release checks the key first and uploads the manifest before publishing", () => {
    const workflow = read(".github/workflows/release.yml");
    const check = workflow.indexOf("updater-manifest.ts check-key");
    expect(check).toBeGreaterThan(-1);
    expect(check).toBeLessThan(workflow.indexOf("npm publish --access"));
    expect(workflow.indexOf("updater-manifest.ts publish")).toBeLessThan(
      workflow.indexOf("--draft=false"),
    );
    // Only the two signing steps see the private key.
    expect(workflow.match(/secrets\.TAURI_SIGNING_PRIVATE_KEY \}\}/g)).toHaveLength(2);
  });
});
