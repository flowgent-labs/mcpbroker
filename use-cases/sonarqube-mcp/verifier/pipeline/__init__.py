from verify import call


def aggregate(context):
    result = call(context.broker, "get_overall_issues", {"project": "qa"})
    assert result == {"project": "qa", "issues": [
        {"key": "A", "severity": "MAJOR", "snippet": "line-A"},
        {"key": "B", "severity": "MINOR", "snippet": "line-B"},
    ]}, result


def retry(context):
    from uuid import uuid4

    project = f"retry-{uuid4()}"
    result = call(context.broker, "get_overall_issues", {"project": project})
    assert result["project"] == project and len(result["issues"]) == 2, result
