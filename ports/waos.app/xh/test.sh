#!/usr/bin/env bash
set -euo pipefail

WAOS_BIN="$1"
PKGS_DIR="$2"

# 1. Verify version banner
VER="$("$WAOS_BIN" run --packages "$PKGS_DIR" xh -- --version < /dev/null)"
printf '%s\n' "$VER" | grep -q "xh 0.26.3"

# 2. Spin up a local ephemeral HTTP echo/download server so tests stay deterministic and offline
TMP_DIR="$(mktemp -d)"
PORT_FILE="$TMP_DIR/port"
python3 - "$PORT_FILE" <<'PY' >/dev/null 2>&1 &
import http.server, json, sys

port_file = sys.argv[1]

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args): pass
    def do_GET(self):
        payload = json.dumps({"os": "WaOS4", "path": self.path}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)
    def do_POST(self):
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length).decode()
        payload = json.dumps({"method": "POST", "received": json.loads(body)}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

srv = http.server.HTTPServer(("127.0.0.1", 0), Handler)
with open(port_file, "w") as f:
    f.write(str(srv.server_address[1]))
srv.serve_forever()
PY
SRV_PID=$!
trap 'kill "$SRV_PID" 2>/dev/null || true; rm -rf "$TMP_DIR"' EXIT

for _ in $(seq 1 40); do
  [ -s "$PORT_FILE" ] && break
  sleep 0.05
done
PORT="$(cat "$PORT_FILE")"

# 3. Verify HTTP GET JSON parsing & formatting
GET_OUT="$("$WAOS_BIN" run --packages "$PKGS_DIR" xh -- --ignore-stdin --print=b GET "http://127.0.0.1:$PORT/hello" < /dev/null)"
printf '%s\n' "$GET_OUT" | grep -q '"WaOS4"'

# 4. Verify HTTP POST JSON body
POST_OUT="$("$WAOS_BIN" run --packages "$PKGS_DIR" xh -- --ignore-stdin --print=b POST "http://127.0.0.1:$PORT/echo" greeting=waos < /dev/null)"
printf '%s\n' "$POST_OUT" | grep -q '"greeting": "waos"'

# 5. Verify streaming --download to --rw mounted directory
"$WAOS_BIN" run --packages "$PKGS_DIR" --rw "/work=$TMP_DIR" xh -- \
  --ignore-stdin --download --output /work/out.json "http://127.0.0.1:$PORT/hello" < /dev/null >/dev/null
grep -q '"WaOS4"' "$TMP_DIR/out.json"
