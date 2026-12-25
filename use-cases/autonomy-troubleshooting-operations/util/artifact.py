"""Locate published relay output in the verifier's workspace mount."""


def artifact_path(workspace, artifact):
    return workspace / ".cache" / "artifacts" / artifact["vm_path"].rsplit("/", 1)[1]
