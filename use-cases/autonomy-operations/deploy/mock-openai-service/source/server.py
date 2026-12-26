"""OpenAI-compatible model fixture for the multi-turn OpenCode recovery session."""

import json
import re
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from string import Template
from threading import Lock
from time import sleep
from urllib.parse import urlsplit
from uuid import uuid4


class E2EOpenAIModelAPIServer(BaseHTTPRequestHandler):
    responses = json.loads(Path(__file__).with_name("mock-resps.json").read_text())
    run = {}
    lock = Lock()
    call_id = re.compile(r"call_troubleshooting_(\d+)")

    def send_json(self, status, response):
        data = json.dumps(response).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def error(self, status, message):
        self.send_json(status, {"error": {"message": message, "type": "invalid_request_error"}})

    def do_GET(self):
        path = urlsplit(self.path).path
        if path == "/healthz":
            self.send_json(200, {"status": "ok"})
        elif path == "/v1/models":
            self.send_json(200, self.responses["models"])
        elif path == "/fixture/trace":
            with self.lock:
                actions = self.run.get("actions", {})
                trace = {
                    "actions": [actions[turn] for turn in sorted(actions)],
                    "requests": dict(self.run.get("requests", {})),
                    "tool_results": self.run.get("tool_results", 0),
                    "completed": self.run.get("completed", False),
                    "last_error": self.run.get("last_error"),
                }
            self.send_json(200, trace)
        else:
            self.error(404, "Unknown endpoint")

    def do_POST(self):
        path = urlsplit(self.path).path
        try:
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            if path == "/fixture/scenario":
                scenario = self.responses["scenarios"][body["name"]]
                variables = body.get("variables", {})
                if not isinstance(variables, dict):
                    raise ValueError("Scenario variables must be an object")
                with self.lock:
                    self.run.clear()
                    self.run.update(
                        scenario=scenario, variables=variables, actions={}, tool_results=0,
                        completed=False, last_error=None,
                        requests={"warmup": 0, "auxiliary": 0, "matched": 0, "unmatched": 0},
                    )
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
                    if value != variables.get(name, value):
                        requests["unmatched"] += 1
                        raise ValueError(f"Prompt {name} does not match the configured scenario")
                    variables[name] = value
                requests["matched"] += 1
                return variables, None
            if warmup and re.search(warmup["prompt_pattern"], prompt):
                requests["warmup"] += 1
                return None, warmup["message"]
        requests["unmatched"] += 1
        raise ValueError("Prompt does not match the configured scenario")

    @classmethod
    def results(cls, messages):
        calls = set()
        results = {}
        for message in messages:
            if message["role"] == "assistant":
                calls.update(call["id"] for call in message.get("tool_calls") or [])
            if message["role"] != "tool":
                continue
            key = message.get("tool_call_id", "")
            match = cls.call_id.fullmatch(key)
            if match:
                if key not in calls:
                    raise ValueError("Tool result has no matching assistant call")
                turn = int(match[1])
                result = cls.text(message.get("content"))
                if turn in results and results[turn] != result:
                    raise ValueError("Conflicting results for a tool call")
                results[turn] = result
        if sorted(results) != list(range(len(results))):
            raise ValueError("Troubleshooting tool results have gaps")
        return [results[turn] for turn in range(len(results))]

    @staticmethod
    def next_step(steps, results):
        completed = []
        attempts = 0
        for result in results:
            if len(completed) == len(steps):
                raise ValueError("Unexpected tool result after completing the scenario")
            repeat = steps[len(completed)].get("repeat_until")
            if repeat and not re.search(repeat["pattern"], result):
                attempts += 1
                if attempts >= repeat["max_attempts"]:
                    raise ValueError(repeat["message"])
            else:
                completed.append(result)
                attempts = 0
        return completed, attempts

    def next_message(self, body):
        messages = body["messages"]
        tools = {entry["function"]["name"] for entry in body.get("tools") or [] if entry["type"] == "function"}
        with self.lock:
            if not self.run:
                raise ValueError("Troubleshooting fixture has not been configured")
            scenario = self.run["scenario"]
            variables, message = self.prompt_variables(scenario, messages, tools)
            if message is not None:
                return message, "stop", 0
            results = self.results(messages)
            steps = scenario["steps"]
            completed, attempts = self.next_step(steps, results)
            turn = len(results)
            self.run["tool_results"] = max(self.run["tool_results"], turn)
            if len(completed) == len(steps):
                self.run["completed"] = True
                return scenario["message"], "stop", 0

            step = steps[len(completed)]
            for condition in step.get("requires", []):
                match = re.search(condition["pattern"], completed[condition["result"]])
                if not match:
                    raise ValueError(condition["message"])
                if "capture" in condition:
                    variables[condition["capture"]] = match[0]
            suffix = step["tool"]
            matches = sorted(name for name in tools if name == suffix or name.endswith("_" + suffix))
            if len(matches) != 1:
                raise ValueError(f"Expected one OpenCode tool for {suffix}; available tools: {', '.join(sorted(tools))}")
            name = matches[0]
            arguments = self.render_arguments(step["arguments"], variables)
            action = {"step": step["id"], "tool": name, "arguments": arguments}
            if self.run["actions"].setdefault(turn, action) != action:
                raise ValueError("Repeated request changed the planned tool call")
            delay = step["repeat_until"].get("delay_seconds", 0) if attempts else 0
        return {"role": "assistant", "content": None, "tool_calls": [{
            "id": f"call_troubleshooting_{turn}", "type": "function",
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
        for index, call in enumerate(message.get("tool_calls", [])):
            function = call["function"]
            yield {"tool_calls": [{"index": index, "id": call["id"], "type": "function",
                                   "function": {"name": function["name"], "arguments": ""}}]}
            arguments = function["arguments"]
            for position in range(0, len(arguments), 64):
                yield {"tool_calls": [{"index": index, "function": {"arguments": arguments[position:position + 64]}}]}
        content = message.get("content") or ""
        for position in range(0, len(content), 64):
            yield {"content": content[position:position + 64]}

    def completion(self, body, message, finish):
        metadata = self.responses["completion"]
        response = {"id": f'{metadata["id"]}-{uuid4().hex[:16]}', "created": metadata["created"], "model": body["model"]}
        usage = metadata["usage"]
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
        for frame in frames:
            self.wfile.write(("data: " + json.dumps(frame) + "\n\n").encode())
            self.wfile.flush()
        self.wfile.write(b"data: [DONE]\n\n")


if __name__ == "__main__":
    ThreadingHTTPServer(("0.0.0.0", 8080), E2EOpenAIModelAPIServer).serve_forever()
