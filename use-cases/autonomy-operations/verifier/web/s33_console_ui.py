"""Exercise the live MCPBroker console and OpenAPI preview in Chromium."""

import os

import yaml
from playwright.sync_api import expect

from util.context import BaseVerifier, BrowserSession, Mcp
from util.kubernetes import ScenarioRelease


class E2ES33ConsoleUiVerifier(BaseVerifier):
    server = "customer-configuration"

    def deploy(self, context):
        self.release = ScenarioRelease(context.root, context.timeout)
        self.release.open()
        image = os.getenv("MCP_BROKER_E2E_IMAGE", "mcpbroker:local")
        repository, tag = image.rsplit(":", 1)
        self.release.upload_image(image)
        chart = context.root.parents[1] / "deploy/helm/mcpbroker"
        self.release.helm("upgrade", "--install", self.release.prefix, str(chart), "--timeout", "150s",
                          "--set", "fullnameOverride=" + self.release.prefix,
                          "--set", f"mcpbroker.image.repository={repository}",
                          "--set-string", f"mcpbroker.image.tag={tag}",
                          "--set", "mcpbroker.image.pullPolicy=Never",
                          "--set", "mcpbroker.controller.enabled=false",
                          "--set", "gateway.enabled=false",
                          "--set", "mcpbroker.config.broker.deploy.kubernetes_workload_prefix=" + self.release.prefix,
                          "--set", "mcpbroker.config.broker.allowed_upstream_hosts[0]=mock-business-customer-api-service")
        api = self.release.workload("api")
        self.release.cmd("rollout", "status", "deployment/" + api, "--timeout=240s")
        self.console = self.release.start_forward("service/" + api, 8081)

    def init(self, context):
        self.openapi = context.root / "deploy/mock-business-customer-api-service/config/openapi3.yaml"

    def execute(self, context):
        with BrowserSession.page(failure_screenshot=context.evidence / "failure.png") as page:
            self.step("Verify the standalone menu hierarchy and profile controls", self.verify_menus, page)
            self.step("Open each console section and capture the rendered page", self.verify_sections, page)
            self.step("Navigate from the dashboard to the virtual server list", self.open_servers, page)
            self.step("Upload an OpenAPI schema and verify the deployment preview", self.preview, page)
            self.step("Create the broker from the wizard and call its live MCP endpoint", self.create_server, page)
            self.step("Save a desired revision and verify it is applied to the live workload", self.edit_manifest, page)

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
            "MCP Servers": ["Virtual MCP Servers", "Native Tools", "Virtual Tools", "Backends"],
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
        page.screenshot(path=self.context.evidence / "standalone-profile.png", full_page=True)
        page.keyboard.press("Escape")
        expect(profile.locator("summary")).to_be_focused()

    def verify_sections(self, page):
        navigation = page.get_by_role("navigation", name="Management")
        for title in (
            "Native Tools", "Virtual Tools", "Backends", "Workloads", "Deploy History",
            "Transports", "Queue Monitor", "Relay Nodes", "Traces", "Metrics", "Alerts",
        ):
            navigation.get_by_role("button", name=title, exact=True).click()
            expect(page.get_by_role("heading", name=title, exact=True, level=1)).to_be_visible()
            evidence = title.lower().replace(" ", "-") + ".png"
            page.screenshot(path=self.context.evidence / evidence, full_page=True)

    def open_servers(self, page):
        page.goto(self.console)
        expect(page.get_by_role("heading", name="Dashboard")).to_be_visible()
        page.screenshot(path=self.context.evidence / "dashboard.png", full_page=True)
        page.get_by_role("navigation", name="Management").get_by_role("button", name="MCP Servers", exact=True).click()
        expect(page.get_by_role("heading", name="Virtual MCP Servers", exact=True)).to_be_visible()
        expect(page.get_by_role("searchbox", name="Search by name")).to_be_visible()
        page.screenshot(path=self.context.evidence / "servers.png", full_page=True)

    def preview(self, page):
        page.get_by_role("button", name="Create", exact=True).click()
        expect(page.get_by_role("heading", name="Basic information")).to_be_visible()
        page.get_by_label("Name", exact=True).fill(self.server)
        page.get_by_label("Description").fill("Query customer settlement configuration")
        page.get_by_role("combobox").select_option("disabled")
        page.get_by_label("Concurrency limit").fill("8")
        page.screenshot(path=self.context.evidence / "basic-information.png", full_page=True)
        page.get_by_role("button", name="Next").click()
        expect(page.get_by_role("heading", name="Native tools setup")).to_be_visible()
        page.locator('input[type="file"]').set_input_files(self.openapi)
        expect(page.get_by_label("OpenAPI schema")).to_have_value(self.openapi.read_text())
        page.screenshot(path=self.context.evidence / "native-tools.png", full_page=True)
        with page.expect_response(lambda response: response.url.endswith("/api/openapi/preview")) as preview:
            page.get_by_role("button", name="Preview manifest").click()
        assert preview.value.ok, preview.value.status
        manifest = preview.value.json()
        assert manifest["metadata"]["name"] == self.server, manifest
        assert {tool["name"] for tool in manifest["spec"]["resolvedNativeTools"]} >= {"get_customer_configuration"}, manifest
        expect(page.get_by_role("heading", name="Deployment mode")).to_be_visible()
        expect(page.locator('input[name="deployment"][value="k8s_envoy"]')).to_be_checked()
        page.screenshot(path=self.context.evidence / "deployment-mode.png", full_page=True)
        page.get_by_text("Review manifest", exact=True).click()
        expect(page.locator("pre")).to_contain_text("get_customer_configuration")
        page.screenshot(path=self.context.evidence / "manifest-preview.png", full_page=True)

    def create_server(self, page):
        with page.expect_response(lambda reply: reply.url.endswith("/api/servers")
                                  and reply.request.method == "POST", timeout=90_000) as created:
            page.get_by_role("button", name="Create", exact=True).click()
        assert created.value.status == 201, created.value.text()
        expect(page.get_by_role("button", name=self.server, exact=True)).to_be_visible()
        page.screenshot(path=self.context.evidence / "created-workload.png", full_page=True)
        self.verify_mcp_tools()

    def verify_mcp_tools(self):
        service = self.release.workload(self.server)
        endpoint = self.release.start_forward(f"service/{service}", 8081) + "/mcp"
        tools = Mcp.rpc(endpoint, "tools/list")["result"]["tools"]
        assert "get_customer_configuration" in {tool["name"] for tool in tools}, tools

    def edit_manifest(self, page):
        page.get_by_role("button", name=self.server, exact=True).click()
        expect(page.get_by_text("Applied revision 0", exact=True)).to_be_visible()
        editor = page.get_by_label("Desired manifest YAML")
        resource = yaml.safe_load(editor.input_value())
        description = "Read the revised customer settlement configuration"
        resource["metadata"]["annotations"]["mcpbroker.io/description"] = description
        editor.fill(yaml.safe_dump(resource, sort_keys=False))
        with page.expect_response(lambda reply: reply.url.endswith(f"/api/servers/{self.server}/manifest")
                                  and reply.request.method == "PUT") as saved:
            page.get_by_role("button", name="Save desired manifest").click()
        assert saved.value.status == 202, saved.value.text()
        assert saved.value.json()["desired_generation"] == 1
        expect(page.get_by_text("Applied revision 1", exact=True)).to_be_visible(timeout=90_000)
        expect(page.locator("pre")).to_contain_text(description)
        self.verify_mcp_tools()
        page.screenshot(path=self.context.evidence / "applied-revision.png", full_page=True)

    def close(self):
        if hasattr(self, "release"):
            self.release.close()
