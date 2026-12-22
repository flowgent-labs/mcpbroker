from dataclasses import dataclass
from pathlib import Path
import os


@dataclass
class Context:
    root: Path
    broker: str = os.getenv("BROKER_MCP", "http://k8s-flink-diagnosis-mcp:8081/mcp")
    api: str = os.getenv("BROKER_API", "http://mcp-broker-api:8081/api")
    relay: str = os.getenv("RELAY_PROXY", "http://relay-proxy:8080/")
    idp: str = os.getenv("MOCK_IDP", "http://mock-idp:8080")
    upstream: str = os.getenv("MOCK_UPSTREAM", "http://mock-upstream:8080")
    workspace: Path = Path(os.getenv("VM_WORKSPACE", "/workspace"))
