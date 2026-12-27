#!/usr/bin/env bash
set -euo pipefail

project_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [[ $# -eq 0 ]]; then
  manager="$project_dir/x86_64/bin/miniserve-qnap-manager"
  miniserve="$project_dir/x86_64/bin/miniserve"
elif [[ $# -eq 2 ]]; then
  manager="$(readlink -f "$1")"
  miniserve="$(readlink -f "$2")"
else
  echo "Usage: $0 [MANAGER MINISERVE]" >&2
  exit 2
fi

[[ -x "$manager" ]] || { echo "Manager executable not found: $manager" >&2; exit 1; }
[[ -x "$miniserve" ]] || { echo "Miniserve executable not found: $miniserve" >&2; exit 1; }

work_dir="$(mktemp -d /tmp/miniserve-qnap-smoke.XXXXXX)"
manager_port="$((19000 + $$ % 400))"
service_port="$((20000 + $$ % 400))"
qts_auth_port="$((21000 + $$ % 400))"
qts_auth_pid=""

cleanup() {
  status=$?
  if [[ "$status" -ne 0 ]]; then
    for log in "$work_dir/var/manager.log" "$work_dir/qts-auth.log" "$work_dir/rejected.log"; do
      if [[ -f "$log" ]]; then
        echo "Smoke-test log: $log" >&2
        tail -n 60 "$log" >&2 || true
      fi
    done
  fi
  QPKG_ROOT_OVERRIDE="$work_dir" "$work_dir/miniserve-qnap.sh" stop >/dev/null 2>&1 || true
  if [[ -n "$qts_auth_pid" ]] && kill -0 "$qts_auth_pid" 2>/dev/null; then
    kill "$qts_auth_pid" 2>/dev/null || true
    wait "$qts_auth_pid" 2>/dev/null || true
  fi
  find "$work_dir" -depth -delete 2>/dev/null || true
  return "$status"
}
trap cleanup EXIT

# Local mock QTS authLogin.cgi server for admin, non-admin, and invalid NAS_SID cookies.
python3 - "$qts_auth_port" >"$work_dir/qts-auth.log" 2>&1 <<'PY' &
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer
from urllib.parse import parse_qs, urlparse

class Handler(BaseHTTPRequestHandler):
    def do_GET(self):
        parsed = urlparse(self.path)
        if parsed.path != "/cgi-bin/authLogin.cgi":
            self.send_response(404)
            self.end_headers()
            return
        sid = parse_qs(parsed.query).get("sid", [""])[0]
        if sid == "admin-sid-valid":
            body = "<QDocRoot><authPassed><![CDATA[1]]></authPassed><username><![CDATA[admin]]></username><isAdmin><![CDATA[1]]></isAdmin></QDocRoot>"
        elif sid == "guest-sid-valid":
            body = "<QDocRoot><authPassed><![CDATA[1]]></authPassed><username><![CDATA[guest]]></username><isAdmin><![CDATA[0]]></isAdmin></QDocRoot>"
        else:
            body = "<QDocRoot><authPassed><![CDATA[0]]></authPassed></QDocRoot>"
        raw = body.encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "application/xml")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def log_message(self, format, *args):
        pass

HTTPServer(("127.0.0.1", int(sys.argv[1])), Handler).serve_forever()
PY
qts_auth_pid=$!
curl -fsS --retry 10 --retry-connrefused -o /dev/null "http://127.0.0.1:$qts_auth_port/cgi-bin/authLogin.cgi?sid=admin-sid-valid"

mkdir -p "$work_dir/bin" "$work_dir/var" "$work_dir/share/sub" "$work_dir/symlink-target"
ln -s "$work_dir/symlink-target" "$work_dir/share/linked-dir"
printf 'hello smoke\n' >"$work_dir/share/hello.txt"
printf 'legacy-admin:secret\n' >"$work_dir/var/admin-auth.txt"
cp "$manager" "$work_dir/bin/miniserve-qnap-manager"
cp "$miniserve" "$work_dir/bin/miniserve"
cp "$project_dir/shared/miniserve-qnap.sh" "$work_dir/miniserve-qnap.sh"
chmod 0755 "$work_dir/bin/miniserve-qnap-manager" "$work_dir/bin/miniserve" "$work_dir/miniserve-qnap.sh"

cat >"$work_dir/var/config.json" <<EOF
{
  "share_dir": "$work_dir/share",
  "listen_address": "127.0.0.1",
  "port": $service_port,
  "title": "QPKG smoke test",
  "route_prefix": "",
  "upload": false,
  "mkdir": false,
  "hidden": false,
  "follow_symlinks": false,
  "username": "",
  "password": "",
  "color_scheme": "squirrel",
  "sorting_method": "name",
  "sorting_order": "asc",
  "index_file": "",
  "pretty_urls": false
}
EOF
chmod 0600 "$work_dir/var/config.json"

# Non-local listening must fail before any configuration or child process starts.
for address in "0.0.0.0:$manager_port" "192.168.1.10:$manager_port" "[::]:$manager_port"; do
  if "$manager" --config "$work_dir/rejected.json" --miniserve "$miniserve" --listen "$address" >"$work_dir/rejected.log" 2>&1; then
    echo "Manager accepted external address: $address" >&2
    exit 1
  fi
  grep -Fq 'management server must listen on 127.0.0.1' "$work_dir/rejected.log"
  [[ ! -e "$work_dir/rejected.json" ]]
done

export QPKG_ROOT_OVERRIDE="$work_dir"
export MINISERVE_ENABLE_OVERRIDE="TRUE"
export MINISERVE_MANAGER_LISTEN_OVERRIDE="127.0.0.1:$manager_port"
export MINISERVE_HEALTH_URL_OVERRIDE="http://127.0.0.1:$manager_port/healthz"
export MINISERVE_QTS_AUTH_URL_OVERRIDE="http://127.0.0.1:$qts_auth_port/cgi-bin/authLogin.cgi"

"$work_dir/miniserve-qnap.sh" start
[[ ! -e "$work_dir/var/admin-auth.txt" ]]
[[ "$(stat -c '%a' "$work_dir/var")" == "700" ]]
[[ "$(stat -c '%a' "$work_dir/var/config.json")" == "600" ]]

# Health checks stay open on loopback; protected routes reject missing/invalid/non-admin NAS_SID.
curl -fsS "http://127.0.0.1:$manager_port/healthz" | grep -Fxq ok
curl -fsS "http://127.0.0.1:$manager_port/miniserve/healthz" | grep -Fxq ok

unauth_headers="$work_dir/unauth-headers.txt"
unauth_code="$(curl -sS -D "$unauth_headers" -H 'Accept: text/html' -o "$work_dir/unauth.html" -w '%{http_code}' "http://127.0.0.1:$manager_port/")"
[[ "$unauth_code" == "401" ]]
if grep -iq '^www-authenticate:' "$unauth_headers"; then
  echo "Unexpected WWW-Authenticate header in pure QTS login mode" >&2
  exit 1
fi
grep -Fq '请先登录 QNAP QTS 管理员后台' "$work_dir/unauth.html"

invalid_code="$(curl -sS -o /dev/null -w '%{http_code}' -H 'Cookie: NAS_SID=invalid-sid' "http://127.0.0.1:$manager_port/miniserve/api/status")"
[[ "$invalid_code" == "401" ]]
guest_code="$(curl -sS -o /dev/null -w '%{http_code}' -H 'Cookie: NAS_SID=guest-sid-valid' "http://127.0.0.1:$manager_port/miniserve/api/status")"
[[ "$guest_code" == "403" ]]

admin_cookie='Cookie: NAS_SID=admin-sid-valid'
csrf_header='X-Miniserve-QNAP: 1'

# Both proxy forwarding styles work for authenticated admins; double leading slashes normalize.
for prefix in "" "/miniserve"; do
  page_body="$(curl -fsS -H "$admin_cookie" "http://127.0.0.1:$manager_port$prefix/")"
  grep -Fq 'Miniserve 控制台' <<<"$page_body"
  status_body="$(curl -fsS -H "$admin_cookie" "http://127.0.0.1:$manager_port$prefix/api/status")"
  grep -Fq '"running":true' <<<"$status_body"
  grep -Fq '"password_set":false' <<<"$status_body"
  grep -Fq '"miniserve_version":"0.35.0"' <<<"$status_body"
  removed_status="$(curl -sS -o /dev/null -w '%{http_code}' -X PUT -H "$admin_cookie" -H "$csrf_header" -H 'Content-Type: application/json' --data '{"new_password":"unused"}' "http://127.0.0.1:$manager_port$prefix/api/admin-password")"
  [[ "$removed_status" == "404" ]]
done
curl -fsS -H "$admin_cookie" "http://127.0.0.1:$manager_port/miniserve" | grep -Fq 'Miniserve 控制台'
curl -fsS --path-as-is -H "$admin_cookie" "http://127.0.0.1:$manager_port//miniserve/api/status" | grep -Fq '"running":true'

# Mutations without CSRF header must be rejected.
no_csrf_code="$(curl -sS -o /dev/null -w '%{http_code}' -X POST -H "$admin_cookie" "http://127.0.0.1:$manager_port/miniserve/api/restart")"
[[ "$no_csrf_code" == "403" ]]

# Directory browser returns regular subdirectories and directory symlinks.
dirs_body="$(curl -fsS -H "$admin_cookie" "http://127.0.0.1:$manager_port/miniserve/api/dirs?path=$work_dir/share")"
grep -Fq '"name":"sub"' <<<"$dirs_body"
grep -Fq '"name":"linked-dir"' <<<"$dirs_body"

# Update config with Basic Auth, upload (using var/upload-tmp), WebDAV, and workers.
cat >"$work_dir/update.json" <<EOF
{
  "share_dir": "$work_dir/share",
  "listen_address": "127.0.0.1",
  "port": $service_port,
  "title": "QPKG smoke test updated",
  "route_prefix": "",
  "upload": true,
  "mkdir": true,
  "rm_files": false,
  "on_duplicate_files": "rename",
  "pastebin": true,
  "hidden": false,
  "follow_symlinks": false,
  "show_symlink_info": false,
  "username": "smoke-user",
  "password": "miniserve-smoke-secret",
  "color_scheme": "squirrel",
  "color_scheme_dark": "ayu-dark",
  "sorting_method": "name",
  "sorting_order": "asc",
  "dirs_first": true,
  "directory_size": false,
  "size_display": "exact",
  "index_file": "",
  "spa": false,
  "pretty_urls": false,
  "disable_indexing": false,
  "qrcode": false,
  "readme": false,
  "enable_zip": true,
  "enable_tar_gz": true,
  "enable_tar": false,
  "enable_webdav": true,
  "compress_response": false,
  "show_wget_footer": false,
  "hide_version_footer": false,
  "hide_theme_selector": false,
  "workers": 2
}
EOF
updated_body="$(curl -fsS -X PUT -H "$admin_cookie" -H "$csrf_header" -H 'Content-Type: application/json' --data @"$work_dir/update.json" "http://127.0.0.1:$manager_port/miniserve/api/config")"
grep -Fq '"password_set":true' <<<"$updated_body"
grep -Fq '"running":true' <<<"$updated_body"
if grep -Fq 'miniserve-smoke-secret' <<<"$updated_body"; then
  echo "The status API exposed the stored miniserve password" >&2
  exit 1
fi
[[ -d "$work_dir/var/upload-tmp" ]]
[[ "$(stat -c '%a' "$work_dir/var/upload-tmp")" == "700" ]]

# Verify Basic Auth, upload, and read-only WebDAV PROPFIND.
file_unauthorized_status="$(curl -sS -o /dev/null -w '%{http_code}' "http://127.0.0.1:$service_port/")"
[[ "$file_unauthorized_status" == "401" ]]
curl -fsS -u smoke-user:miniserve-smoke-secret "http://127.0.0.1:$service_port/" >/dev/null
printf 'uploaded payload\n' >"$work_dir/upload-source.txt"
curl -fsS -u smoke-user:miniserve-smoke-secret -F "path=@$work_dir/upload-source.txt" "http://127.0.0.1:$service_port/upload?path=/" >/dev/null
grep -Fxq 'uploaded payload' "$work_dir/share/upload-source.txt"
webdav_status="$(curl -sS -u smoke-user:miniserve-smoke-secret -o /dev/null -w '%{http_code}' -X PROPFIND -H 'Depth: 1' "http://127.0.0.1:$service_port/")"
[[ "$webdav_status" == "207" ]]

# Verify rollback when switching to a conflicting port (manager port).
sed "s/\"port\": $service_port/\"port\": $manager_port/" "$work_dir/update.json" >"$work_dir/bad-port.json"
bad_code="$(curl -sS -o /dev/null -w '%{http_code}' -X PUT -H "$admin_cookie" -H "$csrf_header" -H 'Content-Type: application/json' --data @"$work_dir/bad-port.json" "http://127.0.0.1:$manager_port/miniserve/api/config")"
[[ "$bad_code" == "400" ]]
grep -Fq "\"port\": $service_port" "$work_dir/var/config.json"

# Verify stop, start, restart API controls and lifecycle script restart/stop.
curl -fsS -X POST -H "$admin_cookie" -H "$csrf_header" "http://127.0.0.1:$manager_port/miniserve/api/stop" | grep -Fq '"running":false'
curl -fsS -X POST -H "$admin_cookie" -H "$csrf_header" "http://127.0.0.1:$manager_port/miniserve/api/start" | grep -Fq '"running":true'
curl -fsS -X POST -H "$admin_cookie" -H "$csrf_header" "http://127.0.0.1:$manager_port/miniserve/api/restart" | grep -Fq '"running":true'

"$work_dir/miniserve-qnap.sh" restart
curl -fsS "http://127.0.0.1:$manager_port/healthz" | grep -Fxq ok
"$work_dir/miniserve-qnap.sh" stop
echo "QTS auth, CSRF, dirs, upload-tmp, WebDAV, rollback, and lifecycle smoke test passed."
