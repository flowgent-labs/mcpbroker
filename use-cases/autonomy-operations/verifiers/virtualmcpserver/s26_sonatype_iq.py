from util.canonical_vms import BusinessApiVerifier


class E2ES26SonatypeIqReleasePolicyVerifier(BusinessApiVerifier):
    manifest_name = "sonatype-iq"
    prompt = "Check the Sonatype IQ release policy for the payments scan."
    upstream_path = "/iq"

    def execute(self, context):
        report, = self.run_workflow(context)
        assert report["stage"] == "release" and report["summary"]["issueCount"] == 0, report
