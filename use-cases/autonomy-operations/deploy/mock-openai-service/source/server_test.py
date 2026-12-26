import json
import unittest
from http.server import ThreadingHTTPServer
from threading import Thread
from urllib.error import HTTPError
from urllib.request import Request, urlopen

from server import E2EOpenAIModelAPIServer


class E2EOpenAIModelAPIServerTest(unittest.TestCase):
    namespace = "troubleshooting-run-a81"
    deployment = "payments-etl"
    pod = "payments-etl-9b4a-jqpkl"
    prefix = "Please help me troubleshoot the failed Flink job"

    def setUp(self):
        server = ThreadingHTTPServer(("127.0.0.1", 0), E2EOpenAIModelAPIServer)
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(server.server_close)
        self.addCleanup(thread.join)
        self.addCleanup(server.shutdown)
        self.url = f"http://127.0.0.1:{server.server_port}"
        self.request("/fixture/scenario", {
            "name": "flink-troubleshooting",
            "variables": {"namespace": self.namespace, "deployment": self.deployment, "pod_name": self.pod,
                          "repair": "Zml4dHVyZS1yZXBhaXI="},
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

    def completion(self, content, expected=200, stream=False):
        return self.request("/v1/chat/completions", {
            "model": "troubleshooting-fixture",
            "messages": [{"role": "user", "content": content}],
            "tools": [{"type": "function", "function": {"name": "cloud_gcp_log_download"}}],
            "stream": stream,
        }, expected=expected)

    def test_accepts_runtime_workload_names_and_text_parts(self):
        workload = f"{self.namespace}/{self.deployment}"
        response = json.loads(self.completion(f"{self.prefix}: {workload}/{self.pod}"))
        call = response["choices"][0]["message"]["tool_calls"][0]["function"]
        self.assertEqual(call["name"], "cloud_gcp_log_download")
        self.assertEqual(json.loads(call["arguments"]), {"pod_name": self.pod, "limit": 10})

        data = self.completion([
            {"type": "text", "text": f"<context>Use the available tools.</context>\n{self.prefix}:\n"},
            {"type": "text", "text": f"{workload}/{self.pod}. Start by checking the error logs."},
        ], stream=True)
        self.assertTrue(data.endswith(b"data: [DONE]\n\n"))
        self.assertIn(b"cloud_gcp_log_download", data)

    def test_keeps_warmup_distinct_and_rejects_other_workloads(self):
        warmup = json.loads(self.completion("Prepare the troubleshooting tool catalog.\n<context>Session setup</context>"))
        self.assertEqual(warmup["choices"][0]["finish_reason"], "stop")
        for prompt in (
            self.prefix,
            f"{self.prefix}: {self.namespace}/{self.deployment}",
            f"{self.prefix}: another-namespace/{self.deployment}/{self.pod}",
            f"{self.prefix}: {self.namespace}/{self.deployment}/another-pod",
        ):
            with self.subTest(prompt=prompt):
                self.completion(prompt, expected=400)

        trace = json.loads(self.request("/fixture/trace"))
        self.assertEqual(trace, {"actions": [], "requests": {"warmup": 1, "auxiliary": 0, "matched": 0, "unmatched": 4},
                                 "tool_results": 0, "completed": False,
                                 "last_error": "Prompt pod_name does not match the configured scenario"})

    def test_counts_each_completed_tool_stage_once(self):
        names = ["cloud_gcp_log_download", "webfetch", "flink_k8s_flink_deployment_list",
                 "flink_k8s_flink_deployment_apply", "warehouse_run_query"]
        messages = [{"role": "user", "content": f"{self.prefix}: {self.namespace}/{self.deployment}/{self.pod}"}]
        results = [
            "https://broker.example/mcp/gcp-log-query?artifact=fixture",
            "VISIT_DELTA_TYPE_MISMATCH",
            json.dumps([{"name": self.deployment, "job_state": "FAILED"}]),
            '{"exit_code": 0, "stdout": "configured"}',
            json.dumps([{"name": self.deployment, "job_state": "RECONCILING"}]),
            json.dumps([{"name": self.deployment, "job_state": "FINISHED"}]),
            '[[1, 12, 9600], [2, 12, 12000]]',
            '[[0.25]]',
        ]
        expected_tools = [names[index] for index in (0, 1, 2, 3, 2, 2, 4, 4)]


        def send():
            return json.loads(self.request("/v1/chat/completions", {
                "model": "troubleshooting-fixture",
                "messages": messages,
                "tools": [{"type": "function", "function": {"name": name}} for name in names],
            }))["choices"][0]

        self.assertEqual(send()["message"]["tool_calls"][0]["function"]["name"], names[0])
        for tool, result in zip(expected_tools, results):
            choice = send()
            self.assertEqual(choice["finish_reason"], "tool_calls")
            self.assertEqual(choice["message"]["tool_calls"][0]["function"]["name"], tool)
            messages.append(choice["message"])
            messages.append({"role": "tool", "content": result,
                             "tool_call_id": choice["message"]["tool_calls"][0]["id"]})
        self.assertEqual(send()["finish_reason"], "stop")
        trace = json.loads(self.request("/fixture/trace"))
        self.assertTrue(trace["completed"])
        self.assertEqual(trace["tool_results"], len(results))
        self.assertEqual([action["tool"] for action in trace["actions"]], expected_tools)

    def test_chat_completion_stream_splits_tool_arguments_and_finishes_with_usage(self):
        data = self.request("/v1/chat/completions", {
            "model": "troubleshooting-fixture",
            "messages": [{"role": "user", "content": f"{self.prefix}: {self.namespace}/{self.deployment}/{self.pod}"}],
            "tools": [{"type": "function", "function": {"name": "cloud_gcp_log_download"}}],
            "stream": True,
            "stream_options": {"include_usage": True},
        })
        frames = [json.loads(line[6:]) for line in data.decode().splitlines()
                  if line.startswith("data: ") and line != "data: [DONE]"]
        self.assertTrue(data.endswith(b"data: [DONE]\n\n"))
        self.assertEqual(frames[0]["choices"][0]["delta"]["role"], "assistant")
        calls = [call for frame in frames for choice in frame["choices"] for call in choice["delta"].get("tool_calls", [])]
        self.assertEqual(calls[0]["function"]["name"], "cloud_gcp_log_download")
        self.assertEqual(json.loads("".join(call["function"]["arguments"] for call in calls)),
                         {"pod_name": self.pod, "limit": 10})
        self.assertEqual(frames[-2]["choices"][0]["finish_reason"], "tool_calls")
        self.assertEqual(frames[-1]["choices"], [])
        self.assertIn("total_tokens", frames[-1]["usage"])

    def test_title_request_does_not_advance_recovery_or_count_as_a_tool_result(self):
        reply = json.loads(self.request("/v1/chat/completions", {
            "model": "troubleshooting-fixture",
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
