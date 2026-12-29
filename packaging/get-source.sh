#!/bin/sh
# Fetches the source of another project into /src/NAME and applies our patches. Runs in the Dockerfile stages "source-...".
#   get-source.sh NAME URL TAG COMMIT      COMMIT empty: do not compare, to try a newer version
# /patches/NAME.series lists the patches, in the order they need; without that file there are none.
set -eu
name=$1 url=$2 tag=$3 commit=$4 dir=/src/$1

stop() { echo "SOURCE: $*" >&2; exit 1; }

try=1
until git -c advice.detachedHead=false clone --quiet --depth 1 -b "$tag" "$url" "$dir"; do
    rm -rf "$dir"
    [ $try -lt 3 ] || stop "$name $tag cannot be fetched from $url"
    echo "$name: try $try failed, again in $((try * 10)) s" >&2
    sleep $((try * 10))
    try=$((try + 1))
done

cd "$dir"
now=$(git rev-parse HEAD)
[ -z "$commit" ] || [ "$now" = "$commit" ] || stop "$name $tag was changed by its authors: commit $now instead of $commit"
[ -e "/patches/$name.series" ] || exit 0
while read -r file; do
    case $file in '' | '#'*) continue ;; esac
    echo "$file"
    patch -p1 --fuzz=0 <"/patches/$file" || stop "$file does not fit $name $tag"
done <"/patches/$name.series"
