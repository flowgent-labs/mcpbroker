"""Recover a real Flink application using OpenCode, MCPBroker and a file Relay."""

from base64 import b64decode, b64encode
from collections import Counter
from hashlib import sha256
from io import BytesIO
import json
import os
from pathlib import Path
import secrets
import shutil
import subprocess
import time
from datetime import datetime, timezone
from urllib.parse import parse_qs, quote, urlsplit
from urllib.request import Request, urlopen
from zipfile import ZipFile

import yaml

from util.clickhouse import ClickHouse
from verifiers.context import BaseVerifier, E2EImagesDefinitions, Http, Mcp
from util.docker import Docker
from util.file_relay_evidence import FileRelayEvidence
from util.relay import RelayManifest
from util.tls_fixture import TlsFixture
from util.host import Host
from util.kubernetes import Kubernetes, ScenarioRelease
from util.opencode_fixture import OpenCodeFixture


class E2ES01FlinkTroubleshootingVerifier(BaseVerifier):
    broker_image = E2EImagesDefinitions.reference("mcpbroker")
    clickhouse_image = E2EImagesDefinitions.reference("clickhouse")
    clickhouse_mcp_image = E2EImagesDefinitions.reference("clickhouse-mcp")
    operator_image = E2EImagesDefinitions.reference("flink-operator")
    envoy_image = E2EImagesDefinitions.reference("envoy")
    flink_image = E2EImagesDefinitions.reference("mock-etl-flink")
    repair_image = E2EImagesDefinitions.reference("mock-etl-flink-repair")
    opencode_image = E2EImagesDefinitions.reference("opencode")
    mock_services = ("mock-gcp-logging-service", "mock-gcp-storage-service", "mock-openai-service")
    job = ScenarioRelease.workload("xxx-etl-flink-abcd1234-xxx")
    gateway_port = 10080
    prompt = "Please help me troubleshoot the failed Flink job"
    job_package = "io/mcpbroker/e2e/autonomy_operations"
    project_glob = "{pom.xml,repair-request.md,src/**/*}"
    project_root = "/work/use-cases/autonomy-operations/deploy/mock-etl-flink/source"
    build_command = "./.fixture/repair mvn -Djob.version=v2 clean package"
    recovery_marker = "VISIT_GROWTH_V2_STARTED"
    logging_account = "mcp-reader@troubleshooting-fixture.iam.gserviceaccount.com"

    def deploy(self, context):
        self.release = ScenarioRelease(context.root, context.timeout)
        self.deployments = context.root / "deploy"
        self.step("Check official images and build the test services", self._images, context)
        self.release.open(self.release.relay_namespace, self.release.mock_namespace)
        self.hostname = self.release.hostname("broker-ingress", self.release.namespace)
        self.bridge = self.release.workload("relay-bridge")
        self.bridge_host = self.release.hostname(self.bridge, self.release.relay_namespace)
        for image in (self.broker_image, self.clickhouse_image, self.clickhouse_mcp_image,
                      self.operator_image, self.opencode_image, self.envoy_image):
            self.release.upload_image(image)
        for image in (self.flink_image, self.repair_image, *(E2EImagesDefinitions.reference(name) for name in self.mock_services)):
            self.release.upload_image(image, refresh=True)

        self.relay_psk = secrets.token_hex(32)
        self.step("Install the MCPBroker API and controller via Helm", self._broker_control_plane)
        for name in ("mock-gcp-logging-service", "mock-gcp-storage-service"):
            self.step(f"Install {name}", self._install, name, wait=False)
        self.step("Install official ClickHouse, ClickHouse MCP and the Flink Operator", self._platform)
        self.logging = self.step("Reach the Cloud Logging fixture", self._mock_forward, "mock-gcp-logging-service", 8080)
        self.storage = self.step("Reach the Cloud Storage fixture", self._mock_forward, "mock-gcp-storage-service", 8080)
        self.step("Start the file-based Relay Bridge and host Relay Server", self._file_relay, context)

    def init(self, context):
        self.step("Apply Cloud Logging and Flink VirtualMCPServer resources", self._register)
        self.step("Seed Cloud Storage with the failing V1 JAR", self._upload_initial_jar)
        self.step("Start the Flink application with its incompatible visit field", self._start_job)
        failure = self.step("Capture the actual Flink failure", self._job_failure)
        self.step("Publish the failure using the Cloud Logging LogEntry schema", self._publish_log, failure)
        self.repair = self.step("Render the reviewed V2 repair payload", self._repair_payload)
        self.step("Reject invalid repair input without changing the failed V1 deployment", self._verify_repair_boundaries)
        self.step("Install mock-openai-service", self._install, "mock-openai-service", wait=False)
        self.model = self.step("Reach the OpenAI-compatible fixture", self._mock_forward, "mock-openai-service", 8080)
        self.step("Configure the OpenAI-compatible session", self._configure_model)

    def execute(self, context):
        self.step("Run the troubleshooting prompt with the real OpenCode CLI", self._opencode)
        actions = self.step("Verify the completed OpenCode tool sequence and invocation counts", self._tool_trace, context)
        self.step("Verify the Cloud Logging command, file queue, and signed download", self._verify_log_download, actions)
        self.step("Verify the newly compiled V2 JAR in Cloud Storage", self._verify_uploaded_repair, actions)
        self.step("Verify the Flink apply call deployed the V2 JAR", self._verify_flink_recovery, actions)
        self.step("Verify the Relay Server applied V2 and read its JobManager logs", self._verify_recovery_relay, context)
        self.step("Verify ClickHouse tool queries and recovered growth", self._verify_growth, context, actions)
        self.step("Delete the recovered FlinkDeployment with the scoped lifecycle tool", self._delete_recovered_job)

    def close(self):
        if hasattr(self, "release") and self.release.created:
            self.release.close()

    def _images(self, context):
        required = (self.broker_image, self.clickhouse_image, self.clickhouse_mcp_image,
                    self.operator_image, self.opencode_image, self.envoy_image)
        for image in required:
            Docker.ensure_image(image, timeout=context.timeout)
        for name in (*self.mock_services, "mock-etl-flink"):
            tag = E2EImagesDefinitions.reference(name)
            if context.build_images:
                Docker.run("build", "--pull=false", *self.build_images(name), "-t", tag,
                           self.deployments / name, timeout=context.timeout)
            else:
                Docker.run("image", "inspect", tag)
        if context.build_images:
            Docker.run("build", "--pull=false", *self.build_images("mock-etl-flink"), "--target", "repair", "-t", self.repair_image,
                       self.deployments / "mock-etl-flink", timeout=context.timeout)
        else:
            Docker.run("image", "inspect", self.repair_image)

    @staticmethod
    def build_images(service):
        args = {"PYTHON_IMAGE": "python"} if service != "mock-etl-flink" else {
            "FLINK_IMAGE": "flink", "JDK_IMAGE": "jdk", "REPAIR_IMAGE": "python", "MAVEN_IMAGE": "maven",
        }
        return [part for arg, component in args.items()
                for part in ("--build-arg", f"{arg}={E2EImagesDefinitions.reference(component)}")]

    def _install(self, name, *values, wait=True):
        if name in self.mock_services:
            values += ("--set-string", f"image={E2EImagesDefinitions.reference(name)}")
        self.release.helm("upgrade", "--install", self.release.workload(name), str(self.deployments / name / "helm"),
                          "--timeout", "150s", *(["--wait"] if wait else []), *values,
                          namespace=self.release.mock_namespace)

    def _mock_forward(self, service, port, health="/healthz"):
        return self.release.start_forward("service/" + service, port, health=health, namespace=self.release.mock_namespace)

    def _mock_cmd(self, *args, **kwargs):
        return self.release.cmd(*args, namespace=self.release.mock_namespace, **kwargs)

    def _broker_control_plane(self):
        chart = self.release.case.parents[1] / "deploy/helm/mcpbroker"
        repository, tag = self.broker_image.rsplit(":", 1)
        self.gateway_class = os.getenv("MCP_BROKER_E2E_GATEWAY_CLASS", self.release.prefix)
        api_secret = "broker-api-master-key"
        master_key = b64encode(secrets.token_bytes(32)).decode()
        certificate_dir = self.release.work / "gateway-tls"
        certificate_dir.mkdir()
        self.gateway_ca, _, _, _ = TlsFixture.create(certificate_dir, client_auth=False, dns_names=[self.hostname])
        self.release.apply({
            "apiVersion": "v1", "kind": "Secret", "metadata": {"name": "mcp-gateway-tls"},
            "type": "kubernetes.io/tls",
            "stringData": {"tls.crt": (certificate_dir / "cert.pem").read_text(),
                           "tls.key": (certificate_dir / "key.pem").read_text()},
        })
        self.release.apply({
            "apiVersion": "v1", "kind": "Secret", "metadata": {"name": api_secret},
            "stringData": {"env": f"BROKER__MASTER_KEY={master_key}\n"},
        }, {
            "apiVersion": "gateway.envoyproxy.io/v1alpha1", "kind": "EnvoyProxy",
            "metadata": {"name": "internal-broker-gateway"},
            "spec": {"provider": {"type": "Kubernetes", "kubernetes": {
                "envoyDeployment": {"name": self.release.workload("envoy"), "container": {"image": self.envoy_image}},
                "envoyService": {"type": "ClusterIP"}}}},
        })
        settings = self.release.work / "broker-values.json"
        settings.write_text(json.dumps({
            "secrets": {"kubernetes": {"apiSecretName": api_secret}},
            "gateway": {"parametersRef": {"group": "gateway.envoyproxy.io", "kind": "EnvoyProxy",
                                          "name": "internal-broker-gateway"}},
            "mcpbroker": {"config": {
                "server": {
                    "api": {"write_timeout": "180s", "idle_timeout": "220s"},
                    "broker": {"write_timeout": "180s", "idle_timeout": "220s"},
                },
                "controller": {"request_timeout_seconds": 210,
                               "watch_namespaces": [self.release.namespace]},
                "broker": {
                    "allowed_upstream_hosts": [self.bridge_host],
                    "deploy": {"kubernetes": {"workload_prefix": self.release.prefix}},
                    "artifacts": {"directory": "/workspace/.cache/artifacts", "secret_ref": "MCPBROKER_ARTIFACT_SIGNING_KEY"},
                },
            }},
        }))
        settings.chmod(0o600)
        self.release.helm("upgrade", "--install", self.release.prefix, str(chart), "--timeout", "150s",
                          "-f", str(settings),
                          "--set", "fullnameOverride=" + self.release.prefix,
                          "--set", "mcpbroker.image.repository=" + repository,
                          "--set-string", "mcpbroker.image.tag=" + tag,
                          "--set", "mcpbroker.image.pullPolicy=Never",
                          "--set", "gateway.enabled=true", "--set", "gateway.create=true",
                          "--set", "gateway.createClass=false", "--set", "gateway.tls.enabled=true",
                          "--set", "gateway.tls.secretName=mcp-gateway-tls",
                          "--set", "gateway.redirect.enabled=false", "--set", f"gateway.port={self.gateway_port}",
                          "--set", f"gateway.publicPort={self.gateway_port}",
                          "--set", "gateway.className=" + self.gateway_class,
                          "--set", "gateway.hostname=" + self.hostname,
                          "--set", "mcpbroker.config.controller.reconcile.startup_timeout_seconds=150")
        Kubernetes.run("wait", "--for=condition=Established", "crd/virtualmcpservers.mcpbroker.io", "--timeout=45s")
        for role in ("api", "controller"):
            self.release.cmd("rollout", "status", "deployment/" + self.release.workload(role), "--timeout=180s")
        gateway = json.loads(self.release.cmd("get", "gateway", "-o", "json"))["items"][0]
        selector = ("gateway.envoyproxy.io/owning-gateway-name=" + gateway["metadata"]["name"]
                    + ",gateway.envoyproxy.io/owning-gateway-namespace=" + self.release.namespace)
        # Envoy deployments may use their controller's namespace. The alias is owned by this scenario.
        deadline = time.monotonic() + 75
        while time.monotonic() < deadline:
            services = json.loads(Kubernetes.run("get", "service", "-A", "-l", selector, "-o", "json"))["items"]
            service = next((service for service in services if service["spec"]["type"] == "ClusterIP"), None)
            if service:
                metadata = service["metadata"]
                target = f'{metadata["name"]}.{metadata["namespace"]}.svc.cluster.local'
                self.gateway_service = metadata["name"], metadata["namespace"]
                self.release.apply({
                    "apiVersion": "v1", "kind": "Service", "metadata": {"name": "broker-ingress"},
                    "spec": {"type": "ExternalName", "externalName": target, "ports": [{"port": self.gateway_port}]},
                })
                return
            time.sleep(1)
        raise TimeoutError("Envoy Gateway did not create a data-plane Service")

    def _platform(self):
        self._install("clickhouse-server", "--set-string", f"image={self.clickhouse_image}", "--set-file", f"initSql={self.deployments / 'clickhouse-server/source/00-init.dml.sql'}", wait=False)
        self._install("clickhouse-mcp", "--set-string", f"image={self.clickhouse_mcp_image}", wait=False)
        chart = self.deployments / "flink-kubernetes-operator/helm"
        repository, tag = self.operator_image.rsplit(":", 1)
        self.release.helm("upgrade", "--install", self.release.workload("flink-operator"), str(chart),
                          "--timeout", "210s", "--set-string", f"operator.image.repository={repository}",
                          "--set-string", f"operator.image.tag={tag}", "--set", "operator.watchNamespaces[0]=" + self.release.mock_namespace,
                          "--set", "operator.nameOverride=" + self.release.workload("flink-kubernetes-operator"),
                          namespace=self.release.mock_namespace)
        wait = min(self.context.timeout, 330)
        for deployment in ("clickhouse-server", "clickhouse-mcp", "flink-kubernetes-operator"):
            try:
                self.release.cmd("rollout", "status", "deployment/" + self.release.workload(deployment),
                                 f"--timeout={wait}s", timeout=wait + 10, namespace=self.release.mock_namespace)
            except subprocess.CalledProcessError as error:
                raise RuntimeError(f"{deployment} rollout did not become ready. {error.stderr.strip()}") from error

    def _file_relay(self, context):
        namespace = self.release.mock_namespace
        share = self.release.work
        mailbox = share / ".cache"
        mailbox.mkdir()
        kubectl_program = shutil.which("kubectl")
        if not kubectl_program:
            raise RuntimeError("S01 requires real kubectl on the Relay host")
        kubectl_program = str(Path(kubectl_program).resolve())
        gcloud_program = share / "gcloud"
        shutil.copy2(self.deployments / "mcpbroker-relay-server/config/gcloud", gcloud_program)
        (share / "endpoints.json").write_text(json.dumps({"LOGGING_API": self.logging, "STORAGE_API": self.storage}))
        kubeconfig = self._scoped_kubeconfig()
        config = share / "mcpbroker-relay-server.yaml"
        scoped = [f"--namespace={namespace}"]
        backend = {"kind": "command", "timeout": "30s", "file_max_bytes": 1048576}
        psk = self.relay_psk
        relay_manifest = RelayManifest.file(config, "file:///workspace/.cache")
        config.write_text(json.dumps({"relayer": {
            "bridge": {"poll_interval": "40ms"},
            "backends": [
                {**backend, "name": "command-exec", "permissions": {"prefix_envs": ["KUBE_LOG_LEVEL"],
                                                            "allow": ["Bash(gcloud logging read *)"]}},
                {**backend, "name": "flink-lifecycle",
                    "stdin": {"kubectl_flink": {"kind": "flink_deployment", "namespace": namespace}},
                    "rules": {
                        "kubectl": {"program": kubectl_program, "env": {"KUBECONFIG": str(kubeconfig)},
                                    "argv": [
                                        [*scoped, "--request-timeout=15s", "--context=troubleshooting",
                                         "get", "flinkdeployments.flink.apache.org", "-o", "json"],
                                        [*scoped, "--request-timeout=15s", "--context=troubleshooting",
                                         "get", "deployments.apps", "-o", "wide"],
                                        [*scoped, "--request-timeout=15s", "--context=troubleshooting",
                                         "logs", self._jobmanager_selector(), "--since=30m", "--since-time=",
                                         "--tail=200", "--limit-bytes=1048576", "--timestamps=true"],
                                    ]},
                        "kubectl_flink": {"program": kubectl_program, "env": {"KUBECONFIG": str(kubeconfig)},
                        "argv": [
                            [*scoped, "--request-timeout=25s", "create", "-f", "-", "--dry-run=client", "-o", "json"],
                            [*scoped, "--request-timeout=15s", "get", "flinkdeployments.flink.apache.org",
                             f"--field-selector=metadata.name={self.job}", "-o", "json"],
                        ],
                        "write_argv": [
                            [*scoped, "--request-timeout=25s", "apply", "-f", "-"],
                            [*scoped, "--request-timeout=25s", "delete",
                             f"flinkdeployments.flink.apache.org/{self.job}", "--ignore-not-found=true", "--wait=false"],
                        ],
                        "allow_write": True}},
                },
            ],
        }}))
        self.relay_config = config
        self.relay_binary = Path(os.getenv("MCP_BROKER_BINARY", context.root.parents[1] / "target/debug/mcpbroker")).resolve(strict=True)
        self.relay_environment = {**os.environ, "PATH": str(share) + os.pathsep + os.environ["PATH"], "relay-file-psk": psk}
        relay_log = self.release.stack.enter_context((context.evidence / "file-relay-server.log").open("w"))
        self.release.stack.enter_context(Host.service([self.relay_binary, "-c", config, "relay", "--server", "-f", relay_manifest, "--mailbox-path", mailbox],
                                                     env=self.relay_environment, cwd=share, log=relay_log))
        bridge = {
            "relayer": {"bridge": {"listen": "0.0.0.0:8080", "timeout": "45s", "poll_interval": "40ms"}},
        }
        self.release.apply(
            {"apiVersion": "v1", "kind": "Secret", "metadata": {"name": "relay-file-psk"},
             "stringData": {"key": psk}},
            {"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": self.bridge},
             "data": {"config.yaml": json.dumps(bridge), "relay.vms.json": relay_manifest.read_text()}},
            {"apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"name": self.bridge},
             "spec": {"selector": {"matchLabels": {"app": self.bridge}}, "template": {
                "metadata": {"labels": {"app": self.bridge}}, "spec": {
                "automountServiceAccountToken": False, "securityContext": self._workspace_user(),
                "containers": [{"name": "bridge", "image": self.broker_image, "imagePullPolicy": "Never",
                                "args": ["-c", "/config/config.yaml", "relay", "--bridge", "-f", "/config/relay.vms.json"],
                                "readinessProbe": {"httpGet": {"path": "/healthz", "port": 8080},
                                                   "timeoutSeconds": 5},
                                "volumeMounts": [{"name": "workspace", "mountPath": "/workspace"},
                                                 {"name": "relay-psk", "mountPath": "/var/run/secrets/mcpbroker/relay-file-psk",
                                                  "readOnly": True},
                                                 {"name": "config", "mountPath": "/config", "readOnly": True}]}],
                "volumes": [self._workspace_volume(), {"name": "config", "configMap": {"name": self.bridge}},
                            {"name": "relay-psk", "secret": {"secretName": "relay-file-psk"}}],
             }}}},
            {"apiVersion": "v1", "kind": "Service", "metadata": {"name": self.bridge},
             "spec": {"selector": {"app": self.bridge}, "ports": [{"port": 8080}]}},
            namespace=self.release.relay_namespace,
        )
        wait = min(context.timeout, 180)
        self.release.cmd("rollout", "status", "deployment/" + self.bridge, f"--timeout={wait}s", timeout=wait + 10,
                         namespace=self.release.relay_namespace)

    def _scoped_kubeconfig(self):
        group = "flink.apache.org"
        return self.release.scoped_kubeconfig("troubleshooting-repair", self.release.mock_namespace, [
            {"apiGroups": [group], "resources": ["flinkdeployments"], "verbs": ["get", "list", "create", "patch"]},
            {"apiGroups": [group], "resources": ["flinkdeployments"], "resourceNames": [self.job], "verbs": ["delete"]},
            {"apiGroups": ["apps"], "resources": ["deployments"], "verbs": ["get", "list"]},
            {"apiGroups": [""], "resources": ["pods"], "verbs": ["get", "list"]},
            {"apiGroups": [""], "resources": ["pods/log"], "verbs": ["get"]},
        ], context="troubleshooting")

    def _workspace_user(self):
        return {"runAsUser": os.getuid(), "runAsGroup": os.getgid()}

    def _workspace_volume(self):
        return {"name": "workspace", "hostPath": {"path": str(self.release.work), "type": "Directory"}}

    def _jobmanager_selector(self):
        return f"--selector=app={self.job},component=jobmanager"

    def _register(self):
        catalog = self.deployments / "mcpbroker-api/config/manifests/mcpserver"
        api = self.release.start_forward(f"service/{self.release.workload('api')}", 8081)
        credentials = {"RELAY_PSK": self.relay_psk, "MCPBROKER_ARTIFACT_SIGNING_KEY": secrets.token_hex(32)}
        registered = set()
        for name in ("gcp-log-query", "k8s-flink-diagnosis"):
            file = catalog / f"{name}.v1.virtualmcpserver.yaml"
            resource = yaml.safe_load(file.read_text())
            spec = resource["spec"]
            reference = spec["secretRef"]
            if reference not in registered:
                Http.request(f"{api}/api/secrets", {"name": reference, "values": credentials}, expected=201)
                registered.add(reference)
            for backend in spec["backends"]:
                if backend["kind"] == "relay":
                    backend["tunnel"]["endpoint"] = f"http://{self.bridge_host}:8080/"
            if name == "gcp-log-query":
                spec["virtualTools"] = [tool for tool in spec["virtualTools"] if tool["name"] == "gcp_log_download"]
                properties = spec["virtualTools"][0]["inputSchema"]["properties"]
                properties["namespace"]["enum"] = [self.release.mock_namespace]
                properties["project_id"]["enum"] = ["troubleshooting-fixture"]
                properties["account"]["enum"] = [self.logging_account]
                spec["virtualTools"][0]["pipeline"][-1]["spec"].pop("expr", None)
            else:
                selected = {"k8s_flink_deployment_list", "k8s_flink_deployment_logs",
                            "k8s_flink_deployment_apply", "k8s_flink_deployment_delete"}
                spec["virtualTools"] = [tool for tool in spec["virtualTools"] if tool["name"] in selected]
                basic = yaml.safe_load((catalog / "k8s-basic-diagnosis.v1.virtualmcpserver.yaml").read_text())
                spec["virtualTools"].append(next(tool for tool in basic["spec"]["virtualTools"]
                                                 if tool["name"] == "k8s_basic_deployment_list"))
                namespace = self.release.mock_namespace
                for tool in spec["virtualTools"]:
                    tool["enabled"] = True
                    tool["inputSchema"]["properties"]["namespace"].update(enum=[namespace], default=namespace)
                    if tool["name"].endswith(("_list", "_logs")):
                        tool["inputSchema"]["properties"]["kube_context"].update(
                            enum=["troubleshooting"], default="troubleshooting")
                        command = next(step["spec"] for step in tool["pipeline"] if step["kind"] == "command")
                        command["backendRef"] = "flink-lifecycle"
                        command["invoke"].pop("env", None)
                    else:
                        tool["pipeline"][0]["spec"]["vars"]["allowed"] = [namespace]
            self.release.apply(resource)
            resource_name = resource["metadata"]["name"]
            self.release.cmd("wait", "--for=condition=Ready", f"virtualmcpserver/{resource_name}", "--timeout=220s")
            observed = json.loads(self.release.cmd("get", "virtualmcpserver", resource_name, "-o", "json"))
            metadata, status = observed["metadata"], observed["status"]
            assert "mcpbroker.io/workload" in metadata.get("finalizers", ()), metadata
            assert status["observedGeneration"] == metadata["generation"], status
            workload = self.release.workload(resource_name)
            applied = json.loads(self.release.cmd("get", "deployment", workload, "-o", "json"))
            container = applied["spec"]["template"]["spec"]["containers"][0]
            assert container["command"] == ["mcpbroker"]
            assert container["args"] == ["broker", "-f", "/etc/mcpbroker-instance/manifest.yaml",
                                         "--config", "/etc/mcpbroker-instance/config.yaml"]
            mount = next(volume for volume in container["volumeMounts"] if volume["name"] == "credentials")
            assert mount["readOnly"] and mount["subPath"] == "credentials.env"
            assert mount["mountPath"] == f"/run/secrets/mcpbroker/broker/{reference}.env", mount
            (self.context.evidence / f"controller-{resource_name}.json").write_text(json.dumps({
                "uid": metadata["uid"], "generation": metadata["generation"], "endpoint": status["endpoint"],
                "deployment": workload, "command": container["command"] + container["args"],
                "secretRef": reference, "credentialMount": mount["mountPath"],
            }, indent=2) + "\n")
            if name != "gcp-log-query":
                continue
            deployment = self.release.workload(resource_name)
            patch = {"spec": {"template": {"spec": {"securityContext": self._workspace_user(),
                "volumes": [self._workspace_volume()], "containers": [{"name": "broker",
                    "readinessProbe": {"timeoutSeconds": 5, "failureThreshold": 6},
                    "volumeMounts": [{"name": "workspace", "mountPath": "/workspace", "readOnly": True}]}]}}}}
            self.release.cmd("patch", "deployment", deployment, "--type=strategic", "-p", json.dumps(patch))
            self.release.cmd("rollout", "status", "deployment/" + deployment, "--timeout=150s")

    def _upload_initial_jar(self):
        filename = "website-growth-v1.jar"
        jar = Docker.run("run", "--rm", "--pull=never", "--network", "none", "--entrypoint", "cat",
                         self.flink_image, "/opt/flink/usrlib/" + filename, timeout=self.release.timeout).stdout
        url = self.storage + "/upload/storage/v1/b/troubleshooting-fixtures/o?uploadType=media&name=" + quote("jobs/" + filename, safe="")
        with urlopen(Request(url, data=jar, headers={"Content-Type": "application/java-archive"}), timeout=20) as response:
            assert json.load(response)["size"] == str(len(jar)), f"GCS did not store {filename}"
        Http.request(self._repair_object(), expected=404)

    def _start_job(self):
        job = self._render_job("v1", 0)
        rendered = next(resource for resource in yaml.safe_load_all(job) if resource["kind"] == "FlinkDeployment")
        fixture = yaml.safe_load((self.deployments / "mcpbroker-relay-server/config/flink-deployment.yaml").read_text())
        assert rendered["metadata"]["name"] == fixture["metadata"]["name"] == self.job
        assert rendered["metadata"]["namespace"] == fixture["metadata"]["namespace"] == self.release.mock_namespace
        assert rendered["spec"]["restartNonce"] == fixture["spec"]["restartNonce"] == 0
        assert rendered["spec"]["job"]["jarURI"].rsplit("/", 1)[-1] == "website-growth-v1.jar"
        assert fixture["spec"]["job"]["jarURI"].rsplit("/", 1)[-1] == "website-growth-v1.jar"
        assert rendered["spec"]["job"]["entryClass"] == fixture["spec"]["job"]["entryClass"]
        self._mock_cmd("apply", "-f", "-", payload=job.decode())

    def _render_job(self, version, nonce):
        return self.release.helm("template", self.release.workload("website-growth"),
                                 str(self.deployments / "mock-etl-flink/helm"), "--set", f"jobVersion={version}",
                                 "--set-string", f"flinkImage={self.flink_image}",
                                 "--set-string", "artifactImage=" + E2EImagesDefinitions.reference("mock-gcp-storage-service"),
                                 "--set", f"restartNonce={nonce}", namespace=self.release.mock_namespace)

    def _job_failure(self):
        deadline = time.monotonic() + min(self.context.timeout, 360)
        last_logs = {}
        last_conditions = {}
        self.jm_pod = None
        while time.monotonic() < deadline:
            try:
                pods = self._mock_cmd("get", "pods", "-l", "app=" + self.job, "-o", "json", timeout=15)
            except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
                time.sleep(2)
                continue
            workload_pods = json.loads(pods)["items"]
            self.jm_pod = next((pod["metadata"]["name"] for pod in workload_pods
                                if pod["metadata"].get("labels", {}).get("component") == "jobmanager"), self.jm_pod)
            for pod in workload_pods:
                name = pod["metadata"]["name"]
                last_conditions[name] = [condition for condition in pod.get("status", {}).get("conditions", [])
                                         if condition.get("status") != "True"]
                try:
                    logs = self._mock_cmd("logs", name, "-c", "flink-main-container", "--tail=200", timeout=10)
                except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
                    continue
                last_logs[name] = logs
                if "VISIT_DELTA_TYPE_MISMATCH" in logs:
                    (self.context.evidence / "flink-v1-failure.log").write_text(f"{name}\n{logs}")
                    return name, "\n".join(line for line in logs.splitlines() if "VISIT_DELTA_TYPE_MISMATCH" in line)
            time.sleep(2)
        evidence = self.context.evidence / "flink-startup.log"
        evidence.write_text("\n".join(f"{pod}\n{json.dumps(conditions, indent=2)}\n{last_logs.get(pod, '')}"
                                      for pod, conditions in last_conditions.items()))
        raise TimeoutError(f"The Flink application did not emit the expected failure. See {evidence}")

    def _publish_log(self, failure):
        self.pod, self.log_text = failure
        self._publish_log_entry(self.pod, self.log_text, "ERROR", "etl-visit-type-1")

    def _publish_log_entry(self, pod, text, severity, insert_id):
        entry = {"logName": "projects/troubleshooting-fixture/logs/flink", "severity": severity, "insertId": insert_id,
                 "timestamp": datetime.now(timezone.utc).isoformat().replace("+00:00", "Z"), "textPayload": text,
                 "resource": {"type": "k8s_container", "labels": {
                     "project_id": "troubleshooting-fixture", "location": "local", "cluster_name": "colima",
                     "namespace_name": self.release.mock_namespace, "pod_name": pod, "container_name": "flink-main-container"}}}
        Http.request(self.logging + "/fixture/entries", {"entry": entry}, expected=201)

    def _repair_payload(self):
        release = self._render_job("v2", 1)
        repaired = next(resource for resource in yaml.safe_load_all(release) if resource["kind"] == "FlinkDeployment")
        return b64encode(yaml.safe_dump(repaired).encode()).decode()

    def _configure_model(self):
        project = self.deployments / "mock-etl-flink/source"
        project_paths = ["pom.xml", "repair-request.md"]
        generated_source = f"src/main/java/{self.job_package}/VisitGrowthFlinkJobV2.java"
        for path in (project / "src").rglob("*"):
            relative = path.relative_to(project)
            project_path = relative.as_posix()
            if (path.is_file() and project_path != generated_source
                    and not any(part.startswith(".") for part in relative.parts)):
                project_paths.append(project_path)
        Http.request(self.model + "/fixture/scenario", {
            "name": "e2e-flink-troubleshooting",
            "variables": {"namespace": self.release.mock_namespace, "deployment": self.job,
                          "pod_name": self.pod, "jm_pod": self.jm_pod or self.pod, "repair": self.repair,
                          "project_inventory": "\n".join(sorted(project_paths)), "project_root": self.project_root},
        }, expected=201)

    def _verify_repair_boundaries(self):
        self.flink_mcp = self.release.start_forward("service/" + self.release.workload("k8s-flink-diagnosis"), 8081) + "/mcp"
        deployments = Mcp.call(self.flink_mcp, "k8s_basic_deployment_list")
        assert deployments["exit_code"] == 0
        assert any(line.split()[:2] == [self.release.workload("clickhouse-server"), "1/1"]
                   for line in deployments["stdout"].splitlines())
        repair = b64decode(self.repair).decode()
        before = json.loads(self._mock_cmd("get", "flinkdeployment", self.job, "-o", "json"))
        assert before["spec"]["job"]["jarURI"].endswith("/website-growth-v1.jar")
        assert any(item["name"] == self.job for item in Mcp.call(self.flink_mcp, "k8s_flink_deployment_list"))
        for payload in (
            "AAAA=AAA",
            Kubernetes.encode_manifest(repair + "\n---\n" + repair),
            Kubernetes.encode_manifest(repair.replace("kind: FlinkDeployment", "kind: ConfigMap")),
            Kubernetes.encode_manifest(repair.replace(f"namespace: {self.release.mock_namespace}", "namespace: outside-fixture")),
            Kubernetes.encode_manifest(repair + "\n#" + "x" * 65536),
        ):
            result = Mcp.rpc(self.flink_mcp, "tools/call", {
                "name": "k8s_flink_deployment_apply", "arguments": {"manifest_stdin_base64": payload},
            })
            assert "error" in result or result["result"].get("isError"), result
        after = json.loads(self._mock_cmd("get", "flinkdeployment", self.job, "-o", "json"))
        assert after["metadata"]["generation"] == before["metadata"]["generation"]

    def _opencode(self):
        deadline = min(self.context.timeout, 720)
        gateway_name, gateway_namespace = self.gateway_service
        gateway_ip = self._endpoint_address(gateway_name, gateway_namespace, self.gateway_port)
        model_ip = self._endpoint_address("mock-openai-service", self.release.mock_namespace, 8080)
        warehouse_ip = self._endpoint_address("clickhouse-mcp", self.release.mock_namespace, 8000)
        storage_ip = self._endpoint_address("mock-gcp-storage-service", self.release.mock_namespace, 8080)
        aliases = {}
        for hostname, address in (
            (self.hostname, gateway_ip), ("mock-openai-service", model_ip),
            ("clickhouse-mcp", warehouse_ip), ("mock-gcp-storage-service", storage_ip),
        ):
            aliases.setdefault(address, []).append(hostname)
        gateway = f"https://{self.hostname}:{self.gateway_port}"
        endpoints = {
            "cloud": gateway + "/gcp-log-query",
            "flink": gateway + "/k8s-flink-diagnosis",
            "warehouse": "http://clickhouse-mcp:8000/mcp",
        }
        job_name = self.release.workload("opencode-troubleshooting")
        recorder_volume, recorder, recorder_url = OpenCodeFixture.mcp_recorder(
            self.release, job_name, endpoints, E2EImagesDefinitions.reference("python"),
            namespace=self.release.mock_namespace, ca=self.gateway_ca,
        )
        provider = "fixture"
        model_name = "e2e-troubleshooting-fixture"
        fixture_model = f"{provider}/{model_name}"
        java_source = f"src/main/java/{self.job_package}/VisitGrowthFlinkJob"
        conf = {
            "$schema": "https://opencode.ai/config.json", "model": fixture_model,
            "formatter": False,
            "compaction": {"auto": False},
            "providers": {provider: {"package": "@opencode/ai/providers/openai-compatible", "name": "Troubleshooting Fixture",
                           "settings": {"baseURL": "http://mock-openai-service:8080/v1", "apiKey": "fixture"},
                           "models": {model_name: {"name": "Troubleshooting Fixture",
                                      "capabilities": {"tools": True, "input": ["text"], "output": ["text"]}}}}},
            "mcp": {"servers": {name: {"type": "remote", "url": f"{recorder_url}/{name}",
                                       "codemode": False, "protocol": "legacy"} for name in endpoints}},
            "permissions": [
                {"action": "*", "resource": "*", "effect": "deny"},
                *({"action": "*" + name, "resource": "*", "effect": "allow"}
                  for name in ("gcp_log_download", "k8s_flink_deployment_list", "k8s_flink_deployment_apply",
                               "k8s_flink_deployment_logs", "run_query")),
                {"action": "webfetch", "resource": endpoints["cloud"] + "?artifact=*", "effect": "allow"},
                {"action": "glob", "resource": self.project_glob, "effect": "allow"},
                *({"action": "read", "resource": path, "effect": "allow"}
                  for file in (f"{java_source}V1.java", "repair-request.md")
                  for path in (file, f"{self.project_root}/{file}")),
                *({"action": action, "resource": path, "effect": "allow"}
                  for action in ("edit", "write")
                  for path in (f"{java_source}V2.java", f"{self.project_root}/{java_source}V2.java")),
                {"action": "shell", "resource": self.build_command, "effect": "allow"},
                {"action": "shell", "resource": "./.fixture/repair upload", "effect": "allow"},
            ],
        }
        # The first model request can run while OpenCode discovers MCP tools. Warm the same server and location
        # with a separate session so the troubleshooting prompt sees the initialized catalog.
        script = """set -eu
if [ ! . -ef "$FLINK_REPAIR_WORKSPACE" ] || [ ! -f pom.xml ] || [ ! -d src/main/java ]; then
  printf 'OpenCode must start in the Flink Maven project at %s\\n' "$FLINK_REPAIR_WORKSPACE" >&2
  exit 1
fi
mkdir -p "$HOME"
opencode serve --hostname 127.0.0.1 --port 4096 --print-logs >/tmp/opencode-server.log 2>&1 &
pid=$!
trap 'kill "$pid" 2>/dev/null || true; cat /tmp/opencode-server.log >&2' EXIT
ready=false
for delay in 1 2 3 5; do
  if timeout 25 opencode run --server http://127.0.0.1:4096 --model "$OPENCODE_FIXTURE_MODEL" --format json --title 'Catalog warmup' 'Prepare the troubleshooting tool catalog.' >/tmp/warmup.log 2>&1 &&
     grep -Fq 'Troubleshooting catalog initialized.' /tmp/warmup.log; then
    ready=true
    break
  fi
  sleep "$delay"
done
if [ "$ready" = false ]; then
  cat /tmp/warmup.log >&2
  exit 1
fi
opencode run --server http://127.0.0.1:4096 --model "$OPENCODE_FIXTURE_MODEL" --format json --title 'Analysis Flink job failed issues' "$TROUBLESHOOTING_PROMPT"
"""
        workspace = {"name": "work", "mountPath": "/work"}
        project_env = {"name": "FLINK_REPAIR_WORKSPACE", "value": self.project_root}
        cloud_volume = {"name": "cloud", "mountPath": "/fixture/cloud", "readOnly": True}
        repair_container = {"image": self.repair_image, "imagePullPolicy": "Never", "volumeMounts": [workspace],
                            "command": ["/bin/sh", "/fixture/repair"], "env": [project_env]}
        self.release.apply(
            {"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": "opencode-repair-cloud"}, "data": {
                "gcloud": (self.deployments / "mcpbroker-relay-server/config/gcloud").read_text(),
                "endpoints.json": json.dumps({"STORAGE_API": "http://mock-gcp-storage-service:8080"}),
            }},
            {"apiVersion": "batch/v1", "kind": "Job", "metadata": {"name": job_name},
            "spec": {"backoffLimit": 0, "activeDeadlineSeconds": deadline, "template": {"spec": {
                "restartPolicy": "Never", "automountServiceAccountToken": False,
                "securityContext": {"runAsUser": 1000, "runAsGroup": 1000, "fsGroup": 1000},
                "hostAliases": [{"ip": address, "hostnames": names} for address, names in aliases.items()],
                "volumes": [recorder_volume, {"name": "work", "emptyDir": {}},
                            {"name": "cloud", "configMap": {"name": "opencode-repair-cloud"}}],
                "initContainers": [recorder, {**repair_container, "name": "prepare-repair", "args": ["prepare"],
                                    "workingDir": workspace["mountPath"]}],
                "containers": [{"name": "opencode", "image": self.opencode_image, "imagePullPolicy": "Never",
                    "workingDir": self.project_root, "volumeMounts": [workspace, {"name": "mcp-wire", "mountPath": "/wire", "readOnly": True}],
                    "command": ["/bin/sh", "-c"], "args": [script],
                    "resources": {"requests": {"cpu": "200m", "memory": "256Mi"},
                                  "limits": {"cpu": "1", "memory": "768Mi"}},
                    "env": [project_env, {"name": "HOME", "value": "/work/opencode-home"},
                            {"name": "NODE_EXTRA_CA_CERTS", "value": "/wire/ca.pem"},
                            {"name": "SSL_CERT_FILE", "value": "/wire/ca.pem"},
                            {"name": "OPENCODE_FIXTURE_MODEL", "value": fixture_model},
                            {"name": "OPENCODE_CONFIG_CONTENT", "value": json.dumps(conf)},
                            {"name": "TROUBLESHOOTING_PROMPT", "value": (
                                f"{self.prompt}: {self.release.mock_namespace}/{self.job}\n\n"
                                f"JM/worker log excerpt from {self.pod}:\n{self.log_text[:1500]}\n\n"
                                "List the entire Maven project, inspect V1, confirm the failure from Cloud Logging, write the V2 repair, "
                                "build and upload it, apply the reviewed deployment, then verify the V2 JobManager logs through the Flink tool and check ClickHouse output."
                            )},
                            {"name": "OPENCODE_PASSWORD", "value": secrets.token_urlsafe(24)},
                            {"name": "OPENCODE_DISABLE_MODELS_FETCH", "value": "true"},
                            {"name": "OPENCODE_DISABLE_AUTOUPDATE", "value": "true"}]},
                    {**repair_container, "name": "repair-build", "args": ["serve"], "workingDir": self.project_root,
                     "volumeMounts": [workspace, cloud_volume],
                     "resources": {"requests": {"cpu": "150m", "memory": "256Mi"},
                                   "limits": {"cpu": "1", "memory": "768Mi"}}}],
            }}}}, namespace=self.release.mock_namespace)
        try:
            until = time.monotonic() + deadline
            while time.monotonic() < until:
                try:
                    pods = json.loads(self._mock_cmd("get", "pods", "-l", f"job-name={job_name}",
                                                       "-o", "json", timeout=10))["items"]
                except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
                    time.sleep(2)
                    continue
                for pod in pods:
                    status = pod["status"]
                    if status.get("phase") == "Succeeded":
                        return
                    for container in (*status.get("initContainerStatuses", ()), *status.get("containerStatuses", ())):
                        terminated = container.get("state", {}).get("terminated")
                        if terminated and terminated["exitCode"] != 0 and container["name"] != "mcp-wire":
                            raise RuntimeError(f"OpenCode Job container {container['name']} exited with "
                                               f"status {terminated['exitCode']}. See opencode.jsonl in the scenario evidence.")
                time.sleep(2)
            raise TimeoutError("OpenCode Job did not complete")
        finally:
            path = self.context.evidence / "opencode.jsonl"
            try:
                logs = self._mock_cmd("logs", f"job/{job_name}", "-c", "opencode", timeout=30)
            except (subprocess.CalledProcessError, subprocess.TimeoutExpired) as error:
                logs = str(error)
            path.write_text(logs)
            try:
                model_log = self._mock_cmd("logs", f"deployment/{self.release.workload('mock-openai-service')}", timeout=30)
                OpenCodeFixture.save_wire_log(model_log, "model_http", path.with_name("model-http.jsonl"))
                mcp_log = self._mock_cmd("logs", f"job/{job_name}", "-c", "mcp-wire", timeout=30)
                OpenCodeFixture.save_wire_log(mcp_log, "mcp_http", path.with_name("mcp-http.jsonl"))
            except (subprocess.CalledProcessError, subprocess.TimeoutExpired) as error:
                path.with_name("wire-collection-error.txt").write_text(str(error))
            try:
                trace = Http.request(self.model + "/fixture/trace", timeout=5)
                requests = {**trace["requests"], "last_error": trace["last_error"]}
            except (OSError, AssertionError, KeyError) as error:
                requests = {"unavailable": str(error)}
            path.with_name("model-requests.json").write_text(json.dumps(requests, indent=2) + "\n")

    @staticmethod
    def _endpoint_address(service_name, namespace, expected_port):
        selector = "kubernetes.io/service-name=" + service_name
        deadline = time.monotonic() + 45
        while time.monotonic() < deadline:
            try:
                slices = json.loads(Kubernetes.run("get", "endpointslices", "-l", selector, "-o", "json",
                                            namespace=namespace, timeout=10))
            except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
                time.sleep(1)
                continue
            for item in slices["items"]:
                if not any(port.get("port") == expected_port for port in (item.get("ports") or ())):
                    continue
                for endpoint in (item.get("endpoints") or ()):
                    if (endpoint.get("conditions") or {}).get("ready") and endpoint.get("addresses"):
                        return endpoint["addresses"][0]
            time.sleep(1)
        raise TimeoutError(f"No ready endpoint for {namespace}/{service_name} on pod port {expected_port}")

    def _tool_trace(self, context):
        trace = Http.request(self.model + "/fixture/trace")
        actions = trace["actions"]
        tools = [action["tool"] for action in actions]
        requests = trace["requests"]
        assert requests["warmup"] >= 1 and requests["unmatched"] == 0 and not trace["last_error"], trace
        assert trace["completed"] and trace["tool_results"] == len(tools), (trace["completed"], trace["tool_results"], tools)
        assert trace["confirmed"] == [action["id"] for action in actions], trace
        wire = [json.loads(line) for line in (context.evidence / "model-http.jsonl").read_text().splitlines()]
        self._verify_input_log(context, wire)
        transcript = (context.evidence / "opencode.jsonl").read_text()
        receipts = OpenCodeFixture.verify_receipts(transcript, wire, actions)
        (context.evidence / "tool-receipts.json").write_text(json.dumps(receipts, indent=2) + "\n")
        mcp_wire = [json.loads(line) for line in (context.evidence / "mcp-http.jsonl").read_text().splitlines()]
        observed = {packet["request"]["body"]["params"]["name"] for packet in mcp_wire
                    if isinstance(packet["request"]["body"], dict)
                    and packet["request"]["body"].get("method") == "tools/call" and packet["response"]["status"] == 200}
        assert {"gcp_log_download", "k8s_flink_deployment_list", "k8s_flink_deployment_apply",
                "k8s_flink_deployment_logs", "run_query"} <= observed, observed
        assert requests["matched"] >= len(tools) + 1, requests
        steps = [action["step"] for action in actions]
        assert list(dict.fromkeys(steps)) == [
            "e2e-inspect-project", "e2e-read-source", "e2e-download-logs", "e2e-read-logs", "e2e-diagnose-flink",
            "e2e-request-repair", "e2e-write-repair", "e2e-build-v2", "e2e-upload-v2", "e2e-apply-v2", "e2e-wait-for-recovery",
            "e2e-read-jobmanager-logs", "e2e-verify-source", "e2e-verify-growth",
        ], steps
        counts = Counter(steps)
        repeatable = {"e2e-wait-for-recovery", "e2e-read-jobmanager-logs", "e2e-verify-growth"}
        assert all(counts[step] == 1 for step in steps if step not in repeatable), counts
        assert "25% growth" in trace["summary"] and "uploaded" in trace["summary"], trace
        report = {"model_requests": requests, "tool_calls": dict(Counter(tools)), "steps": dict(counts),
                  "confirmed_tool_ids": trace["confirmed"], "summary": trace["summary"]}
        (context.evidence / "tool-calls.json").write_text(json.dumps(report, indent=2) + "\n")
        return actions

    def _verify_input_log(self, context, wire):
        excerpt = self.log_text[:1500]
        assert "VISIT_DELTA_TYPE_MISMATCH" in excerpt
        for index, exchange in enumerate(wire, 1):
            body = exchange["request"]["body"]
            if not isinstance(body, dict) or not body.get("tools"):
                continue
            for message in body.get("messages", []):
                if message.get("role") != "user":
                    continue
                prompt = message["content"]
                if isinstance(prompt, list):
                    prompt = "".join(part.get("text", "") for part in prompt if part.get("type") == "text")
                if isinstance(prompt, str) and self.prompt in prompt:
                    assert excerpt in prompt and self.pod in prompt, prompt
                    assert exchange["response"]["status"] == 200, exchange["response"]
                    (context.evidence / "opencode-input.json").write_text(json.dumps({
                        "modelExchange": index, "pod": self.pod, "v1ErrorExcerpt": excerpt, "prompt": prompt,
                    }, indent=2) + "\n")
                    return
        raise AssertionError("The V1 error log did not reach the model in the OpenCode troubleshooting prompt")

    def _verify_log_download(self, actions):
        request = next(action for action in actions if action["step"] == "e2e-download-logs")
        assert request["arguments"] == {
            "project_id": "troubleshooting-fixture", "account": self.logging_account, "pod_name": self.pod, "limit": 10,
        }, request
        download = next(action["arguments"] for action in actions if action["step"] == "e2e-read-logs")
        url = urlsplit(download["url"])
        assert url.hostname == self.hostname and url.path == "/gcp-log-query", (url.hostname, url.path)
        assert parse_qs(url.query).get("artifact") and download["format"] == "text"
        mailbox = self.release.work / ".cache"
        assert all((mailbox / file).is_file() for file in ("app.log", "app.out", "app.idx", "app.out.idx"))
        assert any("VISIT_DELTA_TYPE_MISMATCH" in file.read_text(errors="replace")
                   for file in (mailbox / "artifacts").glob("*") if file.is_file())

    def _repair_object(self):
        return self.storage + "/storage/v1/b/troubleshooting-fixtures/o/jobs%2Fwebsite-growth-v2.jar"

    def _verify_uploaded_repair(self, actions):
        write = next(action for action in actions if action["step"] == "e2e-write-repair")
        build = next(action for action in actions if action["step"] == "e2e-build-v2")
        assert build["arguments"]["command"] == self.build_command, build
        source_sha = sha256(write["arguments"]["content"].encode()).hexdigest()
        with urlopen(self._repair_object() + "?alt=media", timeout=20) as response:
            with ZipFile(BytesIO(response.read())) as jar:
                entry = "io.mcpbroker.e2e.autonomy_operations.VisitGrowthFlinkJobV2"
                assert f"Main-Class: {entry}" in jar.read("META-INF/MANIFEST.MF").decode()
                assert self.recovery_marker.encode() in jar.read(entry.replace(".", "/") + ".class")
                assert jar.read("META-INF/mcpbroker-repair-source.sha256").decode().strip() == source_sha
                assert all(not item.endswith("VisitGrowthFlinkJobV1.class") for item in jar.namelist())

    def _verify_flink_recovery(self, actions):
        apply = next(action for action in actions if action["step"] == "e2e-apply-v2")
        assert apply["tool"].endswith("k8s_flink_deployment_apply")
        assert apply["arguments"]["manifest_stdin_base64"] == self.repair
        deployment = json.loads(self._mock_cmd("get", "flinkdeployment", self.job, "-o", "json"))
        spec = deployment["spec"]
        assert spec["restartNonce"] == 1 and spec["job"]["jarURI"] == "local:///artifact/website-growth-v2.jar", spec
        assert spec["job"]["entryClass"] == "io.mcpbroker.e2e.autonomy_operations.VisitGrowthFlinkJobV2"
        deadline = time.monotonic() + min(self.context.timeout, 120)
        while time.monotonic() < deadline:
            status = deployment.get("status", {})
            job = status.get("jobStatus", {})
            if (status.get("observedGeneration") == deployment["metadata"]["generation"]
                    and job.get("jobName") == "Website visit growth V2"):
                if job.get("state") == "FINISHED":
                    (self.context.evidence / "flink-v2-deployment.json").write_text(json.dumps(deployment, indent=2) + "\n")
                    return
                if job.get("state") in {"FAILED", "CANCELED"}:
                    raise AssertionError(f"The V2 Flink application exited with {job['state']}: {job}")
            time.sleep(2)
            deployment = json.loads(self._mock_cmd("get", "flinkdeployment", self.job, "-o", "json"))
        raise TimeoutError(f"Flink did not report V2 completion: {deployment.get('status', {}).get('jobStatus')}")

    def _verify_recovery_relay(self, context):
        records = FileRelayEvidence.capture(self.relay_binary, self.relay_config, self.release.work / ".cache",
                                            self.relay_environment, context.evidence, tail=500)
        calls = [item for item in records["requests"] if item.get("method") == "tools/call"]
        apply_args = [f"--namespace={self.release.mock_namespace}", "--request-timeout=25s", "apply", "-f", "-"]
        (apply_index, apply), = (
            (index, item) for index, item in enumerate(calls)
            if item["params"]["name"] == "flink-lifecycle__k8s_flink_deployment_apply"
            and item["params"]["arguments"]["args"] == apply_args
        )
        invocation = apply["params"]["arguments"]
        assert invocation["command"] == "kubectl_flink", invocation["command"]
        # The tool submits the JSON resource produced by the kubectl dry run.
        assert json.loads(b64decode(invocation["stdin_base64"])) == yaml.safe_load(b64decode(self.repair)), apply["id"]
        replies = {item.get("id"): item for item in records["responses"]}
        apply_result = replies[apply["id"]]["result"]["structuredContent"]
        assert apply_result["exit_code"] == 0 and "configured" in apply_result["stdout"], apply_result
        for item in calls[apply_index + 1:]:
            if item["params"]["name"] != "flink-lifecycle__k8s_flink_deployment_logs":
                continue
            invocation = item["params"]["arguments"]
            assert invocation["command"] == "kubectl" and self._jobmanager_selector() in invocation["args"], invocation
            result = replies[item["id"]].get("result", {}).get("structuredContent", {})
            logs = result.get("stdout", "")
            if result.get("exit_code") == 0 and self.recovery_marker in logs:
                assert "VISIT_DELTA_TYPE_MISMATCH" not in logs, logs
                (context.evidence / "flink-v2-jobmanager.log").write_text(logs)
                (context.evidence / "flink-recovery-relay.json").write_text(json.dumps({
                    "applyRequestId": apply["id"], "applyArgs": apply_args,
                    "applyExitCode": apply_result["exit_code"], "applyOutput": apply_result["stdout"].strip(),
                    "logsRequestId": item["id"], "logsArgs": invocation["args"],
                    "logsExitCode": result["exit_code"], "recoveryMarker": self.recovery_marker,
                }, indent=2) + "\n")
                return
        raise AssertionError("The Relay did not return the V2 startup marker from the JobManager log command")

    def _verify_growth(self, context, actions):
        source = next(action for action in actions if action["step"] == "e2e-verify-source")
        growth = [action for action in actions if action["step"] == "e2e-verify-growth"]
        assert "e2e_autonomy_operations_flink_website_visit_log" in source["arguments"]["query"], source
        assert growth and all("e2e_autonomy_operations_flink_website_visit_growth" in action["arguments"]["query"] for action in growth), growth
        endpoint = self._mock_forward("clickhouse-server", 8123, health="/ping")
        clickhouse = ClickHouse(endpoint, "report_reader", "fixture-reader")
        rows = clickhouse.query("SELECT period, count(), sum(toUInt64(replaceAll(visits, ',', ''))) "
                                "FROM e2e_autonomy_operations_flink.e2e_autonomy_operations_flink_website_visit_log GROUP BY period ORDER BY period")
        assert rows.splitlines() == ["1\t12\t9600", "2\t12\t12000"], rows
        deadline = time.monotonic() + min(context.timeout, 90)
        while time.monotonic() < deadline:
            growth = clickhouse.query("SELECT growth_rate FROM e2e_autonomy_operations_flink.e2e_autonomy_operations_flink_website_visit_growth FINAL")
            if growth.strip() == "0.25":
                (context.evidence / "clickhouse-query-results.json").write_text(json.dumps({
                    "sourceColumns": ["period", "count", "visits"],
                    "sourceRows": [[int(value) for value in row.split("\t")] for row in rows.splitlines()],
                    "sourceResultTsv": rows, "growthRate": float(growth.strip()),
                }, indent=2) + "\n")
                return
            time.sleep(2)
        raise AssertionError("Repaired Flink job did not produce growth_rate 0.25")

    def _delete_recovered_job(self):
        result = Mcp.call(self.flink_mcp, "k8s_flink_deployment_delete", {"name": self.job})
        assert result["exit_code"] == 0 and "deleted" in result["stdout"], result
        self._mock_cmd("wait", "--for=delete", f"flinkdeployment/{self.job}", "--timeout=90s", timeout=95)
