from util.verify import protocol
from util.context import BaseVerifier


class E2ES18FlinkInitializeListVerifier(BaseVerifier):
    def execute(self, context):
        protocol(context)
