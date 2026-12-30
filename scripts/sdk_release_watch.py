#!/usr/bin/env python3
"""Watch HarmonyOS SDK Manager for a new API Release and open a hvolt bump issue.

Detection source is the same getSdkList endpoint hvolt itself uses
(src/sdk/manage.rs), queried with the same supportVersion constant read from that
file, so the watcher never claims an SDK hvolt cannot see.

Behaviour (GITHUB-SDK-RELEASE-WATCH-TASK 1-3):

* baseline  = the [package] version prefix of Cargo.toml ("26.0.0-10" -> "26.0.0")
* candidate = releaseType == "Release" (case-insensitive) and apiVersion > baseline
* one issue per new apiVersion; deduplicated by exact title against ALL issues
  (state=all, every page, open and closed, pull requests ignored)
* stateless: no file is written, nothing is committed
* every failure is loud: non-zero exit, nothing created

Network access is isolated in fetch_sdk_list / fetch_issues / post_issue; the
tests replace them with fakes, and --sdk-list-json / --issues-json feed fixtures
from the command line.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import sys
import urllib.error
import urllib.request
from datetime import datetime, timezone

SDK_LIST_URL = "https://repo.harmonyos.com/sdkmanager/v5/ohos/getSdkList"
GITHUB_API = "https://api.github.com"
ISSUE_TITLE_TEMPLATE = "chore(release): bump hvolt for HarmonyOS API {api_version} Release"
MANAGE_RS = "src/sdk/manage.rs"
PER_PAGE = 100
MAX_PAGES = 40
DEFAULT_OSTYPE = "linux"
DEFAULT_OSARCH = "x64"

# Checklist carried by every issue. Every item is emitted unchecked; nothing is
# assigned, labelled or mentions anybody. Items may contain {target_version}.
CHECKLIST = [
    "Bump `Cargo.toml` and `npm/package.json` (plus the npm manifests the release flow "
    "rewrites, per RELEASING.md / release.yml) to `{target_version}`, and add a `CHANGELOG.md` entry.",

    "Update the hvolt SDK support configuration (`SDK_SUPPORT_VERSION`, `sdk_support_version`, "
    "`compile_sdk_version`, `sdk_version` and the other constants/defaults tied to the new "
    "SDK), and confirm `hvolt sdk list-remote` shows the new SDK and that it can be downloaded and selected.",

    "Download and enable the target SDK (`hvolt sdk download <version>` / the matching install "
    "path) and run a build verification with it.",

    "Run `cargo fmt --all --check`, `cargo clippy --workspace --lib --bins -- -D warnings`, "
    "`cargo build --locked --workspace`, all green.",

    "Run the NAMI prelude / e2e / real-package gates and the sdkstub-free `hvolt build --no-cache` "
    "smoke; zero seams / zero reflection / degraded=0 (gates as they are in the repository at that time).",

    "Build the Aigis / B5 applications (with the repository's acceptance scripts at that time) and "
    "confirm they pass on the new SDK.",

    "Carry out on-device smoke acceptance on the target devices for changes that touch platform or "
    "runtime behaviour.",

    "Write the results, raw readings and open items into a report; get explicit maintainer approval "
    "before push / tag / publish; once approved, release via `release.yml` and verify the artifacts and npm.",
]

CHECKLIST_KEYS = [
    "Bump `Cargo.toml`",
    "Update the hvolt SDK support configuration",
    "Download and enable the target SDK",
    "cargo fmt --all --check",
    "NAMI prelude / e2e / real-package gates",
    "Build the Aigis / B5 applications",
    "on-device smoke acceptance",
    "get explicit maintainer approval",
]


def fail(msg: str, code: int = 1) -> None:
    """Print a loud, greppable error and exit non-zero."""
    print(f"sdk-release-watch: ERROR: {msg}", file=sys.stderr)
    sys.exit(code)


def now_iso() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def parse_version_tuple(text: str) -> tuple[int, ...]:
    """'26.0.1' -> (26, 0, 1). Anything that is not dotted integers raises ValueError."""
    text = text.strip()
    if not re.fullmatch(r"[0-9]+(\.[0-9]+)*", text):
        raise ValueError(f"not a dotted-integer version: {text!r}")
    return tuple(int(p) for p in text.split("."))


def version_key(text: str) -> tuple[int, ...]:
    """Comparison key padded to four components so (26, 0) < (26, 0, 1)."""
    key = parse_version_tuple(text)
    return key + (0,) * (4 - len(key))


def baseline_from_cargo(path: str) -> tuple[str, str]:
    """Return (full_version, api_prefix): '26.0.0-10' -> '26.0.0'. Fails loudly."""
    try:
        with open(path, encoding="utf-8") as fh:
            text = fh.read()
    except OSError as exc:
        raise ValueError(f"cannot read {path}: {exc}")
    found: list[str] = []
    section = None
    for raw in text.splitlines():
        line = raw.strip()
        if line.startswith("[") and line.endswith("]"):
            section = line[1:-1].strip()
            continue
        if section == "package" and line.startswith("version"):
            m = re.match(r'version\s*=\s*"([^"]+)"\s*(#.*)?$', line)
            if m:
                found.append(m.group(1))
    if not found:
        raise ValueError(f"no [package] version in {path}")
    if len(found) > 1:
        raise ValueError(f"ambiguous [package] version in {path}: {found}")
    full = found[0].strip()
    api_prefix = full.split("-", 1)[0]
    try:
        parse_version_tuple(api_prefix)
    except ValueError as exc:
        raise ValueError(f"bad [package] version {full!r} in {path}: {exc}")
    return full, api_prefix


def support_version_from_manage_rs(path: str) -> str:
    """Read the SDK_SUPPORT_VERSION constant out of src/sdk/manage.rs. Fails loudly."""
    try:
        with open(path, encoding="utf-8") as fh:
            text = fh.read()
    except OSError as exc:
        raise ValueError(f"cannot read {path}: {exc}")
    matches = re.findall(
        r'^\s*const\s+SDK_SUPPORT_VERSION\s*:\s*&str\s*=\s*"([^"]*)"', text, re.M
    )
    if not matches:
        raise ValueError(f"SDK_SUPPORT_VERSION constant not found in {path}")
    if len(matches) > 1:
        raise ValueError(f"ambiguous SDK_SUPPORT_VERSION in {path}: {matches}")
    value = matches[0].strip()
    if not value:
        raise ValueError(f"SDK_SUPPORT_VERSION is empty in {path}")
    return value


def http_json(
    method: str,
    url: str,
    body: dict | None,
    headers: dict[str, str],
    timeout: int = 30,
) -> tuple[int, str]:
    """One HTTP request; returns (status, text). Network errors raise urllib.error.URLError."""
    data = None if body is None else json.dumps(body).encode("utf-8")
    req = urllib.request.Request(url, data=data, method=method, headers=headers)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return resp.status, resp.read().decode("utf-8")
    except urllib.error.HTTPError as exc:
        return exc.code, exc.read().decode("utf-8", "replace")


def fetch_sdk_list(
    support_version: str, os_type: str, os_arch: str, url: str = SDK_LIST_URL
) -> list:
    """POST getSdkList exactly like hvolt does. Empty/HTTP/JSON errors all raise."""
    status, text = http_json(
        "POST",
        url,
        {"osType": os_type, "osArch": os_arch, "supportVersion": support_version},
        {"Content-Type": "application/json", "User-Agent": "hvolt-sdk-release-watch"},
    )
    if status != 200:
        raise RuntimeError(f"getSdkList HTTP {status}: {text[:200]!r}")
    try:
        data = json.loads(text)
    except json.JSONDecodeError as exc:
        raise RuntimeError(f"getSdkList returned invalid JSON: {exc}; body starts {text[:120]!r}")
    if not isinstance(data, list):
        raise RuntimeError(f"getSdkList returned {type(data).__name__}, expected a JSON array")
    return data


def fetch_issues(owner_repo: str, token: str) -> list:
    """GET every issue: state=all, all pages, PRs excluded. Any error raises."""
    headers = {
        "Accept": "application/vnd.github+json",
        "X-GitHub-Api-Version": "2022-11-28",
        "User-Agent": "hvolt-sdk-release-watch",
        "Authorization": f"Bearer {token}",
    }
    issues: list = []
    page = 1
    while True:
        if page > MAX_PAGES:
            raise RuntimeError(f"issue listing exceeded {MAX_PAGES} pages; refusing to continue")
        url = f"{GITHUB_API}/repos/{owner_repo}/issues?state=all&per_page={PER_PAGE}&page={page}"
        status, text = http_json("GET", url, None, headers)
        if status != 200:
            raise RuntimeError(f"GitHub issues listing HTTP {status} on page {page}: {text[:200]!r}")
        try:
            batch = json.loads(text)
        except json.JSONDecodeError as exc:
            raise RuntimeError(f"GitHub issues listing returned invalid JSON on page {page}: {exc}")
        if not isinstance(batch, list):
            kind = type(batch).__name__
            raise RuntimeError(f"GitHub issues listing page {page} is {kind}, expected a JSON array")
        for item in batch:
            if isinstance(item, dict) and "pull_request" in item:
                continue
            issues.append(item)
        if len(batch) < PER_PAGE:
            break
        page += 1
    return issues


def post_issue(owner_repo: str, token: str, title: str, body: str) -> dict:
    """POST one issue with only title/body. Any error raises; the token never reaches the log."""
    status, text = http_json(
        "POST",
        f"{GITHUB_API}/repos/{owner_repo}/issues",
        {"title": title, "body": body},
        {
            "Accept": "application/vnd.github+json",
            "X-GitHub-Api-Version": "2022-11-28",
            "User-Agent": "hvolt-sdk-release-watch",
            "Authorization": f"Bearer {token}",
        },
    )
    if not 200 <= status < 300:
        raise RuntimeError(f"issue creation HTTP {status} for {title!r}: {text[:200]!r}")
    try:
        return json.loads(text)
    except json.JSONDecodeError as exc:
        raise RuntimeError(f"issue creation returned invalid JSON: {exc}")


def load_json_fixture(path: str) -> object:
    """Read a JSON fixture; '-' means stdin."""
    try:
        if path == "-":
            return json.load(sys.stdin)
        with open(path, encoding="utf-8") as fh:
            return json.load(fh)
    except (OSError, json.JSONDecodeError) as exc:
        raise ValueError(f"cannot read fixture {path}: {exc}")


def flatten_issue_pages(data: object) -> list:
    """A fixture is a JSON array of issues, or {"pages": [[...], ...]} (pagination test)."""
    if isinstance(data, dict) and isinstance(data.get("pages"), list):
        data = [item for page in data["pages"] for item in page]
    if not isinstance(data, list):
        raise ValueError(f"issues fixture must be a JSON array of issues, got {type(data).__name__}")
    return data


def issue_title(api_version: str) -> str:
    return ISSUE_TITLE_TEMPLATE.format(api_version=api_version)


def render_issue_body(
    record: dict, baseline_full: str, api_version: str, target_version: str, detected_at: str
) -> str:
    """Header, version policy, and the full release checklist (all items unchecked)."""
    sdk_version = str(record.get("version") or record.get("displayName") or "?")
    display_name = str(record.get("displayName") or "")
    release_type = str(record.get("releaseType") or "?")
    lines = [
        "## SDK release detected",
        "",
        "- **Detected by**: `sdk-release-watch` (automated; getSdkList, the source `hvolt sdk list-remote` uses)",
        f"- **apiVersion**: `{api_version}`",
        f"- **SDK build**: `{sdk_version}`" + (f" ({display_name})" if display_name else ""),
        f"- **releaseType**: `{release_type}`",
        f"- **Source**: {SDK_LIST_URL}",
        f"- **Current hvolt version**: `{baseline_full}` (Cargo.toml)",
        f"- **Target version**: `{target_version}` (tag `v{target_version}`)",
        f"- **Detected at (UTC)**: {detected_at}",
        "",
        "The hvolt version is the SDK version plus a release counter (see `RELEASING.md`);",
        f"`{api_version}` is the first release for that SDK line, so the target is `{target_version}`.",
        "",
        "## Checklist",
        "",
    ]
    for item in CHECKLIST:
        lines.append(f"- [ ] {item.format(target_version=target_version)}")
    lines.append("")
    lines.append(
        "This issue is a task reminder only. Approve push / tag / publish manually before the last step."
    )
    return "\n".join(lines) + "\n"


def select_new_releases(sdk_list: list, baseline_api: str) -> list:
    """Return [(api_version, record)] for Release records above the baseline, oldest first.

    Several records of the same apiVersion (new builds/patches of one API) collapse into one
    entry; the record with the highest build version wins so the issue quotes the newest build.
    """
    found: dict = {}
    baseline_key = version_key(baseline_api)
    for item in sdk_list:
        if not isinstance(item, dict):
            continue
        api = item.get("apiVersion")
        if not isinstance(api, str) or not api.strip():
            continue
        rtype = item.get("releaseType")
        if not isinstance(rtype, str) or rtype.strip().lower() != "release":
            continue
        try:
            key = parse_version_tuple(api)
        except ValueError:
            continue
        if key + (0,) * (4 - len(key)) <= baseline_key:
            continue
        previous = found.get(api)
        if previous is None or version_key(str(item.get("version") or "0")) > version_key(
            str(previous.get("version") or "0")
        ):
            found[api] = item
    return sorted(found.items(), key=lambda kv: version_key(kv[0]))


def plan(sdk_list: list, baseline_api: str, existing_titles: set) -> list:
    """Candidates that still need an issue, deduplicated by exact title."""
    existing = {t for t in existing_titles if isinstance(t, str)}
    out = []
    for api, record in select_new_releases(sdk_list, baseline_api):
        if issue_title(api) in existing:
            print(f"sdk-release-watch: skip {issue_title(api)} (issue already exists)")
            continue
        out.append((api, record))
    return out


def main(argv: list | None = None) -> int:
    parser = argparse.ArgumentParser(description="Open a hvolt bump issue when SDK Manager lists a new API Release")
    parser.add_argument("--dry-run", action="store_true", help="plan only; never POST an issue")
    parser.add_argument("--sdk-list-json", help="fixture path ('-' = stdin) instead of calling getSdkList")
    parser.add_argument("--issues-json", help="fixture path of existing issues instead of the GitHub API")
    parser.add_argument("--repo-root", default=".", help="repository root with Cargo.toml and src/sdk/manage.rs")
    args = parser.parse_args(argv)

    try:
        full_version, baseline_api = baseline_from_cargo(os.path.join(args.repo_root, "Cargo.toml"))
    except ValueError as exc:
        fail(str(exc))
    try:
        support_version = support_version_from_manage_rs(os.path.join(args.repo_root, MANAGE_RS))
    except ValueError as exc:
        fail(str(exc))

    if args.sdk_list_json:
        try:
            data = load_json_fixture(args.sdk_list_json)
        except ValueError as exc:
            fail(str(exc))
    else:
        try:
            data = fetch_sdk_list(support_version, DEFAULT_OSTYPE, DEFAULT_OSARCH)
        except (RuntimeError, urllib.error.URLError, OSError) as exc:
            fail(f"cannot read list: {exc}")
    if not isinstance(data, list):
        fail(f"SDK list is {type(data).__name__}, expected a JSON array")

    if args.issues_json:
        try:
            issues = flatten_issue_pages(load_json_fixture(args.issues_json))
        except ValueError as exc:
            fail(str(exc))
    else:
        repo = os.environ.get("GITHUB_REPOSITORY")
        token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
        if not repo:
            fail("GITHUB_REPOSITORY is not set and no --issues-json fixture was given")
        if not token:
            fail("GITHUB_TOKEN is not set and no --issues-json fixture was given")
        try:
            issues = fetch_issues(repo, token)
        except (RuntimeError, urllib.error.URLError, OSError) as exc:
            fail(f"cannot list existing issues: {exc}")

    titles = {i.get("title") for i in issues if isinstance(i, dict)}
    print(
        f"sdk-release-watch: baseline {full_version} (api {baseline_api}); "
        f"supportVersion {support_version}; {len(data)} SDK records; {len(issues)} existing issues"
    )
    to_create = plan(data, baseline_api, titles)
    for api, record in to_create:
        print(f"sdk-release-watch: would create {issue_title(api)} (SDK build {record.get('version')!r})")

    if args.dry_run:
        print(f"sdk-release-watch: dry-run; {len(to_create)} issue(s) would be created, none posted")
        return 0
    if not to_create:
        print("sdk-release-watch: nothing to do")
        return 0

    repo = os.environ.get("GITHUB_REPOSITORY")
    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if not repo or not token:
        fail("GITHUB_REPOSITORY/GITHUB_TOKEN missing; refusing to create issues")
    detected_at = now_iso()
    created = 0
    for api, record in to_create:
        title = issue_title(api)
        body = render_issue_body(record, full_version, api, f"{api}-0", detected_at)
        try:
            post_issue(repo, token, title, body)
        except (RuntimeError, urllib.error.URLError, OSError) as exc:
            fail(f"cannot create issue {title!r} (created {created} before failure): {exc}")
        created += 1
        print(f"sdk-release-watch: created {title}")
    print(f"sdk-release-watch: created {created} issue(s)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
