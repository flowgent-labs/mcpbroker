import json
import unittest
from hashlib import sha256
from http.server import ThreadingHTTPServer
from threading import Thread
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from server import E2EOpenAIModelAPIServer


class E2EOpenAIModelAPIServerTest(unittest.TestCase):
    namespace = "troubleshooting-run-a81"
    deployment = "payments-etl"
    pod = "payments-etl-9b4a-jqpkl"
    jm_pod = "payments-etl-9b4a-vdd82"
    prefix = "Please help me troubleshoot the failed Flink job"
    project_root = "/work/use-cases/autonomy-operations/deploy/mock-etl-flink/source"
    source_dir = "src/main/java/io/mcpbroker/e2e/autonomy_operations"
    project_files = (
        "pom.xml", "repair-request.md", f"{source_dir}/VisitGrowthFlinkJobV1.java",
        f"{source_dir}/source/ClickhouseSource.java", f"{source_dir}/sink/ClickhouseSink.java",
    )
    glob_arguments = {"path": ".", "pattern": "{pom.xml,repair-request.md,src/**/*}", "limit": 100}
    tools = ["glob", "read", "write", "shell", "cloud_gcp_log_download", "webfetch",
             "flink_k8s_flink_deployment_list", "flink_k8s_flink_deployment_apply", "warehouse_run_query"]

    def setUp(self):
        server = ThreadingHTTPServer(("127.0.0.1", 0), E2EOpenAIModelAPIServer)
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(server.server_close)
        self.addCleanup(thread.join)
        self.addCleanup(server.shutdown)
        self.url = f"http://127.0.0.1:{server.server_port}"
        self.request("/fixture/scenario", {
            "name": "e2e-flink-troubleshooting",
            "variables": {"namespace": self.namespace, "deployment": self.deployment, "pod_name": self.pod, "jm_pod": self.jm_pod,
                          "repair": "Zml4dHVyZS1yZXBhaXI=", "project_inventory": "\n".join(self.project_files),
                          "project_root": self.project_root},
        }, expected=201)

    def request(self, path, body=None, expected=200):
        request = Request(self.url + path, None if body is None else json.dumps(body).encode(),
                          {"Content-Type": "application/json"})
        try:
            response = urlopen(request, timeout=5)
        except HTTPError as error:
            response = error
        with response:
            self.assertEqual(response.status, expected)
            return response.read()

    def completion(self, content, expected=200, stream=False, tools=None):
        return self.chat([{"role": "user", "content": content}], expected, stream, tools)

    def chat(self, messages, expected=200, stream=False, tools=None):
        return self.request("/v1/chat/completions", {
            "model": "e2e-troubleshooting-fixture",
            "messages": messages,
            "tools": [{"type": "function", "function": {"name": name}}
                      for name in (self.tools if tools is None else tools)],
            "stream": stream,
        }, expected=expected)

    def test_accepts_runtime_workload_names_and_text_parts(self):
        workload = f"{self.namespace}/{self.deployment}"
        response = json.loads(self.completion(f"{self.prefix}: {workload}/{self.pod}"))
        call = response["choices"][0]["message"]["tool_calls"][0]["function"]
        self.assertEqual(call["name"], "glob")
        self.assertEqual(json.loads(call["arguments"]), self.glob_arguments)

        for prompt in (workload, f"{self.namespace}/{self.pod}", f"{self.namespace}/{self.jm_pod}",
                       f"{self.prefix}: `{workload}`"):
            with self.subTest(prompt=prompt):
                choice = json.loads(self.completion(prompt))["choices"][0]
                self.assertEqual(choice["message"]["tool_calls"][0]["function"]["name"], "glob")

        data = self.completion([
            {"type": "text", "text": f"<context>Use the available tools.</context>\n{self.prefix}:\n"},
            {"type": "text", "text": f"{workload}/{self.pod}. Start by checking the error logs."},
        ], stream=True)
        self.assertTrue(data.endswith(b"data: [DONE]\n\n"))
        self.assertIn(b'"name": "glob"', data)

    def test_keeps_warmup_distinct_and_rejects_other_workloads(self):
        warmup = json.loads(self.completion("Prepare the troubleshooting tool catalog.\n<context>Session setup</context>"))
        self.assertEqual(warmup["choices"][0]["finish_reason"], "stop")
        self.assertIn("initialized", warmup["choices"][0]["message"]["content"])
        pending = json.loads(self.completion("Prepare the troubleshooting tool catalog.", tools=["read"]))
        self.assertIn("Waiting", pending["choices"][0]["message"]["content"])
        for prompt in (
            self.prefix,
            f"{self.prefix}: {self.namespace}/some-other-job",
            f"{self.prefix}: another-namespace/{self.deployment}/{self.pod}",
            f"{self.prefix}: {self.namespace}/{self.deployment}/another-pod",
        ):
            with self.subTest(prompt=prompt):
                self.completion(prompt, expected=400)

        trace = json.loads(self.request("/fixture/trace"))
        self.assertEqual(trace, {"actions": [], "confirmed": [],
                                 "requests": {"warmup": 2, "auxiliary": 0, "matched": 0, "unmatched": 4},
                                 "tool_results": 0, "completed": False, "summary": None,
                                 "last_error": "Prompt pod_name does not match the configured scenario"})

    def test_validates_all_turns_through_repair_and_summary(self):
        messages = [{"role": "user", "content": f"{self.prefix}: {self.namespace}/{self.deployment}/{self.pod}"}]
        turns = [
            ("glob", "\n".join(f"{self.project_root}/{path}" for path in self.project_files)),
            ("read", "ClickhouseSource.growthRate(snapshot); return Long.parseLong(value);"),
            ("cloud_gcp_log_download", "https://broker.example/mcp/gcp-log-query?artifact=failed"),
            ("webfetch", "VISIT_DELTA_TYPE_MISMATCH"),
            ("flink_k8s_flink_deployment_list", json.dumps([{"name": self.deployment, "job_state": "FAILED"}])),
            ("read", "Repair request: visit growth V2\nWrite VisitGrowthFlinkJobV2.java. Keep V1 unchanged."),
            ("write", "Wrote file successfully."),
            ("shell", "BUILD SUCCESS: website-growth-v2.jar\n[INFO] Building jar: /work/target/website-growth-v2.jar"),
            ("shell", '{"name":"jobs/website-growth-v2.jar","size":"1234"}'),
            ("flink_k8s_flink_deployment_apply", '{"exit_code":0,"stdout":"configured"}'),
            ("flink_k8s_flink_deployment_list", '[{"job_state":"RECONCILING"}]'),
            ("flink_k8s_flink_deployment_list", '[{"job_state":"FINISHED","lifecycle_state":"STABLE"}]'),
            ("cloud_gcp_log_download", "https://broker.example/mcp/gcp-log-query?artifact=empty"),
            ("webfetch", "[]"),
            ("cloud_gcp_log_download", "https://broker.example/mcp/gcp-log-query?artifact=recovered"),
            ("webfetch", '[{"textPayload":"VISIT_GROWTH_V2_STARTED"}]'),
            ("warehouse_run_query", '[[1, 12, 9600], [2, 12, 12000]]'),
            ("warehouse_run_query", '[[0.25]]'),
        ]

        self.assertEqual(json.loads(self.chat(messages))["choices"][0]["message"]["tool_calls"][0]["function"]["name"], "glob")
        source_sha = None
        for tool, result in turns:
            choice = json.loads(self.chat(messages))["choices"][0]
            self.assertEqual(choice["finish_reason"], "tool_calls")
            call = choice["message"]["tool_calls"][0]
            self.assertEqual(call["function"]["name"], tool)
            if tool == "write":
                invocation = json.loads(call["function"]["arguments"])
                self.assertEqual(invocation["path"], f"{self.source_dir}/VisitGrowthFlinkJobV2.java")
                self.assertIn("VISIT_GROWTH_V2_STARTED", invocation["content"])
                source_sha = sha256(invocation["content"].encode()).hexdigest()
                streamed = self.chat(messages, stream=True)
                frames = self.stream_frames(streamed)
                arguments = "".join(chunk["function"]["arguments"] for chunk in self.stream_calls(frames))
                self.assertEqual(json.loads(arguments), invocation)
            messages.append(choice["message"])
            messages.append({"role": "tool", "content": result, "tool_call_id": call["id"]})
            if result.startswith("BUILD SUCCESS"):
                self.assertIsNotNone(source_sha)
                self.assertEqual(json.loads(call["function"]["arguments"])["command"],
                                 "./.fixture/repair mvn -Djob.version=v2 clean package")
                error = json.loads(self.chat(messages, expected=400))["error"]["message"]
                self.assertIn("exact Java source", error)
                messages[-1]["content"] = "javac: compilation failed"
                error = json.loads(self.chat(messages, expected=400))["error"]["message"]
                self.assertIn("build did not succeed", error)
                messages[-1]["content"] = f"SOURCE SHA256: {source_sha}\n{result}"
        final = json.loads(self.chat(messages))["choices"][0]
        self.assertEqual(final["finish_reason"], "stop")
        self.assertIn("25% growth", final["message"]["content"])
        trace = json.loads(self.request("/fixture/trace"))
        self.assertTrue(trace["completed"])
        self.assertEqual(trace["summary"], final["message"]["content"])
        self.assertEqual(trace["tool_results"], len(turns))
        self.assertEqual([action["tool"] for action in trace["actions"]], [tool for tool, _ in turns])
        self.assertEqual(trace["confirmed"], [action["id"] for action in trace["actions"]])

    def test_rejects_fabricated_and_changed_tool_history(self):
        user = {"role": "user", "content": f"{self.namespace}/{self.deployment}"}
        original = json.loads(self.chat([user]))["choices"][0]["message"]
        receipt = {"role": "tool", "content": "\n".join(self.project_files), "tool_call_id": original["tool_calls"][0]["id"]}
        self.chat([user, receipt], expected=400)
        self.chat([user, {**original, "tool_calls": [*original["tool_calls"], original["tool_calls"][0]]}, receipt], expected=400)
        modified = json.loads(json.dumps(original))
        modified["tool_calls"][0]["function"]["arguments"] = '{"path":"different.java"}'
        self.chat([user, modified, receipt], expected=400)
        self.chat([user, original, {**receipt, "tool_call_id": receipt["tool_call_id"] + "_wrong"}], expected=400)
        self.chat([user, original], expected=400)
        self.chat([user, original, {**receipt, "content": receipt["content"] + "\nVisitGrowthFlinkJobV2.java"}], expected=400)
        first = json.loads(self.chat([user, original, receipt]))["choices"][0]
        retry = json.loads(self.chat([user, original, receipt]))["choices"][0]
        self.assertEqual(first, retry)
        self.chat([user], expected=400)
        self.chat([user, original, {**receipt, "content": "VisitGrowthFlinkJobV1.java\nchanged"}], expected=400)
        self.assertEqual(json.loads(self.request("/fixture/trace"))["confirmed"], [receipt["tool_call_id"]])

    def test_requires_the_full_project_listing_before_reading_v1(self):
        user = {"role": "user", "content": f"{self.namespace}/{self.deployment}"}
        call = json.loads(self.chat([user]))["choices"][0]["message"]
        partial = {"role": "tool", "tool_call_id": call["tool_calls"][0]["id"],
                   "content": "\n".join(self.project_files[:-1])}
        error = json.loads(self.chat([user, call, partial], expected=400))["error"]["message"]
        self.assertIn("Incomplete project listing", error)
        self.assertIn("sink/ClickhouseSink.java", error)
        complete = {**partial, "content": "\n".join(f"./{path}" for path in self.project_files)}
        truncated = {**complete, "content": complete["content"] + "\n(Results are truncated: showing first 5 results.)"}
        error = json.loads(self.chat([user, call, truncated], expected=400))["error"]["message"]
        self.assertIn("truncated project listing", error)
        wrong_root = {**partial, "content": "\n".join(f"/work/{path}" for path in self.project_files)}
        error = json.loads(self.chat([user, call, wrong_root], expected=400))["error"]["message"]
        self.assertIn("did not include V1 with its package path", error)
        self.assertEqual(json.loads(self.request("/fixture/trace"))["confirmed"], [])
        read = json.loads(self.chat([user, call, complete]))["choices"][0]["message"]["tool_calls"][0]["function"]
        self.assertEqual(read["name"], "read")
        self.assertEqual(json.loads(read["arguments"]), {"path": f"{self.source_dir}/VisitGrowthFlinkJobV1.java"})

    @staticmethod
    def stream_frames(data):
        return [json.loads(line[6:]) for line in data.decode().splitlines()
                if line.startswith("data: ") and line != "data: [DONE]"]

    @staticmethod
    def stream_calls(frames):
        return [call for frame in frames for choice in frame["choices"] for call in choice["delta"].get("tool_calls", [])]

    def test_chat_completion_stream_splits_tool_arguments_and_finishes_with_usage(self):
        data = self.request("/v1/chat/completions", {
            "model": "e2e-troubleshooting-fixture",
            "messages": [{"role": "user", "content": f"{self.prefix}: {self.namespace}/{self.deployment}/{self.pod}"}],
            "tools": [{"type": "function", "function": {"name": "glob"}}],
            "stream": True,
            "stream_options": {"include_usage": True},
        })
        frames = self.stream_frames(data)
        self.assertTrue(data.endswith(b"data: [DONE]\n\n"))
        self.assertEqual(frames[0]["choices"][0]["delta"]["role"], "assistant")
        calls = self.stream_calls(frames)
        self.assertEqual(calls[0]["function"]["name"], "glob")
        self.assertEqual(json.loads("".join(call["function"]["arguments"] for call in calls)), self.glob_arguments)
        self.assertEqual(frames[-2]["choices"][0]["finish_reason"], "tool_calls")
        self.assertEqual(frames[-1]["choices"], [])
        self.assertIn("total_tokens", frames[-1]["usage"])

    def test_title_request_does_not_advance_recovery_or_count_as_a_tool_result(self):
        reply = json.loads(self.request("/v1/chat/completions", {
            "model": "e2e-troubleshooting-fixture",
            "messages": [{"role": "system", "content": "Generate a concise title for this session."},
                         {"role": "user", "content": f"{self.prefix}: {self.namespace}/{self.deployment}/{self.pod}"}],
        }))
        self.assertEqual(reply["choices"][0]["finish_reason"], "stop")
        trace = json.loads(self.request("/fixture/trace"))
        self.assertEqual(trace["requests"]["auxiliary"], 1)
        self.assertEqual(trace["tool_results"], 0)
        self.assertEqual(trace["actions"], [])


if __name__ == "__main__":
    unittest.main()
