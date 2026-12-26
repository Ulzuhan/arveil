#!/usr/bin/env python3
"""Prepare and publish a client release, and keep its announcement alive.

  prepare  builds (or reuses) both packages for the checked-out revision,
           stages them and creates a draft prerelease on GitHub. Nothing is
           public or signed yet.
  publish  checks the draft against the staged files, signs the update
           announcement, attaches it and publishes the release. Then it
           bumps the Homebrew cask and proposes the announcement and the
           download links to the website in a pull request.

renew signs the current offer again before it expires and proposes it the same
way. The website deploys its own releases: once it has one with the
announcement, run the command again to check the live site. doctor checks the
signing files and their backup.

These commands can be run again after a failure: finished steps are checked,
not repeated. Keys never leave this machine. package_clients.py signs the APK
locally, and client_updates.py asks for the update key's passphrase on this
terminal. Operator paths and hosts come from the ignored .local/release.json,
never from the repository. See docs/CLIENT_RELEASES.md.
"""
import argparse
import base64
from datetime import datetime, timedelta, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request

import client_updates
import package_clients

ROOT = Path(__file__).resolve().parent.parent
CONFIG = ROOT / ".local/release.json"
RELEASES = ROOT / ".local/releases"
BACKUP_CHECK = ROOT / ".local/backup-check.json"
TAG = re.compile(r"clients-v(\d+\.\d+\.\d+)(?:-([a-z]+)\.(\d+))?")
PLATFORMS = (("android", ".apk"), ("macos", ".zip"))
# What a release needs green. Any other workflow, such as the daily check of the
# live announcement, may fail without the code being at fault.
REQUIRED_WORKFLOWS = ("ci.yml", "hygiene.yml")
# An announcement lasts long enough to survive a month without the maintainer.
# The client refuses it afterwards, which bounds how long a website can hide a
# newer one; see ADR-010.
VALID_DAYS = 60
RENEW_BEFORE = timedelta(days=30)
# What a new release's announcement must still have left when it becomes public.
MIN_VALIDITY = timedelta(days=30)
# The website's CI refuses a new announcement with less than this left.
SITE_VALIDITY = timedelta(days=7)
# Files of the website that name the packages, beside its generated pages.
SITE_LINKS = ("nginx/arveil/descargas.conf", "tests/rules.tsv")
# The website's front end refuses Python's default User-Agent with a 403.
AGENT = {"User-Agent": "arveil-release-check"}


class ReleaseError(Exception):
    pass


class SiteOutdated(ReleaseError):
    """The live site works, but it does not have this release."""


class AnnouncementMissing(SiteOutdated):
    """The client's public URL returned HTTP 404."""


def run(command, *, cwd=None, capture=True, env=None):
    """Run a command; its output, or a ReleaseError naming the step."""
    try:
        result = subprocess.run(command, cwd=cwd or ROOT, env=env, check=True, text=True,
                                stdout=subprocess.PIPE if capture else None,
                                stderr=subprocess.PIPE if capture else None)
    except FileNotFoundError:
        raise ReleaseError(f"{command[0]} is not installed.") from None
    except subprocess.CalledProcessError as error:
        detail = (error.stderr or "").strip().splitlines()[-1:] if capture else []
        raise ReleaseError(f"{' '.join(command[:3])} failed" + (f": {detail[0]}" if detail else ".")) from None
    return result.stdout if capture else ""


def shown(path):
    """A path for messages: relative to the checkout, never the home directory."""
    try:
        return path.relative_to(ROOT)
    except ValueError:
        return path.name


def sha256(path):
    digest = hashlib.sha256()
    with open(path, "rb") as file:
        for chunk in iter(lambda: file.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


# --- Inputs -----------------------------------------------------------------

def parse_tag(tag):
    """clients-v0.1.0-beta.3 → ("0.1.0", "0.1.0 beta 3")."""
    match = TAG.fullmatch(tag)
    if not match:
        raise ReleaseError("Use a client tag such as clients-v0.1.0-beta.3.")
    version, stage, number = match.groups()
    return version, f"{version} {stage} {number}" if stage else version


def local_path(value):
    path = Path(value).expanduser()
    return path if path.is_absolute() else ROOT / path


def load_config(path=CONFIG):
    """The operator's settings. Only the three local files are required."""
    try:
        config = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise ReleaseError(f"Cannot read .local/release.json ({error.__class__.__name__}); "
                           "see docs/CLIENT_RELEASES.md.") from None
    for key in ("signing_config", "update_config", "update_key"):
        if not isinstance(config.get(key), str):
            raise ReleaseError(f".local/release.json needs {key}.")
        config[key] = local_path(config[key])
    web, tap = config.get("web"), config.get("tap")
    if web is not None:
        for key in ("repo", "site"):
            if not isinstance(web.get(key), str):
                raise ReleaseError(f".local/release.json web needs {key}.")
        if not re.fullmatch(r"[A-Za-z0-9-]+/[A-Za-z0-9._-]+", web["repo"]):
            raise ReleaseError(".local/release.json web repo must be the website's repository on GitHub, as owner/name.")
        if not re.fullmatch(r"https://[a-z0-9.-]+", web["site"]):
            raise ReleaseError("web site must be an https:// origin without a path.")
    if tap is not None:
        if not isinstance(tap.get("repo"), str) or not isinstance(tap.get("cask"), str):
            raise ReleaseError(".local/release.json tap needs repo and cask.")
        tap["repo"] = local_path(tap["repo"])
    return config


def update_config(config):
    distribution = json.loads(config["update_config"].read_text(encoding="utf-8"))
    channel = distribution.get("ARVEIL_UPDATE_CHANNEL")
    if not isinstance(channel, str) or not re.fullmatch(r"[a-z][a-z0-9-]{0,31}", channel):
        raise ReleaseError("The update configuration has no valid channel.")
    return distribution, channel


def ledger(config, channel):
    """The announcements signed so far on [channel], oldest first."""
    try:
        return client_updates.read_ledger(config["update_key"].parent / client_updates.LEDGER)["channels"].get(channel, [])
    except ValueError as error:  # Its message says to restore the ledger; it quotes nothing from the file.
        raise ReleaseError(str(error)) from None


def pubspec_version():
    text = (ROOT / "clients/flutter/pubspec.yaml").read_text(encoding="utf-8")
    match = re.search(r"^version:\s*(\d+\.\d+\.\d+)\+\d+\s*$", text, re.M)
    if not match:
        raise ReleaseError("clients/flutter/pubspec.yaml has no version.")
    return match[1]


def repository():
    return run(["gh", "repo", "view", "--json", "nameWithOwner", "--jq", ".nameWithOwner"]).strip()


# --- Checks -----------------------------------------------------------------

def release_revision(requested=None):
    """The commit to release: the checkout's by default, or an earlier tested one.

    It must already be on origin/main. Packages are only built from a clean
    checkout of that very commit; a release of an earlier commit reuses the
    packages already built for it."""
    run(["git", "fetch", "--quiet", "origin", "main"])
    head = run(["git", "rev-parse", "HEAD"]).strip()
    revision = run(["git", "rev-parse", "--verify", f"{requested or head}^{{commit}}"]).strip()
    try:
        run(["git", "merge-base", "--is-ancestor", revision, "origin/main"])
    except ReleaseError:
        raise ReleaseError("Release only commits that are on origin/main.") from None
    return revision, head


def checks_passed(repo, revision):
    """CI and hygiene ran on main for [revision] and succeeded."""
    for workflow in REQUIRED_WORKFLOWS:
        runs = json.loads(run(["gh", "api", f"repos/{repo}/actions/workflows/{workflow}/runs"
                                            f"?head_sha={revision}&branch=main&event=push&per_page=1"]))
        latest = next(iter(runs.get("workflow_runs", [])), None)
        if latest is None:
            raise ReleaseError(f"{workflow} has not run on this commit.")
        if latest.get("status") != "completed":
            raise ReleaseError(f"{workflow} has not finished on this commit.")
        if latest.get("conclusion") != "success":
            raise ReleaseError(f"{workflow} is not green on this commit.")


def package_dir(version, build, platform):
    return ROOT / "dist/clients" / f"{version}+{build}" / platform


def check_package(directory, platform, suffix, revision, build, distribution):
    """The package in [directory] and its BUILD.json, if it is exactly this release."""
    info = json.loads((directory / "BUILD.json").read_text(encoding="utf-8"))
    expected = {"platform": platform, "revision": revision, "build": build,
                "dirty_source": False, "update_config": distribution}
    wrong = [key for key, value in expected.items() if info.get(key) != value]
    if wrong:
        raise ReleaseError(f"{shown(directory)} was not built for this release ({', '.join(wrong)}). "
                           "Move it aside to rebuild.")
    sums = {}
    for line in (directory / "SHA256SUMS.txt").read_text(encoding="utf-8").splitlines():
        digest, name = line.split("  ", 1)
        sums[name] = digest
    artifacts = list(directory.glob(f"*{suffix}"))
    if len(artifacts) != 1:
        raise ReleaseError(f"Expected one {suffix} in {shown(directory)}.")
    for file in (artifacts[0], directory / "BUILD.json"):
        if sums.get(file.name) != sha256(file):
            raise ReleaseError(f"{file.name} no longer matches its checksums.")
    return artifacts[0], info


def package_folder(artifact, build, work):
    """A folder in [work] laid out as package_clients.py leaves it, which is
    what client_updates.py signs, from a package and its BUILD-<platform>.json."""
    folder = Path(tempfile.mkdtemp(prefix="package-", dir=work))
    for source, name in ((artifact, artifact.name), (build, "BUILD.json")):
        shutil.copyfile(source, folder / name)
    (folder / "SHA256SUMS.txt").write_text(
        "".join(f"{sha256(folder / name)}  {name}\n" for name in (artifact.name, "BUILD.json")), encoding="utf-8")
    return folder


def published_package(repo, tag, platform, suffix, offer, digests, work):
    """The release's own files, for a machine that no longer has dist/.

    BUILD.json does not hold the package's digest, so the package is checked
    against the signed offer, which the caller already found in the ledger."""
    name = offer["url"].rsplit("/", 1)[-1]
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9.+-]*", name) or not name.endswith(suffix):
        raise ReleaseError(f"The signed announcement has no valid {platform} package name.")
    build = f"BUILD-{platform}.json"
    downloads = Path(tempfile.mkdtemp(prefix="download-", dir=work))
    print(f"No local {platform} package; downloading the published one…", flush=True)
    run(["gh", "release", "download", tag, "--repo", repo, "--pattern", name, "--pattern", build,
         "--dir", str(downloads)])
    artifact, build = downloads / name, downloads / build
    if (not artifact.is_file() or artifact.stat().st_size != offer["size"] or sha256(artifact) != offer["sha256"]
            or not build.is_file() or digests.get(build.name) != "sha256:" + sha256(build)):
        raise ReleaseError(f"The downloaded {platform} files differ from the signed announcement or the release; "
                           "nothing was signed.")
    return package_folder(artifact, build, work)


def stage(tag, packages):
    """Copy both packages and their metadata into .local/releases/<tag>/."""
    target = RELEASES / tag
    files = {}
    for platform, (artifact, _) in packages.items():
        files[artifact.name] = artifact
        files[f"BUILD-{platform}.json"] = artifact.parent / "BUILD.json"
    if target.exists():
        for name, source in files.items():
            if not (target / name).is_file() or sha256(target / name) != sha256(source):
                raise ReleaseError(f".local/releases/{tag} does not match the packages; move it aside.")
    else:
        target.mkdir(parents=True, mode=0o700)
        for name, source in files.items():
            shutil.copyfile(source, target / name)
    sums = "".join(f"{sha256(target / name)}  {name}\n" for name in files)
    manifest = target / "SHA256SUMS-clients.txt"
    if manifest.exists() and manifest.read_text(encoding="utf-8") != sums:
        raise ReleaseError(f".local/releases/{tag}/SHA256SUMS-clients.txt does not match; move it aside.")
    manifest.write_text(sums, encoding="utf-8")
    return [target / name for name in files] + [manifest]


def notes_templates(label, version, revision, build, android):
    """Release notes for GitHub and for the app, prefilled with the facts."""
    short = revision[:7]
    github = f"""# Arveil {label}

TODO: one sentence on what this beta is and who it is for. The project has not had an independent security review.

## Packages

- Client version `{version}+{build}`, clean source `{revision}`.
- **Android** ARM64, Android 7.0 (API 24) or newer, signed with the maintained release certificate, SHA-256 `{android.get("certificate_sha256", "TODO")}`. **Settings → Updates** offers this version to earlier betas; you can also install the APK over the existing app. Never uninstall or clear the app's storage to update.
- **macOS** ARM64, macOS 12 or newer, ad-hoc signed, with no Developer ID or Apple notarization. With updates turned on, the app announces new versions and opens their download; replace the app in Applications, or run `brew upgrade --cask arveil`.
- Check `SHA256SUMS-clients.txt`, `BUILD-android.json` and `BUILD-macos.json`. The `clients-*.json` file is the signed update announcement for this build.

## Changes

- TODO

## Acceptance

- Both packages passed the signature, architecture, checksum and content-privacy audits and report clean source `{short}` and build {build}; the APK's versionCode is {build}.
- Every CI check passes on `{short}`.
- TODO: what was tried on which devices.

## Not yet verified

TODO
"""
    app = f"""Arveil {label} — TODO (español).

Arveil {label} — TODO (English).
"""
    return github, app


def notes(tag, label, version, revision, build, android):
    github, app = RELEASES / f"{tag}-notes.md", RELEASES / f"{tag}-app-notes.txt"
    written = []
    if not (github.exists() and app.exists()):
        for path, text in zip((github, app), notes_templates(label, version, revision, build, android)):
            if not path.exists():
                path.write_text(text, encoding="utf-8")
                written.append(path)
    if written or any("TODO" in p.read_text(encoding="utf-8") for p in (github, app)):
        raise ReleaseError("Write the release notes, remove every TODO, then run prepare again:\n  "
                           + "\n  ".join(str(shown(p)) for p in (github, app)), )
    return github, app


def announced(config, channel, build):
    """The channel's ledger, if [build] may still be announced on it."""
    entries = ledger(config, channel)
    if not entries:
        raise ReleaseError(f"No {channel} announcement is recorded in the ledger; sign the first one "
                           "with scripts/client_updates.py and --sequence.")
    # A lower build would be refused by every app that has the higher one.
    if any(e.get("build", 0) > build for e in entries):
        raise ReleaseError(f"Build {build} is lower than a build already announced on {channel}.")
    return entries


def signed_receipt(entry, channel, directory):
    """The announcement recorded as [entry]. Its file is written again in
    [directory] if the signer stopped between the ledger and the output."""
    receipt = directory / f"clients-{channel}-{entry['sequence']}.json"
    if not receipt.is_file() or sha256(receipt) != entry["manifest_sha256"]:
        signed = entry.get("signed_manifest")
        if not isinstance(signed, str):
            raise ReleaseError("Recover the latest signed renewal from its receipt before signing another announcement.")
        wire = signed.encode("ascii")
        if hashlib.sha256(wire).hexdigest() != entry["manifest_sha256"]:
            raise ReleaseError("The renewal receipt differs from the local signing ledger.")
        directory.mkdir(parents=True, exist_ok=True, mode=0o700)
        client_updates.replace_private(receipt, wire)
    return receipt


def recorded_offer(entries, channel, build, repo, tag, packages, *directories):
    """The latest announcement and its payload, if it is for this build. It is
    looked for in [directories], the last of which receives a recovered one."""
    entry = entries[-1]
    if entry.get("build") != build:
        return None, None
    name = f"clients-{channel}-{entry['sequence']}.json"
    directory = next((d for d in directories if (d / name).is_file()), directories[-1])
    receipt = signed_receipt(entry, channel, directory)
    payload = feed_payload(receipt, channel)
    for platform, _ in PLATFORMS:
        artifact, offer = packages[platform][0], payload["platforms"].get(f"{platform}-arm64", {})
        if offer.get("sha256") != sha256(artifact) or offer.get("url") != asset_url(repo, tag, artifact):
            raise ReleaseError(f"{shown(receipt)} announces other packages for build {build}.")
    return receipt, payload


def sign_next(config, channel, tag, repo, packages, entries, directory):
    """Sign the next sequence for the staged packages; asks for the passphrase."""
    notes_file = RELEASES / f"{tag}-app-notes.txt"
    if not notes_file.is_file() or "TODO" in notes_file.read_text(encoding="utf-8"):
        raise ReleaseError(f"{shown(notes_file)} is missing or unfinished; run prepare first.")
    sequence = entries[-1]["sequence"] + 1
    output = directory / f"clients-{channel}-{sequence}.json"
    directory.mkdir(parents=True, exist_ok=True, mode=0o700)
    with tempfile.TemporaryDirectory(prefix="arveil-sign-") as work:
        signable = {}
        for platform, (artifact, info) in packages.items():
            folder = package_folder(artifact, artifact.parent / f"BUILD-{platform}.json", work)
            signable[platform] = folder / artifact.name, info
        return sign_packages(config, tag, repo, signable, notes_file, sequence, output)


def asset_url(repo, tag, artifact):
    return f"https://github.com/{repo}/releases/download/{tag}/{artifact.name}"


def sign_packages(config, tag, repo, packages, app_notes, sequence, output):
    command = [sys.executable, str(ROOT / "scripts/client_updates.py"), "sign",
               "--key", str(config["update_key"]), "--config", str(config["update_config"]),
               "--package", str(packages["android"][0].parent), "--asset-url",
               asset_url(repo, tag, packages["android"][0]),
               "--macos-package", str(packages["macos"][0].parent), "--macos-asset-url",
               asset_url(repo, tag, packages["macos"][0]),
               "--notes", str(app_notes), "--notes-url", f"https://github.com/{repo}/releases/tag/{tag}",
               "--valid-days", str(VALID_DAYS), "--sequence", str(sequence), "--output", str(output)]
    # Interactive: the update key's passphrase is typed on this terminal.
    run(command, capture=False)
    if not output.is_file():
        raise ReleaseError("The announcement was not written; nothing was published.")
    return output


def release(repo, tag):
    """The GitHub release for [tag], draft or not, or None."""
    try:
        return json.loads(run(["gh", "api", f"repos/{repo}/releases/tags/{tag}"]))
    except ReleaseError:
        pass
    # Drafts have no tag yet, so the API does not find them by tag.
    for item in json.loads(run(["gh", "api", f"repos/{repo}/releases?per_page=50"])):
        if item.get("tag_name") == tag:
            return item
    return None


def assets_match(item, files):
    """Whether the release holds exactly [files], byte for byte."""
    remote = {a["name"]: a.get("digest") for a in item.get("assets", [])}
    local = {f.name: "sha256:" + sha256(f) for f in files}
    return remote == local


def announcements(item, channel):
    """The signed announcements attached to the release, name to digest."""
    return {a["name"]: a.get("digest") for a in item.get("assets", [])
            if re.fullmatch(rf"clients-{re.escape(channel)}-\d+\.json", a["name"])}


def holds_staged(item, files, channel):
    """Whether the release holds exactly [files] and at most one announcement."""
    signed = announcements(item, channel)
    others = {"assets": [a for a in item.get("assets", []) if a["name"] not in signed]}
    return len(signed) <= 1 and assets_match(others, files)


# --- Commands ---------------------------------------------------------------

def prepare(args):
    config = load_config()
    version, label = parse_tag(args.tag)
    if version != pubspec_version():
        raise ReleaseError(f"The tag says {version}; clients/flutter/pubspec.yaml says {pubspec_version()}.")
    distribution, channel = update_config(config)
    announced(config, channel, args.build)  # Now, not after days of testing.
    revision, head = release_revision(args.revision)
    repo = repository()
    checks_passed(repo, revision)
    existing = release(repo, args.tag)
    if existing and not existing.get("draft"):
        raise ReleaseError(f"{args.tag} is already published; run publish to finish the remaining steps.")

    packages = {}
    for platform, suffix in PLATFORMS:
        directory = package_dir(version, args.build, platform)
        if not directory.exists():
            if revision != head or run(["git", "status", "--porcelain"]).strip():
                raise ReleaseError(f"No {platform} package for {revision[:7]}; build it from a clean checkout "
                                   "of that commit, or release the checked-out one.")
            command = [sys.executable, str(ROOT / "scripts/package_clients.py"), "build", platform,
                       "--update-config", str(config["update_config"]), "--build-number", str(args.build)]
            if platform == "android":
                command += ["--signing-config", str(config["signing_config"])]
            print(f"Building {platform} {version}+{args.build}…", flush=True)
            run(command, capture=False)
        packages[platform] = check_package(directory, platform, suffix, revision, args.build, distribution)
    staged = stage(args.tag, packages)
    github_notes, _ = notes(args.tag, label, version, revision, args.build, packages["android"][1])

    if existing:
        if existing.get("target_commitish") != revision or not holds_staged(existing, staged, channel):
            raise ReleaseError(f"A draft for {args.tag} exists with other contents; delete it on GitHub "
                               "and run prepare again.")
        url = existing["html_url"]
    else:
        run(["gh", "release", "create", args.tag, "--draft", "--prerelease", "--target", revision,
             "--title", f"Arveil {label}", "--notes-file", str(github_notes), *map(str, staged)])
        url = release(repo, args.tag)["html_url"]
    print(f"Draft ready, nothing public yet: {url}\n"
          f"Review it, try the packages, then run: scripts/release_clients.py publish --tag {args.tag}\n"
          "publish signs the update announcement, so it asks for the update key's passphrase.")


def staged_packages(tag):
    """The packages and BUILD files that prepare left in .local/releases/<tag>/."""
    staged = RELEASES / tag
    packages = {}
    for platform, suffix in PLATFORMS:
        artifact = next(staged.glob(f"*{suffix}"), None)
        build = staged / f"BUILD-{platform}.json"
        missing = f"a {suffix} package" if artifact is None else None if build.is_file() else build.name
        if missing:
            raise ReleaseError(f"{shown(staged)} has no {missing}; run prepare first.")
        packages[platform] = artifact, json.loads(build.read_text(encoding="utf-8"))
    return packages


def places_ready(config, channel, sequence):
    """The website and the tap can take a release, and clients that already saw
    the website's announcement will accept [sequence]."""
    web, tap = config.get("web"), config.get("tap")
    if web:
        with tempfile.TemporaryDirectory(prefix="arveil-website-") as temporary:
            newer_than_site(site_feed(clone_site(web, Path(temporary)), channel), channel, sequence)
    if tap:
        git_ready(tap["repo"])


def newer_than_site(published, channel, sequence):
    if feed_payload(published, channel)["sequence"] >= sequence:
        raise ReleaseError(f"The website already has sequence {sequence} or a newer one; "
                           "restore the sequence ledger before publishing.")


def attach(item, tag, feed, channel):
    """Leave [feed] as the draft's only announcement."""
    signed = announcements(item, channel)
    if signed == {feed.name: "sha256:" + sha256(feed)}:
        return
    for name in signed:
        run(["gh", "release", "delete-asset", tag, name, "--yes"])
    run(["gh", "release", "upload", tag, str(feed)])


def publish(args):
    config = load_config()
    if config.get("web") or config.get("tap"):
        public_identity()
    version, label = parse_tag(args.tag)
    distribution, channel = update_config(config)
    repo = repository()
    staged = RELEASES / args.tag
    packages = staged_packages(args.tag)
    revision, build = packages["android"][1]["revision"], packages["android"][1]["build"]
    files = [staged / name for name in (*(p[0].name for p in packages.values()), "BUILD-android.json",
                                        "BUILD-macos.json", "SHA256SUMS-clients.txt")]
    entries = announced(config, channel, build)
    item = release(repo, args.tag)
    if item is None:
        raise ReleaseError(f"No release for {args.tag}; run prepare first.")
    if item.get("target_commitish") != revision or not item.get("prerelease") or not holds_staged(item, files, channel):
        raise ReleaseError(f"The {args.tag} release does not match the staged files; nothing was published.")
    feeds, renewals = RELEASES / f"{args.tag}-feed", RELEASES / f"{args.tag}-renewals"
    if item.get("draft"):
        feed, payload = recorded_offer(entries, channel, build, repo, args.tag, packages, feeds)
        if feed and remaining(payload) < MIN_VALIDITY:
            feed = None
        sequence = payload["sequence"] if feed else entries[-1]["sequence"] + 1
        places_ready(config, channel, sequence)
        if not args.yes:
            if not sys.stdin.isatty():
                raise ReleaseError("Confirm on a terminal, or pass --yes once the draft is reviewed.")
            if input(f"Publish {args.tag}? It cannot be changed afterwards. "
                     "Type the tag to confirm: ").strip() != args.tag:
                raise ReleaseError("Not confirmed; nothing was published.")
        if feed is None:
            feed = sign_next(config, channel, args.tag, repo, packages, entries, feeds)
        attach(item, args.tag, feed, channel)
        item = release(repo, args.tag)
        # The release cannot be changed once public, so everything it needs is
        # in place, and still valid, before this line.
        if not item or not item.get("draft") or not assets_match(item, files + [feed]):
            raise ReleaseError(f"The {args.tag} draft does not hold the staged files and the announcement; "
                               "nothing was published.")
        if remaining(feed_payload(feed, channel)) < MIN_VALIDITY:
            raise ReleaseError("The signed announcement does not last long enough; nothing was published.")
        run(["gh", "release", "edit", args.tag, "--draft=false"])
        item = release(repo, args.tag)
        published = item and assets_match(item, files + [feed])
    else:
        known = {"sha256:" + e["manifest_sha256"] for e in entries if "manifest_sha256" in e}
        signed = announcements(item, channel)
        published = signed and set(signed.values()) <= known
        feed = None
    tag_commit = run(["git", "ls-remote", "origin", f"refs/tags/{args.tag}"]).split("\t")[0]
    if not published or item.get("draft") or tag_commit != revision:
        raise ReleaseError(f"{args.tag} is not published as prepared; check it on GitHub.")
    if feed is None:
        feed, payload = recorded_offer(entries, channel, build, repo, args.tag, packages, feeds, renewals)
        if feed is None:
            raise ReleaseError("The ledger has no announcement for this build; restore it from a backup.")
        if remaining(payload) <= SITE_VALIDITY:
            # The immutable release keeps its own announcement; the website serves this one.
            places_ready(config, channel, entries[-1]["sequence"] + 1)
            feed = sign_next(config, channel, args.tag, repo, packages, entries, renewals)
    print(f"Published {item['html_url']}")

    # The cask only needs the public release. The website stops a repeated run
    # until it has released the announcement, so it goes last.
    tap = config.get("tap")
    if tap:
        bump_cask(tap, args.tag, version, build, packages["macos"][0])
    web = config.get("web")
    if web:
        publish_web(web, feed, channel, label, repo, args.tag, packages)
    print("Done.")
    reminders(feed_payload(feed, channel)["sequence"], f"{version}+{build}")


def reminders(sequence, version=None):
    """What is left once an announcement is on the website."""
    also = f" and version to {version} in clients/flutter/pubspec.yaml" if version else ""
    print("Once the website serves the announcement, open a pull request here that sets "
          f"MIN_SEQUENCE to {sequence} in .github/workflows/update-feed.yml{also}.")
    print("If this run signed an announcement, the sequence ledger changed: update its backup, "
          "restore it elsewhere and run doctor --restored <folder>.")


# --- Signing files and their backup ------------------------------------------


def signing_files(config):
    """What a new machine needs to keep publishing. All of it is outside Git."""
    try:
        android = package_clients.signing_environment(config["signing_config"])["ARVEIL_ANDROID_KEYSTORE"]
    except KeyError:
        raise ReleaseError("The Android signing JSON is incomplete.") from None
    except OSError:
        raise ReleaseError("The Android signing JSON or its keystore cannot be read.") from None
    except ValueError as error:  # Its messages name no path and no value.
        raise ReleaseError(str(error)) from None
    files = [config["signing_config"], Path(android), config["update_key"],
             config["update_key"].parent / client_updates.LEDGER, config["update_config"], CONFIG]
    for path in files:
        if not path.is_file():
            raise ReleaseError(f"{shown(path)} is missing.")
    if config["update_key"].stat().st_mode & 0o077:
        raise ReleaseError("The update key must be private (chmod 600).")
    return files + sorted(RELEASES.glob("*-app-notes.txt"))


def check_restored(folder, files, config):
    """Every signing file is in [folder], identical, and the update key works."""
    problems = []
    for path in files:
        copies = [p for p in folder.rglob(path.name) if p.is_file()]
        if not copies:
            problems.append(f"{path.name} is missing.")
        elif any(p.samefile(path) for p in copies):
            problems.append(f"{path.name} is the file in use, not a restored copy.")
        elif any(sha256(p) != sha256(path) for p in copies):
            problems.append(f"{path.name} differs from the one in use.")
    if problems:
        raise ReleaseError("The restored folder is not a complete copy:\n  " + "\n  ".join(problems))
    key = next(p for p in folder.rglob(config["update_key"].name) if p.is_file())
    try:
        passphrase = (client_updates.read_passphrase(argparse.Namespace(passphrase_fd=None))
                      if client_updates.encrypted(key) else None)
        public = client_updates.public_key("openssl", key, passphrase)
    except subprocess.CalledProcessError:
        raise ReleaseError("The restored update key does not open; check the passphrase and OpenSSL 3.") from None
    except ValueError as error:
        raise ReleaseError(str(error)) from None
    if public != update_config(config)[0].get("ARVEIL_UPDATE_PUBLIC_KEY"):
        raise ReleaseError("The restored update key is not the one the published apps trust.")


def doctor(args):
    """Check the signing files and that a backup of them was restored. It uses
    no network and changes no key."""
    config = load_config(CONFIG)
    files = signing_files(config)
    try:
        channels = client_updates.read_ledger(config["update_key"].parent / client_updates.LEDGER)["channels"]
    except ValueError as error:
        raise ReleaseError(str(error)) from None
    signed = {channel: entries[-1]["sequence"] for channel, entries in sorted(channels.items())}
    if args.restored:
        check_restored(args.restored, files, config)
        checked = {"schema": 1, "date": datetime.now(timezone.utc).date().isoformat(), "sequences": signed}
        client_updates.replace_private(BACKUP_CHECK, (json.dumps(checked, indent=2) + "\n").encode())
    again = "Restore a current backup outside this checkout and run doctor --restored <folder>."
    try:
        checked = json.loads(BACKUP_CHECK.read_text(encoding="utf-8"))
        date, known = checked["date"], dict(checked["sequences"])
    except (OSError, ValueError, KeyError, TypeError):
        raise ReleaseError(f"No restored backup of the signing files has been checked. {again}") from None
    for channel, last in known.items():
        if signed.get(channel, 0) < last:
            raise ReleaseError(f"The {channel} ledger ends before sequence {last}, which the backup of {date} has; "
                               "restore the ledger from it.")
    later = [f"{channel} {entry['sequence']}" for channel, entries in sorted(channels.items())
             for entry in entries if entry["sequence"] > known.get(channel, 0)]
    if later:
        raise ReleaseError(f"The backup checked on {date} lacks these signed sequences: {', '.join(later)}. {again}")
    print(f"The signing files are in place and their backup was restored and checked on {date}.")


# --- Website and Homebrew ---------------------------------------------------

def git_ready(repo):
    if run(["git", "status", "--porcelain"], cwd=repo).strip():
        raise ReleaseError(f"{repo.name} has local changes; commit or stash them first.")
    run(["git", "switch", "--quiet", "main"], cwd=repo)
    run(["git", "fetch", "--quiet"], cwd=repo)
    try:
        run(["git", "merge", "--quiet", "--ff-only", "@{upstream}"], cwd=repo)
    except ReleaseError:
        raise ReleaseError(f"{repo.name} and its origin have diverged; reconcile them by hand, "
                           "then run this again.") from None


def feed_payload(path, channel):
    envelope = json.loads(path.read_bytes())
    payload = json.loads(base64.b64decode(envelope["payload"], validate=True))
    if payload["channel"] != channel or not client_updates.integer(payload["sequence"], 1, client_updates.MAX_SEQUENCE):
        raise ReleaseError("Announcement has the wrong channel or sequence.")
    return payload


def remaining(payload):
    expires = datetime.fromisoformat(payload["expires"].replace("Z", "+00:00"))
    if expires.utcoffset() != timedelta(0):
        raise ReleaseError("Announcement expiry must be in UTC.")
    return expires - datetime.now(timezone.utc)


def renew(args):
    """Extend the current channel offer for exactly the packages already published."""
    config = load_config()
    web = config.get("web")
    if not web:
        raise ReleaseError("Renewal requires the website repository in the release configuration.")
    public_identity()
    with tempfile.TemporaryDirectory(prefix="arveil-renewal-") as temporary:
        checkout = clone_site(web, Path(temporary))
        renew_current(config, web, checkout, args.tag, Path(temporary), ask=not args.yes)


def renew_current(config, web, checkout, tag, work, *, ask=False):
    """[checkout] is the website's main branch and [work] a private temporary
    directory; their owner deletes them."""
    distribution, channel = update_config(config)
    version, label = parse_tag(tag)
    published = site_feed(checkout, channel)
    current = feed_payload(published, channel)
    entries = ledger(config, channel)
    known = {entry["sequence"]: entry for entry in entries}
    if known.get(current["sequence"], {}).get("manifest_sha256") != sha256(published):
        raise ReleaseError("The website announcement does not match the local signing ledger.")
    repo = repository()
    build = current["platforms"]["android-arm64"]["build"]
    if not current["platforms"]["android-arm64"]["url"].startswith(f"https://github.com/{repo}/releases/download/{tag}/"):
        raise ReleaseError(f"The website's repository offers build {build}, which is not {tag}. Renew the release "
                           f"it offers, or finish publishing {tag} first.")
    item = release(repo, tag)
    if not item or item.get("draft") or item.get("tag_name") != tag:
        raise ReleaseError("Renewal requires a published client release.")
    digests = {asset["name"]: asset.get("digest") for asset in item["assets"]}
    packages = {}
    for platform, suffix in PLATFORMS:
        offer = current["platforms"][f"{platform}-arm64"]
        directory = package_dir(version, build, platform)
        # Only a missing folder is replaced: a local package that fails its
        # checks stops here, because someone has to look at it.
        if not directory.exists():
            directory = published_package(repo, tag, platform, suffix, offer, digests, work)
        artifact, info = check_package(directory, platform, suffix, item["target_commitish"], build, distribution)
        digest = sha256(artifact)
        url = asset_url(repo, tag, artifact)
        if (digests.get(artifact.name) != "sha256:" + digest or offer["sha256"] != digest
                or digests.get(f"BUILD-{platform}.json") != "sha256:" + sha256(directory / "BUILD.json")
                or offer["url"] != url or offer["build"] != build or offer["size"] != artifact.stat().st_size):
            raise ReleaseError(f"The website, local {platform} package and published release must agree.")
        packages[platform] = artifact, info
    latest = entries[-1]
    if latest["build"] != build:
        raise ReleaseError(f"Build {latest['build']} was signed after the published build {build}; "
                           "finish its publish first.")
    directory = RELEASES / f"{tag}-renewals"
    feed = None
    if latest["sequence"] > current["sequence"]:
        candidate = signed_receipt(latest, channel, directory)
        previous = feed_payload(candidate, channel)
        if previous["platforms"] != current["platforms"]:
            raise ReleaseError("The latest signed announcement offers a different release.")
        # One that waited too long for its pull request is signed again.
        if remaining(previous) > RENEW_BEFORE:
            feed = candidate
    elif remaining(current) > RENEW_BEFORE:
        check_released(web, channel, published, repo, tag, packages)
        print("The published announcement is current.")
        return
    if feed is None:
        try:
            live = fetch_live_manifest(distribution["ARVEIL_UPDATE_URL"])
        except AnnouncementMissing:
            # The website's main branch and both release artifacts were verified above.
            live = None
        # The live site can be a release behind its main branch.
        if live is not None and hashlib.sha256(live).hexdigest() not in {e.get("manifest_sha256") for e in entries}:
            raise ReleaseError("The local signing ledger does not know the public feed; reconcile it before signing.")
        sequence = latest["sequence"] + 1
        feed = directory / f"clients-{channel}-{sequence}.json"
        notes_file = RELEASES / f"{tag}-app-notes.txt"
        if not notes_file.exists():
            notes_file = work / "app-notes.txt"
            notes_file.write_text(current["platforms"]["android-arm64"]["notes"], encoding="utf-8")
        if any(p["notes"] != notes_file.read_text(encoding="utf-8") for p in current["platforms"].values()):
            raise ReleaseError("The local release notes differ from the signed announcement.")
        sign_packages(config, tag, repo, packages, notes_file, sequence, feed)
    renewed = feed_payload(feed, channel)
    if renewed["platforms"] != current["platforms"]:
        raise ReleaseError("Renewal changed the offer for the published packages.")
    publish_web(web, feed, channel, label, repo, tag, packages, ask=ask)
    reminders(renewed["sequence"])


def public_identity():
    """The name and address for commits in other repositories, which are public.
    The address must be set for this checkout: the machine's may be private."""
    try:
        scope, _, email = run(["git", "config", "--show-scope", "--get", "user.email"]).strip().partition("\t")
    except ReleaseError:
        scope, email = "", ""
    if scope not in ("local", "worktree") or not email:
        raise ReleaseError("Set the public address for commits in this checkout first: "
                           "git config --local user.email <address>.")
    return run(["git", "config", "user.name"]).strip(), email


def commit_as_here(repo, message):
    """Commit in [repo] with this checkout's identity, whatever [repo] has."""
    name, email = public_identity()
    run(["git", "commit", "--quiet", "-m", message], cwd=repo,
        env=dict(os.environ, GIT_AUTHOR_NAME=name, GIT_AUTHOR_EMAIL=email,
                 GIT_COMMITTER_NAME=name, GIT_COMMITTER_EMAIL=email))


def commit(repo, paths, message):
    """Commit [paths] if they changed and make sure the origin has the result.

    An earlier run may have committed and then failed to push, so a clean tree
    says nothing about the origin. Never forces a push."""
    run(["git", "add", *paths], cwd=repo)
    changed = bool(run(["git", "status", "--porcelain"], cwd=repo).strip())
    if changed:
        commit_as_here(repo, message)
    run(["git", "fetch", "--quiet"], cwd=repo)
    if int(run(["git", "rev-list", "--count", "@{upstream}..HEAD"], cwd=repo)):
        run(["git", "push", "--quiet"], cwd=repo)
    head = run(["git", "rev-parse", "HEAD"], cwd=repo).strip()
    if run(["git", "ls-remote", "origin", "refs/heads/main"], cwd=repo).split("\t")[0] != head:
        raise ReleaseError(f"The origin of {repo.name} does not have the new commit; reconcile them, "
                           "then run this again.")
    return changed


def clone_site(web, folder):
    """The website's main branch in [folder]; no checkout on this machine is touched."""
    checkout = folder / "website"
    run(["gh", "repo", "clone", web["repo"], str(checkout), "--",
         "--quiet", "--depth", "1", "--branch", "main", "--single-branch"])
    return checkout


def site_feed(checkout, channel):
    feed = checkout / f"arveil/updates/clients-{channel}.json"
    if not feed.is_file():
        raise ReleaseError(f"The website repository has no {feed.relative_to(checkout)}; "
                           "check web repo in .local/release.json.")
    return feed


def publish_web(web, feed, channel, label, repo_name, tag, packages, *, ask=False):
    """Propose [feed] to the website in a pull request. Once its main branch has
    the announcement, check that the live site serves it.

    An earlier run may have stopped after the push, so the branch and the pull
    request are looked for before being created."""
    incoming = feed_payload(feed, channel)
    sequence, branch = incoming["sequence"], f"arveil/clients-{channel}-{incoming['sequence']}"
    with tempfile.TemporaryDirectory(prefix="arveil-website-") as temporary:
        checkout = clone_site(web, Path(temporary))
        target = site_feed(checkout, channel)
        if target.read_bytes() == feed.read_bytes():
            check_released(web, channel, feed, repo_name, tag, packages)
            return
        current = feed_payload(target, channel)
        newer_than_site(target, channel, sequence)
        if remaining(incoming) <= SITE_VALIDITY:
            raise ReleaseError("The signed announcement has expired or is about to.")
        # A fork can use the same branch names, so only the website's own branches count.
        pulls = {pull["headRefName"]: pull["url"] for pull in json.loads(run(
            ["gh", "pr", "list", "--repo", web["repo"], "--state", "open", "--limit", "100",
             "--json", "url,headRefName,isCrossRepository"])) if not pull["isCrossRepository"]}
        pull = pulls.get(branch)
        pushed = bool(run(["git", "ls-remote", "origin", f"refs/heads/{branch}"], cwd=checkout).strip())
        if pushed:
            run(["git", "fetch", "--quiet", "--depth", "1", "origin", f"refs/heads/{branch}"], cwd=checkout)
            theirs = run(["git", "rev-parse", f"FETCH_HEAD:{target.relative_to(checkout)}"], cwd=checkout)
            if theirs != run(["git", "hash-object", "--no-filters", str(feed.resolve())], cwd=checkout):
                raise ReleaseError(f"The website's branch {branch} holds another announcement; "
                                   "delete it, then run this again.")
        if not pull:
            if ask:
                if not sys.stdin.isatty():
                    raise ReleaseError("Confirm on a terminal, or pass --yes. The signed announcement is kept.")
                question = f"Open a pull request on {web['repo']} with announcement {sequence}? [y/N] "
                if input(question).strip().lower() not in ("y", "yes"):
                    raise ReleaseError("No pull request was opened. The signed announcement is kept: "
                                       "run this again to propose it.")
            title = f"Arveil {label}: anuncio firmado {sequence}"
            if not pushed:
                update_site(checkout, target, feed, current, incoming)
                run(["git", "switch", "--quiet", "-c", branch], cwd=checkout)
                commit_as_here(checkout, title)
                run(["git", "push", "--quiet", "origin", f"HEAD:refs/heads/{branch}"], cwd=checkout)
            body = (f"Publica el anuncio firmado número {sequence} del canal {channel}, vigente hasta el "
                    f"{incoming['expires'][:10]}, para [{tag}](https://github.com/{repo_name}/releases/tag/{tag}).\n\n"
                    "Las páginas se han generado a partir del anuncio. Llega a la web con la siguiente versión de este "
                    "repositorio.")
            pull = run(["gh", "pr", "create", "--repo", web["repo"], "--base", "main", "--head", branch,
                        "--title", title, "--body", body]).strip()
    for head, url in sorted(pulls.items()):
        if head != branch and head.startswith(f"arveil/clients-{channel}-"):
            print(f"Close {url}: this announcement replaces it.")
    print(f"Merge {pull} once its checks pass and publish a release of the website. "
          "Then run this command again to check the live site.")


def update_site(checkout, target, feed, current, incoming):
    """Stage [feed] with the links and pages that the website makes from it."""
    previous = checkout.parent / "previous.json"
    shutil.copyfile(target, previous)
    shutil.copyfile(feed, target)
    links = {offer[key]: incoming["platforms"][platform][key]
             for platform, offer in current["platforms"].items() for key in ("url", "notes_url")}
    for name in SITE_LINKS:
        text = (checkout / name).read_text(encoding="utf-8")
        for old, new in links.items():
            if text.count(old) != 1:
                raise ReleaseError(f"The website's {name} does not have exactly one link to {old}; "
                                   "correct it there first.")
            text = text.replace(old, new)
        (checkout / name).write_text(text, encoding="utf-8")
    # The website's own steps, as its README gives them. With KC_* set, its
    # build would also write in other checkouts of this machine.
    environment = {key: value for key, value in os.environ.items() if not key.startswith("KC_")}
    for step in (["npm", "ci", "--ignore-scripts"], ["npm", "run", "check:feed", "--", str(previous)],
                 ["npm", "run", "build"]):
        run(step, cwd=checkout / "navigation", capture=False, env=environment)
    run(["git", "add", "--all"], cwd=checkout)
    changed = run(["git", "diff", "--cached", "--name-only"], cwd=checkout).splitlines()
    others = [name for name in changed if not name.startswith("arveil/") and name not in SITE_LINKS]
    if others:
        raise ReleaseError(f"The website's build also changed {', '.join(others[:3])}; "
                           "bring its main branch up to date first.")


def check_released(web, channel, feed, repo, tag, packages):
    """The website's main branch has [feed]; the live site must serve it too."""
    try:
        check_live(web["site"], channel, feed, repo, tag, packages)
    except SiteOutdated as error:
        raise ReleaseError(f"{error} The website's main branch has the announcement: publish a release of the "
                           "website, then run this again.") from None


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def fetch_live_manifest(url):
    opener = urllib.request.build_opener(NoRedirect)
    # Match HttpsUpdateTransport on Android and macOS, including the absent User-Agent.
    opener.addheaders = []
    request = urllib.request.Request(url, headers={"Accept-Encoding": "identity"})
    try:
        with opener.open(request, timeout=20) as response:
            if response.status != 200 or response.headers.get("Content-Encoding", "identity").lower() != "identity":
                raise ReleaseError("The website must serve an uncompressed HTTP 200 announcement.")
            served = response.read(65537)
            if len(served) > 65536:
                raise ReleaseError("The announcement exceeds the client limit.")
            return served
    except urllib.error.HTTPError as error:
        if error.code == 404:
            raise AnnouncementMissing("The website answered 404 for the announcement.") from None
        raise ReleaseError(f"The website answered {error.code} for the announcement.") from None


def check_live(site, channel, feed, repo, tag, packages):
    """The deployed feed is this one and /download/… point at this release."""
    if fetch_live_manifest(f"{site}/updates/clients-{channel}.json") != feed.read_bytes():
        raise SiteOutdated("The website does not serve the new announcement yet.")
    opener = urllib.request.build_opener(NoRedirect)
    base = f"https://github.com/{repo}/releases"
    expected = {"android": f"{base}/download/{tag}/{packages['android'][0].name}",
                "macos": f"{base}/download/{tag}/{packages['macos'][0].name}",
                "notes": f"{base}/tag/{tag}"}
    for path, url in expected.items():
        try:
            opener.open(urllib.request.Request(f"{site}/download/{path}", headers=AGENT, method="HEAD"), timeout=20)
            location = None
        except urllib.error.HTTPError as error:
            if error.code not in (302, 404):
                raise ReleaseError(f"{site}/download/{path} answered {error.code}.") from None
            location = error.headers.get("Location")
        if location != url:
            raise SiteOutdated(f"{site}/download/{path} does not lead to this release.")
    print(f"{site} serves the announcement and /download/android, /download/macos and /download/notes.")


def cask_text(text, version, build, digest):
    """The cask with [version] and the ZIP's [digest]."""
    updated, count = re.subn(r'^(\s*version\s+)"[^"]*"', rf'\g<1>"{version},{build}"', text, count=1, flags=re.M)
    updated, count2 = re.subn(r'^(\s*sha256\s+)"[0-9a-f]{64}"', rf'\g<1>"{digest}"', updated, count=1, flags=re.M)
    if count != 1 or count2 != 1:
        raise ReleaseError("The cask has no version or sha256 line to update.")
    return updated


def bump_cask(tap, tag, version, build, archive):
    repo = tap["repo"]
    git_ready(repo)
    cask = repo / tap["cask"]
    cask_version = tag.removeprefix("clients-v")
    cask.write_text(cask_text(cask.read_text(encoding="utf-8"), cask_version, build, sha256(archive)),
                    encoding="utf-8")
    changed = commit(repo, [tap["cask"]], f"arveil {cask_version},{build}")
    print(f"Homebrew cask {'bumped to' if changed else 'already at'} {cask_version},{build}.")


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    commands = parser.add_subparsers(required=True)
    first = commands.add_parser("prepare", help="build, stage and create a draft prerelease")
    first.add_argument("--tag", required=True, help="for example clients-v0.1.0-beta.3")
    first.add_argument("--build", type=int, required=True, help="higher than every build already announced")
    first.add_argument("--revision", help="an earlier commit on origin/main whose packages are already built "
                                          "and tested (default: the checked-out one)")
    first.set_defaults(action=prepare)
    renewal = commands.add_parser("renew", help="renew the current signed offer for an existing release")
    renewal.add_argument("--tag", required=True)
    renewal.add_argument("--yes", action="store_true", help="open the website's pull request without asking")
    renewal.set_defaults(action=renew)
    second = commands.add_parser("publish", help="sign the announcement and publish the draft, then bump the cask and propose it to the website")
    second.add_argument("--tag", required=True)
    second.add_argument("--yes", action="store_true", help="do not ask to type the tag before publishing")
    second.set_defaults(action=publish)
    checkup = commands.add_parser("doctor", help="check the signing files and that their backup was restored")
    checkup.add_argument("--restored", type=Path, metavar="FOLDER",
                         help="a backup restored outside this checkout; compares it, checks the update key's "
                              "passphrase and records the date")
    checkup.set_defaults(action=doctor)
    args = parser.parse_args()
    try:
        args.action(args)
    except ReleaseError as error:
        print(error, file=sys.stderr)
        return 1
    except (OSError, ValueError, KeyError, EOFError) as error:
        print(f"Release step failed ({error.__class__.__name__}); nothing further was done.", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
