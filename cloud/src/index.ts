export interface Env {
  DB?: D1Database;
  BACKUP_BUCKET?: R2Bucket;
}

export default {
  async fetch(request: Request, _env: Env): Promise<Response> {
    const url = new URL(request.url);

    if (request.method === "GET" && url.pathname === "/health") {
      return Response.json({
        status: "ok",
        service: "animus-cloud",
      });
    }

    return Response.json(
      { error: "not_found" },
      { status: 404 },
    );
  },
} satisfies ExportedHandler<Env>;
