#!/usr/bin/env python3
"""Zero-dependency MCP stdio server wrapping DeepSeek raw Search & Fetch APIs."""

import json
import os
import sys
import urllib.error
import urllib.request

PROTOCOL_VERSION = "2024-11-05"
MAX_FETCH_CHARS = 32000

TOOLS = [
    {
        "name": "web",
        "description": "Search the web and return ranked results with titles, URLs, snippets, summaries, and optional full content.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Search query (1-128 chars). Supports site:, -site:, and quoted phrases.",
                },
                "count": {
                    "type": "integer",
                    "description": "Number of results to return (1-50).",
                },
                "ori_question": {
                    "type": "string",
                    "description": "Optional original question (1-128 chars) to improve search ranking.",
                },
                "need_content": {
                    "type": "boolean",
                    "description": "Whether to include full page body in results (default false).",
                },
            },
            "required": ["query"],
        },
    },
    {
        "name": "fetch",
        "description": "Fetch a single webpage by URL and return its content as clean Markdown.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "url": {
                    "type": "string",
                    "description": "Full HTTP/HTTPS URL to fetch.",
                }
            },
            "required": ["url"],
        },
    },
]


def post_json(path: str, payload: dict) -> dict:
    api_key = os.environ.get("SEARCH_API_KEY", "").strip()
    if not api_key:
        raise RuntimeError(
            "Search API key is not configured. Open Plugin Manager -> Search -> Plugin Configuration to set `api_key`."
        )
    base_url = os.environ.get("SEARCH_BASE_URL", "https://api.deepseek.com").strip().rstrip("/")
    url = f"{base_url}{path}"
    data = json.dumps(payload).encode("utf-8")
    req = urllib.request.Request(
        url,
        data=data,
        method="POST",
        headers={
            "Authorization": f"Bearer {api_key}",
            "Content-Type": "application/json",
            "Accept": "application/json",
        },
    )
    try:
        with urllib.request.urlopen(req, timeout=25) as resp:
            raw = resp.read().decode("utf-8", errors="replace")
            return json.loads(raw)
    except urllib.error.HTTPError as e:
        detail = e.read().decode("utf-8", errors="replace")[:500]
        raise RuntimeError(f"HTTP {e.code} from {url}: {detail}") from e
    except urllib.error.URLError as e:
        raise RuntimeError(f"Network error calling {url}: {e.reason}") from e


def handle_tool_call(name: str, args: dict) -> dict:
    if name == "web":
        query = str(args.get("query", "")).strip()
        if not query:
            raise ValueError("`query` must be a non-empty string")
        default_count = int(os.environ.get("SEARCH_DEFAULT_COUNT", "5") or "5")
        count = int(args.get("count", default_count))
        count = max(1, min(50, count))
        body = {
            "query": query[:128],
            "count": count,
            "need_content": bool(args.get("need_content", False)),
        }
        ori = args.get("ori_question")
        if isinstance(ori, str) and ori.strip():
            body["ori_question"] = ori.strip()[:128]
        return post_json("/v1/tools/search", body)

    if name == "fetch":
        url = str(args.get("url", "")).strip()
        if not url.startswith(("http://", "https://")):
            raise ValueError("`url` must start with http:// or https://")
        res = post_json("/v1/tools/fetch", {"url": url})
        if isinstance(res, dict) and isinstance(res.get("content"), str) and len(res["content"]) > MAX_FETCH_CHARS:
            res["content"] = res["content"][:MAX_FETCH_CHARS] + "\n...[truncated]"
        return res

    raise ValueError(f"unknown tool: {name}")


def send(msg: dict) -> None:
    sys.stdout.write(json.dumps(msg, ensure_ascii=False) + "\n")
    sys.stdout.flush()


def main() -> None:
    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except json.JSONDecodeError:
            continue

        req_id = req.get("id")
        method = req.get("method", "")
        params = req.get("params") or {}

        if req_id is None:
            # JSON-RPC notification (e.g. notifications/initialized)
            continue

        try:
            if method == "initialize":
                result = {
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "search", "version": "0.1.0"},
                }
            elif method == "tools/list":
                result = {"tools": TOOLS}
            elif method == "tools/call":
                tool_name = params.get("name", "")
                tool_args = params.get("arguments") or {}
                out = handle_tool_call(tool_name, tool_args)
                result = {
                    "content": [
                        {
                            "type": "text",
                            "text": json.dumps(out, ensure_ascii=False),
                        }
                    ]
                }
            else:
                send({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "error": {"code": -32601, "message": f"method not found: {method}"},
                })
                continue

            send({"jsonrpc": "2.0", "id": req_id, "result": result})
        except Exception as exc:
            send({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "isError": True,
                    "content": [{"type": "text", "text": str(exc)}],
                },
            })


if __name__ == "__main__":
    main()
