"""Inspect Grafana's rendered overview and time series with Python Playwright."""

from math import isfinite
import re
from statistics import median
from subprocess import SubprocessError
from time import monotonic

from playwright.sync_api import Error, expect

from verifiers.context import BrowserSession, E2EImagesDefinitions
from util.prometheus import Prometheus


class GrafanaOverview:
    @staticmethod
    def deploy(release, dashboard_path):
        image = E2EImagesDefinitions.reference("grafana")
        release.upload_image(image)
        name = release.workload("grafana")
        deployment = "deployment/" + name
        release.helm("upgrade", "--install", name, str(release.case / "deploy/grafana/helm"),
                     "--set-string", f"image={image}",
                     "--timeout", "150s", "--set-file", f"dashboard={dashboard_path}",
                     "--set", f"prometheus.url=http://{release.workload('prometheus')}:9090")
        try:
            release.cmd("rollout", "status", deployment, "--timeout=240s")
        except SubprocessError as error:
            diagnostics = []
            for selection in ((), ("--previous",)):
                try:
                    diagnostics.append(release.cmd("logs", deployment, "--tail=60", *selection, timeout=15))
                except SubprocessError:
                    continue
            if diagnostics:
                raise RuntimeError("Grafana rollout failed:\n" + "\n".join(diagnostics)) from error
            raise
        return release.start_forward("service/" + name, 3000, health="/api/health")

    def __init__(self, url, dashboard, ratios):
        self.url = url
        self.dashboard = dashboard
        self.ratios = ratios
        self.panels = [panel for panel in dashboard["panels"] if panel["type"] == "timeseries"]
        self.targets = {
            (panel["id"], target["refId"]): (
                panel["title"], re.compile(r"[^\]]+".join(map(re.escape, target["expr"].split("$__rate_interval"))))
            )
            for panel in self.panels for target in panel["targets"]
        }
        self.samples = {}
        self.capture_errors = []

    def verify(self, sample_end, screenshot):
        with BrowserSession.page(width=1600, height=1800, failure_screenshot=screenshot.with_name("failure.png")) as page:
            page.on("response", self.capture)
            page.goto(f"{self.url}/d/{self.dashboard['uid']}?from={sample_end - 60000}&to={sample_end}")
            for panel in self.dashboard["panels"]:
                title = page.get_by_text(panel["title"], exact=True).first
                title.scroll_into_view_if_needed(timeout=20_000)
                expect(title).to_be_visible()
            deadline = monotonic() + 25
            while not all(self.series_complete(key) for key in self.targets) and monotonic() < deadline:
                page.wait_for_timeout(250)
            page.screenshot(path=screenshot, full_page=True)
            self.assert_curves()

    def capture(self, response):
        if "/api/ds/query" not in response.url or not response.ok:
            return
        try:
            queries = response.request.post_data_json["queries"]
            results = response.json().get("results", {})
            for query in queries:
                for key, (_, pattern) in self.targets.items():
                    if pattern.fullmatch(query.get("expr", "")):
                        frames = results.get(query["refId"], {}).get("frames", [])
                        series = [series for frame in frames for series in self.frame_series(frame)]
                        if series:
                            self.samples[key] = series
        except (Error, KeyError, TypeError, ValueError) as error:
            self.capture_errors.append(str(error))

    @staticmethod
    def frame_series(frame):
        fields = frame["schema"]["fields"]
        samples = frame["data"]["values"]
        timestamps = next((values for field, values in zip(fields, samples) if field["type"] == "time"), [])
        if not timestamps or any(before >= after for before, after in zip(timestamps, timestamps[1:])):
            return
        for field, values in zip(fields, samples):
            if field["type"] == "number":
                finite = [value for value in values if isinstance(value, (float, int)) and isfinite(value)]
                if len(finite) >= 2:
                    yield field.get("labels", {}), finite

    def label_and_targets(self, panel):
        if panel < 20:
            return "component", Prometheus.infrastructure
        return "virtual_server", self.ratios.keys()

    def series_complete(self, key):
        label, expected = self.label_and_targets(key[0])
        return expected <= {labels.get(label) for labels, _ in self.samples.get(key, [])}

    def assert_curves(self):
        quantiles = {}
        for key, (title, _) in self.targets.items():
            panel, reference = key
            label, _ = self.label_and_targets(panel)
            assert self.series_complete(key), (title, reference, self.samples.get(key), self.capture_errors)
            for labels, values in self.samples[key]:
                name = labels[label]
                evidence = (title, reference, name, values)
                assert min(values) >= 0, evidence
                if panel in (12, 22):
                    assert min(values) > 0, evidence
                if panel == 13:
                    assert values[-1] == 1, evidence
                if panel in (23, 24, 26):
                    assert max(values) > 0, evidence
                if panel == 25:
                    assert max(values) <= 1, evidence
                    if reference == "A":
                        assert abs(median(values) - self.ratios[name]) <= 0.25, evidence
                if panel == 26 and reference == "C":
                    assert max(values) >= 0.4, evidence
                if panel in (25, 26):
                    quantiles[panel, name, reference] = median(values)
        for panel in (25, 26):
            for name in self.ratios:
                p50, p90, p99 = (quantiles[panel, name, reference] for reference in ("A", "B", "C"))
                assert p50 <= p90 <= p99, (panel, name, p50, p90, p99)
