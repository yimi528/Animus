/**
 * Bridges `AnimusClient`'s `fetchImpl` through Electron main-process IPC so
 * `file://` renderer pages bypass CORS restrictions while keeping the local
 * node Bearer token isolated in the main process.
 */
export function createElectronApiFetch(baseUrl: string): typeof fetch | undefined {
  const bridge = window.animusDesktop;
  if (
    !bridge?.apiRequest ||
    !bridge.apiStreamOpen ||
    !bridge.apiStreamAbort ||
    !bridge.onApiStreamEvent
  ) {
    return undefined;
  }

  const normalizedBase = baseUrl.replace(/\/+$/, "");

  const toRecordHeaders = (headers?: HeadersInit): Record<string, string> => {
    const out: Record<string, string> = {};
    if (!headers) return out;
    if (headers instanceof Headers) {
      headers.forEach((v, k) => {
        out[k] = v;
      });
    } else if (Array.isArray(headers)) {
      for (const [k, v] of headers) {
        out[k] = v;
      }
    } else {
      for (const [k, v] of Object.entries(headers)) {
        if (v !== undefined) out[k] = String(v);
      }
    }
    return out;
  };

  return (async (input: RequestInfo | URL, init?: RequestInit): Promise<Response> => {
    const rawUrl = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
    const apiPath = rawUrl.startsWith(normalizedBase)
      ? rawUrl.slice(normalizedBase.length) || "/"
      : new URL(rawUrl).pathname + new URL(rawUrl).search;

    const method = init?.method || "GET";
    const headers = toRecordHeaders(init?.headers);
    const body = typeof init?.body === "string" ? init.body : undefined;
    const isSse = Object.entries(headers).some(
      ([k, v]) => k.toLowerCase() === "accept" && v.includes("text/event-stream"),
    );

    if (!isSse) {
      const res = await bridge.apiRequest!({ path: apiPath, method, headers, body });
      return new Response(res.bodyText, {
        status: res.status,
        statusText: res.statusText,
        headers: res.headers,
      });
    }

    const streamId = `ipc-sse-${Date.now()}-${Math.random().toString(36).slice(2, 10)}`;
    let unsubscribe: (() => void) | null = null;
    const pendingEvents: Array<{
      type: "chunk" | "end" | "error";
      chunk?: Uint8Array;
      message?: string;
    }> = [];
    let streamController: ReadableStreamDefaultController<Uint8Array> | null = null;

    const flushEvent = (evt: {
      type: "chunk" | "end" | "error";
      chunk?: Uint8Array;
      message?: string;
    }) => {
      if (!streamController) {
        pendingEvents.push(evt);
        return;
      }
      if (evt.type === "chunk" && evt.chunk) {
        streamController.enqueue(
          evt.chunk instanceof Uint8Array ? evt.chunk : new Uint8Array(evt.chunk),
        );
      } else if (evt.type === "end") {
        unsubscribe?.();
        unsubscribe = null;
        try {
          streamController.close();
        } catch {
          // already closed
        }
      } else if (evt.type === "error") {
        unsubscribe?.();
        unsubscribe = null;
        streamController.error(new Error(evt.message || "IPC SSE stream error"));
      }
    };

    unsubscribe = bridge.onApiStreamEvent!((evt) => {
      if (evt.streamId !== streamId) return;
      flushEvent(evt);
    });

    if (init?.signal) {
      if (init.signal.aborted) {
        unsubscribe();
        throw new DOMException("Aborted", "AbortError");
      }
      init.signal.addEventListener(
        "abort",
        () => {
          bridge.apiStreamAbort!(streamId);
          unsubscribe?.();
          unsubscribe = null;
          if (streamController) {
            try {
              streamController.close();
            } catch {
              // ignore
            }
          }
        },
        { once: true },
      );
    }

    let opened: { status: number; statusText: string; headers: Record<string, string> };
    try {
      opened = await bridge.apiStreamOpen!({ streamId, path: apiPath, method, headers, body });
    } catch (err) {
      unsubscribe?.();
      unsubscribe = null;
      throw err;
    }

    const readable = new ReadableStream<Uint8Array>({
      start(controller) {
        streamController = controller;
        while (pendingEvents.length > 0) {
          flushEvent(pendingEvents.shift()!);
        }
      },
      cancel() {
        bridge.apiStreamAbort!(streamId);
        unsubscribe?.();
        unsubscribe = null;
      },
    });

    return new Response(readable, {
      status: opened.status,
      statusText: opened.statusText,
      headers: opened.headers,
    });
  }) as typeof fetch;
}
