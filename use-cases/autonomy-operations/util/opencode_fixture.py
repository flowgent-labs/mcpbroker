"""Run a real OpenCode session against one Broker and record the tool receipt."""

import json
from pathlib import Path
from secrets import token_urlsafe
from string import Template
from time import monotonic, sleep

from verifiers.context import E2EImagesDefinitions


class OpenCodeFixture:
    @staticmethod
    def mcp_recorder(release, job_name, targets, image, *, namespace=None, ca=None):
        name = job_name + "-mcp-wire"
        source = Path(__file__).with_name("mcp_wire.py").read_text()
        files = {"mcp_wire.py": source}
        if ca is not None:
            files["ca.pem"] = ca.read_text()
        release.apply(
            {"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": name}, "data": files},
            {"apiVersion": "v1", "kind": "Service", "metadata": {"name": name},
             "spec": {"selector": {"job-name": job_name}, "ports": [{"port": 8082}], "publishNotReadyAddresses": True}},
            namespace=namespace,
        )
        volume = {"name": "mcp-wire", "configMap": {"name": name}}
        container = {"name": "mcp-wire", "image": image, "imagePullPolicy": "Never",
                     "restartPolicy": "Always", "command": ["python", "-B", "/wire/mcp_wire.py"],
                     "env": [{"name": "MCP_WIRE_TARGETS", "value": json.dumps(targets)}],
                     "volumeMounts": [{"name": "mcp-wire", "mountPath": "/wire", "readOnly": True}],
                     "startupProbe": {"httpGet": {"path": "/healthz", "port": 8082}, "periodSeconds": 1}}
        if ca is not None:
            container["env"].append({"name": "MCP_WIRE_CA_FILE", "value": "/wire/ca.pem"})
        return volume, container, f"http://{name}:8082/mcp"

    @staticmethod
    def save_wire_log(log, event, destination):
        records = []
        chunks = []
        next_offset = 0
        for line in log.splitlines():
            if line.startswith("{"):
                item = json.loads(line)
                if item.get("event") == event:
                    if item["offset"] != next_offset:
                        raise ValueError(f"Incomplete {event} log near offset {next_offset}")
                    chunks.append(item["payload"])
                    next_offset += len(item["payload"])
                    if item["last"]:
                        records.append(json.loads("".join(chunks)))
                        chunks.clear()
                        next_offset = 0
        if chunks:
            raise ValueError(f"Unterminated {event} log record")
        destination.write_text("".join(json.dumps(item, ensure_ascii=False) + "\n" for item in records))
        return records

    @staticmethod
    def verify_receipts(log, wire, expected):
        events = [json.loads(line) for line in log.splitlines() if line.startswith("{")]
        observed = {event["part"]["id"]: event["part"] for event in events if event.get("type") == "tool_use"}
        receipts = {}
        for index, exchange in enumerate(wire, 1):
            body = exchange["request"]["body"]
            if isinstance(body, dict):
                for message in body.get("messages", []):
                    if message.get("role") == "tool":
                        receipts.setdefault(message["tool_call_id"], (index, message["content"]))
        verified = []
        for action in expected:
            call = observed[action["id"]]
            state = call["state"]
            assert call["tool"] == action["tool"] and state["input"] == action["arguments"], (action, call)
            assert state["status"] == "completed" and action["id"] in receipts, (action["id"], state["status"])
            exchange, receipt = receipts[action["id"]]
            verified.append({**action, "output": state["output"], "modelReceipt": receipt,
                             "modelReceiptExchange": exchange})
        return verified

    @classmethod
    def query(cls, context, release, broker, scenario_name, columns, expected_rows, *, decode=None):
        fixture = context.root / f"deploy/mock-openai-service/source/mockdata/mock-resps-{scenario_name}.json"
        step, = json.loads(fixture.read_text())["steps"]
        tool = step["tool"]
        output, = cls.run(context, release, broker, scenario_name, f"Run the approved database query through {tool}.",
                          server="database", warmup_prompt="Prepare the database tool catalog.")
        rows = decode(output) if decode else output
        assert len(rows) == len(expected_rows), rows
        assert json.dumps(rows, sort_keys=True) == json.dumps(expected_rows, sort_keys=True), rows
        (context.evidence / "query-result.json").write_text(json.dumps({
            "outcome": "PASS", "client": "OpenCode", "tool": tool, "arguments": step["arguments"], "rowCount": len(rows),
            "columns": columns, "rows": rows,
        }, indent=2) + "\n")
        return rows

    @classmethod
    def run(cls, context, release, broker, scenario_name, prompt, *, server="broker", variables=None,
            warmup_prompt="Prepare the tool catalog."):
        name = scenario_name
        variables = variables or {}
        source = context.root / "deploy/mock-openai-service/source"
        model_id = "e2e-troubleshooting-fixture"
        model = f"fixture/{model_id}"
        scenario_file = f"mockdata/mock-resps-{scenario_name}.json"
        scenario_source = (source / scenario_file).read_text()
        scenario = json.loads(scenario_source)
        steps = scenario["steps"]
        exposures = scenario["tool_names"]
        summary = scenario["message"]["content"]
        warmup = scenario["warmup"]["message"]["content"]
        python = E2EImagesDefinitions.reference("python")
        opencode = E2EImagesDefinitions.reference("opencode")
        for image in (python, opencode):
            release.upload_image(image)
        recorder_volume, recorder, recorder_url = OpenCodeFixture.mcp_recorder(
            release, name, {server: broker}, python,
        )
        config = {
            "model": model,
            "formatter": False,
            "compaction": {"auto": False},
            "providers": {"fixture": {
                "package": "@opencode/ai/providers/openai-compatible", "name": "Workflow Fixture",
                "settings": {"baseURL": "http://127.0.0.1:8080/v1", "apiKey": "fixture"},
                "models": {model_id: {"name": "Workflow Fixture",
                           "capabilities": {"tools": True, "input": ["text"], "output": ["text"]}}},
            }},
            "mcp": {"servers": {server: {"type": "remote", "url": f"{recorder_url}/{server}",
                                             "codemode": False, "protocol": "legacy"}}},
            "permissions": [
                {"action": "*", "resource": "*", "effect": "deny"},
                *({"action": tool, "resource": "*", "effect": "allow"} for tool in exposures.values()),
            ],
        }
        script = """set -eu
mkdir -p "$HOME"
log=/work/opencode-server.log
opencode serve --hostname 127.0.0.1 --port 4096 --print-logs >"$log" 2>&1 &
server=$!
trap 'kill "$server" 2>/dev/null || true; sed "/^server password /d" "$log" >&2' EXIT
for delay in 1 2 3 5 8; do
  if timeout 18 opencode run --server http://127.0.0.1:4096 --model "$FIXTURE_MODEL" --format json \
      "$FIXTURE_WARMUP_PROMPT" >/work/warmup.log 2>&1 &&
     grep -Fq "$FIXTURE_WARMUP" /work/warmup.log; then
    opencode run --server http://127.0.0.1:4096 --model "$FIXTURE_MODEL" --format json "$FIXTURE_PROMPT"
    exit $?
  fi
  sleep "$delay"
done
cat /work/warmup.log >&2
exit 1
"""
        start_model = """import json
import os
import signal
import sys
from http.server import ThreadingHTTPServer
from server import E2EOpenAIModelAPIServer as Model

signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
Model.configure(os.environ["FIXTURE_SCENARIO"], json.loads(os.environ["FIXTURE_VARIABLES"]))
ThreadingHTTPServer(("0.0.0.0", 8080), Model).serve_forever()
"""
        release.apply(
            {"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": name}, "data": {
                "server.py": (source / "server.py").read_text(),
                "scenario.json": scenario_source,
            }},
            {"apiVersion": "batch/v1", "kind": "Job", "metadata": {"name": name},
             "spec": {"backoffLimit": 0, "activeDeadlineSeconds": 165, "template": {"spec": {
                 "restartPolicy": "Never", "automountServiceAccountToken": False, "terminationGracePeriodSeconds": 5,
                 "securityContext": {"runAsUser": 1000, "runAsGroup": 1000, "fsGroup": 1000},
                 "volumes": [recorder_volume, {"name": "work", "emptyDir": {}},
                             {"name": "model", "configMap": {"name": name, "items": [
                     {"key": "server.py", "path": "server.py"},
                     {"key": "scenario.json", "path": scenario_file},
                 ]}}],
                 "initContainers": [recorder, {"name": "model", "image": python, "imagePullPolicy": "Never",
                                     "restartPolicy": "Always", "workingDir": "/fixture",
                                     "command": ["python", "-B", "-c", start_model],
                                     "env": [{"name": "FIXTURE_SCENARIO", "value": scenario_name},
                                             {"name": "FIXTURE_VARIABLES", "value": json.dumps(variables)},
                                             {"name": "MOCK_OPENAI_RECORD_WIRE", "value": "true"}],
                                     "volumeMounts": [{"name": "model", "mountPath": "/fixture", "readOnly": True}],
                                     "startupProbe": {"httpGet": {"port": 8080, "path": "/healthz"}, "periodSeconds": 1}}],
                 "containers": [{"name": "opencode", "image": opencode, "imagePullPolicy": "Never",
                                 "workingDir": "/work", "command": ["/bin/sh", "-c", script],
                                 "volumeMounts": [{"name": "work", "mountPath": "/work"}],
                                 "env": [{"name": key, "value": value} for key, value in {
                                     "HOME": "/work/opencode-home", "FIXTURE_MODEL": model, "FIXTURE_PROMPT": prompt,
                                     "FIXTURE_WARMUP": warmup, "FIXTURE_WARMUP_PROMPT": warmup_prompt,
                                     "OPENCODE_CONFIG_CONTENT": json.dumps(config), "OPENCODE_DISABLE_MODELS_FETCH": "true",
                                     "OPENCODE_DISABLE_AUTOUPDATE": "true", "OPENCODE_PASSWORD": token_urlsafe(24),
                                 }.items()],
                                 "resources": {"requests": {"cpu": "200m", "memory": "256Mi"},
                                               "limits": {"cpu": "1", "memory": "768Mi"}}}],
             }}}},
        )
        try:
            deadline = monotonic() + 180
            while monotonic() < deadline:
                job = json.loads(release.cmd("get", "job", name, "-o", "json", timeout=10))["status"]
                if job.get("succeeded") or job.get("failed"):
                    assert job.get("succeeded") == 1, job
                    break
                sleep(1)
            else:
                raise TimeoutError("OpenCode workflow did not finish")
        finally:
            logs = release.cmd("logs", f"job/{name}", "-c", "opencode", timeout=25)
            (context.evidence / "opencode.jsonl").write_text(logs)
            model_log = release.cmd("logs", f"job/{name}", "-c", "model", timeout=25)
            (context.evidence / "opencode-model.log").write_text(model_log)
            wire = OpenCodeFixture.save_wire_log(model_log, "model_http", context.evidence / "model-http.jsonl")
            mcp_log = release.cmd("logs", f"job/{name}", "-c", "mcp-wire", timeout=25)
            mcp_wire = OpenCodeFixture.save_wire_log(mcp_log, "mcp_http", context.evidence / "mcp-http.jsonl")
        events = [json.loads(line) for line in logs.splitlines() if line.startswith("{")]
        assert any(event["type"] == "text" and summary in event["part"]["text"] for event in events), logs
        calls = [event["part"] for event in events if event["type"] == "tool_use"]
        packets = [record for record in mcp_wire if isinstance(record["request"]["body"], dict)
                   and record["request"]["body"].get("method") == "tools/call"]
        assert len(calls) == len(packets) == len(steps), (calls, packets)
        actions = []
        outputs = []
        escaped = {key: json.dumps(value)[1:-1] for key, value in variables.items()}
        for step, call, packet in zip(steps, calls, packets):
            tool = step["tool"]
            arguments = json.loads(Template(json.dumps(step["arguments"])).safe_substitute(escaped))
            assert call["tool"] == exposures[tool] and call["state"]["input"] == arguments, call
            assert call["state"]["status"] == "completed", call
            params = packet["request"]["body"]["params"]
            assert params["name"] == tool and params["arguments"] == arguments, packet
            reply = packet["response"]
            assert reply["status"] == 200 and not reply["body"]["result"].get("isError"), packet
            actions.append({"id": call["id"], "step": step["id"], "tool": exposures[tool], "arguments": arguments})
            outputs.append(json.loads(call["state"]["output"]))
        receipts = cls.verify_receipts(logs, wire, actions)
        (context.evidence / "tool-receipts.json").write_text(json.dumps(receipts, indent=2) + "\n")
        return outputs
