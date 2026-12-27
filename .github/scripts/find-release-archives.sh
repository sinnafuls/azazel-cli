#!/usr/bin/env bash
# Fetches into <dir> the archives the release workflow built when <commit> was pushed to main, waiting
# for that run when it is still going. Prints "reused=true" when all of them are there and match their
# checksums, otherwise "reused=false" (the caller then builds). Messages go to stderr.
#   find-release-archives.sh <commit> <dir> [event, default push] [branch, default main]
set -euo pipefail
commit=${1:?usage: find-release-archives.sh <commit> <dir> [event] [branch]}
dir=${2:?}
event=${3:-push}
branch=${4:-main}
expected=(windows-x86_64.zip linux-x86_64.tar.gz linux-aarch64.tar.gz macos-aarch64.tar.gz macos-x86_64.tar.gz)

no() { echo "building instead: $*" >&2; echo "reused=false"; exit 0; }

run=$(gh run list --workflow release.yml --commit "$commit" --branch "$branch" --event "$event" --limit 1 \
  --json databaseId --jq '.[0].databaseId // empty') || no "cannot list the runs"
[ -n "$run" ] || no "no run of $commit on $branch"
for _ in $(seq 1 160); do
  state=$(gh run view "$run" --json status,conclusion --jq '.status + " " + .conclusion') || state=unknown
  case $state in completed*) break ;; esac
  sleep 15
done
[ "$state" = "completed success" ] || no "run $run is '$state'"
mkdir -p "$dir"
gh run download "$run" --pattern 'dist-*' --dir "$dir/parts" || no "run $run has no archives any more"
mv "$dir"/parts/*/* "$dir"/ && rm -r "$dir/parts"
for name in "${expected[@]}"; do
  [ -f "$dir/azazel-$name" ] && [ -f "$dir/azazel-$name.sha256" ] || no "azazel-$name is missing"
  (cd "$dir" && sha256sum --check "azazel-$name.sha256" >&2) || no "azazel-$name does not match its checksum"
done
echo "using the archives of run $run" >&2
echo "reused=true"
