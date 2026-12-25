from util.verify import call, protocol
from util.context import BaseVerifier


class E2ES26SonatypeIqReleasePolicyVerifier(BaseVerifier):
    def execute(self, context):
        protocol(context)
        report = call(context.broker, "get_scan_all_issues_recommends", {
            "applicationPublicId": "payments", "scanId": "settlement-scan",
        })
        assert report["stage"] == "release" and report["summary"]["issueCount"] == 0, report
