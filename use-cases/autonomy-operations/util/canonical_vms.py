"""Run canonical VMS workflows in controller-managed Kubernetes workloads."""

import yaml

from util.business_api import BusinessApiFixture
from util.kubernetes import ScenarioRelease
from util.managed_vms import ManagedVms
from util.opencode_fixture import OpenCodeFixture
from verifiers.context import BaseVerifier, E2EImagesDefinitions


class CanonicalVmsVerifier(BaseVerifier):
    manifest_name = ""
    prompt = ""

    def deploy(self, context):
        self.release = ScenarioRelease(context.root, context.timeout)
        self.release.open()
        self.catalog = context.root.parents[1] / ".agents/skills/virtual-tool-creator/resources/manifests/virtualmcpserver"
        self.image = E2EImagesDefinitions.reference("mcpbroker")

    def init(self, context):
        path = self.catalog / f"{self.manifest_name}.v1.virtualmcpserver.yaml"
        resource = yaml.safe_load(path.read_text())
        spec = resource["spec"]
        credentials = self.configure(spec)
        if spec.get("secretRef") and not credentials:
            # Anonymous backends still need a populated bundle when the VMS names one.
            credentials = {"BROKER__PROTOCOL__NAMESPACE_SEPARATOR": "__"}
        broker = ManagedVms(context, self.release, self.image,
                            broker_settings={"manifests_dir": str(self.catalog), **self.broker_settings()})
        self.endpoint = self.step("Reconcile the canonical VMS into an independent Broker Deployment",
                                  broker.register, resource, credentials)
        self.cluster_endpoint = broker.cluster_endpoint(self.manifest_name)

    def broker_settings(self):
        return {}

    def configure(self, spec):
        return None

    def run_workflow(self, context, *, variables=None):
        return self.step("Drive the business prompt through OpenCode and verify MCP and model receipts",
                         OpenCodeFixture.run, context, self.release, self.cluster_endpoint,
                         f"e2e-{self.manifest_name}", self.prompt, variables=variables)

    def close(self):
        if hasattr(self, "release"):
            self.release.close()


class BusinessApiVerifier(CanonicalVmsVerifier):
    fixture_host = "mock-business-customer-api-service"
    upstream_path = ""

    def deploy(self, context):
        super().deploy(context)
        BusinessApiFixture.deploy(self.release, self.fixture_host)

    def configure(self, spec):
        for backend in spec["backends"]:
            backend["api"]["endpoint"] = f"http://{self.fixture_host}:8080{self.upstream_path}"
        return {profile["static"]["tokenRef"]: "canonical-workflow-fixture"
                for profile in spec.get("auths", []) if "static" in profile}

    def run_workflow(self, context, *, variables=None):
        responses = super().run_workflow(context, variables=variables)
        trace = self.release.cmd("logs", f"deployment/{self.fixture_host}")
        (context.evidence / "mock-upstream.log").write_text(trace)
        return responses
