from dataclasses import dataclass
from pathlib import Path
import os


@dataclass
class Context:
    root: Path
    server: str | None
    api: str = os.getenv("BROKER_API", "http://mcpbroker-api:8081/api")
    relay: str = os.getenv("RELAY_PROXY", "http://mcpbroker-relay-bridge:8080/")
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
