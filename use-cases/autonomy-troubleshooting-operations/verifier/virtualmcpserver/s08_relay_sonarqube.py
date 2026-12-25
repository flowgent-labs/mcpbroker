from util.verify import forwarding
from util.context import BaseVerifier


class E2ES08RelaySonarqubeRoutingVerifier(BaseVerifier):
    def execute(self, context):
        forwarding(context)
