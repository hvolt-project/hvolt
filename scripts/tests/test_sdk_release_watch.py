"""Offline tests for scripts/sdk_release_watch.py (GITHUB-SDK-RELEASE-WATCH-TASK 3)."""

from __future__ import annotations

import contextlib
import io
import json
import os
import sys
import tempfile
import unittest
import urllib.error
from unittest import mock

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
import sdk_release_watch as watch  # noqa: E402

REPO_ROOT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..")

TITLE_26_0_1 = "chore(release): bump hvolt for HarmonyOS API 26.0.1 Release"
TITLE_26_1_0 = "chore(release): bump hvolt for HarmonyOS API 26.1.0 Release"
NL = chr(10)


def sdk(api, build, release_type="Release", display=None):
    return {
        "apiVersion": api,
        "version": build,
        "displayName": display or "HarmonyOS SDK " + build,
        "releaseType": release_type,
        "archive": {"url": "https://example/" + build + ".zip", "size": "1", "checksum": "abc"},
    }


def issue(title, state="open", number=1, pull_request=False):
    item = {"title": title, "state": state, "number": number}
    if pull_request:
        item["pull_request"] = {"url": "https://api.github.com/repos/x/y/pulls/1"}
    return item


def write_json(path, data):
    with open(path, "w", encoding="utf-8") as fh:
        json.dump(data, fh)
    return path


class VersionHelpers(unittest.TestCase):
    def test_parse_version_tuple(self):
        self.assertEqual(watch.parse_version_tuple("26.0.1"), (26, 0, 1))
        for bad in ("26.0.x", "", "v26.0", "26..0", "26.0-1"):
            with self.assertRaises(ValueError, msg=bad):
                watch.parse_version_tuple(bad)

    def test_version_key_pads_short_tuples(self):
        self.assertLess(watch.version_key("26.0"), watch.version_key("26.0.1"))
        self.assertEqual(watch.version_key("26.0.0.0"), watch.version_key("26.0"))

    def test_baseline_from_cargo(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "Cargo.toml")
            with open(path, "w", encoding="utf-8") as fh:
                fh.write('[workspace]' + NL + 'members = ["."]' + NL + NL + '[package]' + NL + 'name = "hvolt"' + NL + 'version = "26.0.0-10" # c' + NL)
            self.assertEqual(watch.baseline_from_cargo(path), ("26.0.0-10", "26.0.0"))

    def test_baseline_rejects_missing_or_broken_cargo(self):
        with tempfile.TemporaryDirectory() as tmp:
            missing = os.path.join(tmp, "nope.toml")
            with self.assertRaises(ValueError):
                watch.baseline_from_cargo(missing)
            broken = os.path.join(tmp, "Cargo.toml")
            with open(broken, "w", encoding="utf-8") as fh:
                fh.write('[package]' + NL + 'name = "x"' + NL)
            with self.assertRaises(ValueError):
                watch.baseline_from_cargo(broken)
            with open(broken, "w", encoding="utf-8") as fh:
                fh.write('[package]' + NL + 'version = "not-a-version"' + NL)
            with self.assertRaises(ValueError):
                watch.baseline_from_cargo(broken)

    def test_baseline_ignores_non_package_versions(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "Cargo.toml")
            with open(path, "w", encoding="utf-8") as fh:
                fh.write(
                    '[package]' + NL + 'name = "hvolt"' + NL + 'version = "26.0.0-10"' + NL + NL
                    + '[package.metadata.wasm]' + NL + 'version = "9.9.9"' + NL + NL
                    + '[dependencies.serde]' + NL + 'version = "1"' + NL
                )
            self.assertEqual(watch.baseline_from_cargo(path), ("26.0.0-10", "26.0.0"))

    def test_support_version_from_manage_rs(self):
        path = os.path.join(REPO_ROOT, watch.MANAGE_RS)
        value = watch.support_version_from_manage_rs(path)
        self.assertTrue(value and value.startswith("26.0-ohos-single-"), value)

    def test_support_version_missing_constant_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = os.path.join(tmp, "manage.rs")
            with open(path, "w", encoding="utf-8") as fh:
                fh.write('const OTHER: &str = "x";' + NL)
            with self.assertRaises(ValueError):
                watch.support_version_from_manage_rs(path)
            with self.assertRaises(ValueError):
                watch.support_version_from_manage_rs(os.path.join(tmp, "missing.rs"))


class Selection(unittest.TestCase):
    def test_new_release_above_baseline(self):
        out = watch.select_new_releases([sdk("26.0.1", "26.0.1.130")], "26.0.0")
        self.assertEqual([api for api, _ in out], ["26.0.1"])

    def test_same_api_new_build_is_one_entry(self):
        records = [sdk("26.0.1", "26.0.1.130"), sdk("26.0.1", "26.0.1.140"), sdk("26.0.1", "26.0.1.99")]
        out = watch.select_new_releases(records, "26.0.0")
        self.assertEqual([api for api, _ in out], ["26.0.1"])
        self.assertEqual(out[0][1]["version"], "26.0.1.140")

    def test_beta_below_baseline_and_malformed_are_not_candidates(self):
        records = [
            sdk("26.0.1", "26.0.1.100", release_type="Beta"),
            sdk("26.0.1", "26.0.1.101", release_type="beta"),
            sdk("26.0.0", "26.0.0.38"),
            sdk("25.9.0", "25.9.0.1"),
            sdk("not.a.version", "x"),
            {"version": "26.0.2.1", "releaseType": "Release"},
            "junk",
        ]
        self.assertEqual(watch.select_new_releases(records, "26.0.0"), [])

    def test_release_type_is_case_insensitive(self):
        out = watch.select_new_releases([sdk("26.0.1", "26.0.1.1", release_type="RELEASE")], "26.0.0")
        self.assertEqual([api for api, _ in out], ["26.0.1"])

    def test_multiple_new_apis_each_get_an_entry(self):
        records = [sdk("26.1.0", "26.1.0.1"), sdk("26.0.1", "26.0.1.1"), sdk("27.0.0", "27.0.0.5")]
        out = watch.select_new_releases(records, "26.0.0")
        self.assertEqual([api for api, _ in out], ["26.0.1", "26.1.0", "27.0.0"])

    def test_plan_skips_existing_titles(self):
        records = [sdk("26.0.1", "26.0.1.1"), sdk("26.1.0", "26.1.0.1")]
        out = watch.plan(records, "26.0.0", {TITLE_26_0_1})
        self.assertEqual([api for api, _ in out], ["26.1.0"])

    def test_plan_dedup_is_exact_title(self):
        records = [sdk("26.0.1", "26.0.1.1")]
        lookalike = "chore(release): bump hvolt for HarmonyOS API 26.0.1 release"
        self.assertEqual(len(watch.plan(records, "26.0.0", {lookalike})), 1)
        self.assertEqual(watch.plan(records, "26.0.0", {TITLE_26_0_1}), [])


class IssueBody(unittest.TestCase):
    def test_body_has_target_version_and_full_checklist(self):
        body = watch.render_issue_body(
            sdk("26.0.1", "26.0.1.130", display="HarmonyOS 6.0.1"),
            "26.0.0-10",
            "26.0.1",
            "26.0.1-0",
            "2026-12-30T00:00:00Z",
        )
        self.assertIn("B26.0.1-0B".replace("B", chr(96)), body)
        self.assertIn("tag Bv26.0.1-0B".replace("B", chr(96)), body)
        self.assertIn("B26.0.1B".replace("B", chr(96)), body)
        self.assertIn("B26.0.1.130B".replace("B", chr(96)), body)
        self.assertIn("BReleaseB".replace("B", chr(96)), body)
        self.assertIn(watch.SDK_LIST_URL, body)
        self.assertIn("B26.0.0-10B".replace("B", chr(96)), body)
        self.assertIn("2026-12-30T00:00:00Z", body)
        self.assertIn("RELEASING.md", body)
        self.assertEqual(body.count("- [ ] "), len(watch.CHECKLIST))
        self.assertEqual(body.count("- [x] "), 0)
        for key in watch.CHECKLIST_KEYS:
            self.assertIn(key, body)
        for forbidden in ("@", "assignee", "label"):
            self.assertNotIn(forbidden, body)

    def test_body_bump_item_mentions_every_manifest(self):
        body = watch.render_issue_body(sdk("26.0.1", "26.0.1.1"), "26.0.0-10", "26.0.1", "26.0.1-0", "t")
        for name in ("Cargo.toml", "npm/package.json", "CHANGELOG.md"):
            self.assertIn(name, body)


class HttpDouble:
    """Replaces watch.http_json and records every call."""

    def __init__(self, responses):
        self.responses = list(responses)
        self.calls = []

    def __call__(self, method, url, body, headers, timeout=30):
        self.calls.append((method, url, body, headers))
        if not self.responses:
            raise AssertionError("unexpected HTTP " + method + " " + url)
        item = self.responses.pop(0)
        if isinstance(item, Exception):
            raise item
        return item


class Networking(unittest.TestCase):
    def test_fetch_sdk_list_posts_hvolt_body(self):
        http = HttpDouble([(200, json.dumps([sdk("26.0.0", "26.0.0.38")]))])
        with mock.patch.object(watch, "http_json", http):
            data = watch.fetch_sdk_list("26.0-ohos-single-1", "linux", "x64")
        self.assertEqual(len(data), 1)
        method, url, body, headers = http.calls[0]
        self.assertEqual((method, url), ("POST", watch.SDK_LIST_URL))
        self.assertEqual(body, {"osType": "linux", "osArch": "x64", "supportVersion": "26.0-ohos-single-1"})
        self.assertEqual(headers["Content-Type"], "application/json")

    def test_fetch_sdk_list_fails_loudly(self):
        for responses in (
            [(500, "boom")],
            [(200, "not json")],
            [(200, json.dumps({"error": 1}))],
            [urllib.error.URLError("dns")],
        ):
            http = HttpDouble(responses)
            with mock.patch.object(watch, "http_json", http):
                with self.assertRaises((RuntimeError, urllib.error.URLError)):
                    watch.fetch_sdk_list("26.0-ohos-single-1", "linux", "x64")

    def test_fetch_issues_follows_pagination_and_skips_prs(self):
        page1 = [issue("t" + str(i)) for i in range(100)]
        page1[0] = issue("a pr", pull_request=True)
        page2 = [issue(TITLE_26_0_1, state="closed")]
        http = HttpDouble([(200, json.dumps(page1)), (200, json.dumps(page2))])
        with mock.patch.object(watch, "http_json", http):
            issues = watch.fetch_issues("hvolt-project/hvolt", "tok")
        self.assertEqual(len(issues), 100)
        self.assertNotIn("pull_request", issues[0])
        self.assertIn("state=all", http.calls[0][1])
        self.assertIn("per_page=100", http.calls[0][1])
        self.assertTrue(http.calls[0][1].endswith("page=1"))
        self.assertTrue(http.calls[1][1].endswith("page=2"))
        self.assertEqual(http.calls[0][3]["Authorization"], "Bearer tok")
        self.assertEqual(http.calls[0][3]["Accept"], "application/vnd.github+json")

    def test_fetch_issues_fails_loudly(self):
        for responses in ([(403, "denied")], [(200, "{")], [urllib.error.URLError("net")]):
            http = HttpDouble(responses)
            with mock.patch.object(watch, "http_json", http):
                with self.assertRaises((RuntimeError, urllib.error.URLError)):
                    watch.fetch_issues("hvolt-project/hvolt", "tok")

    def test_post_issue_sends_only_title_and_body(self):
        http = HttpDouble([(201, json.dumps({"number": 7}))])
        with mock.patch.object(watch, "http_json", http):
            watch.post_issue("hvolt-project/hvolt", "tok", "T", "B")
        method, url, body, headers = http.calls[0]
        self.assertEqual((method, url), ("POST", "https://api.github.com/repos/hvolt-project/hvolt/issues"))
        self.assertEqual(sorted(body), ["body", "title"])
        self.assertEqual(headers["Authorization"], "Bearer tok")

    def test_post_issue_failure_raises(self):
        http = HttpDouble([(422, "validation")])
        with mock.patch.object(watch, "http_json", http):
            with self.assertRaises(RuntimeError):
                watch.post_issue("hvolt-project/hvolt", "tok", "T", "B")


class Cli(unittest.TestCase):
    def run_cli(self, argv):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = watch.main(argv)
        return code, out.getvalue(), err.getvalue()

    def make_repo(self, tmp, version="26.0.0-10"):
        os.makedirs(os.path.join(tmp, "src", "sdk"))
        with open(os.path.join(tmp, "Cargo.toml"), "w", encoding="utf-8") as fh:
            fh.write('[package]' + NL + 'name = "hvolt"' + NL + 'version = "' + version + '"' + NL)
        support = 'const SDK_SUPPORT_VERSION: &str = "26.0-ohos-single-1";' + NL
        with open(os.path.join(tmp, "src", "sdk", "manage.rs"), "w", encoding="utf-8") as fh:
            fh.write(support)

    def test_new_release_creates_one_issue_per_api(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.make_repo(tmp)
            sdk_path = write_json(os.path.join(tmp, "sdk.json"), [sdk("26.0.1", "26.0.1.1"), sdk("26.1.0", "26.1.0.1")])
            issues_path = write_json(os.path.join(tmp, "issues.json"), [])
            posted = []
            def fake_post(r, t, title, body):
                posted.append((title, body))
                return {"number": 1}
            env = {"GITHUB_REPOSITORY": "hvolt-project/hvolt", "GITHUB_TOKEN": "fake-token-for-tests"}
            with mock.patch.dict(os.environ, env), mock.patch.object(watch, "post_issue", fake_post):
                code, out, err = self.run_cli(["--sdk-list-json", sdk_path, "--issues-json", issues_path, "--repo-root", tmp])
            self.assertEqual(code, 0, err)
            self.assertEqual([t for t, _ in posted], [TITLE_26_0_1, TITLE_26_1_0])
            self.assertIn("26.0.1-0", posted[0][1])
            self.assertIn("26.1.0-0", posted[1][1])

    def test_dry_run_never_posts(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.make_repo(tmp)
            sdk_path = write_json(os.path.join(tmp, "sdk.json"), [sdk("26.0.1", "26.0.1.1")])
            issues_path = write_json(os.path.join(tmp, "i.json"), [])
            with mock.patch.object(watch, "post_issue", side_effect=AssertionError("must not post")):
                code, out, err = self.run_cli(["--dry-run", "--sdk-list-json", sdk_path, "--issues-json", issues_path, "--repo-root", tmp])
            self.assertEqual(code, 0, err)
            self.assertIn("would create", out)
            self.assertIn("dry-run", out)

    def test_same_api_new_build_does_not_create_twice(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.make_repo(tmp)
            sdk_path = write_json(os.path.join(tmp, "sdk.json"), [sdk("26.0.1", "26.0.1.140")])
            issues_path = write_json(os.path.join(tmp, "issues.json"), [issue(TITLE_26_0_1)])
            with mock.patch.object(watch, "post_issue", side_effect=AssertionError("must not post")):
                code, out, _ = self.run_cli(["--sdk-list-json", sdk_path, "--issues-json", issues_path, "--repo-root", tmp])
            self.assertEqual(code, 0)
            self.assertIn("nothing to do", out)

    def test_closed_issue_on_later_page_dedups(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.make_repo(tmp)
            sdk_path = write_json(os.path.join(tmp, "sdk.json"), [sdk("26.0.1", "26.0.1.1")])
            pages = {"pages": [[issue("x" + str(i)) for i in range(100)], [issue(TITLE_26_0_1, state="closed")]]}
            issues_path = write_json(os.path.join(tmp, "issues.json"), pages)
            with mock.patch.object(watch, "post_issue", side_effect=AssertionError("must not post")):
                code, out, _ = self.run_cli(["--sdk-list-json", sdk_path, "--issues-json", issues_path, "--repo-root", tmp])
            self.assertEqual(code, 0)
            self.assertIn("nothing to do", out)

    def test_no_new_release_does_not_create(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.make_repo(tmp)
            sdk_path = write_json(os.path.join(tmp, "sdk.json"), [sdk("26.0.0", "26.0.0.38")])
            issues_path = write_json(os.path.join(tmp, "i.json"), [])
            with mock.patch.object(watch, "post_issue", side_effect=AssertionError("must not post")):
                code, out, _ = self.run_cli(["--sdk-list-json", sdk_path, "--issues-json", issues_path, "--repo-root", tmp])
            self.assertEqual(code, 0)
            self.assertIn("nothing to do", out)

    def test_sdk_list_errors_exit_nonzero_and_create_nothing(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.make_repo(tmp)
            bad = os.path.join(tmp, "bad.json")
            with open(bad, "w", encoding="utf-8") as fh:
                fh.write("{not json")
            issues_path = write_json(os.path.join(tmp, "i.json"), [])
            with mock.patch.object(watch, "post_issue", side_effect=AssertionError("must not post")):
                with contextlib.redirect_stderr(io.StringIO()):
                    with self.assertRaises(SystemExit) as cm:
                        watch.main(["--sdk-list-json", bad, "--issues-json", issues_path, "--repo-root", tmp])
            self.assertNotEqual(cm.exception.code, 0)
            http = HttpDouble([(503, "down")])
            with mock.patch.object(watch, "http_json", http), mock.patch.object(watch, "post_issue", side_effect=AssertionError("must not post")):
                with contextlib.redirect_stderr(io.StringIO()):
                    with self.assertRaises(SystemExit) as cm:
                        watch.main(["--issues-json", issues_path, "--repo-root", tmp])
            self.assertNotEqual(cm.exception.code, 0)

    def test_issues_listing_error_exits_nonzero(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.make_repo(tmp)
            http = HttpDouble([(200, json.dumps([sdk("26.0.1", "26.0.1.1")])), (403, "forbidden")])
            env = {"GITHUB_REPOSITORY": "hvolt-project/hvolt", "GITHUB_TOKEN": "tok"}
            with mock.patch.dict(os.environ, env), mock.patch.object(watch, "http_json", http), mock.patch.object(watch, "post_issue", side_effect=AssertionError("must not post")):
                with contextlib.redirect_stderr(io.StringIO()):
                    with self.assertRaises(SystemExit) as cm:
                        watch.main(["--repo-root", tmp])
            self.assertNotEqual(cm.exception.code, 0)

    def test_issue_post_failure_exits_nonzero(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.make_repo(tmp)
            sdk_path = write_json(os.path.join(tmp, "sdk.json"), [sdk("26.0.1", "26.0.1.1")])
            issues_path = write_json(os.path.join(tmp, "issues.json"), [])
            env = {"GITHUB_REPOSITORY": "hvolt-project/hvolt", "GITHUB_TOKEN": "fake-token-for-tests"}
            with mock.patch.dict(os.environ, env), mock.patch.object(watch, "post_issue", side_effect=RuntimeError("HTTP 500")), contextlib.redirect_stderr(io.StringIO()) as err:
                with self.assertRaises(SystemExit) as cm:
                    watch.main(["--sdk-list-json", sdk_path, "--issues-json", issues_path, "--repo-root", tmp])
            self.assertNotEqual(cm.exception.code, 0)
            self.assertIn("HTTP 500", err.getvalue())
            self.assertNotIn("fake-token-for-tests", err.getvalue())

    def test_broken_baseline_or_missing_constant_exits_nonzero(self):
        with tempfile.TemporaryDirectory() as tmp:
            os.makedirs(os.path.join(tmp, "src", "sdk"))
            with open(os.path.join(tmp, "Cargo.toml"), "w", encoding="utf-8") as fh:
                fh.write("[package]" + NL)
            with open(os.path.join(tmp, "src", "sdk", "manage.rs"), "w", encoding="utf-8") as fh:
                fh.write("fn main() {}" + NL)
            with contextlib.redirect_stderr(io.StringIO()) as err:
                with self.assertRaises(SystemExit) as cm:
                    watch.main(["--sdk-list-json", os.path.join(tmp, "x.json"), "--repo-root", tmp])
            self.assertNotEqual(cm.exception.code, 0)
            self.assertIn("[package] version", err.getvalue())
            with open(os.path.join(tmp, "Cargo.toml"), "w", encoding="utf-8") as fh:
                fh.write('[package]' + NL + 'version = "26.0.0-10"' + NL)
            with contextlib.redirect_stderr(io.StringIO()) as err:
                with self.assertRaises(SystemExit) as cm:
                    watch.main(["--sdk-list-json", os.path.join(tmp, "x.json"), "--repo-root", tmp])
            self.assertNotEqual(cm.exception.code, 0)
            self.assertIn("SDK_SUPPORT_VERSION", err.getvalue())

    def test_missing_github_env_exits_nonzero(self):
        with tempfile.TemporaryDirectory() as tmp:
            self.make_repo(tmp)
            sdk_path = write_json(os.path.join(tmp, "sdk.json"), [sdk("26.0.1", "26.0.1.1")])
            env = {k: v for k, v in os.environ.items() if k not in ("GITHUB_REPOSITORY", "GITHUB_TOKEN", "GH_TOKEN")}
            with mock.patch.dict(os.environ, env, clear=True), contextlib.redirect_stderr(io.StringIO()) as err:
                with self.assertRaises(SystemExit) as cm:
                    watch.main(["--sdk-list-json", sdk_path, "--repo-root", tmp])
            self.assertNotEqual(cm.exception.code, 0)
            self.assertIn("GITHUB_REPOSITORY", err.getvalue())


class WorkflowFile(unittest.TestCase):
    def test_workflow_contract(self):
        path = os.path.join(REPO_ROOT, ".github", "workflows", "sdk-release-watch.yml")
        with open(path, encoding="utf-8") as fh:
            text = fh.read()
        self.assertIn("cron:", text)
        self.assertIn("workflow_dispatch:", text)
        self.assertIn("permissions:", text)
        self.assertIn("contents: read", text)
        self.assertIn("issues: write", text)
        self.assertNotIn("issues: read", text)
        self.assertIn("python3 scripts/sdk_release_watch.py", text)
        for forbidden in ("pull-requests:", "id-token:", "contents: write", "git push"):
            self.assertNotIn(forbidden, text)
        self.assertEqual(text.count("secrets."), 1)


if __name__ == "__main__":
    unittest.main()
