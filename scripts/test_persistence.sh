#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
exe=target/release/examples/persistence
test -x "$exe"
root=$(mktemp -d)
echo "$root"
mkdir "$root/input"
for n in 1 2 3; do printf 'sample %s' "$n" > "$root/input/000$n.jpg"; done
for mode in blob files pipeline; do
    for stage in staged first synced committed; do
        dir="$root/$mode-$stage"
        code=0
        GRADE_STOP="$stage" "$exe" "$root/input" "$dir" "$mode" 8 3 || code=$?
        test "$code" = 73
        "$exe" recover "$dir"
        "$exe" recover "$dir"
        for n in 1 2 3; do cmp "$root/input/000$n.jpg" "$dir/000$n.jpg"; done
        printf 'changed' > "$dir/0001.jpg"
        if "$exe" recover "$dir"; then exit 1; fi
        test "$(cat "$dir/0001.jpg")" = changed
    done
    dir="$root/$mode-conflict"
    code=0
    GRADE_STOP=staged "$exe" "$root/input" "$dir" "$mode" 8 3 || code=$?
    test "$code" = 73
    printf 'conflict' > "$dir/0001.jpg"
    if "$exe" recover "$dir"; then exit 1; fi
    test "$(cat "$dir/0001.jpg")" = conflict
done
dir="$root/orphan"
code=0
GRADE_STOP=before_journal "$exe" "$root/input" "$dir" files 8 3 || code=$?
test "$code" = 73
if "$exe" recover "$dir"; then exit 1; fi
test -f "$dir/.0001.jpg.pending"
test ! -e "$dir/0001.jpg"
# A durable partial group must never be reported as a complete job.
dir="$root/incomplete"
code=0
GRADE_STOP=first "$exe" "$root/input" "$dir" files 2 3 || code=$?
test "$code" = 73
if "$exe" recover "$dir"; then exit 1; fi
cmp "$root/input/0002.jpg" "$dir/0002.jpg"
test ! -e "$dir/0003.jpg"
dir="$root/bad-pending"
code=0
GRADE_STOP=staged "$exe" "$root/input" "$dir" files 8 3 || code=$?
test "$code" = 73
printf 'partial' > "$dir/.0001.jpg.pending"
if "$exe" recover "$dir"; then exit 1; fi
test ! -e "$dir/0001.jpg"
