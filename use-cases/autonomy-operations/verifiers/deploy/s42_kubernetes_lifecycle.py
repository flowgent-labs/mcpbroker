"""Verify the controller provisions and removes a VMS on Kubernetes."""

import json
import os
from pathlib import Path
from uuid import uuid4

from util.deployment import DeploymentFixture
from util.host import Host
from util.kubernetes import Kubernetes, ScenarioRelease
from util.sqlite import SQLite
from verifiers.context import BaseVerifier, E2EImagesDefinitions, Http, Mcp


class E2ES42KubernetesLifecycleVerifier(BaseVerifier):
    name = "kubernetes-lifecycle"
    workload = "mcpbroker-" + name
    domain = "mcp-deployment.example.test"
    port = 8081

    def deploy(self, context):
        binary = Path(os.getenv("MCP_BROKER_BINARY", context.root.parents[1] / "target/debug/mcpbroker")).resolve(strict=True)
        self.release = ScenarioRelease(context.root, context.timeout)
        self.release.namespace = f"e2e-mcpbroker-deploy-{uuid4().hex[:8]}"
        self.release.open()
        image = E2EImagesDefinitions.reference("mcpbroker")
        self.release.upload_image(image)
        listen = f"127.0.0.1:{Host.available_port()}"
        self.api = f"http://{listen}"
        self.public = f"https://{self.domain}/{self.name}"
        path = self.release.work / "mcpbroker.yaml"
        path.write_text(json.dumps({
            "server": {"api": {"bind": listen}},
            "storage": SQLite.storage(self.release.work / ".sqlite/broker.db"),
            "controller": {
                "namespace": self.release.namespace,
                "watch_namespaces": [self.release.namespace],
                "api_url": self.api,
                "reconcile": {"startup_timeout_seconds": 90},
                "health": {"bind": f"127.0.0.1:{Host.available_port()}"},
            },
            "broker": {
                "import_manifests_on_start": False,
                "allow_local_commands": False,
                "allowed_upstream_hosts": [],
                "deploy": {"mode": "kubernetes", "domain": self.domain,
                           "kubernetes": {"ingress": "nginx", "kube_auth": Kubernetes.kubeconfig(),
                                          "image": image, "container_port": self.port}},
            },
        }))
        self.release.stack.enter_context(Host.broker(binary, path, "api", context.evidence, cwd=self.release.work))
        Http.wait(self.api + "/healthz")
        self.release.stack.enter_context(Host.broker(binary, path, "controller", context.evidence, cwd=self.release.work))

    def init(self, context):
        self.release.stack.callback(self.remove)
        self.release.apply(DeploymentFixture.manifest(self.name, "kubernetes"))
        self.release.wait_for_virtual_server(self.name)

    def execute(self, context):
        self.step("Inspect the real VMS, Deployment, Service, and Ingress", self.verify_workload, context)
        self.step("Call the routed VMS path through its Kubernetes Service", self.verify_mcp)
        self.step("Delete the VMS and verify the controller removes its workload", self.verify_removal)

    def verify_workload(self, context):
        resource = json.loads(self.release.cmd("get", "virtualmcpserver", self.name, "-o", "json"))
        assert resource["status"]["endpoint"] == self.public, resource["status"]
        server = Http.request(f"{self.api}/api/servers/{self.name}")
        assert server["deployment"] == "kubernetes" and server["endpoint"] == self.public, server
        deployment = json.loads(self.release.cmd("get", "deployment", self.workload, "-o", "json"))
        assert deployment["spec"]["replicas"] == 1 and deployment["status"]["availableReplicas"] == 1, deployment
        template = deployment["spec"]["template"]["spec"]
        container = template["containers"][0]
        expected = ["broker", "-f", "/etc/mcpbroker-instance/manifest.yaml",
                    "--config", "/etc/mcpbroker-instance/config.yaml"]
        assert container["command"] == ["mcpbroker"] and container["args"] == expected, container
        service = json.loads(self.release.cmd("get", "service", self.workload, "-o", "json"))
        assert service["spec"]["selector"] == deployment["spec"]["selector"]["matchLabels"], service
        ingress = json.loads(self.release.cmd("get", "ingress", self.workload, "-o", "json"))["spec"]
        assert ingress["ingressClassName"] == "nginx" and ingress["tls"] == [{"hosts": [self.domain]}], ingress
        rule, = ingress["rules"]
        assert rule["host"] == self.domain
        paths = {item["path"]: item["backend"]["service"] for item in rule["http"]["paths"]}
        assert paths[f"/{self.name}"] == {"name": self.workload, "port": {"number": self.port}}, paths
        evidence = {"namespace": self.release.namespace, "deployment": deployment["metadata"]["name"],
                    "command": container["command"] + container["args"], "service": service["metadata"]["name"],
                    "ingress": ingress, "endpoint": self.public}
        (context.evidence / "kubernetes-workload.json").write_text(json.dumps(evidence, indent=2) + "\n")

    def verify_mcp(self):
        endpoint = self.release.start_forward(f"service/{self.workload}", self.port)
        assert Mcp.call(f"{endpoint}/{self.name}", DeploymentFixture.tool) == DeploymentFixture.result("kubernetes")

    def verify_removal(self):
        self.remove()
        for kind, name in (("deployment", self.workload), ("service", self.workload),
                           ("ingress", self.workload), ("secret", self.workload + "-files")):
            assert not self.release.cmd("get", kind, name, "--ignore-not-found", "-o", "name").strip(), (kind, name)
        Http.request(f"{self.api}/api/servers/{self.name}", expected=404)

    def remove(self):
        self.release.cmd("delete", "virtualmcpserver", self.name, "--ignore-not-found", "--wait=true", "--timeout=90s")

    def close(self):
        if hasattr(self, "release"):
            self.release.close()
