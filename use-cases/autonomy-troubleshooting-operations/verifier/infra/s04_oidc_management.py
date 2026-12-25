from util.verify import management_oidc
from util.context import BaseVerifier


class E2ES04OidcManagementVerifier(BaseVerifier):
    def execute(self, context):
        management_oidc(context)
