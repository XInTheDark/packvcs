#!/usr/bin/env python3
"""Checks that every relative link in a built site points at a file and anchor.

Usage: python3 docs/check-links.py <site directory>
"""

import sys
from html.parser import HTMLParser
from pathlib import Path
from urllib.parse import unquote, urlsplit

# 404.html is served from any path, print.html repeats every page, and api/ is rustdoc's.
SKIPPED = {"404.html", "print.html"}


class Page(HTMLParser):
    def __init__(self, path):
        super().__init__()
        self.links, self.anchors = [], set()
        self.feed(path.read_text(encoding="utf-8"))

    def handle_starttag(self, tag, attributes):
        values = dict(attributes)
        if values.get("id"):
            self.anchors.add(values["id"])
        target = values.get("href") if tag in ("a", "link") else values.get("src")
        if target:
            self.links.append(target)


def problem(pages, source, link):
    """Why `link` on `source` is broken, or None."""
    parts = urlsplit(link)
    if parts.scheme or parts.netloc:
        return None
    target = source
    if parts.path:
        target = (source.parent / unquote(parts.path)).resolve()
        if target.is_dir():
            target = target / "index.html"
    if not target.exists():
        return "no such file"
    if parts.fragment and target in pages:
        if unquote(parts.fragment) not in pages[target].anchors:
            return "no such anchor"
    return None


def main(site):
    root = Path(site).resolve()
    pages = {
        path: Page(path)
        for path in root.rglob("*.html")
        if path.name not in SKIPPED and path.relative_to(root).parts[0] != "api"
    }
    broken = [
        f"{source.relative_to(root)}: {link}: {why}"
        for source, page in sorted(pages.items())
        for link in page.links
        if (why := problem(pages, source, link))
    ]
    print("\n".join(broken))
    print(f"checked {len(pages)} pages, {len(broken)} broken links")
    return 1 if broken or not pages else 0


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    sys.exit(main(sys.argv[1]))
