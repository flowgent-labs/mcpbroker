#!/usr/bin/env bash
set -euo pipefail

title=${1:?usage: release-level.sh <pull-request-title>}
releasable='^(fix|refactor|feat|revert)(\([^)]+\))?:'
if [[ "$title" =~ $releasable ]]; then
  case "${BASH_REMATCH[1]}" in
    refactor) echo major ;;
    feat) echo minor ;;
    fix|revert) echo patch ;;
  esac
else
  echo none
fi
