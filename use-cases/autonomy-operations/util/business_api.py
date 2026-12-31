"""Deploy the scenario-local business API fixture."""

from verifiers.context import E2EImagesDefinitions


class BusinessApiFixture:
    @staticmethod
    def deploy(release, name):
        source = release.case / "deploy/mock-business-customer-api-service/source"
        profiles = sorted(source.glob("mockdata/biz-mock-resps-*.json"))
        files = {"server.py": (source / "server.py").read_text(),
                 **{file.name: file.read_text() for file in profiles}}
        items = [{"key": key, "path": key if key == "server.py" else f"mockdata/{key}"} for key in files]
        image = E2EImagesDefinitions.reference("python")
        release.upload_image(image)
        labels = {"app.kubernetes.io/instance": name}
        release.apply(
            {"apiVersion": "v1", "kind": "ConfigMap", "metadata": {"name": name}, "data": files},
            {"apiVersion": "v1", "kind": "Service", "metadata": {"name": name},
             "spec": {"selector": labels, "ports": [{"port": 8080}]}},
            {"apiVersion": "apps/v1", "kind": "Deployment", "metadata": {"name": name},
             "spec": {"selector": {"matchLabels": labels}, "template": {"metadata": {"labels": labels}, "spec": {
                 "automountServiceAccountToken": False,
                 "containers": [{"name": "upstream", "image": image, "imagePullPolicy": "Never",
                                 "command": ["python", "-B", "/fixture/server.py"],
                                 "volumeMounts": [{"name": "source", "mountPath": "/fixture", "readOnly": True}],
                                 "readinessProbe": {"httpGet": {"path": "/healthz", "port": 8080}}}],
                 "volumes": [{"name": "source", "configMap": {"name": name, "items": items}}],
             }}}},
        )
        release.cmd("rollout", "status", f"deployment/{name}", "--timeout=90s")
