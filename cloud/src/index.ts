import { handleAcquireLease, handlePullExperienceStream, handleSync } from "./ledger.js";
import type { LeaseRequest, SyncRequest } from "./types.js";

export interface Env {
  DB?: D1Database;
  BACKUP_BUCKET?: R2Bucket;
  SYNC_TOKEN?: string;
}

function checkAuth(request: Request, env: Env): Response | null {
  if (!env.SYNC_TOKEN) {
    return Response.json(
      { error: "SYNC_TOKEN is not configured" },
      { status: 503 },
    );
  }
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

    // GET /api/v1/characters/<character_id>/experiences/<experience_id>/stream
    if (request.method === "GET") {
      const segs = url.pathname.split("/").filter(Boolean);
      if (
        segs.length === 7 &&
        segs[0] === "api" &&
        segs[1] === "v1" &&
        segs[2] === "characters" &&
        segs[4] === "experiences" &&
        segs[6] === "stream"
      ) {
        const rawCid = segs[3];
        const rawExpId = segs[5];
        if (rawCid && rawExpId) {
          const characterId = decodeURIComponent(rawCid);
          const experienceId = decodeURIComponent(rawExpId);
          const limitParam = Number(url.searchParams.get("limit") ?? "500");
          const limit = Number.isFinite(limitParam) ? limitParam : 500;
          const afterSeqParam = Number(url.searchParams.get("after_seq") ?? "0");
          const afterSeq = Number.isFinite(afterSeqParam) && afterSeqParam > 0 ? afterSeqParam : 0;
          const res = await handlePullExperienceStream(
            env.DB,
            characterId,
            experienceId,
            limit,
            afterSeq,
          );
          return Response.json(res);
        }
      }
    }

    return Response.json({ error: "not_found" }, { status: 404 });
  },
} satisfies ExportedHandler<Env>;
