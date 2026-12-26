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
from util.docker import Docker
from util.kubernetes import KubernetesCleaner, ScenarioRelease


class Runner:
    def __init__(self, case):
        self.case = case
        self.reports = case / "reports"

    def parse_args(self):
        parser = argparse.ArgumentParser(description=__doc__)
        parser.add_argument("command", nargs="?", choices=("cleanup",))
        parser.add_argument("-s", "--scenario", action="append", default=[], help="Scenario numbers or IDs, comma separated")
        parser.add_argument("-r", "--rounds", type=int, default=1)
        parser.add_argument("--deployer", choices=("docker", "kubernetes"),
                            help="Default run uses Docker. Cleanup without a deployer removes both modes.")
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

    def scenario_catalog(self):
        catalog = json.loads((self.case / "verifier/scenarios.json").read_text())
        registered = set()
        for item in catalog:
            module, _, _ = item["verifier"].rpartition(".")
            source = Path(*module.split(".")).with_suffix(".py")
            if not module.startswith("verifier.") or not source.stem.startswith(f"s{item['number']}_"):
                raise ValueError(f"Scenario {item['number']} must use an s{item['number']}_ verifier module")
            registered.add(source)
        files = {path.relative_to(self.case) for path in (self.case / "verifier").rglob("*.py") if path.name != "__init__.py"}
        if files != registered:
            raise ValueError(f"Verifier files must match the catalog. Unexpected: {sorted(files - registered)}. "
                             f"Missing: {sorted(registered - files)}")
        return sorted(catalog, key=lambda item: item["number"])

    def select_scenarios(self, args):
        catalog = self.scenario_catalog()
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

    def write_report(self, path, value):
        path.parent.mkdir(parents=True, exist_ok=True)
        temporary = path.with_suffix(".tmp")
        temporary.write_text(json.dumps(value, indent=2) + "\n")
        temporary.replace(path)

    def archive_reports(self, deployer, report):
        paths = (self.reports / report, self.reports / f"{deployer}-summary.json", self.reports / "rounds" / deployer)
        archive = self.reports / "archive" / datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%S%fZ") / deployer
        for path in paths:
            if path.exists():
                archive.mkdir(parents=True, exist_ok=True)
                destination = "rounds" if path.is_dir() else path.name
                path.rename(archive / destination)

    def run_verifier(self, scenario, args, number):
        result = {"id": scenario["id"], "number": scenario["number"], "passed": False, "steps": []}
        verifier = None
        try:
            module, name = scenario["verifier"].rsplit(".", 1)
            verifier_type = getattr(importlib.import_module(module), name)
            if not issubclass(verifier_type, BaseVerifier):
                raise TypeError(f"{name} must extend BaseVerifier")
            context = Context(self.case, scenario.get("server"), timeout=args.timeout, round_number=number, build_images=not args.skip_image_build)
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

    def run_round(self, scenarios, args, number):
        results = []
        for scenario in scenarios:
            result = self.run_verifier(scenario, args, number)
            results.append(result)
            self.write_report(self.reports / "rounds" / args.deployer / str(number) / f"{scenario['number']}.json", result)
        return results

    def cleanup(self, args):
        status = 0
        for deployer in ([args.deployer] if args.deployer else ["docker", "kubernetes"]):
            print(f"Clean {deployer} E2E resources", flush=True)
            try:
                if deployer == "docker":
                    if Docker.cleanup(self.case, args.timeout):
                        status = 1
                else:
                    KubernetesCleaner(ScenarioRelease(self.case, args.timeout)).cleanup()
            except Exception:
                traceback.print_exc()
                status = 1
        return status

    def compose_round(self, scenarios, args, number, project=None, override=None):
        services = {"mcpbroker-api", "mcpbroker-relay-bridge", "mcpbroker-relay-server"}
        fixture_scenarios = scenarios
        if any(item.get("discover_relay_backends") for item in scenarios):
            # Relay tools/list federates every configured MCP backend.
            fixture_scenarios = [item for item in self.scenario_catalog() if item.get("deployer", "docker") == "docker"]
        services.update(item["server"] for item in fixture_scenarios if item.get("server"))
        services.update(service for item in fixture_scenarios for service in item.get("requires", ()))
        settings = {"timeout": args.timeout, "project": project, "override": override}
        if Docker.compose(self.case, "up", "-d", "--no-build" if args.skip_image_build else "--build", *sorted(services), **settings):
            raise RuntimeError("Compose deployment failed")
        command = [
            "--profile", "verify", "run", "--rm", "--no-deps", "verifier",
            "--inside-compose", "--round-number", str(number), "--timeout", str(args.timeout),
            "--scenario", ",".join(item["number"] for item in scenarios),
        ]
        Docker.compose(self.case, *command, **settings)
        return [
            json.loads((self.reports / "rounds" / "docker" / str(number) / f"{item['number']}.json").read_text())
            for item in scenarios
        ]

    def deploy_round(self, scenarios, args, number, run_id):
        if args.deployer == "kubernetes":
            return self.run_round(scenarios, args, number)
        if args.skip_clean or args.rounds == 1:
            if not args.skip_clean and Docker.compose(self.case, "down", "--volumes", timeout=args.timeout):
                raise RuntimeError("Compose project cleanup failed")
            return self.compose_round(scenarios, args, number)

        # Give consecutive clean rounds distinct bridges and IP subnets.
        base = os.getenv("COMPOSE_PROJECT_NAME", self.case.name)
        project = f"{base}-{run_id}-{number}"
        subnet = f"10.240.{(int(run_id[:4], 16) + number) % 250}.0/24"
        with TemporaryDirectory(prefix="mcpbroker-compose-round-") as directory:
            override = Path(directory) / "network.yaml"
            override.write_text(json.dumps({"networks": {"default": {"ipam": {"config": [{"subnet": subnet}]}}}}))
            try:
                return self.compose_round(scenarios, args, number, project, override)
            finally:
                if Docker.compose(self.case, "down", "--volumes", timeout=args.timeout, project=project, override=override):
                    raise RuntimeError(f"Compose project {project} cleanup failed")

    def main(self):
        args = self.parse_args()
        if args.command == "cleanup" or args.cleanup:
            return self.cleanup(args)
        args.deployer = args.deployer or "docker"
        if args.list:
            for scenario in self.scenario_catalog():
                if scenario.get("deployer", "docker") == args.deployer:
                    print(f"{scenario['number']}  {scenario['id']}")
            return 0
        try:
            scenarios = self.select_scenarios(args)
        except ValueError as error:
            print(error, file=sys.stderr)
            return 2
        name = "latest.json" if args.deployer == "docker" else "kubernetes.json"
        if args.inside_compose:
            results = self.run_round(scenarios, args, args.round_number)
            return int(not all(item["passed"] for item in results))
        self.archive_reports(args.deployer, name)
        status = 1
        try:
            rounds = []
            run_id = uuid4().hex[:8]
            for number in range(1, args.rounds + 1):
                round_reports = self.reports / "rounds" / args.deployer / str(number)
                round_reports.mkdir(parents=True, exist_ok=True)
                for item in scenarios:
                    (round_reports / f"{item['number']}.json").unlink(missing_ok=True)
                print(f"Round {number}/{args.rounds}", flush=True)
                results = self.deploy_round(scenarios, args, number, run_id)
                self.write_report(self.reports / name, results)
                rounds.append(results)
            self.write_report(self.reports / f"{args.deployer}-summary.json", rounds)
            status = int(not all(item["passed"] for results in rounds for item in results))
        except KeyboardInterrupt:
            status = 130
        except Exception:
            traceback.print_exc()
        finally:
            reused_project = args.skip_clean or args.rounds == 1
            if args.cleanup_after_run and args.deployer == "docker" and reused_project:
                if Docker.compose(self.case, "down", "--volumes", timeout=args.timeout) and status == 0:
                    status = 1
        return status


if __name__ == "__main__":
    sys.exit(Runner(Path(__file__).resolve().parent).main())
