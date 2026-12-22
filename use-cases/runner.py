#!/usr/bin/env python3
"""Deploy and verify Broker use cases from their registered scenario lists."""

import argparse
import importlib
import json
import subprocess
import sys
import time
from pathlib import Path

sys.dont_write_bytecode = True

ROOT = Path(__file__).resolve().parent


def catalog():
    result = {}
    for path in sorted(ROOT.glob("*/verifier/scenarios.json")):
        scenarios = json.loads(path.read_text())
        ids = [scenario["id"] for scenario in scenarios]
        if len(ids) != len(set(ids)):
            raise ValueError(f"duplicate scenario ID in {path}")
        result[path.parents[1].name] = scenarios
    return result


def parse_args(cases, arguments):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--case", choices=cases, action="append", help="Select a use case. Defaults to all.")
    parser.add_argument("--scenario", action="append", default=[], help="Select a scenario ID.")
    parser.add_argument("--deployer", choices=("docker", "kubernetes"), default="docker")
    parser.add_argument("--list", action="store_true", help="List matching scenarios without starting services.")
    parser.add_argument("--no-build", action="store_true", help="Use prebuilt Compose images.")
    parser.add_argument("--inside-compose", action="store_true", help=argparse.SUPPRESS)
    return parser.parse_args(arguments)


def run_case(case, scenarios, deployer):
    sys.path.insert(0, str(case))
    context = importlib.import_module("verifier.context").Context(case)
    results = []
    for scenario in scenarios:
        start = time.monotonic()
        try:
            module, function = scenario["probe"].rsplit(".", 1)
            getattr(importlib.import_module("verifier." + module), function)(context)
        except Exception as error:
            results.append(dict(id=scenario["id"], passed=False, error=repr(error)))
            print("FAIL", scenario["id"], repr(error), flush=True)
        else:
            results.append(dict(id=scenario["id"], passed=True, seconds=round(time.monotonic() - start, 2)))
            print("PASS", scenario["id"], flush=True)
    name = "latest.json" if deployer == "docker" else "kubernetes.json"
    path = case / "reports" / name
    path.parent.mkdir(exist_ok=True)
    path.write_text(json.dumps(results, indent=2) + "\n")
    return 0 if all(result["passed"] for result in results) else 1


def compose_case(case, scenarios, no_build):
    command = ["docker", "compose"]
    startup = ["up", "-d", "--no-build" if no_build else "--build"]
    subprocess.run(
        command + startup + [case.name, "mcp-broker-api", "relay-server"],
        cwd=case,
        check=True,
    )
    run = ["--profile", "verify", "run", "--rm", "--no-deps", "verifier",
           "--inside-compose", "--case", case.name]
    for scenario in scenarios:
        run.extend(["--scenario", scenario["id"]])
    return subprocess.run(command + run, cwd=case).returncode


def main(arguments=None):
    cases = catalog()
    args = parse_args(cases, arguments)
    names = list(dict.fromkeys(args.case or cases))
    requested = set(args.scenario)
    selection = {}
    for name in names:
        scenarios = [
            scenario for scenario in cases[name]
            if scenario.get("deployer", "docker") == args.deployer
            and (not requested or scenario["id"] in requested)
        ]
        if scenarios:
            selection[name] = scenarios
    found = {scenario["id"] for scenarios in selection.values() for scenario in scenarios}
    if not selection or (requested - found):
        raise SystemExit(f"No matching scenarios for {args.deployer}: {', '.join(sorted(requested - found))}")
    if args.list:
        for name, scenarios in selection.items():
            for scenario in scenarios:
                print(f"{name}/{scenario['id']}")
        return 0
    if args.inside_compose or args.deployer == "kubernetes":
        if len(selection) != 1:
            raise SystemExit("A verifier process runs exactly one use case.")
        name, scenarios = next(iter(selection.items()))
        return run_case(ROOT / name, scenarios, args.deployer)
    failed = False
    for name, scenarios in selection.items():
        try:
            failed |= compose_case(ROOT / name, scenarios, args.no_build) != 0
        except subprocess.CalledProcessError as error:
            print(f"FAIL {name}: Compose startup exited with status {error.returncode}", file=sys.stderr)
            failed = True
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
