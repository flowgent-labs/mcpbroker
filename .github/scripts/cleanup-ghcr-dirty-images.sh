#!/usr/bin/env bash
set -euo pipefail

if [[ $# -lt 4 ]]; then
  echo "usage: $0 <owner/repository> <pull-request> <package-owner> <package>..." >&2
  exit 2
fi

repository=$1
pr=$2
owner=$3
shift 3

[[ "$pr" =~ ^[1-9][0-9]*$ ]]
gh api "repos/$repository/pulls/$pr" | jq -e '.merged == true' >/dev/null
case "$(gh api "users/$owner" --jq .type)" in
  Organization) scope=orgs ;;
  User) scope=users ;;
  *) echo "Unrecognized package owner $owner" >&2; exit 1 ;;
esac

failed=0
for package in "$@"; do
  encoded=$(jq -rn --arg package "$package" '$package | @uri')
  endpoint="$scope/$owner/packages/container/$encoded/versions"
  versions=$(gh api --paginate --slurp "$endpoint?per_page=100")
  targets=$(jq -r --arg pr "$pr" '
    def belongs:
      test("^dirty-pr" + $pr + "-[0-9a-f]{8}$") or
      test("^[0-9]+\\.[0-9]+\\.[0-9]+-dirty\\.pr" + $pr + "\\.g[0-9a-f]{8}$");
    .[][] | (.metadata.container.tags // []) as $tags
    | select(any($tags[]; belongs))
    | [.id, (all($tags[]; belongs)), ($tags | join(","))] | @tsv
  ' <<< "$versions")
  while IFS=$'\t' read -r id safe tags; do
    [[ -n "$id" ]] || continue
    if [[ "$safe" != true ]]; then
      echo "Refusing to delete $package version $id with shared tags $tags" >&2
      failed=1
    elif gh api --method DELETE "$endpoint/$id" >/dev/null; then
      echo "Deleted $package:$tags"
    else
      failed=1
    fi
  done <<< "$targets"
done
exit "$failed"
