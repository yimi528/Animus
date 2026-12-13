const PART = 4 * 1024 * 1024;
const MAX = 4 * 1024 * 1024 * 1024;
const HASH = /^[0-9a-f]{64}$/;
const ID = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const TEXT_DECODER = new TextDecoder();

export type VaultEntry = {
  id: string;
  owner_user_id: string;
  kind: "backup";
  name: string;
  size: number;
  digest: string;
  received: number;
  created: number;
};

const refuse = (status: number, error: string) => Response.json({ error }, { status });
const key = (entry: VaultEntry, index: number) => `animus/v1/${entry.id}/${index}`;

async function sha256Hex(bytes: Uint8Array): Promise<string> {
  const buf = await crypto.subtle.digest("SHA-256", bytes);
  return Array.from(new Uint8Array(buf))
    .map((b) => b.toString(16).padStart(2, "0"))
    .join("");
}

async function begin(
  bodyBytes: Uint8Array,
  ownerUserId: string,
  db: D1Database,
): Promise<Response> {
  if (bodyBytes.byteLength < 1 || bodyBytes.byteLength > 4096) {
    return refuse(413, "Invalid metadata size");
  }
  let body: Partial<VaultEntry> | null = null;
  try {
    body = JSON.parse(TEXT_DECODER.decode(bodyBytes)) as Partial<VaultEntry>;
  } catch {
    body = null;
  }
  if (
    !body ||
    typeof body.size !== "number" ||
    !Number.isSafeInteger(body.size) ||
    body.size < 0 ||
    body.size > MAX ||
    typeof body.name !== "string" ||
    !body.name.trim() ||
    body.name.length > 255 ||
    /^[.]{1,2}$|[/\\:\x00-\x1f]/.test(body.name) ||
    body.kind !== "backup" ||
    !body.name.endsWith(".animus") ||
    typeof body.digest !== "string" ||
    !HASH.test(body.digest)
  ) {
    return refuse(400, "Only encrypted .animus backup archives are permitted");
  }
  // Idempotent begin scoped to `ownerUserId`.
  await db
    .prepare(
      "INSERT OR IGNORE INTO vault_objects(id,owner_user_id,kind,name,size,digest,created) VALUES (?1,?2,'backup',?3,?4,?5,?6)",
    )
    .bind(crypto.randomUUID(), ownerUserId, body.name, body.size, body.digest, Date.now())
    .run();
  const entry = await db
    .prepare(
      "SELECT * FROM vault_objects WHERE owner_user_id=?1 AND kind='backup' AND digest=?2 AND name=?3",
    )
    .bind(ownerUserId, body.digest, body.name)
    .first<VaultEntry>();
  if (!entry || entry.size !== body.size) return refuse(409, "Inconsistent transfer");
  return Response.json(entry);
}

export async function handleVault(
  request: Request,
  url: URL,
  bodyBytes: Uint8Array,
  ownerUserId: string,
  db: D1Database,
  bucket: R2Bucket,
): Promise<Response> {
  const path = url.pathname.split("/");
  if (path.length === 4) {
    if (request.method === "POST") return begin(bodyBytes, ownerUserId, db);
    if (request.method !== "GET") return refuse(405, "GET or POST required");
    const page = Number(url.searchParams.get("page") ?? "0");
    if (!Number.isSafeInteger(page) || page < 0 || page > 1000000) {
      return refuse(400, "Invalid page");
    }
    const entries = await db
      .prepare(
        "SELECT * FROM vault_objects WHERE owner_user_id=?1 ORDER BY created DESC,id DESC LIMIT 50 OFFSET ?2",
      )
      .bind(ownerUserId, page * 50)
      .all<VaultEntry>();
    return Response.json(entries.results, { headers: { "Cache-Control": "private, no-store" } });
  }

  const id = path[4];
  if (!id || !ID.test(id) || path.length > 6) return refuse(404, "Unknown object");
  const entry = await db
    .prepare("SELECT * FROM vault_objects WHERE id=?1 AND owner_user_id=?2")
    .bind(id, ownerUserId)
    .first<VaultEntry>();
  if (!entry) return refuse(404, "Unknown object");
  if (path.length === 5 && request.method === "GET") return Response.json(entry);

  const part = path[5];
  if (!part || !/^\d{1,4}$/.test(part)) return refuse(400, "Invalid part");
  const index = Number(part);
  const offset = index * PART;
  if (offset >= entry.size) return refuse(416, "Out of range");
  const length = Math.min(PART, entry.size - offset);
  const objectKey = key(entry, index);

  if (request.method === "GET") {
    if (entry.received !== entry.size) return refuse(409, "Transfer incomplete");
    const object = await bucket.get(objectKey);
    if (!object || object.size !== length) return refuse(404, "Part unavailable");
    return new Response(object.body, {
      headers: {
        "Content-Type": "application/octet-stream",
        "Cache-Control": "private, no-store",
        "Content-Length": String(object.size),
        "X-Content-SHA256": object.customMetadata?.digest ?? "",
      },
    });
  }

  if (request.method !== "PUT") return refuse(405, "GET or PUT required");
  const digest = request.headers.get("X-Content-SHA256");
  if (bodyBytes.byteLength !== length || !digest || !HASH.test(digest)) {
    return refuse(400, "Expected exact length and SHA-256");
  }
  const actualDigest = await sha256Hex(bodyBytes);
  if (actualDigest !== digest) {
    return refuse(400, "Part SHA-256 mismatch");
  }
  if (offset > entry.received) return refuse(409, "Out of order");

  // Write authenticated bytes to R2 with conditional create; if a prior response was
  // lost after R2 committed but before D1 advanced, verify existing digest and repair offset.
  const written = await bucket.put(objectKey, bodyBytes, {
    sha256: digest,
    customMetadata: { digest },
    onlyIf: { etagDoesNotMatch: "*" },
  });
  const existing = written ?? (await bucket.head(objectKey));
  if (existing?.customMetadata?.digest !== digest || existing.size !== length) {
    return refuse(409, "Conflicting bytes");
  }
  await db
    .prepare(
      "UPDATE vault_objects SET received=?1 WHERE id=?2 AND owner_user_id=?3 AND received=?4",
    )
    .bind(offset + length, id, ownerUserId, offset)
    .run();
  const updated = await db
    .prepare("SELECT received FROM vault_objects WHERE id=?1 AND owner_user_id=?2")
    .bind(id, ownerUserId)
    .first<{ received: number }>();
  return Response.json({ next: updated?.received });
}
