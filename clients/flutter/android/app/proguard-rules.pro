# Flutter's Gradle plugin adds this file to every release build.

# Rust calls this method by name (core/crates/arveil-flutter/src/android.rs).
# R8 cannot see that call and would remove or rename it, and the activity
# service would never learn that it is connected. scripts/package_clients.py
# refuses an APK without it.
-keep interface io.github.ulzuhan.arveil.WatchNative$Listener { boolean onEvent(int); }
