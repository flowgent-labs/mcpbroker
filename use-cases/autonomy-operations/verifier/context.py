"""Runtime context, verifier lifecycle, and image catalog for autonomy operations."""

import argparse
from contextlib import contextmanager, suppress
from dataclasses import dataclass
from functools import cache
import json
from pathlib import Path
import os
import time
import urllib.error
import urllib.parse
import urllib.request
from uuid import uuid4


_local_images = {
    "mcpbroker": "mcpbroker:local",
    "mcpbroker-fixtures": "mcpbroker-fixtures:local",
    "mock-etl-flink": "mcpbroker-mock-etl-flink:local",
    "mock-etl-flink-repair": "mcpbroker-mock-etl-flink-repair:local",
    "mock-openai-service": "mcpbroker-mock-openai-service:local",
    "mock-gcp-logging-service": "mcpbroker-mock-gcp-logging-service:local",
    "mock-gcp-storage-service": "mcpbroker-mock-gcp-storage-service:local",
    "mock-gcp-bigquery-service": "mcpbroker-mock-gcp-bigquery-service:local",
}

official_mirror_images = {
    **_local_images,
    "clickhouse": "clickhouse/clickhouse-server:25.8",
    "clickhouse-native": "clickhouse/clickhouse-server:25.8.33.6",
    "clickhouse-mcp": "ghcr.io/clickhouse/mcp-clickhouse:0.7",
    "postgres": "postgres:18.3",
    "mongodb": "mongo:8.0",
    "flink-operator": "ghcr.io/apache/flink-kubernetes-operator:1.13.0",
    "flink": "flink:2.2.2-java17",
    "opencode": "ghcr.io/anomalyco/opencode:2.0.0",
    "envoy": "envoyproxy/envoy:distroless-v1.36.4",
    "python": "python:3.12.12-slim-bookworm",
    "jdk": "eclipse-temurin:22.0.2_9-jdk-jammy",
    "maven": "maven:3.9.9-eclipse-temurin-17",
    "keycloak": "quay.io/keycloak/keycloak:26.7.0",
    "prometheus": "prom/prometheus:v3.5.0",
    "grafana": "grafana/grafana:12.1.1",
    "jaeger": "jaegertracing/all-in-one:1.76.0",
    "rust-builder": "rust:1.99.1-bookworm",
    "node-builder": "node:22-bookworm-slim",
    "runtime-base": "debian:bookworm-slim",
}

china_mirror_images = {
    **_local_images,
    "clickhouse": "registry.cn-shenzhen.aliyuncs.com/wl4g/clickhouse_clickhouse-server:25.8",
    "clickhouse-native": "registry.cn-shenzhen.aliyuncs.com/wl4g/clickhouse_clickhouse-server:25.8.33.6",
    "clickhouse-mcp": "registry.cn-shenzhen.aliyuncs.com/wl4g/ghcr.io_clickhouse_mcp-clickhouse:0.7",
    "postgres": "registry.cn-shenzhen.aliyuncs.com/wl4g/postgres:18.3",
    "mongodb": "registry.cn-shenzhen.aliyuncs.com/wl4g/mongo:8.0",
    "flink-operator": "registry.cn-shenzhen.aliyuncs.com/wl4g/ghcr.io_apache_flink-kubernetes-operator:1.13.0",
    "flink": "registry.cn-shenzhen.aliyuncs.com/wl4g/flink:2.2.2-java17",
    "opencode": "registry.cn-shenzhen.aliyuncs.com/wl4g/ghcr.io_anomalyco_opencode:2.0.0",
    "envoy": "registry.cn-shenzhen.aliyuncs.com/wl4g/envoyproxy_envoy:distroless-v1.36.4",
    "python": "registry.cn-shenzhen.aliyuncs.com/wl4g/python:3.12.12-slim-bookworm",
    "jdk": "registry.cn-shenzhen.aliyuncs.com/wl4g/eclipse-temurin:22.0.2_9-jdk-jammy",
    "maven": "registry.cn-shenzhen.aliyuncs.com/wl4g/maven:3.9.9-eclipse-temurin-17",
    "keycloak": "registry.cn-shenzhen.aliyuncs.com/wl4g/keycloak:26.7.0",
    "prometheus": "registry.cn-shenzhen.aliyuncs.com/wl4g/prom_prometheus:v3.5.0",
    "grafana": "registry.cn-shenzhen.aliyuncs.com/wl4g/grafana_grafana:12.1.1",
    "jaeger": "registry.cn-shenzhen.aliyuncs.com/wl4g/jaegertracing_all-in-one:1.76.0",
    "rust-builder": "registry.cn-shenzhen.aliyuncs.com/wl4g/rust:1.99.1-bookworm",
    "node-builder": "registry.cn-shenzhen.aliyuncs.com/wl4g/node:22-bookworm-slim",
    "runtime-base": "registry.cn-shenzhen.aliyuncs.com/wl4g/debian:bookworm-slim",
}


class E2EImagesDefinitions:
    REGIONS = ("overseas", "domestic")
    OVERRIDES = {
        "mcpbroker": ("MCP_BROKER_E2E_IMAGE", "MCP_BROKER_IMAGE"),
        "mcpbroker-fixtures": ("MCP_BROKER_FIXTURE_IMAGE",),
        "clickhouse-native": ("MCPBROKER_E2E_CLICKHOUSE_IMAGE",),
        "mongodb": ("MCPBROKER_E2E_MONGO_IMAGE",),
        "postgres": ("MCPBROKER_E2E_POSTGRES_IMAGE",),
        "rust-builder": ("MCP_BROKER_RUST_IMAGE",),
        "node-builder": ("MCP_BROKER_NODE_IMAGE",),
        "runtime-base": ("MCP_BROKER_RUNTIME_IMAGE",),
    }

    @staticmethod
    @cache
    def detect_in_cn_gfw():
        """Check direct access to the official registry without local proxy settings."""
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        try:
            with opener.open("https://registry-1.docker.io/v2/", timeout=5):
                return False
        except urllib.error.HTTPError as failure:
            return failure.code not in (401, 429)
        except OSError:
            return True

    @classmethod
    def region(cls):
        flag = os.getenv("IN_CN_GFW")
        if flag is not None:
            if flag not in ("true", "false"):
                raise ValueError("IN_CN_GFW must be true or false")
            return "domestic" if flag == "true" else "overseas"
        if os.getenv("GITHUB_ACTIONS") == "true":
            return "overseas"
        region = os.getenv("MCPBROKER_E2E_IMAGE_REGION")
        if region is not None:
            if region not in cls.REGIONS:
                raise ValueError("MCPBROKER_E2E_IMAGE_REGION must be overseas or domestic")
            return region
        return "domestic" if cls.detect_in_cn_gfw() else "overseas"

    @staticmethod
    def env_name(component):
        return f'MCPBROKER_E2E_{component.upper().replace("-", "_")}_IMAGE'

    @classmethod
    def reference(cls, component, region=None):
        selected = region if region is not None else cls.region()
        if selected not in cls.REGIONS:
            raise ValueError(f"Unknown E2E image region {selected!r}. Choose {' or '.join(cls.REGIONS)}.")
        images = china_mirror_images if selected == "domestic" else official_mirror_images
        if component not in images:
            raise ValueError(f"Unknown E2E image component {component!r}")
        for name in (cls.env_name(component), *cls.OVERRIDES.get(component, ())):
            if value := os.getenv(name):
                return value
        return images[component]

    @staticmethod
    def is_published(reference):
        return reference not in _local_images.values() and (
            reference in official_mirror_images.values() or reference in china_mirror_images.values()
        )

    @classmethod
    def compose_environment(cls, region=None):
        selected = region if region is not None else cls.region()
        return {
            "IN_CN_GFW": "true" if selected == "domestic" else "false",
            **{cls.env_name(name): cls.reference(name, selected) for name in official_mirror_images},
        }

    @classmethod
    def main(cls):
        parser = argparse.ArgumentParser(description="Resolve E2E images for Docker, Helm and CI.")
        selection = parser.add_mutually_exclusive_group()
        selection.add_argument("--compose-env", action="store_true", help="Print variables for docker compose --env-file.")
        selection.add_argument("--in-cn-gfw", action="store_true", help="Print the effective IN_CN_GFW value.")
        parser.add_argument("--region", choices=cls.REGIONS)
        parser.add_argument("components", nargs="*", metavar="COMPONENT")
        args = parser.parse_args()
        if (args.compose_env or args.in_cn_gfw) and args.components:
            parser.error("the selected mode takes no component names")
        if not (args.compose_env or args.in_cn_gfw or args.components):
            parser.error("supply one or more components or select a mode")
        try:
            region = args.region or cls.region()
            if args.in_cn_gfw:
                print("true" if region == "domestic" else "false")
            elif args.compose_env:
                for key, value in cls.compose_environment(region).items():
                    print(f"{key}={value}")
            else:
                for component in args.components:
                    print(cls.reference(component, region))
        except ValueError as error:
            parser.error(str(error))


@dataclass
class VerificationContext:
    root: Path
    server: str | None
    evidence: Path
    api: str = os.getenv("BROKER_API", "http://mcpbroker-api:8081/api")
    relay: str = os.getenv("RELAY_BRIDGE", "http://mcpbroker-relay-bridge:8080/")
    idp: str = os.getenv("OIDC_ISSUER", "http://keycloak:8080/realms/mcpbroker-e2e")
    upstream: str = os.getenv("MOCK_UPSTREAM", "http://mock-business-customer-api-service:8080")
    workspace: Path = Path(os.getenv("VM_WORKSPACE", "/workspace"))
    timeout: int = 900
    round_number: int = 1
    build_images: bool = True

    @property
    def broker(self):
        return os.getenv("BROKER_MCP", self.mcp(self.server))

    def mcp(self, server):
        return f"http://{server}:8081/mcp"

    def artifact_path(self, artifact):
        return self.workspace / ".cache" / "artifacts" / artifact["vm_path"].rsplit("/", 1)[1]


class BaseVerifier:
    def __init__(self, context):
        self.steps = []
        self.context = context

    def deploy(self, context):
        """Reuse the round's infrastructure unless this scenario owns a deployment."""

    def init(self, context):
        """Prepare scenario data and resources."""

    def execute(self, context):
        raise NotImplementedError

    def close(self):
        """Release scenario-owned resources after any lifecycle outcome."""

    def step(self, name, operation, *args, **kwargs):
        from time import monotonic

        started = monotonic()
        record = {"name": name, "passed": False}
        self.steps.append(record)
        print(f"  {name}", flush=True)
        try:
            result = operation(*args, **kwargs)
        except Exception as error:
            record["error"] = str(error)
            raise
        else:
            record["passed"] = True
            return result
        finally:
            record["seconds"] = round(monotonic() - started, 3)


class Http:
    """HTTP and OIDC requests using the case's real endpoints."""

    @staticmethod
    def request(url, payload=None, *, method=None, token=None, expected=200, timeout=35):
        headers = {"Accept": "application/json, text/event-stream"}
        if token:
            headers["Authorization"] = "Bearer " + token
        if isinstance(payload, dict):
            payload = json.dumps(payload).encode()
            headers["Content-Type"] = "application/json"
        elif payload is not None:
            headers["Content-Type"] = "application/x-www-form-urlencoded"
        request = urllib.request.Request(url, data=payload, headers=headers, method=method)
        try:
            response = urllib.request.urlopen(request, timeout=timeout)
        except urllib.error.HTTPError as error:
            response = error
        with response:
            body = response.read()
            assert response.status == expected, (url, response.status, expected, body.decode(errors="replace"))
            if not body:
                return None
            try:
                return json.loads(body)
            except json.JSONDecodeError:
                return body.decode()

    @classmethod
    def wait(cls, url, seconds=90):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            try:
                cls.request(url, timeout=min(5, max(0.1, deadline - time.monotonic())))
                return
            except (OSError, AssertionError):
                time.sleep(0.25)
        raise TimeoutError(url)

    @classmethod
    def access_token(cls, idp, client="verifier", scope="broker.manage"):
        discovery = cls.request(idp + "/.well-known/openid-configuration")
        fields = {"grant_type": "client_credentials", "client_id": client, "client_secret": "fixture", "scope": scope}
        return cls.request(discovery["token_endpoint"], urllib.parse.urlencode(fields).encode())["access_token"]

    @classmethod
    def management_oidc(cls, context):
        cls.wait(context.idp + "/.well-known/openid-configuration")
        cls.wait(context.api.removesuffix("/api") + "/healthz")
        cls.request(context.api + "/servers", expected=401)
        cls.request(context.api + "/servers", token=cls.access_token(context.idp, client="wrong-audience-verifier"), expected=401)
        cls.request(context.api + "/servers", token=cls.access_token(context.idp, scope="read"), expected=403)
        assert isinstance(cls.request(context.api + "/servers", token=cls.access_token(context.idp)), list)

class Mcp:
    """MCP JSON-RPC requests and shared protocol assertions."""

    @staticmethod
    def rpc(url, method, params=None, *, token=None, request_id=None, expected=200):
        request_id = str(uuid4()) if request_id is None else request_id
        response = Http.request(url, {"jsonrpc": "2.0", "id": request_id, "method": method, "params": params or {}}, token=token, expected=expected)
        assert response["id"] == request_id, response
        return response

    @classmethod
    def call(cls, url, name, arguments=None):
        response = cls.rpc(url, "tools/call", {"name": name, "arguments": arguments or {}})
        assert "error" not in response and not response["result"].get("isError"), response
        text = response["result"]["content"][0]["text"]
        try:
            return json.loads(text)
        except json.JSONDecodeError:
            return text

    @classmethod
    def command(cls, url, name, args, *, backend="command-exec", output=None, stdin_base64=None):
        arguments = {"shell": "bash", "command": name, "args": args, "output": output}
        if stdin_base64 is not None:
            arguments["stdin_base64"] = stdin_base64
        return cls.rpc(url, "tools/call", {"name": f"{backend}__{name}", "arguments": arguments})

    @classmethod
    def protocol(cls, context):
        Http.wait(context.broker.removesuffix("/mcp") + "/healthz")
        reply = cls.rpc(context.broker, "initialize", {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "fixture", "version": "1"}})
        result = reply["result"]
        assert result["protocolVersion"] == "2025-11-25" and "tools" in result["capabilities"], reply
        Http.request(context.broker, {"jsonrpc": "2.0", "method": "notifications/initialized"}, expected=202)
        assert cls.rpc(context.broker, "tools/list")["result"]["tools"]

    @classmethod
    def forwarding(cls, context, *additional_backends):
        Http.wait(context.relay.rstrip("/") + "/healthz")
        namespace = context.server
        response = cls.rpc(context.relay, "tools/list")
        assert "result" in response, response
        tools = response["result"]["tools"]
        for backend in (namespace, *additional_backends):
            assert any(tool["name"].startswith(f"{backend}__") for tool in tools), (backend, response)
        response = cls.rpc(context.relay, "tools/call", {"name": f"{namespace}__unknown"})
        assert response["error"]["code"] == -32602, response
        response = cls.rpc(context.relay, "tools/call", {"name": "unknown"})
        assert response["error"]["message"] == "expected a namespaced tool name", response
        response = cls.rpc(context.relay, "tools/call", {"name": "not-configured__unknown"})
        assert response["error"]["message"] == "unknown backend namespace", response


class BrowserSession:
    @staticmethod
    @contextmanager
    def page(width=1440, height=1000, failure_screenshot=None):
        from playwright.sync_api import Error, sync_playwright

        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel=os.getenv("MCP_BROKER_PLAYWRIGHT_CHANNEL"))
            try:
                context = browser.new_context(locale="en-US", viewport={"width": width, "height": height})
                try:
                    page = context.new_page()
                    try:
                        yield page
                    except Exception:
                        if failure_screenshot is not None:
                            with suppress(Error, OSError):
                                page.screenshot(path=failure_screenshot, full_page=True, timeout=5000)
                        raise
                finally:
                    context.close()
            finally:
                browser.close()


if __name__ == "__main__":
    E2EImagesDefinitions.main()
