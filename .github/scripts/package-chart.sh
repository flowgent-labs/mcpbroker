#!/usr/bin/env bash
set -euo pipefail

chart_version=${1:?chart version is required}
app_version=${2:?app version is required}
image=${3:?runtime image repository is required}
staging=$(mktemp -d)
trap 'rm -rf -- "$staging"' EXIT

cp -R deploy/helm/mcpbroker "$staging/mcpbroker-charts"
python3 - "$staging/mcpbroker-charts" "$image" <<'PY'
from pathlib import Path
import sys

directory = Path(sys.argv[1])
chart = directory / "Chart.yaml"
source = chart.read_text()
assert source.count("\nname: mcpbroker\n") == 1
chart.write_text(source.replace("\nname: mcpbroker\n", "\nname: mcpbroker-charts\n"))
values = directory / "values.yaml"
source = values.read_text()
local = "    repository: mcpbroker\n    tag: local\n"
assert source.count(local) == 1
values.write_text(source.replace(local, f'    repository: {sys.argv[2]}\n    tag: ""\n'))
PY

mkdir -p dist
helm lint "$staging/mcpbroker-charts"
helm package "$staging/mcpbroker-charts" --destination dist --version "$chart_version" --app-version "$app_version"
archive="dist/mcpbroker-charts-$chart_version.tgz"
helm lint "$archive"
helm template mcpbroker "$archive" > "$staging/rendered.yaml"
grep -Fq "$image:$app_version" "$staging/rendered.yaml"
