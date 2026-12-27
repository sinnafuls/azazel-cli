#!/usr/bin/env bash
# Deletes the Rust caches of main that a newer one replaced. GitHub keeps 10 GB per repository and
# then evicts what was used longest ago, which can be a cache the next run needs.
set -euo pipefail
gh api --paginate "repos/$GITHUB_REPOSITORY/actions/caches?per_page=100&ref=refs/heads/main" \
  --jq '.actions_caches[] | select(.key | startswith("v1-rust-")) | [.created_at, .id, .key] | @tsv' \
  | sort -r \
  | awk -F '\t' '{ name = $3; sub(/-[^-]*$/, "", name); if (seen[name]++) print $2 "\t" $3 }' \
  | while IFS=$'\t' read -r id key; do
      echo "deleting $key"
      gh api -X DELETE "repos/$GITHUB_REPOSITORY/actions/caches/$id" || echo "already gone"
    done
gh api "repos/$GITHUB_REPOSITORY/actions/cache/usage"
