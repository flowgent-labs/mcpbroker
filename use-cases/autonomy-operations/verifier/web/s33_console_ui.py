"""Exercise the live MCPBroker console and OpenAPI preview in Chromium."""

import os

from playwright.sync_api import expect

from util.context import BaseVerifier, BrowserSession
from util.kubernetes import ScenarioRelease


class E2ES33ConsoleUiVerifier(BaseVerifier):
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
                          "--set", "mcpbroker.config.broker.allowed_upstream_hosts[0]=mock-business-customer-api-service")
        api = self.release.workload("api")
        self.release.cmd("rollout", "status", "deployment/" + api, "--timeout=240s")
        self.console = self.release.start_forward("service/" + api, 8081)

    def init(self, context):
        self.openapi = context.root / "deploy/mock-business-customer-api-service/config/openapi3.yaml"

    def execute(self, context):
        with BrowserSession.page(failure_screenshot=context.evidence / "failure.png") as page:
            self.step("Navigate from the dashboard to the virtual server list", self.open_servers, page)
            self.step("Upload an OpenAPI schema and verify the deployment preview", self.preview, page)

    def open_servers(self, page):
        page.goto(self.console)
        expect(page.get_by_role("heading", name="Dashboard")).to_be_visible()
        page.screenshot(path=self.context.evidence / "dashboard.png", full_page=True)
        page.get_by_role("navigation").get_by_role("button", name="MCP Servers").click()
        expect(page.get_by_role("heading", name="MCP Servers")).to_be_visible()
        expect(page.get_by_role("searchbox", name="Search by name")).to_be_visible()
        page.screenshot(path=self.context.evidence / "servers.png", full_page=True)

    def preview(self, page):
        page.get_by_role("button", name="Create", exact=True).click()
        expect(page.get_by_role("heading", name="Basic information")).to_be_visible()
        page.get_by_label("Name", exact=True).fill("customer-configuration")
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
        assert manifest["metadata"]["name"] == "customer-configuration", manifest
        assert {tool["name"] for tool in manifest["spec"]["resolvedNativeTools"]} >= {"get_customer_configuration"}, manifest
        expect(page.get_by_role("heading", name="Deployment mode")).to_be_visible()
        expect(page.locator('input[name="deployment"][value="k8s_envoy"]')).to_be_checked()
        page.screenshot(path=self.context.evidence / "deployment-mode.png", full_page=True)
        page.get_by_text("Review manifest", exact=True).click()
        expect(page.locator("pre")).to_contain_text("get_customer_configuration")
        page.screenshot(path=self.context.evidence / "manifest-preview.png", full_page=True)

    def close(self):
        if hasattr(self, "release"):
            self.release.close()
