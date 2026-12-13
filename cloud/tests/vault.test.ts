import assert from "node:assert/strict";
import crypto from "node:crypto";
import test from "node:test";

import { createWorkerHandler } from "../src/index.ts";
import type { DeviceDelegation } from "../src/types.ts";
import {
  keygenUser,
  NativeBridgePqcVerifier,
  signClaim,
  signCloudRequest,
  signDelegation,
} from "./helpers/pqc_bridge.ts";
import { SqliteD1Harness } from "./helpers/sqlite_d1.ts";

const verifier = new NativeBridgePqcVerifier();
const NIL_UUID = "00000000-0000-0000-0000-000000000000";

function makeMemoryR2(): R2Bucket {
  const store = new Map<string, { bytes: Uint8Array; customMetadata?: Record<string, string> }>();
  return {
    async put(key: string, value: ArrayBuffer | Uint8Array | string, opts?: R2PutOptions) {
      if (opts?.onlyIf && "etagDoesNotMatch" in opts.onlyIf && store.has(key)) {
        return null;
      }
      const bytes =
        value instanceof Uint8Array
          ? new Uint8Array(value)
          : typeof value === "string"
            ? new TextEncoder().encode(value)
            : new Uint8Array(value);
      store.set(key, { bytes, customMetadata: opts?.customMetadata });
      return {
        key,
        size: bytes.byteLength,
        customMetadata: opts?.customMetadata,
      } as unknown as R2Object;
    },
    async head(key: string) {
      const entry = store.get(key);
      if (!entry) return null;
      return {
        key,
        size: entry.bytes.byteLength,
        customMetadata: entry.customMetadata,
      } as unknown as R2Object;
    },
    async get(key: string) {
      const entry = store.get(key);
      if (!entry) return null;
      return {
        key,
        size: entry.bytes.byteLength,
        customMetadata: entry.customMetadata,
        body: new ReadableStream({
          start(controller) {
            controller.enqueue(entry.bytes);
            controller.close();
          },
        }),
      } as unknown as R2ObjectBody;
    },
  } as unknown as R2Bucket;
}

function sha256(bytes: Uint8Array): string {
  return crypto.createHash("sha256").update(bytes).digest("hex");
}

function signedVaultRequest(params: {
  method: "GET" | "POST" | "PUT";
  pathAndQuery: string;
  deviceId: string;
  deviceSigSkB64: string;
  delegation: DeviceDelegation;
  timestampMs: number;
  bodyBytes?: Uint8Array;
  extraHeaders?: Record<string, string>;
}): Request {
  const bodyBytes = params.bodyBytes ?? new Uint8Array(0);
  const signature = signCloudRequest({
    deviceSigSkB64: params.deviceSigSkB64,
    method: params.method,
    pathAndQuery: params.pathAndQuery,
    timestampMs: params.timestampMs,
    characterUuid: NIL_UUID,
    deviceId: params.deviceId,
    bodyBytes,
  });
  const headers: Record<string, string> = {
    "x-animus-device-id": params.deviceId,
    "x-animus-character-uuid": NIL_UUID,
    "x-animus-timestamp": String(params.timestampMs),
    "x-animus-signature": JSON.stringify(signature),
    "x-animus-device-delegation": JSON.stringify(params.delegation),
    ...(params.extraHeaders ?? {}),
  };
  return new Request(`https://sync.example${params.pathAndQuery}`, {
    method: params.method,
    headers,
    ...(params.bodyBytes !== undefined ? { body: params.bodyBytes } : {}),
  });
}

test("vault: PQC owner isolation, rejects plaintext files and standard_device, round-trips .animus archive", async () => {
  const nowMs = 1_765_200_000_000;
  const harness = new SqliteD1Harness();
  const r2 = makeMemoryR2();
  const worker = createWorkerHandler({ verifier, nowMs: () => nowMs });
  const env = {
    DB: harness.asD1(),
    BACKUP_BUCKET: r2,
  } as unknown as Parameters<typeof worker.fetch>[1];
  const ctx = {} as ExecutionContext;

  const alice = keygenUser();
  const bob = keygenUser();
  const aliceDev = keygenUser();
  const alicePhone = keygenUser();
  const bobDev = keygenUser();

  for (const owner of [alice, bob]) {
    const charUuid = crypto.randomUUID();
    const claim = signClaim({
      ownerSkB64: owner.sk_b64,
      characterUuid: charUuid,
      policyRevision: 1,
      activeDekVersion: 1,
      syncDeviceIds: ["dev-1"],
      issuedAt: nowMs,
      expiresAt: nowMs + 86_400_000,
    });
    harness.seedCharacterAuth({ characterUuid: charUuid, ownerPk: owner.pk, claim });
  }

  const aliceFullDel = signDelegation({
    userSkB64: alice.sk_b64,
    deviceId: "alice-mac",
    deviceSigSkB64: aliceDev.sk_b64,
    tier: "full_territory",
    issuedAt: nowMs,
    expiresAt: nowMs + 86_400_000,
  });
  const alicePhoneDel = signDelegation({
    userSkB64: alice.sk_b64,
    deviceId: "alice-phone",
    deviceSigSkB64: alicePhone.sk_b64,
    tier: "standard_device",
    issuedAt: nowMs,
    expiresAt: nowMs + 86_400_000,
  });
  const bobFullDel = signDelegation({
    userSkB64: bob.sk_b64,
    deviceId: "bob-mac",
    deviceSigSkB64: bobDev.sk_b64,
    tier: "full_territory",
    issuedAt: nowMs,
    expiresAt: nowMs + 86_400_000,
  });

  // 1. StandardDevice (Android) is rejected from accessing R2 backup vault.
  const phoneReq = signedVaultRequest({
    pathAndQuery: "/api/v1/vault?page=0",
    method: "GET",
    deviceId: "alice-phone",
    deviceSigSkB64: alicePhone.sk_b64,
    delegation: alicePhoneDel,
    timestampMs: nowMs,
  });
  assert.equal((await worker.fetch(phoneReq, env, ctx)).status, 403);

  // 2. Plaintext `kind: "file"` is strictly rejected.
  const payload = new Uint8Array([0x41, 0x4e, 0x49, 0x4d, 0x55, 0x53, 0x42, 0x32, 1, 2, 3, 4]);
  const digest = sha256(payload);
  const plainReq = signedVaultRequest({
    pathAndQuery: "/api/v1/vault",
    method: "POST",
    deviceId: "alice-mac",
    deviceSigSkB64: aliceDev.sk_b64,
    delegation: aliceFullDel,
    timestampMs: nowMs,
    bodyBytes: new TextEncoder().encode(
      JSON.stringify({ kind: "file", name: "secret.txt", size: payload.byteLength, digest }),
    ),
  });
  assert.equal((await worker.fetch(plainReq, env, ctx)).status, 400);

  // 3. Alice begins an encrypted `.animus` backup upload.
  const beginReq = signedVaultRequest({
    pathAndQuery: "/api/v1/vault",
    method: "POST",
    deviceId: "alice-mac",
    deviceSigSkB64: aliceDev.sk_b64,
    delegation: aliceFullDel,
    timestampMs: nowMs,
    bodyBytes: new TextEncoder().encode(
      JSON.stringify({
        kind: "backup",
        name: "animus-1765200000-test.animus",
        size: payload.byteLength,
        digest,
      }),
    ),
  });
  const beginRes = await worker.fetch(beginReq, env, ctx);
  assert.equal(beginRes.status, 200);
  const entry = (await beginRes.json()) as { id: string; received: number };
  assert.equal(entry.received, 0);

  // 4. Alice uploads part 0 with wrong SHA-256 -> rejected 400.
  const badPutReq = signedVaultRequest({
    pathAndQuery: `/api/v1/vault/${entry.id}/0`,
    method: "PUT",
    deviceId: "alice-mac",
    deviceSigSkB64: aliceDev.sk_b64,
    delegation: aliceFullDel,
    timestampMs: nowMs,
    bodyBytes: payload,
    extraHeaders: { "X-Content-SHA256": "0".repeat(64) },
  });
  assert.equal((await worker.fetch(badPutReq, env, ctx)).status, 400);

  // 5. Alice uploads part 0 with valid SHA-256 -> succeeds.
  const putReq = signedVaultRequest({
    pathAndQuery: `/api/v1/vault/${entry.id}/0`,
    method: "PUT",
    deviceId: "alice-mac",
    deviceSigSkB64: aliceDev.sk_b64,
    delegation: aliceFullDel,
    timestampMs: nowMs,
    bodyBytes: payload,
    extraHeaders: { "X-Content-SHA256": digest },
  });
  const putRes = await worker.fetch(putReq, env, ctx);
  assert.equal(putRes.status, 200);
  assert.deepEqual(await putRes.json(), { next: payload.byteLength });

  // 6. Bob cannot see or download Alice's archive.
  const bobListReq = signedVaultRequest({
    pathAndQuery: "/api/v1/vault?page=0",
    method: "GET",
    deviceId: "bob-mac",
    deviceSigSkB64: bobDev.sk_b64,
    delegation: bobFullDel,
    timestampMs: nowMs,
  });
  const bobListRes = await worker.fetch(bobListReq, env, ctx);
  assert.equal(bobListRes.status, 200);
  assert.deepEqual(await bobListRes.json(), []);

  const bobGetReq = signedVaultRequest({
    pathAndQuery: `/api/v1/vault/${entry.id}/0`,
    method: "GET",
    deviceId: "bob-mac",
    deviceSigSkB64: bobDev.sk_b64,
    delegation: bobFullDel,
    timestampMs: nowMs,
  });
  assert.equal((await worker.fetch(bobGetReq, env, ctx)).status, 404);

  // 7. Alice downloads part 0 and matches exact bytes.
  const aliceGetReq = signedVaultRequest({
    pathAndQuery: `/api/v1/vault/${entry.id}/0`,
    method: "GET",
    deviceId: "alice-mac",
    deviceSigSkB64: aliceDev.sk_b64,
    delegation: aliceFullDel,
    timestampMs: nowMs,
  });
  const aliceGetRes = await worker.fetch(aliceGetReq, env, ctx);
  assert.equal(aliceGetRes.status, 200);
  assert.deepEqual(new Uint8Array(await aliceGetRes.arrayBuffer()), payload);
});
