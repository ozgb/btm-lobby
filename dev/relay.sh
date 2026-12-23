#!/bin/sh
# A local Nostr relay (strfry) on ws://127.0.0.1:7777 for development and tests.
# Usage: dev/relay.sh start | stop
set -eu
name=btm-lobby-strfry
image=ghcr.io/hoytech/strfry@sha256:4773acf70ba58196ba9f5b3dcf73de59aaa500e1ce6460c97ed7d788683a72e4
case "${1:-start}" in
start)
    conf=$(mktemp)
    # the image's own config binds 127.0.0.1 inside the container, which a published port cannot reach
    docker run --rm --entrypoint cat "$image" /app/strfry.conf | sed -f "$(dirname "$0")/strfry.conf.sed" > "$conf"
    chmod 644 "$conf"
    docker run -d --rm --name "$name" -p 127.0.0.1:7777:7777 -v "$conf:/app/strfry.conf:ro,Z" "$image"
    ;;
stop)
    docker stop "$name"
    ;;
*)
    echo "usage: $0 start | stop" >&2
    exit 2
    ;;
esac
