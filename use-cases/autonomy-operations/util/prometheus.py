"""Prometheus queries and sample assertions shared by observability scenarios."""

from time import monotonic, sleep
from urllib.parse import urlencode

from verifiers.context import E2EImagesDefinitions, Http


class Prometheus:
    infrastructure = frozenset({"api", "controller", "relay-bridge", "relay-server"})

    def __init__(self, url):
        self.url = url

    @classmethod
    def deploy(cls, release):
        image = E2EImagesDefinitions.reference("prometheus")
        release.upload_image(image)
        name = release.workload("prometheus")
        release.helm("upgrade", "--install", name, str(release.case / "deploy/prometheus/helm"),
                     "--set-string", f"image={image}",
                     "--set", f"namespaces={{{release.namespace},{release.relay_namespace}}}", "--wait", "--timeout", "150s")
        return cls(release.start_forward("service/" + name, 9090, health="/-/ready"))

    def query(self, expression):
        query = urlencode({"query": expression})
        return Http.request(self.url + "/api/v1/query?" + query)["data"]["result"]

    def wait_for_targets(self, servers):
        labels = []
        deadline = monotonic() + 45
        while monotonic() < deadline:
            labels = [target["metric"] for target in self.query('up{job="mcpbroker"} == 1')]
            if (self.infrastructure <= {label.get("component") for label in labels}
                    and servers <= {label.get("virtual_server") for label in labels}):
                return
            sleep(1)
        raise AssertionError(f"Prometheus did not scrape all daemon and virtual server targets: {labels}")

    def require_tool_counts(self, expected):
        servers = {name for name, _ in expected}
        observed = {}
        deadline = monotonic() + 20
        while monotonic() < deadline:
            results = self.query('sum by (virtual_server, outcome) (mcp_broker_tool_calls_total{virtual_server!=""})')
            observed = {(row["metric"]["virtual_server"], row["metric"]["outcome"]): int(row["value"][1])
                        for row in results if row["metric"]["virtual_server"] in servers}
            if observed == expected:
                return
            sleep(1)
        raise AssertionError(f"Expected {expected} from live tool calls, observed {observed}")

    @staticmethod
    def exposition(text):
        return {
            name: float(value)
            for name, value in (line.split() for line in text.splitlines() if line.startswith("mcp_broker_"))
        }
