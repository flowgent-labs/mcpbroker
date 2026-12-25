"""Deterministic Chat Completions provider for the OpenCode troubleshooting session."""

import json
import re
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from string import Template
from threading import Lock
from time import sleep


class TroubleshootingModel(BaseHTTPRequestHandler):
    responses = json.loads(Path(__file__).with_name("mock-resps.json").read_text())
    run = {}
    lock = Lock()

    def send_json(self, status, response):
        data = json.dumps(response).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path == "/healthz":
            self.send_json(200, {"status": "ok"})
        elif self.path == "/v1/models":
            self.send_json(200, self.responses["models"])
        elif self.path == "/fixture/trace":
            with self.lock:
                actions = self.run.get("actions", {})
                trace = {"actions": [actions[stage] for stage in sorted(actions)],
                         "requests": dict(self.run.get("requests", {})),
                         "tool_results": self.run.get("tool_results", 0),
                         "completed": self.run.get("completed", False)}
            self.send_json(200, trace)
        else:
            self.send_json(404, {"error": {"message": "Unknown endpoint", "type": "invalid_request_error"}})

    def do_POST(self):
        try:
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            if self.path == "/fixture/scenario":
                scenario = self.responses["scenarios"][body["name"]]
                variables = body.get("variables", {})
                if not isinstance(variables, dict):
                    raise ValueError("Scenario variables must be an object")
                with self.lock:
                    self.run.clear()
                    self.run.update(scenario=scenario, variables=variables, actions={}, tool_results=0, completed=False,
                                    requests={"warmup": 0, "matched": 0, "unmatched": 0})
                self.send_json(201, {"status": "ready"})
                return
            if self.path != "/v1/chat/completions":
                self.send_json(404, {"error": {"message": "Unknown endpoint", "type": "invalid_request_error"}})
                return
            message, finish = self.next_message(body)
            self.completion(body, message, finish)
        except (TypeError, ValueError, KeyError) as error:
            self.send_json(400, {"error": {"message": str(error), "type": "invalid_request_error"}})

    def next_message(self, body):
        messages = body["messages"]
        results = [str(message.get("content", "")) for message in messages if message["role"] == "tool"]
        tools = {entry["function"]["name"] for entry in body.get("tools", []) if entry["type"] == "function"}
        with self.lock:
            if not self.run:
                raise ValueError("Troubleshooting fixture has not been configured")
            scenario = self.run["scenario"]
            warmup = scenario.get("warmup")
            requests = self.run["requests"]
            match = None
            for message in reversed(messages):
                if message["role"] != "user":
                    continue
                prompt = message["content"]
                if isinstance(prompt, list):
                    prompt = "".join(part["text"] for part in prompt if part["type"] == "text")
                if not isinstance(prompt, str):
                    continue
                match = re.search(scenario["prompt_pattern"], prompt)
                if match:
                    break
                if warmup and re.search(warmup["prompt_pattern"], prompt):
                    requests["warmup"] += 1
                    return warmup["message"], "stop"
            if not match:
                requests["unmatched"] += 1
                raise ValueError("Prompt does not match the configured scenario")
            variables = self.run["variables"].copy()
            for name, value in match.groupdict().items():
                if value is None:
                    continue
                if value != variables.get(name, value):
                    requests["unmatched"] += 1
                    raise ValueError(f"Prompt {name} does not match the configured scenario")
                variables[name] = value
            requests["matched"] += 1

            stage = len(results)
            self.run["tool_results"] = max(self.run["tool_results"], stage)
            steps = scenario["steps"]
            if stage < len(steps):
                step = steps[stage]
            else:
                step = steps[-1]
                repeat = step.get("repeat_until")
                if repeat is None or re.search(repeat["pattern"], results[-1]):
                    self.run["completed"] = True
                    return scenario["message"], "stop"
                if stage - len(steps) + 1 >= repeat["max_attempts"]:
                    raise ValueError(repeat["message"])
                sleep(repeat.get("delay_seconds", 0))

            for condition in step.get("requires", []):
                match = re.search(condition["pattern"], results[condition["result"]])
                if not match:
                    raise ValueError(condition["message"])
                if "capture" in condition:
                    variables[condition["capture"]] = match[0]
            suffix = step["tool"]
            name = next((name for name in sorted(tools) if name == suffix or name.endswith("_" + suffix)), None)
            if name is None:
                raise ValueError(f"OpenCode did not expose required tool {suffix}; available tools: {', '.join(sorted(tools))}")
            arguments = self.render_arguments(step["arguments"], variables)
            self.run["actions"][stage] = {"tool": name, "arguments": arguments}

        return {"role": "assistant", "content": None, "tool_calls": [{
            "id": f"call_troubleshooting_{stage}", "type": "function",
            "function": {"name": name, "arguments": json.dumps(arguments)},
        }]}, "tool_calls"

    @classmethod
    def render_arguments(cls, value, variables):
        if isinstance(value, str):
            return Template(value).substitute(variables)
        if isinstance(value, dict):
            return {key: cls.render_arguments(item, variables) for key, item in value.items()}
        if isinstance(value, list):
            return [cls.render_arguments(item, variables) for item in value]
        return value

    def completion(self, body, message, finish):
        metadata = self.responses["completion"]
        response = {"id": metadata["id"], "created": metadata["created"], "model": body["model"]}
        usage = metadata["usage"]
        if not body.get("stream"):
            self.send_json(200, {**response, "object": "chat.completion", "usage": usage,
                                 "choices": [{"index": 0, "message": message, "finish_reason": finish}]})
            return
        delta = dict(message)
        if "tool_calls" in delta:
            delta["tool_calls"] = [{"index": index, **call} for index, call in enumerate(delta["tool_calls"])]
        chunks = [{"index": 0, "delta": delta, "finish_reason": None},
                  {"index": 0, "delta": {}, "finish_reason": finish}]
        frames = [dict(response, object="chat.completion.chunk", choices=[chunk]) for chunk in chunks]
        if (body.get("stream_options") or {}).get("include_usage"):
            frames.append(dict(response, object="chat.completion.chunk", choices=[], usage=usage))
        data = ("".join("data: " + json.dumps(frame) + "\n\n" for frame in frames) + "data: [DONE]\n\n").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


if __name__ == "__main__":
    ThreadingHTTPServer(("0.0.0.0", 8080), TroubleshootingModel).serve_forever()
