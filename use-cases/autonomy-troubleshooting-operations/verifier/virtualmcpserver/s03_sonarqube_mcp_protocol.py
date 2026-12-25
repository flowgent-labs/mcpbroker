from util.verify import protocol
from util.context import BaseVerifier


class E2ES03SonarqubeInitializeListVerifier(BaseVerifier):
    def execute(self, context):
        protocol(context)
