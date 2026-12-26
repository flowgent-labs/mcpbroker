from contextlib import contextmanager, suppress
from dataclasses import dataclass
import json
from pathlib import Path
import os
import time
import urllib.error
import urllib.parse
import urllib.request
from uuid import uuid4


@dataclass
class Context:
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
