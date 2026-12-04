import { handleAcquireLease, handleSync } from "./ledger.js";
import type { LeaseRequest, SyncRequest } from "./types.js";

export interface Env {
  DB?: D1Database;
  BACKUP_BUCKET?: R2Bucket;
  SYNC_TOKEN?: string;
}

function checkAuth(request: Request, env: Env): Response | null {
  if (!env.SYNC_TOKEN) return null;
  const auth = request.headers.get("Authorization") ?? "";
  if (auth !== `Bearer ${env.SYNC_TOKEN}`) {
    return Response.json({ error: "unauthorized" }, { status: 401 });
  }
  return null;
}

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const url = new URL(request.url);

    if (request.method === "GET" && url.pathname === "/health") {
      return Response.json({
        status: "ok",
        service: "animus-cloud",
      });
    }

    const authErr = checkAuth(request, env);
    if (authErr) return authErr;

    if (!env.DB) {
      return Response.json(
        { error: "D1 database binding `DB` is not configured" },
        { status: 503 },
      );
    }

    if (request.method === "POST" && url.pathname === "/api/v1/sync") {
      const body = (await request.json()) as SyncRequest;
      const res = await handleSync(env.DB, body);
      return Response.json(res);
    }

    if (request.method === "POST" && url.pathname === "/api/v1/leases/acquire") {
      const body = (await request.json()) as LeaseRequest;
      const res = await handleAcquireLease(env.DB, body);
      return Response.json(res);
    }

    return Response.json({ error: "not_found" }, { status: 404 });
  },
} satisfies ExportedHandler<Env>;
