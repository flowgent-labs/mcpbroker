"""Deterministic GoogleSQL SELECT fixtures for the BigQuery REST service."""

from dataclasses import dataclass
import json
import re


class QueryError(ValueError):
    def __init__(self, message, reason="invalidQuery"):
        super().__init__(message)
        self.reason = reason


EVENT_FIELDS = (
    {"name": "id", "type": "INTEGER", "mode": "REQUIRED"},
    {"name": "status", "type": "STRING", "mode": "NULLABLE"},
    {"name": "amount", "type": "NUMERIC", "mode": "NULLABLE"},
    {"name": "active", "type": "BOOLEAN", "mode": "NULLABLE"},
    {"name": "tags", "type": "STRING", "mode": "REPEATED"},
    {"name": "metadata", "type": "RECORD", "mode": "NULLABLE", "fields": [
        {"name": "source", "type": "STRING", "mode": "NULLABLE"},
        {"name": "attempt", "type": "INTEGER", "mode": "NULLABLE"},
    ]},
)
EVENTS = tuple({
    "id": number,
    "status": "active" if number % 2 else "failed",
    "amount": f"{number}.25" if number % 2 else None,
    "active": number % 2 == 1,
    "tags": ["etl", "warehouse"] if number % 2 else [],
    "metadata": {"source": "fixture", "attempt": number} if number % 2 else None,
} for number in range(1, 41))

WRAPPER = re.compile(
    r"SELECT\s+TO_JSON_STRING\(mcpbroker_row\)\s+AS\s+row_json\s+FROM\s*\("
    r"(?P<inner>.+)\)\s+AS\s+mcpbroker_row",
    re.IGNORECASE | re.DOTALL,
)
SELECT = re.compile(
    r"SELECT\s+(?P<columns>.+?)\s+FROM\s+"
    r"(?P<table>`[A-Za-z0-9_.-]+`|[A-Za-z0-9_][A-Za-z0-9_.-]*)"
    r"(?:\s+WHERE\s+(?P<filter>[a-z_][a-z_0-9]*)\s*=\s*(?P<value>@[a-z_][a-z_0-9]*|[0-9]+|'(?:''|[^'])*'))?"
    r"(?:\s+ORDER\s+BY\s+(?P<order>[a-z_][a-z_0-9]*)(?:\s+(?P<direction>ASC|DESC))?)?"
    r"(?:\s+LIMIT\s+(?P<limit>[0-9]+))?",
    re.IGNORECASE | re.DOTALL,
)
COUNT = re.compile(r"COUNT\(\*\)\s+AS\s+([a-z_][a-z_0-9]*)", re.IGNORECASE)
PROJECTION = re.compile(r"([a-z_][a-z_0-9]*)(?:\s+AS\s+([a-z_][a-z_0-9]*))?", re.IGNORECASE)


@dataclass
class Result:
    fields: tuple
    rows: tuple

    def table_rows(self, start, stop):
        return [
            {"f": [self._cell(field, row[field["name"]]) for field in self.fields]}
            for row in self.rows[start:stop]
        ]

    @classmethod
    def _cell(cls, field, value):
        if field.get("mode") == "REPEATED":
            scalar = {**field, "mode": "NULLABLE"}
            return {"v": [cls._cell(scalar, item) for item in value]}
        if value is None:
            return {"v": None}
        kind = field["type"]
        if kind == "RECORD":
            return {"v": {"f": [cls._cell(child, value[child["name"]]) for child in field["fields"]]}}
        if kind == "BOOLEAN":
            return {"v": "true" if value else "false"}
        if kind in {"INTEGER", "FLOAT", "NUMERIC", "BIGNUMERIC"}:
            return {"v": str(value)}
        return {"v": value}


class QueryFixture:
    dataset = "e2e_autonomy_operations_bigquery"
    table = "e2e_autonomy_operations_bigquery_events"

    @classmethod
    def evaluate(cls, request, project):
        statement = request["query"].strip().removesuffix(";").strip()
        wrapper = WRAPPER.fullmatch(statement)
        if wrapper:
            statement = wrapper["inner"].strip()
        parsed = SELECT.fullmatch(statement)
        if not parsed:
            raise QueryError("The fixture supports SELECT projections, COUNT(*), equality, ordering and LIMIT")
        default_dataset = request.get("defaultDataset") or {}
        address = parsed["table"].strip("`").split(".")
        if len(address) == 1:
            address = [default_dataset.get("projectId", project), default_dataset.get("datasetId"), *address]
        elif len(address) == 2:
            address = [default_dataset.get("projectId", project), *address]
        if address != [project, cls.dataset, cls.table]:
            raise QueryError(f"Not found: Table {'.'.join(str(part) for part in address)}", "notFound")

        fields_by_name = {field["name"]: field for field in EVENT_FIELDS}
        rows = list(EVENTS)
        if parsed["filter"]:
            field = parsed["filter"].lower()
            if field not in fields_by_name:
                raise QueryError(f"Unrecognized name: {field}")
            value = cls._filter_value(parsed["value"], request)
            rows = [row for row in rows if row[field] == value]
        if parsed["order"]:
            field = parsed["order"].lower()
            if field not in {"id", "status"}:
                raise QueryError(f"Unsupported order field: {field}")
            rows.sort(key=lambda row: row[field], reverse=(parsed["direction"] or "ASC").upper() == "DESC")

        count = COUNT.fullmatch(parsed["columns"].strip())
        if count:
            name = count[1]
            result_fields = ({"name": name, "type": "INTEGER", "mode": "NULLABLE"},)
            result_rows = ({name: len(rows)},)
        else:
            columns = cls._projections(parsed["columns"], fields_by_name)
            result_fields = tuple({**fields_by_name[name], "name": alias} for name, alias in columns)
            result_rows = tuple({alias: row[name] for name, alias in columns} for row in rows)
        if parsed["limit"]:
            result_rows = result_rows[:int(parsed["limit"])]
        if wrapper:
            return Result(({"name": "row_json", "type": "STRING", "mode": "NULLABLE"},),
                          tuple({"row_json": json.dumps(row, separators=(",", ":"))} for row in result_rows))
        return Result(result_fields, result_rows)


    @staticmethod
    def _projections(source, fields):
        if source.strip() == "*":
            return [(name, name) for name in fields]
        columns = []
        for value in source.split(","):
            field = PROJECTION.fullmatch(value.strip())
            if not field or field[1].lower() not in fields:
                raise QueryError(f"Unrecognized projection: {value.strip()}")
            name = field[1].lower()
            columns.append((name, field[2] or name))
        if len({alias for _, alias in columns}) != len(columns):
            raise QueryError("Duplicate result column name")
        return columns


    @staticmethod
    def _filter_value(raw, request):
        if raw.startswith("'"):
            return raw[1:-1].replace("''", "'")
        if not raw.startswith("@"):
            return int(raw)
        for param in request.get("queryParameters", []):
            if param.get("name", "").lower() == raw[1:].lower():
                value = param.get("parameterValue", {}).get("value")
                kind = param.get("parameterType", {}).get("type", "").upper()
                if value is None:
                    return None
                if kind in {"INT64", "INTEGER"} and re.fullmatch(r"[+-]?[0-9]+", str(value)):
                    return int(value)
                if kind in {"BOOL", "BOOLEAN"} and value in {"true", "false"}:
                    return value == "true"
                if kind == "STRING" and isinstance(value, str):
                    return value
                raise QueryError(f"Unsupported value for query parameter {raw}")
        raise QueryError(f"Query parameter {raw} not found")
