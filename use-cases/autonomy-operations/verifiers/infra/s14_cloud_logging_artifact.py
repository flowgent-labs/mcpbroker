import json
from verifiers.context import BaseVerifier, Http, Mcp


class E2ES14PipelineCommandArtifactVerifier(BaseVerifier):
    def execute(self, context):
        project = "xxx-12345-platdev"
        log_name = f"projects/{project}/logs/cicd-pipeline"
        labels = {"commit_sha": "123abc456d", "git_org": "biz-org", "git_repo": "biz-project",
                  "phase": "CI", "pull_request": "99"}
        account = f"mcp-reader@{project}.iam.gserviceaccount.com"
        arguments = {"project_id": project, "account": account, "log_name": "cicd-pipeline", **labels,
                     "end_time": "2026-12-20T09:00:00Z", "limit": 100}
        result = Mcp.call(context.broker, "gcp_log_query", arguments)
        assert result["exit_code"] == 0, result
        artifact = result["artifact"]
        path = context.artifact_path(artifact)
        assert artifact["line_count"] == 1 and artifact["size_bytes"] == path.stat().st_size, artifact
        output = json.loads(path.read_text())
        assert output[0]["project_id"] == project and output[0]["message"] == "fixture log", output
        assert output[0]["account"] == account, output
        missing_account = {key: value for key, value in arguments.items() if key != "account"}
        error = Mcp.rpc(context.broker, "tools/call", {"name": "gcp_log_query", "arguments": missing_account})["error"]
        assert error["code"] == -32602 and "account" in error["message"], error
        clauses = output[0]["filter"].split(" AND ")
        assert 'timestamp < "2026-12-20T09:00:00Z"' in clauses, clauses
        assert f'logName = "{log_name}"' in clauses, clauses
        assert all(f'labels.{key} = "{value}"' in clauses for key, value in labels.items()), clauses
        assert all(not clause.startswith("resource.labels.project_id") for clause in clauses), clauses

        download = Mcp.call(context.broker, "gcp_log_download", {**arguments, "log_name": log_name})
        prefix = "Please read this result file: "
        assert download.startswith(prefix), download
        assert Http.request(download.removeprefix(prefix)) == output
