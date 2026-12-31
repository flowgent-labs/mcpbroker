"""Build and look up named backend profiles in VMS fixtures."""


class BackendCatalog:
    @staticmethod
    def from_backends(backends):
        catalog = {"tlss": [], "auths": [], "backends": []}
        for original in backends:
            service = dict(original)
            for kind in ("tls", "auth"):
                if (settings := service.pop(kind, None)) is not None:
                    name = service["name"]
                    catalog[f"{kind}s"].append({"name": name, **settings})
                    service[f"{kind}Ref"] = name
            catalog["backends"].append(service)
        return catalog

    @staticmethod
    def profile(catalog, service, kind):
        reference = service[f"{kind}Ref"]
        profile, = (item for item in catalog[f"{kind}s"] if item["name"] == reference)
        return profile
