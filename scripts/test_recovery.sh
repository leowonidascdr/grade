#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
exe=target/debug/examples/ipc_recovery
worker=target/debug/examples/tracedraw_lab_worker
production=target/debug/grade-connector-tracedraw
test -x "$production"
root=$(mktemp -d)
echo "$root"
"$exe" "$root/job" "$worker" pause
test -f "$root/job/0001.pdf"
test ! -e "$root/job/0002.pdf"
"$exe" "$root/job" "$worker"
test -f "$root/job/0003.pdf"
"$exe" "$root/job" /missing
printf tampered > "$root/job/0002.pdf"
if "$exe" "$root/job" "$worker" 2>"$root/conflict"; then exit 1; fi
grep -q "conflicting or partial output" "$root/conflict"
test "$(cat "$root/job/0002.pdf")" = tampered
if "$exe" "$root/locked" "$production" 2>"$root/denied"; then exit 1; fi
grep -q "commercial authorization" "$root/denied"
if "$exe" "$root/locked" "$worker" 2>"$root/uncertain"; then exit 1; fi
grep -q "in flight, review required" "$root/uncertain"
test ! -e "$root/locked/0001.pdf"
