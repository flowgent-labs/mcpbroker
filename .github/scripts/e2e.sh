#!/usr/bin/env bash
set -euo pipefail

deployer=${1:?expected docker or kubernetes}
shift
runner=use-cases/autonomy-operations/runner.py
python=${E2E_PYTHON:-python3}
args=()
case "$deployer" in
  docker) args=(--skip-image-build --cleanup-after-run) ;;
  kubernetes) ;;
  *) echo "Unknown deployer $deployer" >&2; exit 2 ;;
esac

scenarios=${E2E_SCENARIOS:-}
if [[ -z "$scenarios" ]]; then
  scenarios=$("$python" "$runner" --deployer "$deployer" --list | awk '{print $1}' | paste -sd , -)
fi
test -n "$scenarios"
"$python" "$runner" --deployer "$deployer" --scenario "$scenarios" "${args[@]}" "$@"
