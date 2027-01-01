from verifiers.context import BaseVerifier, Http


class E2ES04OidcManagementVerifier(BaseVerifier):
    def execute(self, context):
        Http.management_oidc(context)
