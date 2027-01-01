"""OpenAI-compatible model fixture for the multi-turn OpenCode recovery session."""

import json
import os
import re
import sys
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from string import Template
from threading import Lock
from time import monotonic, sleep
from urllib.parse import urlsplit
from uuid import uuid4


class E2EOpenAIModelAPIServer(BaseHTTPRequestHandler):
    scenario_directory = Path(__file__).with_name("mockdata")
    model_id = "e2e-troubleshooting-fixture"
    usage = {"prompt_tokens": 16, "completion_tokens": 8, "total_tokens": 24}
    run = {}
    lock = Lock()
    wire_lock = Lock()

    @classmethod
    def configure(cls, name, variables):
        if not isinstance(variables, dict):
            raise ValueError("Scenario variables must be an object")
        if not isinstance(name, str) or not re.fullmatch(r"e2e-[a-z0-9]+(?:-[a-z0-9]+)*", name):
            raise ValueError("Expected an e2e-* scenario name")
        scenario_file = cls.scenario_directory / f"mock-resps-{name}.json"
        if not scenario_file.is_file():
            raise ValueError(f"Unknown scenario: {name}")
        scenario = json.loads(scenario_file.read_text())
        with cls.lock:
            cls.run.clear()
            cls.run.update(
                name=name, scenario=scenario, variables=variables, actions={}, results=[],
                completed=False, last_error=None,
                requests={"warmup": 0, "auxiliary": 0, "matched": 0, "unmatched": 0},
            )

    def send_json(self, status, response):
        data = json.dumps(response).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)
        if getattr(self, "exchange", None) is not None:
            self.exchange["response"] = {"status": status, "contentType": "application/json", "body": response}

    def error(self, status, message):
        self.send_json(status, {"error": {"message": message, "type": "invalid_request_error"}})

    def do_GET(self):
        path = urlsplit(self.path).path
        if path == "/healthz":
            self.send_json(200, {"status": "ok"})
        elif path == "/v1/models":
            self.send_json(200, {"object": "list", "data": [
                {"id": self.model_id, "object": "model", "created": 0, "owned_by": "e2e-autonomy-operations"},
            ]})
        elif path == "/fixture/trace":
            with self.lock:
                actions = self.run.get("actions", {})
                confirmed = len(self.run.get("results", ()))
                trace = {
                    "actions": [actions[turn] for turn in sorted(actions)],
                    "requests": dict(self.run.get("requests", {})),
                    "tool_results": confirmed,
                    "confirmed": [actions[turn]["id"] for turn in range(confirmed)],
                    "completed": self.run.get("completed", False),
                    "summary": self.run.get("summary"),
                    "last_error": self.run.get("last_error"),
                }
            self.send_json(200, trace)
        else:
            self.error(404, "Unknown endpoint")

    def do_POST(self):
        path = urlsplit(self.path).path
        self.exchange = None
        started = monotonic()
        try:
            raw = self.rfile.read(int(self.headers["Content-Length"]))
            if path == "/v1/chat/completions" and os.getenv("MOCK_OPENAI_RECORD_WIRE") == "true":
                self.exchange = {"event": "model_http", "scenario": self.run.get("name"), "request": {
                    "method": "POST", "path": path, "contentType": self.headers.get("Content-Type"),
                    "accept": self.headers.get("Accept"), "body": raw.decode(errors="replace"),
                }}
            body = json.loads(raw)
            if self.exchange is not None:
                self.exchange["request"]["body"] = body
            if path == "/fixture/scenario":
                self.configure(body["name"], body.get("variables", {}))
                self.send_json(201, {"status": "ready"})
                return
            if path != "/v1/chat/completions":
                self.error(404, "Unknown endpoint")
                return
            message, finish, delay = self.next_message(body)
            if delay:
                sleep(delay)
            self.completion(body, message, finish)
        except (TypeError, ValueError, KeyError) as error:
            with self.lock:
                if "requests" in self.run:
                    self.run["last_error"] = str(error)
            self.error(400, str(error))
        finally:
            if self.exchange is not None:
                self.exchange["durationMs"] = round((monotonic() - started) * 1000, 2)
                payload = json.dumps(self.exchange)
                with self.wire_lock:
                    # Keep each CRI log line well below the container log record limit.
                    for offset in range(0, len(payload), 1500):
                        line = {"event": "model_http", "offset": offset, "payload": payload[offset:offset + 1500],
                                "last": offset + 1500 >= len(payload)}
                        sys.stdout.write(json.dumps(line) + "\n")
                        sys.stdout.flush()

    @staticmethod
    def text(content):
        if isinstance(content, str):
            return content
        if isinstance(content, list):
            return "".join(part.get("text", "") for part in content
                           if isinstance(part, dict) and part.get("type") == "text")
        return json.dumps(content) if content is not None else ""

    def prompt_variables(self, scenario, messages, tools):
        requests = self.run["requests"]
        instructions = "\n".join(self.text(message.get("content")) for message in messages
                              if message["role"] in {"system", "developer"})
        if not tools:
            for auxiliary in scenario.get("auxiliary", []):
                if re.search(auxiliary["instruction_pattern"], instructions):
                    requests["auxiliary"] += 1
                    return None, auxiliary["message"]
        warmup = scenario.get("warmup")
        for message in reversed(messages):
            if message["role"] != "user":
                continue
            prompt = self.text(message.get("content"))
            if match := re.search(scenario["prompt_pattern"], prompt):
                variables = self.run["variables"].copy()
                for name, value in match.groupdict().items():
                    if value is None:
                        continue
                    if name == "workload":
                        expected = (variables["deployment"], variables["pod_name"], variables.get("jm_pod"))
                    elif name == "pod_name":
                        expected = (variables["pod_name"], variables.get("jm_pod"))
                    else:
                        expected = (variables.get(name, value),)
                    if value not in expected:
                        requests["unmatched"] += 1
                        raise ValueError(f"Prompt {name} does not match the configured scenario")
                    if name != "pod_name":
                        variables[name] = value
                requests["matched"] += 1
                return variables, None
            if warmup and re.search(warmup["prompt_pattern"], prompt):
                requests["warmup"] += 1
                required = {self.tool_name(scenario, step) for step in scenario["steps"]}
                if not required.issubset(tools):
                    return None, warmup["pending_message"]
                return None, warmup["message"]
        requests["unmatched"] += 1
        raise ValueError("Prompt does not match the configured scenario")

    def results(self, messages):
        results = []
        pending = None
        issued = self.run["actions"]
        for message in messages:
            if message["role"] == "assistant":
                calls = message.get("tool_calls") or []
                if not calls:
                    continue
                turn = len(results)
                if pending or len(calls) != 1 or turn not in issued:
                    raise ValueError(f"Unexpected assistant tool call at turn {turn}")
                expected = issued[turn]
                call = calls[0]
                function = call.get("function", {})
                if (call.get("id") != expected["id"] or call.get("type") != "function"
                        or function.get("name") != expected["tool"]
                        or json.loads(function.get("arguments", "null")) != expected["arguments"]):
                    raise ValueError(f"Tool call at {expected['step']} does not match the issued ID, name, or arguments")
                pending = expected
            elif message["role"] == "tool":
                if not pending or message.get("tool_call_id") != pending["id"]:
                    raise ValueError(f"Tool result at turn {len(results)} does not follow its issued assistant call")
                results.append(self.text(message.get("content")))
                pending = None
        if pending:
            raise ValueError(f"Missing result for {pending['step']}")
        saved = self.run["results"]
        if len(results) < len(saved):
            raise ValueError("Troubleshooting history omitted previously confirmed results")
        if results[:len(saved)] != saved:
            raise ValueError("Troubleshooting history changed a previously confirmed result")
        return results

    @classmethod
    def next_step(cls, steps, results, variables):
        positions = {step["id"]: index for index, step in enumerate(steps)}
        attempts = {}
        delay = 0
        index = 0
        for result in results:
            if index == len(steps):
                raise ValueError("Unexpected tool result after completing the scenario")
            step = steps[index]
            repeat = step.get("repeat_until")
            if repeat and not re.search(repeat["pattern"], result):
                attempts[index] = attempts.get(index, 0) + 1
                if attempts[index] >= repeat["max_attempts"]:
                    raise ValueError(repeat["message"])
                delay = repeat.get("delay_seconds", 0)
                index = positions[repeat.get("from", step["id"])]
                continue
            for condition in step.get("expect", []):
                pattern = Template(condition["pattern"]).safe_substitute({key: re.escape(value) for key, value in variables.items()})
                match = re.search(pattern, result)
                if bool(match) == condition.get("absent", False):
                    raise ValueError(condition["message"])
                if capture := condition.get("capture"):
                    variables[capture] = match[condition.get("group", 0)]
            if inventory := step.get("expect_paths"):
                project_prefix = variables["project_root"] + "/"
                listed = {line.strip().removeprefix(project_prefix).removeprefix("./") for line in result.splitlines()}
                missing = set(variables[inventory].splitlines()) - listed
                if missing:
                    raise ValueError(f"Incomplete project listing at {step['id']}: missing {', '.join(sorted(missing))}")
            if key := step.get("capture_source_sha256"):
                source = cls.render_arguments(step["arguments"]["content"], variables)
                variables[key] = sha256(source.encode()).hexdigest()
            index += 1
            delay = 0
        return index, delay

    @staticmethod
    def tool_name(scenario, step):
        name = step["tool"]
        return scenario["tool_names"].get(name, name)

    def next_message(self, body):
        messages = body["messages"]
        tools = {entry["function"]["name"] for entry in body.get("tools") or [] if entry["type"] == "function"}
        with self.lock:
            if not self.run:
                raise ValueError("Troubleshooting fixture has not been configured")
            scenario = self.run["scenario"]
            if body["model"] != self.model_id:
                raise ValueError("Request did not select the configured fixture model")
            variables, message = self.prompt_variables(scenario, messages, tools)
            if message is not None:
                return message, "stop", 0
            results = self.results(messages)
            steps = scenario["steps"]
            index, delay = self.next_step(steps, results, variables)
            turn = len(results)
            self.run["results"] = results
            if index == len(steps):
                self.run["completed"] = True
                self.run["summary"] = scenario["message"]["content"]
                return scenario["message"], "stop", 0

            step = steps[index]
            name = self.tool_name(scenario, step)
            if name not in tools:
                raise ValueError(f"OpenCode tool {name} is missing at {step['id']}")
            arguments = self.render_arguments(step["arguments"], variables)
            action = {"id": f"call_{self.run['name']}_{turn}", "step": step["id"], "tool": name, "arguments": arguments}
            if self.run["actions"].setdefault(turn, action) != action:
                raise ValueError("Repeated request changed the planned tool call")
        return {"role": "assistant", "content": step.get("note"), "tool_calls": [{
            "id": action["id"], "type": "function",
            "function": {"name": name, "arguments": json.dumps(arguments)},
        }]}, "tool_calls", delay

    @classmethod
    def render_arguments(cls, value, variables):
        if isinstance(value, str):
            return Template(value).substitute(variables)
        if isinstance(value, dict):
            return {key: cls.render_arguments(item, variables) for key, item in value.items()}
        if isinstance(value, list):
            return [cls.render_arguments(item, variables) for item in value]
        return value

    @staticmethod
    def completion_deltas(message):
        yield {"role": "assistant", "content": ""}
        content = message.get("content") or ""
        for position in range(0, len(content), 64):
            yield {"content": content[position:position + 64]}
        for index, call in enumerate(message.get("tool_calls", [])):
            function = call["function"]
            yield {"tool_calls": [{"index": index, "id": call["id"], "type": "function",
                                   "function": {"name": function["name"], "arguments": ""}}]}
            arguments = function["arguments"]
            for position in range(0, len(arguments), 64):
                yield {"tool_calls": [{"index": index, "function": {"arguments": arguments[position:position + 64]}}]}

    def completion(self, body, message, finish):
        response = {"id": f"chatcmpl-e2e-autonomy-operations-{uuid4().hex[:16]}", "created": 0, "model": body["model"]}
        usage = self.usage
        if not body.get("stream"):
            self.send_json(200, {**response, "object": "chat.completion", "usage": usage,
                                 "choices": [{"index": 0, "message": message, "finish_reason": finish}]})
            return
        chunks = [{"index": 0, "delta": delta, "finish_reason": None}
                  for delta in self.completion_deltas(message)]
        chunks.append({"index": 0, "delta": {}, "finish_reason": finish})
        frames = [dict(response, object="chat.completion.chunk", choices=[chunk]) for chunk in chunks]
        if (body.get("stream_options") or {}).get("include_usage"):
            frames.append(dict(response, object="chat.completion.chunk", choices=[], usage=usage))
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Cache-Control", "no-cache")
        self.end_headers()
        sent = []
        if self.exchange is not None:
            self.exchange["response"] = {"status": 200, "contentType": "text/event-stream", "frames": sent,
                                         "done": False}
        for frame in frames:
            self.wfile.write(("data: " + json.dumps(frame) + "\n\n").encode())
            self.wfile.flush()
            if self.exchange is not None:
                sent.append(frame)
        self.wfile.write(b"data: [DONE]\n\n")
        if self.exchange is not None:
            self.exchange["response"]["done"] = True


if __name__ == "__main__":
    ThreadingHTTPServer(("0.0.0.0", 8080), E2EOpenAIModelAPIServer).serve_forever()
