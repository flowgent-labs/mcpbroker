"""A common VMS probe for the three deployment scenarios."""

import json


class DeploymentFixture:
    tool = "deployment_identity"

    @staticmethod
    def result(mode):
        return {"deployment": mode, "ready": True}

    @classmethod
    def manifest(cls, name, mode):
        return {
            "apiVersion": "mcpbroker.io/v1",
            "kind": "VirtualMCPServer",
            "metadata": {"name": name},
            "spec": {"virtualTools": [{
                "name": cls.tool,
                "description": "Return the deployment fixture identity.",
                "pipeline": [{
                    "id": "result", "kind": "return",
                    "spec": {"expr": json.dumps(cls.result(mode))},
                }],
            }]},
        }
