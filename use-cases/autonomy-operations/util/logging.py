"""Assertions for structured daemon logs."""

import json


class StructuredLogs:
    @staticmethod
    def require_event(output, workload, message):
        for line in output.splitlines():
            try:
                event = json.loads(line)
            except json.JSONDecodeError:
                continue
            if isinstance(event, dict) and event.get("fields", {}).get("message") == message:
                assert event.get("timestamp") and event.get("level") and event.get("target"), event
                return
        raise AssertionError(f"{workload} emitted no structured event for {message!r}")
