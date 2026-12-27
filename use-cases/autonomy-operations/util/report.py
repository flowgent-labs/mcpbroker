"""Store each E2E run and link its scenario reports and evidence."""

from datetime import datetime
import json
from pathlib import Path
import re
from tempfile import NamedTemporaryFile
from time import sleep
from urllib.parse import quote


class RunReport:
    RUN_ID_PATTERN = re.compile(r"\d{8}T\d{6}[+-]\d{4}")

    def __init__(self, root: Path, run_id: str, rounds: int):
        if not self.RUN_ID_PATTERN.fullmatch(run_id):
            raise ValueError(f"Invalid E2E run ID {run_id!r}")
        self.root = root
        self.run_id = run_id
        self.rounds = rounds
        self.directory = root / run_id

    @classmethod
    def create(cls, root, started, rounds):
        root.mkdir(parents=True, exist_ok=True)
        while True:
            report = cls(root, started.strftime("%Y%m%dT%H%M%S%z"), rounds)
            try:
                report.directory.mkdir()
            except FileExistsError:
                sleep(0.1)
                started = datetime.now().astimezone()
            else:
                return report

    def evidence(self, scenario, round_number):
        path = self.directory / "evidence" / f"s{scenario['number']}"
        return path if self.rounds == 1 else path / f"round-{round_number:02d}"

    @staticmethod
    def write(path, document):
        stream = NamedTemporaryFile(mode="w", encoding="utf-8", dir=path.parent, delete=False)
        temporary = Path(stream.name)
        try:
            with stream:
                stream.write(document + "\n")
            temporary.chmod(0o644)
            temporary.replace(path)
        finally:
            temporary.unlink(missing_ok=True)

    @staticmethod
    def status(result):
        if result.get("blocked"):
            return "BLOCKED"
        return "PASS" if result["passed"] else "FAIL"

    def record(self, result, directory, round_number):
        artifacts = sorted(path.relative_to(directory).as_posix() for path in directory.rglob("*")
                           if path.is_file() and path.name not in {"result.md", "result.json"})
        result.update(run_id=self.run_id, round=round_number, evidence=artifacts)
        self.write(directory / "result.json", json.dumps(result, ensure_ascii=False, indent=2))
        lines = [f"# [{self.status(result)}] S{result['number']} {result['id']}", "",
                 f"Run `{self.run_id}` · Round {round_number}", "", "[JSON result](result.json)"]
        if result["steps"]:
            lines.extend(["", "## Checks", "", "| Check | Result | Seconds |", "| --- | --- | ---: |"])
            for step in result["steps"]:
                name = step["name"].replace("|", "\\|")
                lines.append(f"| {name} | {self.status(step)} | {step['seconds']:.3f} |")
        if artifacts:
            lines.extend(["", "## Evidence", ""])
            lines.extend(f"- [{path}]({quote(path)})" for path in artifacts)
        for field, title in (("error", "Failure"), ("cleanup_error", "Cleanup failure")):
            if detail := result.get(field):
                lines.extend(["", f"## {title}", "", *(f"    {line}" for line in detail.rstrip().splitlines())])
        self.write(directory / "result.md", "\n".join(lines))

    def collect(self, scenarios, round_number, error=None):
        results = []
        for scenario in scenarios:
            directory = self.evidence(scenario, round_number)
            path = directory / "result.json"
            if path.is_file():
                result = json.loads(path.read_text(encoding="utf-8"))
                if not (directory / "result.md").is_file():
                    self.record(result, directory, round_number)
            else:
                result = {"id": scenario["id"], "number": scenario["number"], "passed": False, "blocked": True,
                          "steps": [], "error": error or "The verifier produced no result."}
                self.record(result, directory, round_number)
            results.append(result)
        return results

    def summarize(self, deployer, rounds, error=None):
        passed = sum(result["passed"] for results in rounds for result in results)
        total = sum(map(len, rounds))
        lines = ["# Autonomy Operations E2E", "", f"Run `{self.run_id}` · {deployer} · **{passed}/{total} passed**"]
        if error:
            lines.extend(["", "## Run failure", "", *(f"    {line}" for line in error.rstrip().splitlines())])
        for number, results in enumerate(rounds, 1):
            lines.extend(["", f"## Round {number}", "", "| ID | Scenario | Result | Evidence |", "| --- | --- | --- | --- |"])
            for result in results:
                relative = self.evidence(result, number).relative_to(self.root).as_posix()
                link = quote(relative)
                lines.append(f"| S{result['number']} | {result['id']} | {self.status(result)} | "
                             f"[Report]({link}/result.md) · [JSON]({link}/result.json) |")
        earlier = sorted((path.name for path in self.root.iterdir()
                          if path != self.directory and self.RUN_ID_PATTERN.fullmatch(path.name)
                          and (path / "evidence").is_dir()), reverse=True)
        if earlier:
            lines.extend(["", "## Other runs", ""])
            lines.extend(f"- [{run_id}]({quote(run_id)}/evidence/)" for run_id in earlier)
        self.write(self.root / "summary.md", "\n".join(lines))
