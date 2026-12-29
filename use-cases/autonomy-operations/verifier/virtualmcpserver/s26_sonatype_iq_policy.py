from verifier.context import BaseVerifier, Mcp


class E2ES26SonatypeIqReleasePolicyVerifier(BaseVerifier):
    def execute(self, context):
        Mcp.protocol(context)
        report = Mcp.call(context.broker, "get_scan_all_issues_recommends", {
            "applicationPublicId": "payments", "scanId": "settlement-scan",
        })
        assert report["stage"] == "release" and report["summary"]["issueCount"] == 0, report
