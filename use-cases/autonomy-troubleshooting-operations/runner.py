#!/usr/bin/env python3
"""Deploy, execute and report the autonomy troubleshooting operations scenarios."""

import argparse
from datetime import datetime, timezone
import importlib
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import traceback
from uuid import uuid4

sys.dont_write_bytecode = True

from util.context import BaseVerifier, Context

CASE = Path(__file__).resolve().parent
REPORTS = CASE / "reports"


def parse_args():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", nargs="?", choices=("cleanup",))
    parser.add_argument("-s", "--scenario", action="append", default=[], help="Scenario numbers or IDs, comma separated")
    parser.add_argument("-r", "--rounds", type=int, default=1)
    parser.add_argument("--deployer", choices=("docker", "kubernetes"), default="docker")
    parser.add_argument("-l", "--list", action="store_true")
    parser.add_argument("--skip-clean", action="store_true")
    parser.add_argument("--skip-image-build", "--no-build", action="store_true")
    parser.add_argument("--timeout", type=int, default=900)
    parser.add_argument("--cleanup", action="store_true")
    parser.add_argument("--cleanup-after-run", action="store_true")
    parser.add_argument("--inside-compose", action="store_true", help=argparse.SUPPRESS)
    parser.add_argument("--round-number", type=int, default=1, help=argparse.SUPPRESS)
    args = parser.parse_args()
    if min(args.rounds, args.timeout, args.round_number) < 1:
        parser.error("rounds and timeout must be positive")
    return args


def scenario_catalog():
    catalog = json.loads((CASE / "verifier/scenarios.json").read_text())
    registered = set()
    for item in catalog:
        module, _, _ = item["verifier"].rpartition(".")
        source = Path(*module.split(".")).with_suffix(".py")
        if not module.startswith("verifier.") or not source.stem.startswith(f"s{item['number']}_"):
            raise ValueError(f"Scenario {item['number']} must use an s{item['number']}_ verifier module")
        registered.add(source)
    files = {path.relative_to(CASE) for path in (CASE / "verifier").rglob("*.py") if path.name != "__init__.py"}
    if files != registered:
        raise ValueError(f"Verifier files must match the catalog. Unexpected: {sorted(files - registered)}. "
                         f"Missing: {sorted(registered - files)}")
    return sorted(catalog, key=lambda item: item["number"])


def select_scenarios(args):
    catalog = scenario_catalog()
    index = {}
    for item in catalog:
        for key in (item["number"], item["id"]):
            if key in index:
                raise ValueError(f"Duplicate scenario {key}")
            index[key] = item
    matching = [item for item in catalog if item.get("deployer", "docker") == args.deployer]
    if not args.scenario:
        return [item for item in matching if item.get("default", True)]
    selected = []
    for value in args.scenario:
        for item in value.split(","):
            key = item.strip()
            scenario = index.get(key.zfill(2) if key.isdigit() else key)
            if scenario is None or scenario not in matching:
                raise ValueError(f"Unknown {args.deployer} scenario {item}")
            if scenario not in selected:
                selected.append(scenario)
    return selected


def write_report(path, value):
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_suffix(".tmp")
    temporary.write_text(json.dumps(value, indent=2) + "\n")
    temporary.replace(path)


def archive_reports(deployer, report):
    paths = (REPORTS / report, REPORTS / f"{deployer}-summary.json", REPORTS / "rounds" / deployer)
    archive = REPORTS / "archive" / datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S%fZ") / deployer
    for path in paths:
        if path.exists():
            archive.mkdir(parents=True, exist_ok=True)
            destination = "rounds" if path.is_dir() else path.name
            path.rename(archive / destination)


def run_verifier(scenario, args, number):
    result = {"id": scenario["id"], "number": scenario["number"], "passed": False, "steps": []}
    verifier = None
    try:
        module, name = scenario["verifier"].rsplit(".", 1)
        verifier_type = getattr(importlib.import_module(module), name)
        if not issubclass(verifier_type, BaseVerifier):
            raise TypeError(f"{name} must extend BaseVerifier")
        context = Context(CASE, scenario.get("server"), timeout=args.timeout, round_number=number, build_images=not args.skip_image_build)
        verifier = verifier_type(context)
        result["steps"] = verifier.steps
        verifier.step("deploy", verifier.deploy, context)
        verifier.step("init", verifier.init, context)
        verifier.step("execute", verifier.execute, context)
        result["passed"] = True
    except Exception as error:
        result["error"] = traceback.format_exc()
        if isinstance(error, subprocess.CalledProcessError) and error.stderr:
            result["error"] += "\n" + str(error.stderr)[-4000:]
        print(result["error"], file=sys.stderr, flush=True)
    finally:
        if verifier is not None:
            try:
                verifier.close()
            except Exception:
                result["passed"] = False
                result["cleanup_error"] = traceback.format_exc()
                print(result["cleanup_error"], file=sys.stderr, flush=True)
    status = "PASS" if result["passed"] else "FAIL"
    print(f"{status} {result['number']} {result['id']}", flush=True)
    return result


def run_round(scenarios, args, number):
    results = []
    for scenario in scenarios:
        result = run_verifier(scenario, args, number)
        results.append(result)
        write_report(REPORTS / "rounds" / args.deployer / str(number) / f"{scenario['number']}.json", result)
    return results


def compose(*arguments, timeout, project=None, override=None):
    project = project or os.getenv("COMPOSE_PROJECT_NAME", CASE.name)
    files = ["-f", "docker-compose.yaml", "-f", str(override)] if override else []
    return subprocess.run(
        ["docker", "--context", "colima", "compose", "--project-name", project, *files, *arguments],
        cwd=CASE, check=False, timeout=timeout,
    ).returncode


def cleanup(args):
    if args.deployer == "docker":
        return compose("down", "--volumes", timeout=args.timeout)
    # Kubernetes scenarios own a unique namespace and release in their lifecycle.
    from util.release import ScenarioRelease

    return ScenarioRelease.cleanup_owned(CASE, args.timeout)


def compose_round(scenarios, args, number, project=None, override=None):
    services = {"mcpbroker-api", "mcpbroker-relay-bridge", "mcpbroker-relay-server"}
    fixture_scenarios = scenarios
    if any(item.get("discover_relay_backends") for item in scenarios):
        # Relay tools/list federates every configured MCP backend.
        fixture_scenarios = [item for item in scenario_catalog() if item.get("deployer", "docker") == "docker"]
    services.update(item["server"] for item in fixture_scenarios if item.get("server"))
    services.update(service for item in fixture_scenarios for service in item.get("requires", ()))
    settings = {"timeout": args.timeout, "project": project, "override": override}
    if compose("up", "-d", "--no-build" if args.skip_image_build else "--build", *sorted(services), **settings):
        raise RuntimeError("Compose deployment failed")
    command = [
        "--profile", "verify", "run", "--rm", "--no-deps", "verifier",
        "--inside-compose", "--round-number", str(number), "--timeout", str(args.timeout),
        "--scenario", ",".join(item["number"] for item in scenarios),
    ]
    compose(*command, **settings)
    return [
        json.loads((REPORTS / "rounds" / "docker" / str(number) / f"{item['number']}.json").read_text())
        for item in scenarios
    ]


def deploy_round(scenarios, args, number, run_id):
    if args.deployer == "kubernetes":
        return run_round(scenarios, args, number)
    if args.skip_clean or args.rounds == 1:
        if not args.skip_clean and cleanup(args):
            raise RuntimeError("Compose project cleanup failed")
        return compose_round(scenarios, args, number)

    # Give consecutive clean rounds distinct bridges and IP subnets.
    base = os.getenv("COMPOSE_PROJECT_NAME", CASE.name)
    project = f"{base}-{run_id}-{number}"
    subnet = f"10.240.{(int(run_id[:4], 16) + number) % 250}.0/24"
    with TemporaryDirectory(prefix="mcpbroker-compose-round-") as directory:
        override = Path(directory) / "network.yaml"
        override.write_text(json.dumps({"networks": {"default": {"ipam": {"config": [{"subnet": subnet}]}}}}))
        try:
            return compose_round(scenarios, args, number, project, override)
        finally:
            if compose("down", "--volumes", timeout=args.timeout, project=project, override=override):
                raise RuntimeError(f"Compose project {project} cleanup failed")


def main():
    args = parse_args()
    if args.command == "cleanup" or args.cleanup:
        return cleanup(args)
    if args.list:
        for scenario in scenario_catalog():
            if scenario.get("deployer", "docker") == args.deployer:
                print(f"{scenario['number']}  {scenario['id']}")
        return 0
    try:
        scenarios = select_scenarios(args)
    except ValueError as error:
        print(error, file=sys.stderr)
        return 2
    name = "latest.json" if args.deployer == "docker" else "kubernetes.json"
    if args.inside_compose:
        results = run_round(scenarios, args, args.round_number)
        return int(not all(item["passed"] for item in results))
    archive_reports(args.deployer, name)
    status = 1
    try:
        rounds = []
        run_id = uuid4().hex[:8]
        for number in range(1, args.rounds + 1):
            for item in scenarios:
                (REPORTS / "rounds" / args.deployer / str(number) / f"{item['number']}.json").unlink(missing_ok=True)
            print(f"Round {number}/{args.rounds}", flush=True)
            results = deploy_round(scenarios, args, number, run_id)
            write_report(REPORTS / name, results)
            rounds.append(results)
        write_report(REPORTS / f"{args.deployer}-summary.json", rounds)
        status = int(not all(item["passed"] for results in rounds for item in results))
    except KeyboardInterrupt:
        status = 130
    except Exception:
        traceback.print_exc()
    finally:
        reused_project = args.skip_clean or args.rounds == 1
        if args.cleanup_after_run and args.deployer == "docker" and reused_project and cleanup(args) and status == 0:
            status = 1
    return status


if __name__ == "__main__":
    sys.exit(main())
