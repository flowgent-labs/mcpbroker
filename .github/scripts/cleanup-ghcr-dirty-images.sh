#!/usr/bin/env bash
set -euo pipefail

if [[ $# -ne 2 ]]; then
  echo "usage: $0 <owner/repository> <merged-pull-request>" >&2
  exit 2
fi

repository=$1
pr=$2
owner=${repository%/*}
runtime=${repository#*/}
scripts=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)

[[ "$pr" =~ ^[1-9][0-9]*$ ]]
merged_at=$(gh api "repos/$repository/pulls/$pr" | jq -er 'select(.merged == true) | .merged_at')
closed=$(gh api --paginate --slurp "repos/$repository/pulls?state=closed&per_page=100" |
  jq -r --argjson pr "$pr" --arg merged_at "$merged_at" '
    .[][] | select(.number == $pr or .merged_at == null or .merged_at < $merged_at)
    | [.number, (if .merged_at == null then "-" else .merge_commit_sha end), .title] | @tsv
  ')
retired=$(
  # A release from another merge may still be queued. Keep its artifacts until it has a release tag.
  while IFS=$'\t' read -r number merge_sha title; do
    [[ -n "$number" ]] || continue
    if [[ "$number" == "$pr" || "$merge_sha" == - || $(bash "$scripts/release-level.sh" "$title") == none ]] ||
      git tag --points-at "$merge_sha" | grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' >/dev/null; then
      printf '%s\n' "$number"
    fi
  done <<< "$closed" | jq -Rn '[inputs]'
)
case "$(gh api "users/$owner" --jq .type)" in
  Organization) scope=orgs ;;
  User) scope=users ;;
  *) echo "Unrecognized package owner $owner" >&2; exit 1 ;;
esac

failed=0
registry="$scope/$owner/packages/container"
for package in "$runtime" mcpbroker-charts; do
  endpoint="$registry/$package/versions"
  versions=$(gh api --paginate --slurp "$endpoint?per_page=100")
  targets=$(jq -r --argjson retired "$retired" '
    def retired_tag:
      (capture("^dirty-pr(?<pr>[1-9][0-9]*)-[0-9a-f]{8}$")
        // capture("^[0-9]+\\.[0-9]+\\.[0-9]+-dirty\\.pr(?<pr>[1-9][0-9]*)\\.g[0-9a-f]{8}$") // {})
      | .pr as $pr | ($retired | index($pr)) != null;
    .[][] | (.metadata.container.tags // []) as $tags
    | select(($tags | length) > 0 and all($tags[]; retired_tag))
    | [.id, ($tags | join(","))] | @tsv
  ' <<< "$versions")
  while IFS=$'\t' read -r id tags; do
    [[ -n "$id" ]] || continue
    if gh api --method DELETE "$endpoint/$id" >/dev/null; then
      echo "Deleted $package:$tags"
    else
      failed=1
    fi
  done <<< "$targets"
done

# The retired fixture image is built inside the Compose job. Remove the whole GHCR package.
fixture="$registry/$runtime-fixtures"
if response=$(gh api "$fixture" 2>&1); then
  if gh api --method DELETE "$fixture" >/dev/null; then
    echo "Deleted the $runtime-fixtures package"
  else
    failed=1
  fi
elif [[ "$response" != *"(HTTP 404)"* ]]; then
  echo "$response" >&2
  failed=1
fi

exit "$failed"
