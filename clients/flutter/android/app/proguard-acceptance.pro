# Only with -ParveilAcceptance=true: what the device tests call by name in the
# reduced app. Never list WatchNative$Listener here. Its rule belongs in
# proguard-rules.pro, and the tests are what proves that a release has it.
-keep class io.github.ulzuhan.arveil.PushStore { *; }
-keep class io.github.ulzuhan.arveil.PushNotice { *; }
-keep class io.github.ulzuhan.arveil.PushChannel$Companion { *; }
-keep class io.github.ulzuhan.arveil.PushChannel { *** Companion; }
-keep class io.github.ulzuhan.arveil.WatchService$Companion { *; }
-keep class io.github.ulzuhan.arveil.WatchService { *** Companion; }
-keep class io.github.ulzuhan.arveil.R$* { *; }
# The test APK does not carry the libraries the app already has.
-keep class kotlin.** { *; }
-keep class androidx.tracing.** { *; }
-dontwarn **
