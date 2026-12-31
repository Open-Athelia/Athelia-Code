#!/usr/bin/env node
// Owner-only hybrid encryption for CI test artifacts.
// Envelope: one JSON metadata line + newline + AES-256-GCM ciphertext.
// AES key is wrapped with RSA-OAEP-SHA256 using the committed public key; the private key stays local.
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

const [mode, inPath, outPath, keyPath] = process.argv.slice(2);
if (!mode || !inPath || !outPath || !keyPath || !["encrypt", "decrypt"].includes(mode)) {
  console.error("usage: owner-artifact-crypto.mjs <encrypt|decrypt> <in> <out> <keyPem>");
  process.exit(2);
}

if (mode === "encrypt") {
  const plaintext = fs.readFileSync(inPath);
  const publicKey = fs.readFileSync(keyPath, "utf8");
  const key = crypto.randomBytes(32);
  const iv = crypto.randomBytes(12);
  const cipher = crypto.createCipheriv("aes-256-gcm", key, iv);
  const ciphertext = Buffer.concat([cipher.update(plaintext), cipher.final()]);
  const tag = cipher.getAuthTag();
  const wrapped = crypto.publicEncrypt({ key: publicKey, padding: crypto.constants.RSA_PKCS1_OAEP_PADDING, oaepHash: "sha256" }, key);
  const metadata = {
    schema: "athelia.owner-artifact.v1",
    alg: "RSA-OAEP-SHA256+A256GCM",
    wrappedKey: wrapped.toString("base64"),
    iv: iv.toString("base64"),
    tag: tag.toString("base64"),
    originalName: path.basename(inPath),
    originalBytes: plaintext.length,
    originalSha256: crypto.createHash("sha256").update(plaintext).digest("hex"),
    ciphertextBytes: ciphertext.length,
    ciphertextSha256: crypto.createHash("sha256").update(ciphertext).digest("hex"),
  };
  const header = Buffer.from(JSON.stringify(metadata), "utf8");
  fs.writeFileSync(outPath, Buffer.concat([header, Buffer.from("\n"), ciphertext]));
  console.log(JSON.stringify({ status: "encrypted", output: path.basename(outPath), metadata }, null, 2));
} else {
  const raw = fs.readFileSync(inPath);
  const index = raw.indexOf(0x0a);
  if (index < 0) throw new Error("envelope_header_missing");
  const metadata = JSON.parse(raw.subarray(0, index).toString("utf8"));
  const ciphertext = raw.subarray(index + 1);
  if (metadata.schema !== "athelia.owner-artifact.v1" || metadata.alg !== "RSA-OAEP-SHA256+A256GCM") throw new Error("envelope_schema_or_alg_unsupported");
  if (crypto.createHash("sha256").update(ciphertext).digest("hex") !== metadata.ciphertextSha256) throw new Error("ciphertext_hash_mismatch");
  const privateKey = fs.readFileSync(keyPath, "utf8");
  const key = crypto.privateDecrypt({ key: privateKey, padding: crypto.constants.RSA_PKCS1_OAEP_PADDING, oaepHash: "sha256" }, Buffer.from(metadata.wrappedKey, "base64"));
  const decipher = crypto.createDecipheriv("aes-256-gcm", key, Buffer.from(metadata.iv, "base64"));
  decipher.setAuthTag(Buffer.from(metadata.tag, "base64"));
  const plaintext = Buffer.concat([decipher.update(ciphertext), decipher.final()]);
  if (plaintext.length !== metadata.originalBytes || crypto.createHash("sha256").update(plaintext).digest("hex") !== metadata.originalSha256) throw new Error("plaintext_hash_mismatch");
  fs.writeFileSync(outPath, plaintext);
  console.log(JSON.stringify({ status: "decrypted", output: path.basename(outPath), bytes: plaintext.length, sha256: metadata.originalSha256 }, null, 2));
}
