"""Inspect the two real FILE Relay queues with the console command."""

import json
from secrets import token_hex
import subprocess

from util.backend_catalog import BackendCatalog


class FileRelayEvidence:
    @staticmethod
    def require_psk(manifest):
        catalog = manifest["spec"]
        relay, = (backend for backend in catalog["backends"] if backend["kind"] == "relay")
        tls = BackendCatalog.profile(catalog, relay, "tls")
        assert relay["tunnel"]["type"] == "FILE" and tls["mode"] == "PSK", relay
        assert tls["pskSecretRef"], relay
        return relay, tls

    @staticmethod
    def capture(binary, config, mailbox, environment, evidence, *, tail=99):
        command = [binary, "-c", config, "console", "relay", "-f", config.with_suffix(".vms.json"),
                   "--tail", str(tail), "--no-follow"]
        records = {}
        for name, label in (("app.log", "requests"), ("app.out", "responses")):
            result = subprocess.run([*command, mailbox / name], env=environment,
                                    check=True, capture_output=True, text=True, timeout=15)
            assert result.stdout, name
            records[label] = [json.loads(line) for line in result.stdout.splitlines()]
            (evidence / f"file-relay-{label}.jsonl").write_text(result.stdout)
        return records

    @classmethod
    def verify(cls, binary, config, mailbox, environment, evidence, method, target):
        _, tls = cls.require_psk(json.loads(config.with_suffix(".vms.json").read_text()))
        captured = cls.capture(binary, config, mailbox, environment, evidence)
        request, = (row for row in captured["requests"] if row.get("method") == method
                    and target in (row.get("params", {}).get("name"), row.get("params", {}).get("backend_ref")))
        reply, = (row for row in captured["responses"] if row.get("id") == request["id"])
        assert request["jsonrpc"] == reply["jsonrpc"] == "2.0" and "error" not in reply, (request, reply)
        command = [binary, "-c", config, "console", "relay", "-f", config.with_suffix(".vms.json"), "--tail", "1", "--no-follow"]
        other_key = {**environment, tls["pskSecretRef"]: token_hex(32)}
        encryption = {"mode": "PSK", "matchedRequestId": request["id"]}
        for name in ("app.log", "app.out"):
            rejected = subprocess.run([*command, mailbox / name], env=other_key, capture_output=True,
                                      text=True, timeout=10)
            assert rejected.returncode != 0 and not rejected.stdout, name
            encryption[name] = {"readableWithConfiguredKey": True, "rejectedWithDifferentKey": True}
        return encryption, request, reply
