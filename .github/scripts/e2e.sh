#!/usr/bin/env bash
set -euo pipefail

deployer=${1:?expected docker or kubernetes}
runner=use-cases/autonomy-operations/runner.py
args=()
case "$deployer" in
  docker) args=(--skip-image-build --cleanup-after-run) ;;
  kubernetes) ;;
  *) echo "Unknown deployer $deployer" >&2; exit 2 ;;
esac

scenarios=$(python3 "$runner" --deployer "$deployer" --list | awk '{print $1}' | paste -sd , -)
test -n "$scenarios"
python3 "$runner" --deployer "$deployer" --scenario "$scenarios" "${args[@]}"
