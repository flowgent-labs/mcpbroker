from util.verify import protocol
from util.context import BaseVerifier


class E2ES11CloudLoggingInitializeListVerifier(BaseVerifier):
    def execute(self, context):
        protocol(context)
