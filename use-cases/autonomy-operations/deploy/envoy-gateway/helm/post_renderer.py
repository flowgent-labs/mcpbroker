#!/usr/bin/env python3
"""Apply the E2E workload name to the official Envoy Gateway chart."""

import sys

import yaml


class EnvoyGatewayPostRenderer:
    def render(self, source, destination):
        manifests = [document for document in yaml.safe_load_all(source) if document is not None]
        for manifest in manifests:
            if manifest["kind"] == "Deployment" and manifest["metadata"]["name"] == "envoy-gateway":
                manifest["metadata"]["name"] = "e2e-mcpbroker-envoy-gateway"
            if manifest["kind"] == "HorizontalPodAutoscaler":
                target = manifest["spec"]["scaleTargetRef"]
                if target["kind"] == "Deployment" and target["name"] == "envoy-gateway":
                    target["name"] = "e2e-mcpbroker-envoy-gateway"
        yaml.safe_dump_all(manifests, destination, sort_keys=False)


if __name__ == "__main__":
    EnvoyGatewayPostRenderer().render(sys.stdin, sys.stdout)
