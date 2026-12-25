from util.verify import forwarding
from util.context import BaseVerifier


class E2ES19RelayFlinkRoutingVerifier(BaseVerifier):
    def execute(self, context):
        forwarding(context)
