#!/bin/sh
set -e

# Start nginx (frontend + reverse proxy) and the backend in the same container.
nginx -g 'daemon off;' &
NGINX_PID=$!
/usr/local/bin/gymedia-backend &
BACKEND_PID=$!

stop_children() {
    kill -TERM "$BACKEND_PID" "$NGINX_PID" 2>/dev/null || true
}
trap stop_children TERM INT

# If either process exits, stop the other one so the container exits and can be restarted.
while kill -0 "$BACKEND_PID" 2>/dev/null && kill -0 "$NGINX_PID" 2>/dev/null; do
    sleep 1
done

stop_children
wait "$BACKEND_PID" 2>/dev/null || true
wait "$NGINX_PID" 2>/dev/null || true
