#!/bin/sh
CONF="/etc/config/qpkg.conf"
QPKG_NAME="miniserve-qnap"
if [ -n "${QPKG_ROOT_OVERRIDE:-}" ]; then
    QPKG_ROOT="$QPKG_ROOT_OVERRIDE"
else
    QPKG_ROOT="$(/sbin/getcfg "$QPKG_NAME" Install_Path -f "$CONF")"
fi
DATA_DIR="$QPKG_ROOT/var"
PID_FILE="$DATA_DIR/manager.pid"
LOG_FILE="$DATA_DIR/manager.log"
MANAGER="$QPKG_ROOT/bin/miniserve-qnap-manager"
MINISERVE="$QPKG_ROOT/bin/miniserve"
CONFIG_FILE="$DATA_DIR/config.json"
MANAGER_LISTEN="${MINISERVE_MANAGER_LISTEN_OVERRIDE:-127.0.0.1:8090}"
HEALTH_URL="${MINISERVE_HEALTH_URL_OVERRIDE:-http://127.0.0.1:8090/healthz}"
APP_PROXY_CONF="${APP_PROXY_CONF_OVERRIDE:-/etc/app_proxy.conf}"
PANEL_PROXY="${PANEL_PROXY_OVERRIDE:-/usr/local/apache/bin/apache_proxy}"
PANEL_PROXYS="/usr/local/apache/bin/apache_proxys"
PANEL_CONF="/etc/apache-sys-proxy.conf"
PANEL_CONF_SSL="/etc/apache-sys-proxy-ssl.conf"
PROXY_BEGIN="# >>> miniserve-qnap >>>"
PROXY_END="# <<< miniserve-qnap <<<"
export QNAP_QPKG="$QPKG_NAME"

read_manager_pid() {
    [ -f "$PID_FILE" ] || return 1
    MANAGER_PID="$(cat "$PID_FILE" 2>/dev/null)"
    case "$MANAGER_PID" in
      ''|*[!0-9]*) return 1 ;;
    esac
}

manager_identity_matches() {
    read_manager_pid || return 1
    [ -L "/proc/$MANAGER_PID/exe" ] || [ -e "/proc/$MANAGER_PID/exe" ] || return 1
    RUNNING_EXE="$(readlink "/proc/$MANAGER_PID/exe" 2>/dev/null)" || return 1
    case "$RUNNING_EXE" in
      *" (deleted)") return 1 ;;
    esac
    [ "$RUNNING_EXE" = "$MANAGER" ] && return 0
    MANAGER_REAL="$(readlink -f "$MANAGER" 2>/dev/null || printf '%s' "$MANAGER")"
    [ "$RUNNING_EXE" = "$MANAGER_REAL" ]
}

proc_exe_path() {
    _p="$1"
    _exe=""
    if [ -L "/proc/$_p/exe" ] || [ -e "/proc/$_p/exe" ]; then
        _exe="$(readlink "/proc/$_p/exe" 2>/dev/null || true)"
        _exe="${_exe% (deleted)}"
    fi
    if [ -z "$_exe" ] && [ -r "/proc/$_p/cmdline" ]; then
        _exe="$(tr '\000' '\n' <"/proc/$_p/cmdline" 2>/dev/null | sed -n '1p')"
    fi
    printf '%s' "$_exe"
}

is_package_manager_exe() {
    _exe="$1"
    [ -n "$_exe" ] || return 1
    MANAGER_REAL="$(readlink -f "$MANAGER" 2>/dev/null || printf '%s' "$MANAGER")"
    [ "$_exe" = "$MANAGER" ] && return 0
    [ "$_exe" = "$MANAGER_REAL" ] && return 0
    if [ -z "${QPKG_ROOT_OVERRIDE:-}" ]; then
        case "$_exe" in
          */bin/miniserve-qnap-manager) return 0 ;;
        esac
    fi
    return 1
}

is_package_miniserve_exe() {
    _exe="$1"
    [ -n "$_exe" ] || return 1
    MINISERVE_REAL="$(readlink -f "$MINISERVE" 2>/dev/null || printf '%s' "$MINISERVE")"
    [ "$_exe" = "$MINISERVE" ] && return 0
    [ "$_exe" = "$MINISERVE_REAL" ] && return 0
    if [ -z "${QPKG_ROOT_OVERRIDE:-}" ]; then
        case "$_exe" in
          */miniserve-qnap/bin/miniserve) return 0 ;;
        esac
    fi
    return 1
}

collect_matching_pids() {
    _kind="$1"
    _found=""
    for _proc_dir in /proc/[0-9]*; do
        [ -d "$_proc_dir" ] || continue
        _p="${_proc_dir#/proc/}"
        [ "$_p" = "$$" ] && continue
        _exe="$(proc_exe_path "$_p")"
        case "$_kind" in
          manager) is_package_manager_exe "$_exe" || continue ;;
          miniserve) is_package_miniserve_exe "$_exe" || continue ;;
          *) continue ;;
        esac
        _found="${_found:+$_found }$_p"
    done
    printf '%s' "$_found"
}

terminate_pid_list() {
    _pids="$1"
    _wait_secs="$2"
    [ -n "$_pids" ] || return 0
    for _p in $_pids; do
        kill "$_p" 2>/dev/null || true
    done
    _count=0
    while [ "$_count" -lt "$_wait_secs" ]; do
        _alive=""
        for _p in $_pids; do
            if kill -0 "$_p" 2>/dev/null; then
                _alive="${_alive:+$_alive }$_p"
            fi
        done
        [ -n "$_alive" ] || return 0
        sleep 1
        _count=$((_count + 1))
    done
    for _p in $_pids; do
        if kill -0 "$_p" 2>/dev/null; then
            kill -9 "$_p" 2>/dev/null || true
        fi
    done
}

terminate_package_processes() {
    _mgr_pids="$(collect_matching_pids manager)"
    if [ -n "$_mgr_pids" ]; then
        terminate_pid_list "$_mgr_pids" 10
    fi
    _svc_pids="$(collect_matching_pids miniserve)"
    if [ -n "$_svc_pids" ]; then
        terminate_pid_list "$_svc_pids" 3
    fi
}

is_running() {
    manager_identity_matches && kill -0 "$MANAGER_PID" 2>/dev/null
}

health_ready() {
    case "$HEALTH_URL" in
      *\?*) _probe_url="${HEALTH_URL}&echo_pid=1" ;;
      *) _probe_url="${HEALTH_URL}?echo_pid=1" ;;
    esac
    _expected="ok:${MANAGER_PID}"
    if command -v wget >/dev/null 2>&1; then
        [ "$(wget -q -T 2 -O - "$_probe_url" 2>/dev/null)" = "$_expected" ]
    elif command -v curl >/dev/null 2>&1; then
        [ "$(curl -fsS --max-time 2 "$_probe_url" 2>/dev/null)" = "$_expected" ]
    else
        return 1
    fi
}

can_manage_qts_proxy() {
    if [ -n "${APP_PROXY_CONF_OVERRIDE:-}" ] && [ -n "${PANEL_PROXY_OVERRIDE:-}" ]; then
        [ -x "$PANEL_PROXY" ]
        return $?
    fi
    [ -z "${QPKG_ROOT_OVERRIDE:-}" ] || return 1
    [ "$(id -u 2>/dev/null)" = "0" ] || return 1
    [ -x "$PANEL_PROXY" ]
}

reload_qts_proxy() {
    [ -x "$PANEL_PROXY" ] && "$PANEL_PROXY" -k graceful -f "$PANEL_CONF" >/dev/null 2>&1 || true
    if [ -z "${APP_PROXY_CONF_OVERRIDE:-}" ]; then
        [ -x "$PANEL_PROXYS" ] && "$PANEL_PROXYS" -k graceful -f "$PANEL_CONF_SSL" >/dev/null 2>&1 || true
    fi
}

strip_qts_proxy_block() {
    [ -f "$APP_PROXY_CONF" ] || return 0
    _tmp="$APP_PROXY_CONF.miniserve.tmp"
    if awk '
        /^# >>> miniserve-qnap >>>/ { skip = 1; next }
        /^# <<< miniserve-qnap <<</ { skip = 0; next }
        skip { next }
        /^[ \t]*ProxyPass(Reverse)?[ \t]+/ {
            path = $2
            gsub(/"/, "", path)
            if (path == "/miniserve" || path == "/miniserve/" || path == "/miniserve-qnap" || path == "/miniserve-qnap/") {
                next
            }
        }
        { print }
    ' "$APP_PROXY_CONF" >"$_tmp" 2>/dev/null; then
        cat "$_tmp" >"$APP_PROXY_CONF"
        rm -f "$_tmp"
    else
        rm -f "$_tmp"
    fi
}

write_qts_proxy_rewrite() {
    _port="$1"
    cat >>"$APP_PROXY_CONF" <<EOF
$PROXY_BEGIN
RewriteEngine On
RewriteRule ^/miniserve\$ /miniserve/ [R=302,L]
ProxyPass /miniserve/ http://127.0.0.1:${_port}/ retry=0
ProxyPassReverse /miniserve/ http://127.0.0.1:${_port}/
$PROXY_END
EOF
}

write_qts_proxy_basic() {
    _port="$1"
    cat >>"$APP_PROXY_CONF" <<EOF
$PROXY_BEGIN
ProxyPass /miniserve/ http://127.0.0.1:${_port}/ retry=0
ProxyPassReverse /miniserve/ http://127.0.0.1:${_port}/
ProxyPass /miniserve http://127.0.0.1:${_port}/miniserve retry=0
ProxyPassReverse /miniserve http://127.0.0.1:${_port}/miniserve
$PROXY_END
EOF
}

install_qts_proxy() {
    can_manage_qts_proxy || return 0
    _port="${MANAGER_LISTEN##*:}"
    case "$_port" in
      ''|*[!0-9]*) _port="8090" ;;
    esac
    [ -f "$APP_PROXY_CONF" ] || { : >"$APP_PROXY_CONF" && chmod 0644 "$APP_PROXY_CONF"; }
    _bak="$APP_PROXY_CONF.miniservebak"
    cp -p "$APP_PROXY_CONF" "$_bak" 2>/dev/null || return 0
    strip_qts_proxy_block
    write_qts_proxy_rewrite "$_port"
    if "$PANEL_PROXY" -t -f "$PANEL_CONF" >/dev/null 2>&1; then
        rm -f "$_bak"
        reload_qts_proxy
        return 0
    fi
    cp -p "$_bak" "$APP_PROXY_CONF" 2>/dev/null || true
    strip_qts_proxy_block
    write_qts_proxy_basic "$_port"
    if "$PANEL_PROXY" -t -f "$PANEL_CONF" >/dev/null 2>&1; then
        rm -f "$_bak"
        reload_qts_proxy
        return 0
    fi
    mv -f "$_bak" "$APP_PROXY_CONF" 2>/dev/null || true
    return 0
}

schedule_qts_proxy_refresh() {
    [ -z "${QPKG_ROOT_OVERRIDE:-}" ] || return 0
    [ -z "${APP_PROXY_CONF_OVERRIDE:-}" ] || return 0
    [ "$(id -u 2>/dev/null)" = "0" ] || return 0
    [ -x "$PANEL_PROXY" ] || return 0
    (
        sleep 7
        install_qts_proxy
    ) </dev/null >/dev/null 2>&1 &
}

remove_qts_proxy() {
    can_manage_qts_proxy || return 0
    [ -f "$APP_PROXY_CONF" ] || return 0
    strip_qts_proxy_block
    reload_qts_proxy
}

resolve_qts_auth_urls() {
    if [ -n "${MINISERVE_QTS_AUTH_URL_OVERRIDE:-}" ]; then
        printf '%s' "$MINISERVE_QTS_AUTH_URL_OVERRIDE"
        return 0
    fi
    QTS_WEB_PORT="8080"
    if [ -x /sbin/getcfg ] && [ -f /etc/config/uLinux.conf ]; then
        _cfg_port="$(/sbin/getcfg System 'Web Access Port' -d 8080 -f /etc/config/uLinux.conf 2>/dev/null)"
        case "$_cfg_port" in
          ''|*[!0-9]*) ;;
          *) QTS_WEB_PORT="$_cfg_port" ;;
        esac
    fi
    printf 'http://127.0.0.1:58080/cgi-bin/authLogin.cgi,http://127.0.0.1:%s/cgi-bin/authLogin.cgi' "$QTS_WEB_PORT"
}

start_service() {
    if is_running; then
        install_qts_proxy
        echo "$QPKG_NAME is already running."
        return 0
    fi
    terminate_package_processes
    rm -f "$PID_FILE"
    mkdir -p "$DATA_DIR"
    chmod 700 "$DATA_DIR"
    if [ "$(id -u 2>/dev/null)" = "0" ]; then
        chown -R 0:0 "$QPKG_ROOT" 2>/dev/null || true
    fi
    rm -f "$DATA_DIR/admin-auth.txt"
    find "$DATA_DIR" -type d -exec chmod 700 {} \; 2>/dev/null || true
    find "$DATA_DIR" -type f -exec chmod 600 {} \; 2>/dev/null || true
    if [ ! -x "$MANAGER" ] || [ ! -x "$MINISERVE" ]; then
        echo "Required executable is missing."
        return 1
    fi
    QTS_AUTH_URLS="$(resolve_qts_auth_urls)"
    umask 077
    # QTS does not guarantee a standalone nohup command. App Center invokes
    # this as a non-interactive service script, so background the manager with
    # stdin detached and keep its output in the private application log.
    "$MANAGER" \
        --config "$CONFIG_FILE" \
        --miniserve "$MINISERVE" \
        --listen "$MANAGER_LISTEN" \
        --qts-auth-url "$QTS_AUTH_URLS" \
        </dev/null >>"$LOG_FILE" 2>&1 &
    MANAGER_PID=$!
    echo "$MANAGER_PID" > "$PID_FILE"
    chmod 600 "$PID_FILE" "$LOG_FILE" 2>/dev/null || true
    COUNT=0
    while [ "$COUNT" -lt 15 ]; do
        if ! kill -0 "$MANAGER_PID" 2>/dev/null; then
            break
        fi
        if manager_identity_matches && health_ready; then
            install_qts_proxy
            schedule_qts_proxy_refresh
            echo "$QPKG_NAME started with PID $MANAGER_PID."
            return 0
        fi
        sleep 1
        COUNT=$((COUNT + 1))
    done
    if manager_identity_matches; then
        kill "$MANAGER_PID" 2>/dev/null || true
    fi
    rm -f "$PID_FILE"
    echo "$QPKG_NAME failed readiness check; see $LOG_FILE."
    if [ -f "$LOG_FILE" ]; then
        echo "Recent log entries:"
        tail -n 10 "$LOG_FILE" | grep -E "ERROR|error|failed|Failed|cannot|Cannot" | tail -n 3
    fi
    return 1
}

stop_service() {
    remove_qts_proxy
    _had_process=0
    if is_running || [ -n "$(collect_matching_pids manager)" ] || [ -n "$(collect_matching_pids miniserve)" ]; then
        _had_process=1
    fi
    terminate_package_processes
    rm -f "$PID_FILE"
    if [ "$_had_process" = "1" ]; then
        echo "$QPKG_NAME stopped."
    else
        echo "$QPKG_NAME is not running."
    fi
}

case "$1" in
  start)
    if [ -n "${MINISERVE_ENABLE_OVERRIDE:-}" ]; then
        ENABLED="$MINISERVE_ENABLE_OVERRIDE"
    else
        ENABLED="$(/sbin/getcfg "$QPKG_NAME" Enable -u -d FALSE -f "$CONF")"
    fi
    if [ "$ENABLED" != "TRUE" ]; then
        echo "$QPKG_NAME is disabled."
        exit 1
    fi
    start_service
    exit $?
    ;;

  stop)
    stop_service
    exit $?
    ;;

  restart)
    "$0" stop || exit $?
    "$0" start
    exit $?
    ;;
  remove)
    stop_service
    exit $?
    ;;

  *)
    echo "Usage: $0 {start|stop|restart|remove}"
    exit 1
esac
