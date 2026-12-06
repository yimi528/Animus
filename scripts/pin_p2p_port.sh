#!/usr/bin/env bash
set -euo pipefail

# Pin the local Animus node's Iroh P2P UDP port in config.json and print
# ready-to-paste pairing info (Endpoint ID + Direct IP:Port) for the Android app.

DATA_DIR="${ANIMUS_DATA_DIR:-$HOME/.local/share/animus}"
CONFIG_PATH="$DATA_DIR/config.json"
TOKEN_PATH="$DATA_DIR/api.token"
API_ADDR="${ANIMUS_ADDR:-127.0.0.1:8787}"
TARGET_PORT="${1:-54259}"

if [[ ! -f "$CONFIG_PATH" ]]; then
  echo "config.json not found at $CONFIG_PATH. Start Animus once first." >&2
  exit 1
fi

if ! [[ "$TARGET_PORT" =~ ^[0-9]+$ ]] || (( TARGET_PORT < 1024 || TARGET_PORT > 65535 )); then
  echo "Invalid UDP port: $TARGET_PORT (expected 1024-65535)" >&2
  exit 1
fi

python3 - "$CONFIG_PATH" "$TARGET_PORT" <<'PY'
import json, sys
path, port = sys.argv[1], int(sys.argv[2])
with open(path, "r", encoding="utf-8") as f:
    cfg = json.load(f)
cfg.setdefault("p2p", {})["udp_port"] = port
with open(path, "w", encoding="utf-8") as f:
    json.dump(cfg, f, indent=2)
print(f"Pinned p2p.udp_port = {port} in {path}")
PY

if [[ -f "$TOKEN_PATH" ]]; then
  TOKEN=$(tr -d '\r\n' < "$TOKEN_PATH")
  if RESP=$(curl --noproxy '*' -fsS -H "Authorization: Bearer $TOKEN" "http://$API_ADDR/api/v1/network/identity" 2>/dev/null); then
    python3 - "$RESP" "$TARGET_PORT" <<'PY'
import json, sys
data = json.loads(sys.argv[1])
target_port = sys.argv[2]
ep_id = data.get("endpoint_id", "")
addrs = (data.get("endpoint_addr") or {}).get("addrs") or []
ipv4s = []
for item in addrs:
    ip = item.get("Ip") if isinstance(item, dict) else None
    if not ip or ip.startswith("[") or ip.startswith("198.18."):
        continue
    ipv4s.append(ip)
print("")
print("=== Animus Mobile Pairing Info ===")
print(f"Host Endpoint ID : {ep_id}")
if ipv4s:
    print(f"Direct IP:Port   : {','.join(ipv4s)}")
    if not any(a.endswith(f":{target_port}") for a in ipv4s):
        print(f"(Note: restart Animus once for the newly pinned port :{target_port} to take effect.)")
PY
  else
    echo "Node is not currently reachable at http://$API_ADDR. Restart Animus to apply port $TARGET_PORT."
  fi
fi
