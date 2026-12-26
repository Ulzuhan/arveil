"""Regression checks for publication boundaries; no platform toolchain required."""

import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import zipfile

SPEC = importlib.util.spec_from_file_location("package_clients", Path(__file__).with_name("package_clients.py"))
package = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(package)

# The lines of `aapt2 dump badging` that the release checks read.
BADGING = """package: name='io.github.ulzuhan.arveil' versionCode='18' versionName='0.1.0' platformBuildVersionName='15' platformBuildVersionCode='35' compileSdkVersion='35' compileSdkVersionCodename='15'
sdkVersion:'24'
targetSdkVersion:'35'
uses-permission: name='android.permission.INTERNET'
application-label:'Arveil'
native-code: 'arm64-v8a'
"""
# `dexdump` on the interface Rust calls, as shrinking leaves it with and
# without its keep rule.
LISTENER = """Class #233            -
  Class descriptor  : 'Lio/github/ulzuhan/arveil/WatchNative$Listener;'
  Access flags      : 0x0601 (PUBLIC INTERFACE ABSTRACT)
  Superclass        : 'Ljava/lang/Object;'
  Interfaces        -
  Static fields     -
  Instance fields   -
  Direct methods    -
  Virtual methods   -
"""
ON_EVENT = """    #0              : (in Lio/github/ulzuhan/arveil/WatchNative$Listener;)
      name          : 'onEvent'
      type          : '(I)Z'
      access        : 0x0401 (PUBLIC ABSTRACT)
"""
INSTALLER = "uses-permission: name='android.permission.REQUEST_INSTALL_PACKAGES'\n"


class PublicationTests(unittest.TestCase):
    def test_checks_decompressed_binary_contents_without_disclosing_matches(self):
        with tempfile.TemporaryDirectory() as directory:
            apk = Path(directory) / "client.apk"
            private = "/" + "/".join(("Users", "private-test-user", "checkout", "file.dart"))
            with zipfile.ZipFile(apk, "w", zipfile.ZIP_DEFLATED) as archive:
                archive.writestr("lib/arm64-v8a/libapp.so", b"\0" + private.encode() + b"\0")
            with self.assertRaises(ValueError) as failure:
                package.audit_archive(apk)
            self.assertIn("libapp.so", str(failure.exception))
            self.assertNotIn("private-test-user", str(failure.exception))

    def test_blocks_accidental_enrollment_test_build(self):
        with self.assertRaises(ValueError):
            package.audit_bytes(b"binary\0ARVEIL_TEST_INVITE\0", "libapp.so")
        with self.assertRaisesRegex(ValueError, "Test configuration"):
            package.audit_bytes(b"binary\0ARVEIL_TAMPER\0", "libarveil_flutter.so")
        package.audit_bytes(b"binary\0package:arveil/main.dart\0", "libapp.so")

    def test_apk_badging_must_match_the_build_and_its_update_feed(self):
        facts = {"minimum_sdk": 24, "application_id": "io.github.ulzuhan.arveil"}
        self.assertEqual(package.android_details(BADGING, 18, updates=False), facts)
        self.assertEqual(package.android_details(BADGING + INSTALLER, 18, updates=True), facts)
        # The installer permission comes only with an update feed, and always with one.
        with self.assertRaisesRegex(ValueError, "with an update feed must request"):
            package.android_details(BADGING, 18, updates=True)
        with self.assertRaisesRegex(ValueError, "without an update feed must not request"):
            package.android_details(BADGING + INSTALLER, 18, updates=False)
        # The camera is optional and the recording permissions stay removed.
        camera = "uses-permission: name='android.permission.CAMERA'\nuses-feature-not-required: name='android.hardware.camera.any'\n"
        self.assertEqual(package.android_details(BADGING + camera, 18, updates=False), facts)
        for extra in ("RECORD_AUDIO", "WRITE_EXTERNAL_STORAGE"):
            with self.assertRaisesRegex(ValueError, f"must not request {extra}"):
                package.android_details(BADGING + f"uses-permission: name='android.permission.{extra}'\n", 18, updates=False)
        with self.assertRaisesRegex(ValueError, "must not require a camera"):
            package.android_details(BADGING + "uses-feature: name='android.hardware.camera.any'\n", 18, updates=False)
        # The updater announces BUILD.json's build; Android compares versionCode.
        with self.assertRaisesRegex(ValueError, "versionCode differs"):
            package.android_details(BADGING, 19, updates=False)
        with self.assertRaisesRegex(ValueError, "versionCode differs"):
            package.android_details(BADGING.replace(" versionCode='18'", ""), 18, updates=False)
        with self.assertRaisesRegex(ValueError, "package name"):
            package.android_details(BADGING.replace("package: name='io.github.ulzuhan.arveil' ", "package: "),
                                    18, updates=False)
        with self.assertRaisesRegex(ValueError, "minimum SDK"):
            package.android_details(BADGING.replace("sdkVersion:'24'\n", ""), 18, updates=False)
        with self.assertRaisesRegex(ValueError, "debuggable"):
            package.android_details(BADGING + "application-debuggable\n", 18, updates=False)

    def test_apk_native_code_must_be_arm64_only(self):
        # clients-v0.1.0-beta.1 carried a plugin library for two ABIs without
        # libflutter.so; Android installed it there and it crashed at launch.
        arm64 = "native-code: 'arm64-v8a'\n"
        for native in ("native-code: 'arm64-v8a' 'armeabi-v7a' 'x86_64'\n", "native-code: 'armeabi-v7a'\n",
                       "native-code: 'x86_64' 'arm64-v8a'\n", "native-code: 'arm64-v8a' \n",
                       arm64 + "alt-native-code: 'armeabi-v7a'\n", arm64 + arm64, ""):
            with self.subTest(native=native), self.assertRaisesRegex(ValueError, "arm64-v8a only"):
                package.android_details(BADGING.replace(arm64, native), 18, updates=False)

    def test_macos_reads_the_update_configuration_before_building(self):
        # The Mac app announces updates from the same signed feed, so its
        # package carries the configuration too; it is checked first.
        args = SimpleNamespace(platform="macos", update_config=Path("distribution.json"), allow_dirty=False,
                               build_number=None, flutter="flutter", signing_config=None)
        with patch.object(package, "run") as run, patch.object(
                package, "read_config", side_effect=ValueError("checked")) as read_config:
            with self.assertRaisesRegex(ValueError, "checked"):
                package.package(args)
        read_config.assert_called_once_with(Path("distribution.json"))
        run.assert_not_called()

    def test_signing_configuration_must_be_private(self):
        with tempfile.TemporaryDirectory() as directory:
            config = Path(directory) / "signing.json"
            store = Path(directory) / "release.keystore"
            store.write_bytes(b"test fixture")
            store.chmod(0o600)
            config.write_text(json.dumps({"keystore": str(store), "store_password": "fixture",
                                          "key_alias": "fixture", "key_password": "fixture"}), encoding="utf-8")
            config.chmod(0o644)
            with self.assertRaises(ValueError):
                package.signing_environment(config)
            config.chmod(0o600)
            env = package.signing_environment(config)
            self.assertEqual(env["ARVEIL_ANDROID_KEYSTORE"], str(store.resolve()))
            # A relative keystore is the one beside the JSON, wherever it runs.
            config.write_text(json.dumps({"keystore": store.name, "store_password": "fixture",
                                          "key_alias": "fixture", "key_password": "fixture"}), encoding="utf-8")
            self.assertEqual(package.signing_environment(config)["ARVEIL_ANDROID_KEYSTORE"], str(store.resolve()))
            config.write_text("[]", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "JSON object"):
                package.signing_environment(config)

    def test_a_new_signing_directory_can_be_moved(self):
        with tempfile.TemporaryDirectory() as directory:
            created, moved = Path(directory) / "signing", Path(directory) / "restored"

            def keytool(command, env):
                Path(command[command.index("-keystore") + 1]).write_bytes(b"test fixture")
            with patch.object(package, "run", side_effect=keytool), contextlib.redirect_stdout(io.StringIO()):
                package.init_android(SimpleNamespace(directory=created, keytool="keytool"))
            created.rename(moved)
            env = package.signing_environment(moved / "android-signing.json")
            self.assertEqual(env["ARVEIL_ANDROID_KEYSTORE"], str((moved / "android-release.keystore").resolve()))

    def test_build_does_not_inherit_private_test_configuration(self):
        with patch.dict(os.environ, {"DART_DEFINES": "private-input", "ARVEIL_TEST_INVITE": "private-input",
                                     "FLUTTER_XCODE_DART_DEFINES": "private-input"}):
            env = package.build_environment(Path(tempfile.gettempdir()) / "neutral-source")
            self.assertNotIn("DART_DEFINES", env)
            self.assertNotIn("ARVEIL_TEST_INVITE", env)
            self.assertNotIn("FLUTTER_XCODE_DART_DEFINES", env)

    def test_the_app_knows_its_version_commit_and_commit_time(self):
        with patch.object(package, "run", return_value="1798200000\n") as run:
            defines = package.source_defines("0.1.0", 29, "abc")
        self.assertEqual(run.call_args.args[0][-1], "abc")
        self.assertEqual(defines, ["--dart-define=ARVEIL_VERSION=0.1.0+29",
                                   "--dart-define=ARVEIL_REVISION=abc",
                                   "--dart-define=ARVEIL_BUILD_TIME=2026-12-25T12:00:00Z"])

    def test_build_leaves_no_gradle_or_kotlin_daemon_behind(self):
        # A daemon started with a build's temporary SDK alias outlived it and
        # broke the next packaging run with Kotlin classpath errors.
        for inherited in (None, "-Xmx2g -Dorg.gradle.daemon=true"):
            with self.subTest(inherited=inherited), patch.dict(os.environ):
                os.environ.pop("GRADLE_OPTS", None)
                if inherited:
                    os.environ["GRADLE_OPTS"] = inherited
                env = package.build_environment(Path(tempfile.gettempdir()) / "neutral-source")
                # Other JVM options survive; the last -D wins, so no daemon starts.
                self.assertEqual(env["GRADLE_OPTS"].split(), (inherited or "").split() + ["-Dorg.gradle.daemon=false"])
                self.assertEqual(env["ORG_GRADLE_PROJECT_kotlin.compiler.execution.strategy"], "in-process")

    def test_apksigner_uses_flutter_jdk_or_names_java_home(self):
        with tempfile.TemporaryDirectory() as directory:
            def jdk(name, status):
                java = Path(directory) / name / "bin/java"
                java.parent.mkdir(parents=True)
                java.write_text(f"#!/bin/sh\nexit {status}\n", encoding="utf-8")
                java.chmod(0o755)
                return str(java.parents[1])
            working, broken, empty = jdk("working", 0), jdk("broken", 1), str(Path(directory) / "empty")
            machine = '{\n  "android-sdk": "sdk",\n  "jdk-dir": ' + json.dumps(working) + "\n}\n"
            # An explicit JAVA_HOME wins and Flutter is not asked.
            with patch.object(package, "run") as run:
                env = package.java_environment({"JAVA_HOME": working, "PATH": empty}, "flutter")
            run.assert_not_called()
            self.assertEqual(env["PATH"].split(os.pathsep)[0], str(Path(working) / "bin"))
            # Without JAVA_HOME, apksigner gets the JDK Flutter builds with.
            with patch.object(package, "run", return_value="Welcome banner\n" + machine) as run:
                env = package.java_environment({"PATH": empty}, "flutter")
            run.assert_called_once()
            self.assertEqual(env["JAVA_HOME"], working)
            # No runtime: stop before building, naming JAVA_HOME but not paths.
            for given, reported in (({"JAVA_HOME": broken}, machine), ({}, '{"jdk-dir": null}'), ({}, "")):
                with self.subTest(given=given, reported=reported), patch.object(package, "run", return_value=reported):
                    with self.assertRaisesRegex(ValueError, "JAVA_HOME") as failure:
                        package.java_environment(dict(given, PATH=empty), "flutter")
                    self.assertNotIn(directory, str(failure.exception))


    def test_android_sdk_defaults_to_the_one_flutter_builds_with(self):
        with tempfile.TemporaryDirectory() as directory:
            given, flutters = Path(directory) / "given", Path(directory) / "flutters"
            given.mkdir()
            flutters.mkdir()
            machine = '{\n  "android-sdk": ' + json.dumps(str(flutters)) + "\n}\n"
            # An explicit ANDROID_HOME wins and Flutter is not asked.
            with patch.object(package, "run") as run:
                self.assertEqual(package.android_sdk({"ANDROID_HOME": str(given)}, "flutter"), given)
            run.assert_not_called()
            # Without it, the SDK Flutter builds with.
            with patch.object(package, "run", return_value="Welcome banner\n" + machine):
                self.assertEqual(package.android_sdk({}, "flutter"), flutters)
            # Nothing usable: stop before building, naming ANDROID_HOME but not paths.
            missing = str(Path(directory) / "missing")
            for given_env, reported in (({"ANDROID_HOME": missing}, machine), ({}, '{"android-sdk": "relative"}')):
                with self.subTest(given=given_env), patch.object(package, "run", return_value=reported), \
                        patch.object(package.Path, "home", return_value=Path(missing)):
                    with self.assertRaisesRegex(ValueError, "ANDROID_HOME") as failure:
                        package.android_sdk(given_env, "flutter")
                    self.assertNotIn(directory, str(failure.exception))


    def test_play_bundles_carry_arm64_code_and_no_self_update(self):
        good = b"\n\x1candroid.permission.INTERNET"
        with tempfile.TemporaryDirectory() as directory:
            def bundle(libs=("arm64-v8a",), manifest=good):
                path = Path(directory) / "app.aab"
                with zipfile.ZipFile(path, "w") as archive:
                    archive.writestr("base/manifest/AndroidManifest.xml", manifest)
                    archive.writestr("base/dex/classes.dex", b"dex")
                    for abi in libs:
                        archive.writestr(f"base/lib/{abi}/libapp.so", b"elf")
                return path
            package.bundle_contents(bundle())
            cases = {"arm64-v8a only": dict(libs=("arm64-v8a", "armeabi-v7a")),
                     "network": dict(manifest=b"nothing"),
                     "REQUEST_INSTALL_PACKAGES": dict(manifest=good + b"android.permission.REQUEST_INSTALL_PACKAGES"),
                     "debuggable": dict(manifest=good + b"debuggable")}
            for reason, change in cases.items():
                with self.subTest(reason=reason), self.assertRaisesRegex(ValueError, reason):
                    package.bundle_contents(bundle(**change))

    def test_android_code_must_keep_the_method_rust_calls(self):
        # Another class that implements the interface does not stand for it.
        other = ON_EVENT.replace("WatchNative$Listener", "WatchService")
        with tempfile.TemporaryDirectory() as directory:
            for names in (("classes.dex",), ("classes.dex", "classes2.dex"), ("base/dex/classes.dex",)):
                path = Path(directory) / "app.apk"
                with zipfile.ZipFile(path, "w") as archive:
                    archive.writestr("assets/classes.dex.txt", b"not code")
                    for name in names:
                        archive.writestr(name, name.encode())

                def check(last):
                    """Every file dumps as empty, except the last one."""
                    def dump(command):
                        self.assertEqual(command[0], "dexdump")
                        return last if Path(command[1]).read_bytes() == names[-1].encode() else LISTENER
                    with patch.object(package, "run", side_effect=dump):
                        package.service_callback(path, "dexdump", directory)

                with self.subTest(names=names):
                    check(LISTENER + ON_EVENT)
                    for reduced in (LISTENER, "", LISTENER + other,
                                    LISTENER + ON_EVENT.replace("'onEvent'", "'a'")):
                        with self.assertRaisesRegex(ValueError, "notices cannot work"):
                            check(reduced)

    def test_play_bundles_refuse_the_update_feed_before_building(self):
        args = SimpleNamespace(platform="android-bundle", update_config=Path("distribution.json"), allow_dirty=False,
                               build_number=None, flutter="flutter", signing_config=None)
        with patch.object(package, "run") as run, patch.object(package, "read_config", return_value={"x": 1}):
            with self.assertRaisesRegex(ValueError, "without --update-config"):
                package.package(args)
        run.assert_not_called()


if __name__ == "__main__":
    unittest.main()
