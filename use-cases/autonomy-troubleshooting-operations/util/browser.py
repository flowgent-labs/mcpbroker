"""Shared Python Playwright session for browser scenarios."""

from contextlib import contextmanager
import os

from playwright.sync_api import sync_playwright


class BrowserSession:
    @staticmethod
    @contextmanager
    def page(width=1440, height=1000):
        with sync_playwright() as playwright:
            browser = playwright.chromium.launch(channel=os.getenv("MCP_BROKER_PLAYWRIGHT_CHANNEL"))
            try:
                context = browser.new_context(locale="en-US", viewport={"width": width, "height": height})
                try:
                    yield context.new_page()
                finally:
                    context.close()
            finally:
                browser.close()
