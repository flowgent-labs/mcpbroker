from base64 import urlsafe_b64encode

from util.canonical_vms import BusinessApiVerifier


class E2ES06SonarQubeVerifier(BusinessApiVerifier):
    manifest_name = "sonarqube"
    prompt = "Investigate the SonarQube issues on main and pull request 99 for project qa."

    def configure(self, spec):
        credentials = super().configure(spec)
        claims = urlsafe_b64encode(b'{"aud":"sonarqube","scope":"sonar.read"}').decode().rstrip("=")
        credentials["SONARQUBE_TOKEN"] = f"Bearer fixture.{claims}.fixture"
        for tool in spec["virtualTools"]:
            project = tool["inputSchema"]["properties"]["projectKey"]
            project.update(enum=["qa"], default="qa")
        return credentials

    def execute(self, context):
        overall, recent = self.run_workflow(context)
        assert recent["pullRequest"] == "99", recent
        for result in (overall, recent):
            assert result["project"] == "qa" and result["summary"]["sonarIssues"] == {"total": 2, "returned": 2}, result
            assert [(item["key"], item["codeSnippet"][0]["code"]) for item in result["buckets"]["sonarIssues"]] == [
                ("A", "line-A"), ("B", "line-B"),
            ], result
