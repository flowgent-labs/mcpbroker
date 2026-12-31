#!/usr/bin/env python3
"""Deploy, execute and report the autonomy troubleshooting operations scenarios."""

import argparse
from datetime import datetime
import importlib
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import traceback
from urllib.parse import urlsplit
from uuid import uuid4

sys.dont_write_bytecode = True

from verifiers.context import BaseVerifier, VerificationContext
from util.docker import Docker
from util.kubernetes import KubernetesCleaner, ScenarioRelease
from util.report import RunReport


class Runner:
    verifier_groups = {"deploy", "infra", "otel", "relay", "virtualmcpserver", "web"}

    def __init__(self, case):
        self.case = case
        self.reports = case / "reports"
        self.started = datetime.now().astimezone()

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
        parser.add_argument("--run-id", help=argparse.SUPPRESS)
        args = parser.parse_args()
        if min(args.rounds, args.timeout, args.round_number) < 1:
            parser.error("rounds and timeout must be positive")
        if args.inside_compose and args.round_number > args.rounds:
            parser.error("the Compose verifier round exceeds the planned rounds")
        return args

    def scenario_catalog(self):
        catalog = json.loads((self.case / "verifiers/scenarios.json").read_text())
        manifests_dir = self.case.parents[1] / ".agents/skills/virtual-tool-creator/resources/manifests/virtualmcpserver"
        suffix = ".v1.virtualmcpserver.yaml"
        manifests = {path.name.removesuffix(suffix) for path in manifests_dir.glob(f"*{suffix}")}
        registered = set()
        covered = set()
        for item in catalog:
            module, _, _ = item["verifier"].rpartition(".")
            source = Path(*module.split(".")).with_suffix(".py")
            if (len(source.parts) != 3 or source.parts[0] != "verifiers" or source.parent.name not in self.verifier_groups
                    or not source.stem.startswith(f"s{item['number']}_")):
                raise ValueError(f"Scenario {item['number']} must use an s{item['number']}_ verifier module")
            examples = item.get("manifests", [])
            if source.parent.name == "virtualmcpserver":
                if (not examples or item.get("deployer") != "kubernetes" or len(examples) != len(set(examples))
                        or set(examples) - manifests or covered.intersection(examples)):
                    raise ValueError(f"Scenario {item['number']} needs unique canonical VMS manifests and a Kubernetes deployer")
                covered.update(examples)
            elif examples:
                raise ValueError(f"Scenario {item['number']} assigns a VMS manifest outside the business workflows")
            if source in registered:
                raise ValueError(f"Verifier module is registered more than once: {source}")
            registered.add(source)
        if covered != manifests:
            raise ValueError(f"Missing canonical VMS workflows: {sorted(manifests - covered)}")
        files = {path.relative_to(self.case) for path in (self.case / "verifiers").rglob("*.py") if path.name != "__init__.py"}
        files.discard(Path("verifiers/context.py"))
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

    def run_verifier(self, scenario, args, number, evidence):
        result = {"id": scenario["id"], "number": scenario["number"], "passed": False, "steps": []}
        verifier = None
        try:
            module, name = scenario["verifier"].rsplit(".", 1)
            verifier_type = getattr(importlib.import_module(module), name)
            if not issubclass(verifier_type, BaseVerifier):
                raise TypeError(f"{name} must extend BaseVerifier")
            context = VerificationContext(self.case, scenario.get("server"), evidence, timeout=args.timeout,
                              round_number=number, build_images=not args.skip_image_build)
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

    def run_round(self, scenarios, args, number, report):
        results = []
        for scenario in scenarios:
            evidence = report.evidence(scenario, number)
            result = self.run_verifier(scenario, args, number, evidence)
            results.append(result)
            report.record(result, evidence, number)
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

    def compose_round(self, scenarios, args, number, report, project=None, override=None):
        services = {"mcpbroker-api", "mcpbroker-relay-bridge", "mcpbroker-relay-server"}
        if any(item.get("discover_relay_backends") for item in scenarios):
            # Relay tools/list federates every configured MCP backend.
            import yaml

            config = self.case / "deploy/mcpbroker-relay-server/config/mcpbroker.yaml"
            backends = yaml.safe_load(config.read_text())["relayer"]["backends"]
            services.update(urlsplit(backend["endpoint"]).hostname for backend in backends
                            if backend["kind"] in {"api", "relay"})
        services.update(item["server"] for item in scenarios if item.get("server"))
        services.update(service for item in scenarios for service in item.get("requires", ()))
        settings = {"timeout": args.timeout, "project": project, "override": override}
        if Docker.compose(self.case, "up", "-d", "--no-build" if args.skip_image_build else "--build", *sorted(services), **settings):
            raise RuntimeError("Compose deployment failed")
        command = [
            "--profile", "verify", "run", "--rm", "--no-deps", "verifier",
            "--inside-compose", "--run-id", report.run_id, "--round-number", str(number),
            "--rounds", str(args.rounds), "--timeout", str(args.timeout),
            "--scenario", ",".join(item["number"] for item in scenarios),
        ]
        Docker.compose(self.case, *command, **settings)

    def deploy_round(self, scenarios, args, number, report, compose_id):
        if args.inside_compose or args.deployer == "kubernetes":
            return self.run_round(scenarios, args, number, report)
        if args.skip_clean or args.rounds == 1:
            if not args.skip_clean and Docker.compose(self.case, "down", "--volumes", timeout=args.timeout):
                raise RuntimeError("Compose project cleanup failed")
            return self.compose_round(scenarios, args, number, report)

        # Give consecutive clean rounds distinct bridges and IP subnets.
        base = os.getenv("COMPOSE_PROJECT_NAME", self.case.name)
        project = f"{base}-{compose_id}-{number}"
        subnet = f"10.240.{(int(compose_id[:4], 16) + number) % 250}.0/24"
        with TemporaryDirectory(prefix="mcpbroker-compose-round-") as directory:
            override = Path(directory) / "network.yaml"
            override.write_text(json.dumps({"networks": {"default": {"ipam": {"config": [{"subnet": subnet}]}}}}))
            try:
                return self.compose_round(scenarios, args, number, report, project, override)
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
        if args.inside_compose and args.run_id:
            report = RunReport(self.reports, args.run_id, args.rounds)
            results = self.run_round(scenarios, args, args.round_number, report)
            return int(not all(item["passed"] for item in results))
        report = RunReport.create(self.reports, self.started, args.rounds)
        print(f"E2E run {report.run_id}", flush=True)
        status = 1
        rounds = []
        error = None
        try:
            compose_id = uuid4().hex[:8]
            for number in range(1, args.rounds + 1):
                for item in scenarios:
                    report.evidence(item, number).mkdir(parents=True)
                print(f"Round {number}/{args.rounds}", flush=True)
                try:
                    self.deploy_round(scenarios, args, number, report, compose_id)
                except (Exception, KeyboardInterrupt) as failure:
                    rounds.append(report.collect(scenarios, number, str(failure) or "E2E run interrupted."))
                    raise
                rounds.append(report.collect(scenarios, number))
            status = int(not all(item["passed"] for results in rounds for item in results))
        except KeyboardInterrupt:
            status = 130
            error = "E2E run interrupted."
        except Exception:
            error = traceback.format_exc()
            traceback.print_exc()
        finally:
            reused_project = args.skip_clean or args.rounds == 1
            try:
                if args.cleanup_after_run and args.deployer == "docker" and reused_project and not args.inside_compose:
                    if Docker.compose(self.case, "down", "--volumes", timeout=args.timeout):
                        raise RuntimeError("Compose project cleanup failed")
            except Exception:
                error = "\n".join(detail for detail in (error, traceback.format_exc()) if detail)
                traceback.print_exc()
                if status == 0:
                    status = 1
            finally:
                report.summarize(args.deployer, rounds, error)
        return status


if __name__ == "__main__":
    sys.exit(Runner(Path(__file__).resolve().parent).main())
