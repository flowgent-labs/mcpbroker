"""Build and look up named backend profiles in VMS fixtures."""


class BackendCatalog:
    @staticmethod
    def from_services(services):
        catalog = {"tlss": [], "auths": [], "services": []}
        for original in services:
            service = dict(original)
            for kind in ("tls", "auth"):
                if (settings := service.pop(kind, None)) is not None:
                    name = service["name"]
                    catalog[f"{kind}s"].append({"name": name, **settings})
                    service[f"{kind}Ref"] = name
            catalog["services"].append(service)
        return catalog

    @staticmethod
    def profile(catalog, service, kind):
        reference = service[f"{kind}Ref"]
        profile, = (item for item in catalog[f"{kind}s"] if item["name"] == reference)
        return profile
