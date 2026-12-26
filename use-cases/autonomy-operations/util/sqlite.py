"""Storage settings for isolated SQLite scenario databases."""


class SQLite:
    @staticmethod
    def storage(path):
        return {"provider": "SQLite", "sqlite": {"url": "sqlite://" + str(path)}}
