#!/bin/sh
set -eu
original=$1
archive=$2
restored=$3
input_bytes=$(wc -c < "$original")
archive_bytes=$(wc -c < "$archive")
wc -c "$original" "$archive" "$restored"
cmp_status=0
cmp "$original" "$restored" || cmp_status=$?
printf 'cmp exit status = %s\n' "$cmp_status"
test "$cmp_status" -eq 0 || exit "$cmp_status"
shasum -a 256 "$original" "$restored"
if [ "$input_bytes" -ge 5500000000 ] && [ "$archive_bytes" -le 1000000000 ]
then
    printf 'Size target met and cmp passed\n'
else
    printf 'Round trip passed, size target missed\n'
fi
shasum -a 256 "$archive"
