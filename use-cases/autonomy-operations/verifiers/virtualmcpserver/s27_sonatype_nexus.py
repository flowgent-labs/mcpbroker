from util.canonical_vms import BusinessApiVerifier


class E2ES27NexusClearingClientVersionsVerifier(BusinessApiVerifier):
    manifest_name = "sonatype-nexus"
    prompt = "Compare the latest released and snapshot versions of the payments clearing client."
    upstream_path = "/nexus"

    def execute(self, context):
        artifacts, snapshots = self.run_workflow(context)
        assert artifacts["versions"] == ["2.4.1"], artifacts
        assert artifacts["components"][0]["downloadUrl"] is None, artifacts
        assert snapshots["versions"] == ["2.4.2-SNAPSHOT"], snapshots
