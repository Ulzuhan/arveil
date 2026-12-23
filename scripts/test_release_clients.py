"""Checks for the two-command client release helper, without GitHub or hosts."""
import base64
import contextlib
import hashlib
import http.server
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import unittest
from datetime import datetime, timedelta, timezone
from unittest.mock import patch

import release_clients as release

REVISION = "a" * 40
DISTRIBUTION = {"ARVEIL_UPDATE_URL": "https://updates.example/clients-beta.json",
                "ARVEIL_UPDATE_PUBLIC_KEY": "fixture", "ARVEIL_UPDATE_CHANNEL": "beta"}
REPO = "owner/arveil"
TAG = "clients-v0.1.0-beta.3"


def digest(data):
    return hashlib.sha256(data).hexdigest()


def package(root, platform, suffix, *, build=21, revision=REVISION, data=None):
    """A packaged build directory as package_clients.py leaves it."""
    directory = root / "dist/clients" / f"0.1.0+{build}" / platform
    directory.mkdir(parents=True)
    artifact = directory / f"arveil-0.1.0-{build}-{platform}-arm64{suffix}"
    artifact.write_bytes(data or f"{platform} package".encode())
    info = {"platform": platform, "revision": revision, "build": build, "dirty_source": False,
            "update_config": DISTRIBUTION, "version": "0.1.0", "certificate_sha256": "c" * 64}
    (directory / "BUILD.json").write_text(json.dumps(info))
    sums = "".join(f"{digest(f.read_bytes())}  {f.name}\n" for f in (artifact, directory / "BUILD.json"))
    (directory / "SHA256SUMS.txt").write_text(sums)
    return directory


def feed(platforms):
    payload = json.dumps({"schema": 1, "channel": "beta", "sequence": 5, "platforms": platforms}).encode()
    return json.dumps({"schema": 1, "payload": base64.b64encode(payload).decode(), "signature": "x"})


class ReleaseClientsTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        for name, value in (("ROOT", self.root), ("RELEASES", self.root / ".local/releases")):
            patcher = patch.object(release, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)
        (self.root / ".local/releases").mkdir(parents=True)

    def packages(self):
        return {platform: release.check_package(package(self.root, platform, suffix), platform, suffix,
                                                REVISION, 21, DISTRIBUTION)
                for platform, suffix in release.PLATFORMS}

    def test_tags_name_the_version_and_its_label(self):
        self.assertEqual(release.parse_tag("clients-v0.1.0-beta.3"), ("0.1.0", "0.1.0 beta 3"))
        self.assertEqual(release.parse_tag("clients-v1.2.0"), ("1.2.0", "1.2.0"))
        for bad in ("v0.1.0", "clients-v0.1", "clients-v0.1.0-beta", "clients-v0.1.0-beta.3/x"):
            with self.subTest(bad=bad), self.assertRaises(release.ReleaseError):
                release.parse_tag(bad)

    def test_config_resolves_local_paths_and_checks_the_site(self):
        path = self.root / "release.json"
        path.write_text(json.dumps({
            "signing_config": ".local/signing/android-signing.json",
            "update_config": ".local/distribution.json", "update_key": "/keys/update.pem",
            "web": {"repo": ".local/repos/web", "site": "https://arveil.example"},
            "tap": {"repo": ".local/repos/tap", "cask": "Casks/arveil.rb"}}))
        config = release.load_config(path)
        self.assertEqual(config["update_config"], self.root / ".local/distribution.json")
        self.assertEqual(config["update_key"], Path("/keys/update.pem"))
        self.assertEqual(config["web"]["repo"], self.root / ".local/repos/web")
        for web in ({"repo": "w", "site": "http://arveil.example"}, {"repo": "w", "site": "https://a.example/x"},
                    {"repo": "w", "site": "https://a.example", "ssh": "host"}):
            path.write_text(json.dumps({"signing_config": "s", "update_config": "u", "update_key": "k", "web": web}))
            with self.subTest(web=web), self.assertRaises(release.ReleaseError):
                release.load_config(path)

    def test_only_packages_built_for_this_release_are_used(self):
        packages = self.packages()
        self.assertEqual(packages["android"][0].suffix, ".apk")
        cases = {"revision": dict(revision="b" * 40), "build": dict(build=22)}
        for field, change in cases.items():
            with self.subTest(field=field), tempfile.TemporaryDirectory() as other:
                directory = package(Path(other), "android", ".apk", **change)
                with self.assertRaisesRegex(release.ReleaseError, field):
                    release.check_package(directory, "android", ".apk", REVISION, 21, DISTRIBUTION)
        # A package changed after packaging no longer matches its checksums.
        packages["android"][0].write_bytes(b"tampered")
        with self.assertRaisesRegex(release.ReleaseError, "checksums"):
            release.check_package(packages["android"][0].parent, "android", ".apk", REVISION, 21, DISTRIBUTION)

    def test_staging_is_repeatable_and_refuses_other_files(self):
        packages = self.packages()
        first = release.stage(TAG, packages)
        names = sorted(f.name for f in first)
        self.assertEqual(names, sorted(["arveil-0.1.0-21-android-arm64.apk", "arveil-0.1.0-21-macos-arm64.zip",
                                        "BUILD-android.json", "BUILD-macos.json", "SHA256SUMS-clients.txt"]))
        manifest = (self.root / ".local/releases" / TAG / "SHA256SUMS-clients.txt").read_text()
        self.assertEqual(len(manifest.splitlines()), 4)
        self.assertEqual(release.stage(TAG, packages), first)
        (self.root / ".local/releases" / TAG / "BUILD-macos.json").write_text("{}")
        with self.assertRaisesRegex(release.ReleaseError, "move it aside"):
            release.stage(TAG, packages)

    def test_notes_start_as_templates_and_must_lose_every_todo(self):
        packages = self.packages()
        with self.assertRaisesRegex(release.ReleaseError, "TODO"):
            release.notes(TAG, "0.1.0 beta 3", "0.1.0", REVISION, 21, packages["android"][1])
        github = self.root / ".local/releases" / f"{TAG}-notes.md"
        app = self.root / ".local/releases" / f"{TAG}-app-notes.txt"
        self.assertIn(REVISION, github.read_text())
        self.assertIn("c" * 64, github.read_text())
        github.write_text("# Arveil 0.1.0 beta 3\n")
        with self.assertRaisesRegex(release.ReleaseError, "TODO"):
            release.notes(TAG, "0.1.0 beta 3", "0.1.0", REVISION, 21, packages["android"][1])
        app.write_text("Arveil 0.1.0 beta 3.\n")
        self.assertEqual(release.notes(TAG, "0.1.0 beta 3", "0.1.0", REVISION, 21, packages["android"][1]), (github, app))

    def test_an_existing_announcement_is_reused_only_for_these_packages(self):
        packages = self.packages()
        directory = self.root / ".local/releases" / f"{TAG}-feed"
        directory.mkdir()
        entry = {f"{p}-arm64": {"build": 21, "sha256": release.sha256(packages[p][0])} for p, _ in release.PLATFORMS}
        (directory / "clients-beta-5.json").write_text(feed(entry))
        self.assertEqual(release.announcement(directory, "beta", 21, packages), directory / "clients-beta-5.json")
        self.assertIsNone(release.announcement(directory, "beta", 22, packages))
        entry["macos-arm64"]["sha256"] = "0" * 64
        (directory / "clients-beta-5.json").write_text(feed(entry))
        with self.assertRaisesRegex(release.ReleaseError, "other packages"):
            release.announcement(directory, "beta", 21, packages)

    def test_signing_uses_the_next_sequence_and_never_a_lower_build(self):
        packages = self.packages()
        key = self.root / ".local/update-signing/update.pem"
        key.parent.mkdir(parents=True)
        config = {"update_key": key, "update_config": self.root / "distribution.json"}
        notes = self.root / "notes.txt"
        ledger = key.parent / "sequences.json"
        with self.assertRaisesRegex(release.ReleaseError, "ledger"):
            release.sign(config, "beta", TAG, REPO, packages, notes, 21)
        ledger.write_text(json.dumps({"schema": 1, "channels": {"beta": [
            {"sequence": 3, "build": 19}, {"sequence": 4, "build": 22}]}}))
        with self.assertRaisesRegex(release.ReleaseError, "lower"):
            release.sign(config, "beta", TAG, REPO, packages, notes, 21)
        ledger.write_text(json.dumps({"schema": 1, "channels": {"beta": [
            {"sequence": 3, "build": 19}, {"sequence": 4, "build": 20}]}}))

        def signer(command, capture):
            self.assertFalse(capture, "the passphrase prompt needs the terminal")
            output = Path(command[command.index("--output") + 1])
            output.write_text("{}")
        with patch.object(release, "run", side_effect=signer) as run:
            output = release.sign(config, "beta", TAG, REPO, packages, notes, 21)
        command = run.call_args.args[0]
        self.assertEqual(output.name, "clients-beta-5.json")
        self.assertEqual(command[command.index("--sequence") + 1], "5")
        self.assertEqual(command[command.index("--valid-days") + 1], "60")
        self.assertEqual(command[command.index("--asset-url") + 1],
                         f"https://github.com/{REPO}/releases/download/{TAG}/arveil-0.1.0-21-android-arm64.apk")
        self.assertEqual(command[command.index("--notes-url") + 1], f"https://github.com/{REPO}/releases/tag/{TAG}")

    def test_the_revision_must_be_on_main(self):
        answers = {("git", "rev-parse", "HEAD"): "h" * 40 + "\n",
                   ("git", "rev-parse", "--verify"): REVISION + "\n"}

        def git(command, **_):
            if command[:3] == ["git", "merge-base", "--is-ancestor"]:
                if command[3] != REVISION:
                    raise release.ReleaseError("git merge-base --is-ancestor failed.")
                return ""
            return answers.get(tuple(command[:3]), "")
        with patch.object(release, "run", side_effect=git) as run:
            self.assertEqual(release.release_revision(REVISION), (REVISION, "h" * 40))
        self.assertIn(["git", "rev-parse", "--verify", f"{REVISION}^{{commit}}"], [c.args[0] for c in run.call_args_list])
        answers[("git", "rev-parse", "--verify")] = "b" * 40 + "\n"
        with patch.object(release, "run", side_effect=git), \
                self.assertRaisesRegex(release.ReleaseError, "origin/main"):
            release.release_revision("b" * 40)

    def test_release_assets_must_match_byte_for_byte(self):
        files = release.stage(TAG, self.packages())
        remote = {"assets": [{"name": f.name, "digest": "sha256:" + release.sha256(f)} for f in files]}
        self.assertTrue(release.assets_match(remote, files))
        self.assertFalse(release.assets_match({"assets": remote["assets"][:-1]}, files))
        remote["assets"][0]["digest"] = "sha256:" + "0" * 64
        self.assertFalse(release.assets_match(remote, files))

    def test_the_cask_gets_the_new_version_and_digest(self):
        cask = 'cask "arveil" do\n  version "0.1.0-beta.2,20"\n  sha256 "' + "7" * 64 + '"\n\n  url "x"\nend\n'
        updated = release.cask_text(cask, "0.1.0-beta.3", 21, "9" * 64)
        self.assertIn('  version "0.1.0-beta.3,21"\n', updated)
        self.assertIn('  sha256 "' + "9" * 64 + '"\n', updated)
        self.assertEqual(updated.count("\n"), cask.count("\n"))
        with self.assertRaises(release.ReleaseError):
            release.cask_text('cask "arveil" do\nend\n', "0.1.0-beta.3", 21, "9" * 64)

    def test_expired_offer_renews_once_and_failed_deploy_reuses_receipt(self):
        packages = self.packages()
        web = {"repo": self.root / "site", "site": "https://project.example"}
        public = web["repo"] / "arveil/updates/clients-beta.json"
        public.parent.mkdir(parents=True)
        assets = []
        offers = {}
        for platform, (artifact, _) in packages.items():
            for name, path in ((artifact.name, artifact), (f"BUILD-{platform}.json", artifact.parent / "BUILD.json")):
                assets.append({"name": name, "digest": "sha256:" + release.sha256(path)})
            offers[f"{platform}-arm64"] = {"build": 21, "sha256": release.sha256(artifact), "notes": "beta",
                "size": artifact.stat().st_size, "url": f"https://github.com/{REPO}/releases/download/{TAG}/{artifact.name}"}
        def wire(sequence, days):
            payload = {"schema": 1, "channel": "beta", "sequence": sequence, "platforms": offers,
                       "expires": (datetime.now(timezone.utc) + timedelta(days=days)).isoformat()}
            return json.dumps({"schema": 1, "payload": base64.b64encode(json.dumps(payload).encode()).decode()})
        public.write_text(wire(9, -1))
        (release.RELEASES / f"{TAG}-app-notes.txt").write_text("beta")
        ledger = self.root / "sequences.json"
        entries = []
        def record(path, sequence):
            entries.append({"sequence": sequence, "build": 21, "manifest_sha256": release.sha256(path)})
            ledger.write_text(json.dumps({"schema": 1, "channels": {"beta": entries}}))
        record(public, 9)
        def sign(*args):
            sequence, path = args[-2:]
            path.parent.mkdir()
            path.write_text(wire(sequence, 60))
            record(path, sequence)
        item = {"assets": assets, "tag_name": TAG, "target_commitish": REVISION}
        with patch.object(release, "update_config", return_value=(DISTRIBUTION, "beta")), \
             patch.object(release, "repository", return_value=REPO), patch.object(release, "release", return_value=item), \
             patch.object(release, "fetch_live_manifest") as fetch, \
             patch.object(release, "sign_packages", side_effect=sign) as signer, \
             patch.object(release, "publish_web") as publish:
            config = {"update_key": self.root / "key"}
            fetch.side_effect = release.ReleaseError("HTTP 403")
            with self.assertRaisesRegex(release.ReleaseError, "403"):
                release.renew_current(config, web, TAG, self.root)
            fetch.side_effect = None
            fetch.return_value = b"another announcement"
            with self.assertRaisesRegex(release.ReleaseError, "differs"):
                release.renew_current(config, web, TAG, self.root)
            signer.assert_not_called()
            publish.assert_not_called()
            fetch.side_effect = release.AnnouncementMissing("HTTP 404")
            release.renew_current(config, web, TAG, self.root)
            release.renew_current(config, web, TAG, self.root)
            self.assertEqual(signer.call_count, 1)
            self.assertEqual(publish.call_args_list[0], publish.call_args_list[1])
            self.assertTrue(publish.call_args.kwargs["archive"])
            pending = publish.call_args.args[1]
            expired = public.read_bytes()
            public.write_bytes(pending.read_bytes())
            with patch.object(release, "check_live", side_effect=release.AnnouncementMissing("HTTP 404")):
                def check_repair(web, receipt, *args, **kwargs):
                    self.assertEqual(receipt.read_bytes(), public.read_bytes())
                    self.assertTrue(kwargs["archive"])
                with patch.object(release, "publish_web", side_effect=check_repair) as repair:
                    release.renew_current(config, web, TAG, self.root)
                    repair.assert_called_once()
            self.assertEqual(signer.call_count, 1)
            public.write_bytes(expired)
            expected = pending.read_bytes()
            entries[-1]["signed_manifest"] = expected.decode("ascii")
            ledger.write_text(json.dumps({"schema": 1, "channels": {"beta": entries}}))
            pending.unlink()
            release.renew_current(config, web, TAG, self.root)
            self.assertEqual(pending.read_bytes(), expected)
            pending.write_bytes(expected[:20])
            release.renew_current(config, web, TAG, self.root)
            self.assertEqual(pending.read_bytes(), expected)
            self.assertEqual(signer.call_count, 1)
            # Existing ledgers created before full receipts were recorded remain readable.
            del entries[-1]["signed_manifest"]
            ledger.write_text(json.dumps({"schema": 1, "channels": {"beta": entries}}))
            pending.unlink()
            with self.assertRaisesRegex(release.ReleaseError, "latest signed renewal"):
                release.renew_current(config, web, TAG, self.root)
            self.assertEqual(signer.call_count, 1)
            public.write_text(public.read_text() + " ")
            with self.assertRaisesRegex(release.ReleaseError, "ledger"):
                release.renew_current(config, web, TAG, self.root)

    def published_offer(self, days):
        """A published build 21 whose signed offer has [days] left, as renew finds it."""
        packages = self.packages()
        assets, offers = [], {}
        for platform, (artifact, _) in packages.items():
            for name, path in ((artifact.name, artifact), (f"BUILD-{platform}.json", artifact.parent / "BUILD.json")):
                assets.append({"name": name, "digest": "sha256:" + release.sha256(path)})
            offers[f"{platform}-arm64"] = {"build": 21, "sha256": release.sha256(artifact), "notes": "beta",
                "size": artifact.stat().st_size, "url": f"https://github.com/{REPO}/releases/download/{TAG}/{artifact.name}"}
        web = {"repo": self.root / "site", "site": "https://project.example"}
        public = web["repo"] / "arveil/updates/clients-beta.json"
        public.parent.mkdir(parents=True)

        def wire(sequence, days):
            payload = {"schema": 1, "channel": "beta", "sequence": sequence, "platforms": offers,
                       "expires": (datetime.now(timezone.utc) + timedelta(days=days)).isoformat()}
            return json.dumps({"schema": 1, "payload": base64.b64encode(json.dumps(payload).encode()).decode()})
        public.write_text(wire(9, days))
        entries = [{"sequence": 9, "build": 21, "manifest_sha256": release.sha256(public)}]
        ledger = self.root / "sequences.json"
        ledger.write_text(json.dumps({"schema": 1, "channels": {"beta": entries}}))
        item = {"assets": assets, "tag_name": TAG, "target_commitish": REVISION}

        def sign(config, tag, repo, signed, notes, sequence, output):
            # What client_updates.py needs beside each package.
            for platform, suffix in release.PLATFORMS:
                release.check_package(signed[platform][0].parent, platform, suffix, REVISION, 21, DISTRIBUTION)
            self.assertEqual(notes.read_text(), "beta")
            output.parent.mkdir(exist_ok=True)
            output.write_text(wire(sequence, 60))
            entries.append({"sequence": sequence, "build": 21, "manifest_sha256": release.sha256(output)})
            ledger.write_text(json.dumps({"schema": 1, "channels": {"beta": entries}}))
        mocks = contextlib.ExitStack()
        for name, options in {"update_config": {"return_value": (DISTRIBUTION, "beta")},
                              "repository": {"return_value": REPO}, "release": {"return_value": item},
                              "fetch_live_manifest": {"return_value": public.read_bytes()}, "check_live": {}}.items():
            mocks.enter_context(patch.object(release, name, **options))
        signer = mocks.enter_context(patch.object(release, "sign_packages", side_effect=sign))
        publish = mocks.enter_context(patch.object(release, "publish_web"))
        self.addCleanup(mocks.close)
        return {"update_key": self.root / "key"}, web, packages, signer, publish

    def test_renewal_opens_with_a_month_left(self):
        config, web, _, signer, publish = self.published_offer(40)
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            release.renew_current(config, web, TAG, self.root)
        self.assertIn("announcement is current", output.getvalue())
        signer.assert_not_called()
        publish.assert_not_called()

    def test_renewal_needs_neither_dist_nor_the_notes_file(self):
        config, web, packages, signer, publish = self.published_offer(20)
        released = {}
        for platform, (artifact, _) in packages.items():
            released[artifact.name] = artifact.read_bytes()
            released[f"BUILD-{platform}.json"] = (artifact.parent / "BUILD.json").read_bytes()
        shutil.rmtree(self.root / "dist")

        def download(command, **_):
            self.assertEqual(command[:4], ["gh", "release", "download", TAG])
            for index, word in enumerate(command):
                if word == "--pattern":
                    name = command[index + 1]
                    (Path(command[command.index("--dir") + 1]) / name).write_bytes(released[name])
            return ""
        apk = packages["android"][0].name
        with patch.object(release, "run", side_effect=download), contextlib.redirect_stdout(io.StringIO()):
            for name, data in ((apk, b"android packagE"), (apk, b"android package plus"), ("BUILD-macos.json", b"{}")):
                with self.subTest(name=name, data=data), patch.dict(released, {name: data}), \
                        self.assertRaisesRegex(release.ReleaseError, "nothing was signed"):
                    release.renew_current(config, web, TAG, self.root)
            signer.assert_not_called()
            release.renew_current(config, web, TAG, self.root)
        signer.assert_called_once()
        self.assertEqual(publish.call_args.args[1].name, "clients-beta-10.json")

    def test_a_damaged_local_package_is_not_replaced_by_a_download(self):
        config, web, packages, signer, _ = self.published_offer(-1)
        packages["android"][0].write_bytes(b"tampered")
        with patch.object(release, "run") as run, self.assertRaisesRegex(release.ReleaseError, "checksums"):
            release.renew_current(config, web, TAG, self.root)
        run.assert_not_called()
        signer.assert_not_called()

    def clone_that_rejects_once(self, name, files):
        """A working clone whose origin refuses the first push, as a network failure would."""
        origin, work = self.root / f"{name}.git", self.root / name
        def git(*args, cwd=None):
            subprocess.run(["git", *args], cwd=cwd, check=True, capture_output=True)
        git("init", "--bare", "--initial-branch=main", str(origin))
        git("clone", str(origin), str(work))
        git("config", "user.name", "Test", cwd=work)
        git("config", "user.email", "test@example.invalid", cwd=work)
        for path, text in files.items():
            (work / path).parent.mkdir(parents=True, exist_ok=True)
            (work / path).write_text(text)
        git("add", ".", cwd=work)
        git("commit", "-m", "start", cwd=work)
        git("push", "-u", "origin", "HEAD:main", cwd=work)
        hook = origin / "hooks/pre-receive"
        hook.parent.mkdir(exist_ok=True)
        hook.write_text('#!/bin/sh\n[ -e refused ] && exit 0\ntouch refused\nexit 1\n')
        hook.chmod(0o755)
        return origin, work

    def published(self, origin, path):
        return subprocess.run(["git", "show", f"main:{path}"], cwd=origin, check=True, capture_output=True).stdout

    def test_a_failed_push_is_sent_by_the_next_run(self):
        packages = self.packages()
        environment = {"GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_SYSTEM": os.devnull}
        with patch.dict(os.environ, environment):
            origin, site = self.clone_that_rejects_once("site", {"arveil/updates/clients-beta-4.json": "x"})
            payload = {"schema": 1, "channel": "beta", "sequence": 5, "platforms": {},
                       "expires": (datetime.now(timezone.utc) + timedelta(days=30)).isoformat()}
            announced = self.root / "clients-beta-5.json"
            announced.write_text(json.dumps({"payload": base64.b64encode(json.dumps(payload).encode()).decode()}))
            args = ({"repo": site, "site": "https://project.example"}, announced, "beta", "0.1.0 beta 3", REPO, TAG, packages)
            output = io.StringIO()
            with contextlib.redirect_stdout(output):
                with self.assertRaisesRegex(release.ReleaseError, "git push"):
                    release.publish_web(*args)
                self.assertNotIn("pushed", output.getvalue())
                release.publish_web(*args)
            self.assertIn("committed and pushed", output.getvalue())
            self.assertEqual(self.published(origin, "arveil/updates/clients-beta.json"), announced.read_bytes())

            cask = 'cask "arveil" do\n  version "0.1.0-beta.2,20"\n  sha256 "' + "7" * 64 + '"\nend\n'
            origin, tap = self.clone_that_rejects_once("tap", {"Casks/arveil.rb": cask})
            args = ({"repo": tap, "cask": "Casks/arveil.rb"}, TAG, "0.1.0", 21, packages["macos"][0])
            output = io.StringIO()
            with contextlib.redirect_stdout(output):
                with self.assertRaisesRegex(release.ReleaseError, "git push"):
                    release.bump_cask(*args)
                release.bump_cask(*args)
            self.assertIn("0.1.0-beta.3,21", output.getvalue())
            self.assertIn(b"0.1.0-beta.3,21", self.published(origin, "Casks/arveil.rb"))

            # Someone else pushed meanwhile: say so instead of a bare git failure.
            other = self.root / "other"
            subprocess.run(["git", "clone", "-q", str(origin), str(other)], check=True, capture_output=True)
            for repo in (other, tap):
                (repo / repo.name).write_text("x")
                subprocess.run(["git", "add", "."], cwd=repo, check=True)
                subprocess.run(["git", "-c", "user.name=T", "-c", "user.email=t@example.invalid",
                                "commit", "-q", "-m", repo.name], cwd=repo, check=True)
            subprocess.run(["git", "push", "-q"], cwd=other, check=True, capture_output=True)
            with self.assertRaisesRegex(release.ReleaseError, "diverged"):
                release.git_ready(tap)

    def test_missing_packages_and_a_damaged_ledger_name_the_cause(self):
        release.stage(TAG, self.packages())
        staged = release.RELEASES / TAG
        self.assertEqual(release.staged_packages(TAG)["android"][1]["build"], 21)
        (staged / "BUILD-macos.json").unlink()
        with self.assertRaisesRegex(release.ReleaseError, "BUILD-macos.json"):
            release.staged_packages(TAG)
        next(staged.glob("*.apk")).unlink()
        with self.assertRaisesRegex(release.ReleaseError, rf"{TAG} has no a \.apk"):
            release.staged_packages(TAG)
        config = {"update_key": self.root / "update.pem"}
        self.assertEqual(release.ledger(config, "beta"), [])
        (self.root / "sequences.json").write_text('{"schema": 1, "channels": {"beta": [{"sequence": "private"}]}}')
        with self.assertRaisesRegex(release.ReleaseError, "restore it from a backup") as raised:
            release.ledger(config, "beta")
        self.assertNotIn("private", str(raised.exception))

    def test_the_live_site_must_serve_this_announcement_and_links(self):
        packages = self.packages()
        announced = self.root / "clients-beta-5.json"
        announced.write_text(feed({}))
        base = f"https://github.com/{REPO}/releases"
        routes = {"/updates/clients-beta.json": (200, announced.read_bytes()),
                  "/download/android": (302, f"{base}/download/{TAG}/arveil-0.1.0-21-android-arm64.apk"),
                  "/download/macos": (302, f"{base}/download/{TAG}/arveil-0.1.0-21-macos-arm64.zip"),
                  "/download/notes": (302, f"{base}/tag/{TAG}")}

        class Site(http.server.BaseHTTPRequestHandler):
            def reply(self):
                # Only accept the request profile used by the Flutter updater.
                if self.command == "GET" and (self.headers.get("User-Agent") is not None
                                               or self.headers.get("Accept-Encoding") != "identity"):
                    self.send_response(403)
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                status, value = routes.get(self.path, (404, b""))
                self.send_response(status)
                if status == 302:
                    self.send_header("Location", value)
                    value = b""
                self.send_header("Content-Length", str(len(value)))
                self.end_headers()
                if self.command == "GET":
                    self.wfile.write(value)
            do_GET = do_HEAD = reply

            def log_message(self, *args):
                pass

        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Site)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.shutdown)
        site = f"http://127.0.0.1:{server.server_address[1]}"
        with contextlib.redirect_stdout(io.StringIO()):
            release.check_live(site, "beta", announced, REPO, TAG, packages)
        routes["/download/macos"] = (302, f"{base}/download/clients-v0.1.0-beta.2/old.zip")
        with self.assertRaisesRegex(release.ReleaseError, "macos"):
            release.check_live(site, "beta", announced, REPO, TAG, packages)
        routes["/updates/clients-beta.json"] = (200, b"older")
        with self.assertRaisesRegex(release.ReleaseError, "announcement"):
            release.check_live(site, "beta", announced, REPO, TAG, packages)
        routes.pop("/updates/clients-beta.json")
        with self.assertRaisesRegex(release.AnnouncementMissing, "404"):
            release.check_live(site, "beta", announced, REPO, TAG, packages)


if __name__ == "__main__":
    unittest.main()
