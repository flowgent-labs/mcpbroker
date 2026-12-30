"""Verify the console against a live broker, FILE Relay, Prometheus, and Jaeger."""

import math
import os
import re
from time import monotonic, sleep, time

import yaml
from playwright.sync_api import expect

from verifier.context import BaseVerifier, BrowserSession, E2EImagesDefinitions, Http, Mcp
from util.kubernetes import ScenarioRelease
from util.prometheus import Prometheus
from util.relay import FileRelay


class E2ES33ConsoleUiVerifier(BaseVerifier):
    server = "customer-configuration"
    jaeger_image = E2EImagesDefinitions.reference("jaeger")
    upstream_image = E2EImagesDefinitions.reference("python")

    def deploy(self, context):
        self.release = ScenarioRelease(context.root, context.timeout)
        self.release.open(self.release.relay_namespace)
        image = E2EImagesDefinitions.reference("mcpbroker")
        for fixture_image in (image, self.jaeger_image, self.upstream_image):
            self.release.upload_image(fixture_image)
        repository, tag = image.rsplit(":", 1)
        chart = context.root.parents[1] / "deploy/helm/mcpbroker"
        api = self.release.workload("api")
        relay = self.release.workload("relay")
        self.bridge_host = self.release.hostname(relay + "-bridge", self.release.relay_namespace)
        upstream = self.release.workload("customer-api")
        self.upstream_host = self.release.hostname(upstream, self.release.namespace)
        self.deploy_upstream(upstream)
        Prometheus.deploy(self.release)
        prometheus = self.release.workload("prometheus")
        jaeger = self.release.workload("jaeger")
        jaeger_repository, jaeger_tag = self.jaeger_image.rsplit(":", 1)
        self.release.helm("upgrade", "--install", self.release.prefix, str(chart), "--timeout", "150s",
                          "--set", "fullnameOverride=" + self.release.prefix,
                          "--set", f"mcpbroker.image.repository={repository}",
                          "--set-string", f"mcpbroker.image.tag={tag}",
                          "--set", "mcpbroker.image.pullPolicy=Never",
                          "--set", "mcpbroker.controller.enabled=false",
                          "--set-string", f"secrets.kubernetes.workloadSecretName={FileRelay.workload_secret_name}",
                          "--set", "mcpbroker.config.broker.deploy.workload_env[0]=RELAY_PSK",
                          "--set", "gateway.enabled=false",
                          "--set", "jaeger.enabled=true",
                          "--set", f"jaeger.image.repository={jaeger_repository}",
                          "--set-string", f"jaeger.image.tag={jaeger_tag}",
                          "--set", "jaeger.image.pullPolicy=Never",
                          "--set", "mcpbroker.config.mgmt.enabled=true",
                          "--set", "mcpbroker.config.mgmt.otel.enabled=true",
                          "--set", "mcpbroker.config.relayer.heartbeat.interval=2s",
                          "--set", "mcpbroker.config.relayer.heartbeat.offline_after=8s",
                          "--set", f"mcpbroker.config.mgmt.observability.prometheus.endpoint=http://{prometheus}:9090",
                          "--set", f"mcpbroker.config.mgmt.observability.jaeger.endpoint=http://{jaeger}:16686",
                          "--set", "mcpbroker.config.broker.deploy.kubernetes_workload_prefix=" + self.release.prefix,
                          "--set", f"mcpbroker.config.broker.allowed_upstream_hosts={{{self.upstream_host},{self.bridge_host}}}")
        self.release.cmd("rollout", "status", "deployment/" + api, "--timeout=240s")
        self.console = self.release.start_forward("service/" + api, 8081)
        FileRelay.deploy(self.release, relay, image, f"http://{api}.{self.release.namespace}.svc:8081")

    def deploy_upstream(self, name):
        source = self.context.root / "deploy/mock-business-customer-api-service/source"
        fixtures = sorted((source / "mockdata").glob("biz-mock-resps-*.json"))
        data = {"server.py": (source / "server.py").read_text()}
        data.update({path.name: path.read_text() for path in fixtures})
        items = [{"key": "server.py", "path": "server.py"}]
        items.extend({"key": path.name, "path": f"mockdata/{path.name}"} for path in fixtures)
        labels = {"app.kubernetes.io/instance": name}
        self.release.apply(
            {"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": name},
             "data": data},
            {"apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"name": name}, "spec": {
                "selector": {"matchLabels": labels}, "template": {"metadata": {"labels": labels}, "spec": {
                    "automountServiceAccountToken": False,
                    "containers": [{"name": "customer-api", "image": self.upstream_image,
                                    "imagePullPolicy": "Never", "command": ["python3", "/fixture/server.py"],
                                    "ports": [{"name": "http", "containerPort": 8080}],
                                    "readinessProbe": {"tcpSocket": {"port": "http"}},
                                    "volumeMounts": [{"name": "source", "mountPath": "/fixture", "readOnly": True}]}],
                    "volumes": [{"name": "source", "configMap": {"name": name, "items": items}}]}}}},
            {"apiVersion": "v1", "kind": "Service", "metadata": {"name": name}, "spec": {
                "selector": labels, "ports": [{"name": "http", "port": 8080, "targetPort": "http"}]}})
        self.release.cmd("rollout", "status", "deployment/" + name, "--timeout=120s")

    def init(self, context):
        self.openapi = context.root / "deploy/mock-business-customer-api-service/config/openapi3.yaml"

    def execute(self, context):
        with BrowserSession.page(failure_screenshot=context.evidence / "failure.png") as page:
            page.emulate_media(color_scheme="dark")
            self.step("Verify the standalone menu hierarchy and profile controls", self.verify_menus, page)
            self.step("Check the completed empty server list", self.open_servers, page)
            self.step("Upload an OpenAPI schema and verify the deployment preview", self.preview, page)
            self.step("Create the broker from the wizard and call its live MCP endpoint", self.create_server, page)
            self.step("Save a desired revision and verify it is applied to the live workload", self.edit_manifest, page)
            self.step("Generate real API and FILE Relay traffic and wait for telemetry", self.collect_telemetry)
            self.step("Verify populated console pages and capture settled UI evidence", self.verify_sections, page)
            self.step("Verify the light theme and narrow viewport layout", self.verify_layout, page)

    def verify_menus(self, page):
        remote_requests = []
        page.on("request", lambda request: remote_requests.append(request.url) if "authguard-remoteEntry" in request.url else None)
        page.goto(self.console)
        expect(page.get_by_role("heading", name="Dashboard")).to_be_visible()
        navigation = page.get_by_role("navigation", name="Management")
        assert navigation.locator(".mb-sidebar-menu > li > button").all_text_contents() == [
            "Dashboard", "MCP Servers", "Deployments", "Relay", "Observability",
        ]
        for group, expected in {
            "MCP Servers": ["Virtual MCP Servers", "Native Tools", "Virtual Tools", "Backends", "Secrets"],
            "Deployments": ["Workloads", "Deploy History"],
            "Relay": ["Transports", "Queue Monitor", "Relay Nodes"],
            "Observability": ["Traces", "Metrics", "Alerts"],
        }.items():
            assert navigation.get_by_role("list", name=group, exact=True).get_by_role("button").all_text_contents() == expected
        profile = page.locator(".mb-profile")
        profile.locator("summary").click()
        expect(profile.get_by_role("group", name="Theme")).to_be_visible()
        assert profile.get_by_role("group").evaluate_all("groups => groups.map(group => group.getAttribute('aria-label'))") == [
            "Theme", "Language",
        ]
        expect(profile.get_by_text("Access management", exact=False)).to_have_count(0)
        assert not remote_requests
        page.keyboard.press("Escape")
        expect(profile.locator("summary")).to_be_focused()

    def screenshot(self, page, filename):
        self.verify_page_ready(page, filename)
        page.screenshot(path=self.context.evidence / filename, full_page=True, animations="disabled")

    @staticmethod
    def verify_page_ready(page, name):
        content = page.get_by_role("main")
        expect(content.locator('[aria-busy="true"], [data-state="loading"]')).to_have_count(0, timeout=20_000)
        expect(content.get_by_role("alert")).to_have_count(0)
        assert page.evaluate("document.documentElement.scrollWidth <= innerWidth + 1"), f"{name}: horizontal page overflow"

    def navigate(self, page, title):
        page.get_by_role("navigation", name="Management").get_by_role("button", name=title, exact=True).click()

    @staticmethod
    def require_chart(page, name):
        chart = page.get_by_role("img", name=name, exact=True)
        expect(chart).to_be_visible()
        expect(chart).to_have_attribute("aria-description", re.compile(r"^(?:[3-9]|[1-9]\d+) samples$"))

    def verify_sections(self, page):
        self.navigate(page, "Dashboard")
        page.get_by_label("Time range").select_option("5")
        self.require_chart(page, "Request volume")
        self.require_chart(page, "Tool latency p95")
        expect(page.locator(".overview-stats article").filter(has_text="Running workloads").locator("strong")).to_have_text("1")
        self.screenshot(page, "dashboard.png")
        page.locator(".mb-profile summary").click()
        expect(page.get_by_role("group", name="Theme")).to_be_visible()
        self.screenshot(page, "standalone-profile.png")
        page.keyboard.press("Escape")

        for title, row in {
            "Virtual MCP Servers": self.server, "Native Tools": "get_customer_configuration",
            "Virtual Tools": "relay_health_probe", "Backends": "relay-bridge", "Workloads": self.server,
            "Deploy History": self.server, "Transports": "file-relay", "Relay Nodes": "console-bridge",
            "Alerts": "relay_node_offline",
        }.items():
            self.navigate(page, title)
            expect(page.get_by_role("heading", name=title, exact=True, level=1)).to_be_visible()
            expect(page.get_by_role("row").filter(has_text=row).first).to_be_visible()
            if title == "Workloads":
                assert page.locator(".table-scroll").evaluate("table => table.scrollWidth <= table.clientWidth + 1"), "Desktop workload columns must fit without scrolling"
            if title == "Virtual Tools":
                page.get_by_role("row").filter(has_text=row).get_by_role("button", name="Details").click()
                expect(page.get_by_role("button", name="probe command")).to_be_visible()
            self.screenshot(page, title.lower().replace(" ", "-") + ".png")
            if title == "Workloads":
                page.get_by_role("row").filter(has_text=row).get_by_role("button", name="Details").click()
                for action in ("Stop", "Restart", "Restore applied configuration"):
                    expect(page.get_by_role("button", name=action, exact=True)).to_be_visible()
                self.screenshot(page, "workload-actions.png")

        for title, chart in (("Queue Monitor", "Read offset"), ("Metrics", "MCP request rate")):
            self.navigate(page, title)
            page.get_by_label("Time range").select_option("5")
            self.require_chart(page, chart)
            self.screenshot(page, title.lower().replace(" ", "-") + ".png")

        self.navigate(page, "Traces")
        page.get_by_role("button", name="Search traces").click()
        detailed_row = page.get_by_role("row").filter(
            has=page.get_by_role("cell", name=re.compile(r"^(?:[3-9]|[1-9]\d+)$"))
        ).first
        trace = detailed_row.get_by_role("button", name=re.compile(r"^[0-9a-f]{32}$"))
        expect(trace).to_be_visible()
        trace.click()
        expect(page.get_by_role("heading", name="Trace waterfall")).to_be_visible()
        expect(page.locator(".waterfall-row").nth(2)).to_be_visible()
        self.screenshot(page, "traces.png")

    def verify_layout(self, page):
        page.set_viewport_size({"width": 390, "height": 844})
        page.get_by_role("button", name="Open navigation").click()
        self.navigate(page, "Dashboard")
        expect(page.get_by_role("button", name="Open navigation")).to_have_attribute("aria-expanded", "false")
        page.get_by_label("Time range").select_option("5")
        self.require_chart(page, "Request volume")
        self.screenshot(page, "dashboard-mobile.png")
        page.get_by_role("button", name="Open navigation").click()
        self.navigate(page, "Workloads")
        expect(page.get_by_role("row").filter(has_text=self.server)).to_be_visible()
        self.screenshot(page, "workloads-mobile.png")
        for title in ("Virtual MCP Servers", "Native Tools", "Virtual Tools", "Backends", "Deploy History",
                      "Transports", "Queue Monitor", "Relay Nodes", "Traces", "Metrics", "Alerts"):
            page.get_by_role("button", name="Open navigation").click()
            self.navigate(page, title)
            expect(page.get_by_role("heading", name=title, exact=True, level=1)).to_be_visible()
            self.verify_page_ready(page, title)
        page.set_viewport_size({"width": 1280, "height": 900})
        page.emulate_media(color_scheme="light")
        self.navigate(page, "Dashboard")
        expect(page.locator("html")).to_have_attribute("data-theme", "light")
        page.get_by_label("Time range").select_option("5")
        self.require_chart(page, "Request volume")
        self.screenshot(page, "dashboard-light.png")

    def open_servers(self, page):
        self.navigate(page, "MCP Servers")
        expect(page.get_by_role("heading", name="Virtual MCP Servers", exact=True)).to_be_visible()
        expect(page.get_by_role("searchbox", name="Search by name")).to_be_visible()
        expect(page.get_by_text("No MCP servers found", exact=True)).to_be_visible()
        self.screenshot(page, "servers-empty.png")

    def preview(self, page):
        page.get_by_role("button", name="Create", exact=True).click()
        expect(page.get_by_role("heading", name="Basic information")).to_be_visible()
        page.get_by_label("Name", exact=True).fill(self.server)
        page.get_by_label("Description").fill("Query customer settlement configuration")
        page.get_by_role("combobox").select_option("disabled")
        page.get_by_label("Concurrency limit").fill("8")
        self.screenshot(page, "wizard-basic-information.png")
        page.get_by_role("button", name="Next").click()
        expect(page.get_by_role("heading", name="Native tools setup")).to_be_visible()
        page.locator('input[type="file"]').set_input_files(self.openapi)
        expect(page.get_by_label("OpenAPI schema")).to_have_value(self.openapi.read_text())
        page.get_by_label("Upstream URL override").fill(f"http://{self.upstream_host}:8080")
        self.screenshot(page, "wizard-native-tools.png")
        with page.expect_response(lambda response: response.url.endswith("/api/openapi/preview")) as preview:
            page.get_by_role("button", name="Preview manifest").click()
        assert preview.value.ok, preview.value.status
        manifest = preview.value.json()
        assert manifest["metadata"]["name"] == self.server, manifest
        assert {tool["name"] for tool in manifest["spec"]["resolvedNativeTools"]} >= {"get_customer_configuration"}, manifest
        expect(page.get_by_role("heading", name="Deployment mode")).to_be_visible()
        expect(page.locator('input[name="deployment"][value="k8s_envoy"]')).to_be_checked()
        self.screenshot(page, "wizard-deployment-mode.png")
        page.get_by_text("Review manifest", exact=True).click()
        expect(page.locator("pre")).to_contain_text("get_customer_configuration")
        self.screenshot(page, "wizard-manifest-preview.png")

    def create_server(self, page):
        with page.expect_response(lambda reply: reply.url.endswith("/api/servers")
                                  and reply.request.method == "POST", timeout=90_000) as created:
            page.get_by_role("button", name="Create", exact=True).click()
        assert created.value.status == 201, created.value.text()
        expect(page.get_by_role("button", name=self.server, exact=True)).to_be_visible()
        self.verify_mcp_tools()
        self.screenshot(page, "created-workload.png")

    def verify_mcp_tools(self):
        service = self.release.workload(self.server)
        self.endpoint = self.release.start_forward(f"service/{service}", 8081) + "/mcp"
        tools = Mcp.rpc(self.endpoint, "tools/list")["result"]["tools"]
        assert "get_customer_configuration" in {tool["name"] for tool in tools}, tools

    def edit_manifest(self, page):
        page.get_by_role("button", name=self.server, exact=True).click()
        expect(page.get_by_text("Applied revision 0", exact=True)).to_be_visible()
        editor = page.get_by_label("Desired manifest YAML")
        resource = yaml.safe_load(editor.input_value())
        description = "Read the revised customer settlement configuration"
        resource["metadata"]["annotations"]["mcpbroker.io/description"] = description
        catalog = resource["spec"]["backends"]
        catalog.setdefault("tlss", {})["relay"] = {"mode": "PSK", "pskSecretEnv": "RELAY_PSK"}
        catalog["static_services"].extend([
            {"name": "relay-bridge", "kind": "relay", "tunnel": {"type": "FILE", "endpoint": f"http://{self.bridge_host}:8080/"},
                 "tlsRef": "relay"},
            {"name": "latency-probe", "kind": "command", "tunnelRef": "relay-bridge"},
        ])
        resource["spec"]["virtualTools"] = [{"name": "relay_health_probe", "pipeline": [
            {"id": "probe", "kind": "command", "spec": {"backendRef": "latency-probe", "invoke": {"command": "sleep", "args": ["0.4"]}}},
            {"id": "result", "kind": "return", "spec": {"from": "$probe", "expr": ".exit_code"}},
        ]}]
        editor.fill(yaml.safe_dump(resource, sort_keys=False))
        with page.expect_response(lambda reply: reply.url.endswith(f"/api/servers/{self.server}/manifest")
                                  and reply.request.method == "PUT") as saved:
            page.get_by_role("button", name="Save desired manifest").click()
        assert saved.value.status == 202, saved.value.text()
        assert saved.value.json()["desired_generation"] == 1
        expect(page.get_by_text("Applied revision 1", exact=True)).to_be_visible(timeout=90_000)
        expect(page.locator("pre")).to_contain_text(description)
        self.verify_mcp_tools()
        self.screenshot(page, "applied-revision.png")

    def collect_telemetry(self):
        api = self.console + "/api"
        Http.request(api + "/relay/nodes/heartbeat", {"transport": "file-relay", "kind": "FILE",
                     "role": "server", "node_id": "expired-probe"}, expected=204)
        deadline = monotonic() + 75
        traces, samples, alerts = [], {}, []
        while monotonic() < deadline:
            assert Mcp.call(self.endpoint, "relay_health_probe") == 0
            assert Mcp.call(self.endpoint, "get_ping")["pong"]
            missing = Mcp.rpc(self.endpoint, "tools/call", {"name": "unknown-tool"})
            assert "error" in missing or missing["result"].get("isError"), missing
            Http.request(api + "/relay/nodes")
            alerts = Http.request(api + "/observability/alerts?status=firing")
            end = int(time())
            samples = {
                name: self.sample_count(api + f"/observability/metrics/{name}?start={end - 300}&end={end}")
                for name in ("requests", "p95", "queue-offset")
            }
            traces = Http.request(api + "/observability/traces")
            traced = next((trace for trace in traces if len(trace["spans"]) >= 3), None)
            if traced and all(count >= 4 for count in samples.values()) and any(
                alert["rule_name"] == "relay_node_offline" for alert in alerts
            ):
                return
            sleep(2)
        raise AssertionError(f"Missing live evidence: traces={len(traces)}, samples={samples}, alerts={alerts}")

    @staticmethod
    def sample_count(url):
        return max((sum(math.isfinite(float(value)) for _, value in series["values"])
                    for series in Http.request(url)["result"]), default=0)

    def close(self):
        if hasattr(self, "release"):
            self.release.close()
