package io.github.ulzuhan.arveil

import android.app.ActivityManager
import android.app.NotificationManager
import android.content.Context
import android.net.ConnectivityManager
import android.os.Build
import android.os.ParcelFileDescriptor
import android.util.Base64
import android.util.Log
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Assume.assumeTrue
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith

/** Device acceptance for ADR-014, driven by scripts/test_android_watch.py:
 * the service waits on a disposable relay with a watch key, shows only the
 * generic notice when mail arrives, and stops when the relay refuses the
 * key. It also starts in the conditions that a reboot, an update or a failing
 * Keystore can leave. These tests run inside the app's process, so one that
 * closes it fails. Skipped without `-e credentials <hex>`. */
@RunWith(AndroidJUnit4::class)
class WatchServiceTest {
    private val tag = "ArveilWatchTest"
    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val context = instrumentation.targetContext
    private val manager = context.getSystemService(NotificationManager::class.java)
    private var credentials = ""

    @Before fun setUp() {
        val hex = InstrumentationRegistry.getArguments().getString("credentials")
        assumeTrue("run through scripts/test_android_watch.py", !hex.isNullOrEmpty())
        if (Build.VERSION.SDK_INT >= 33) shell("pm grant ${context.packageName} android.permission.POST_NOTIFICATIONS")
        credentials = Base64.encodeToString(
            hex!!.chunked(2).map { it.toInt(16).toByte() }.toByteArray(), Base64.NO_WRAP)
        PushNotice.clear(context)
        forget()
        PushChannel.updateVisibility(context, false)
    }

    @After fun tearDown() {
        WatchService.stop(context)
        PushNotice.clear(context)
        forget()
    }

    @Test fun waitsNotifiesGenericallyAndStopsWhenRefused() {
        enable()
        WatchService.start(context)

        until(30, "the subscription") { listening() }
        // Android 12 and later may defer a foreground service's
        // notification by up to ten seconds.
        until(15, "the persistent notification") { manager.activeNotifications.any { it.id == WatchService.id } }
        Log.i(tag, "listening")

        until(90, "the activity notice") { manager.activeNotifications.any { it.id == PushNotice.id } }
        val notice = manager.activeNotifications.single { it.id == PushNotice.id }.notification
        assertEquals(context.getString(R.string.push_activity),
            notice.extras.getCharSequence("android.text")?.toString())
        assertTrue(PushStore.read(context).optBoolean("pending"))
        Log.i(tag, "notified")

        until(90, "the refusal") { PushStore.read(context).optString("error") == "refused" }
        assertFalse(listening())
        until(10, "the end of the service") { !serviceRunning() }
        Log.i(tag, "refused")
    }

    @Test fun stopsByItselfWhenNoticesAreOff() {
        WatchService.start(context)
        until(10, "the end of the service") { !serviceRunning() }
        // Time for the system to close a process it considers at fault.
        Thread.sleep(2_000)

        enable()
        PushStore.update(context) { it.put("enabled", false) }
        WatchService.start(context)
        until(10, "the end of the service") { !serviceRunning() }
        Thread.sleep(2_000)
        assertFalse(listening())
    }

    @Test fun keepsTryingWhileItsStateCannotBeRead() {
        enable()
        val valid = preferences().getString("state", null)
        preferences().edit().putString("state", Base64.encodeToString(ByteArray(64), Base64.NO_WRAP)).commit()
        WatchService.start(context)
        Thread.sleep(4_000)
        assertTrue("the service gave up", serviceRunning())

        // In one step: an empty state in between would mean notices off.
        preferences().edit().putString("state", valid).commit()
        until(20, "the subscription") { listening() }

        // Stopping it must not depend on being able to write, either.
        preferences().edit().putString("state", "damaged").commit()
        WatchService.stop(context)
        until(10, "the end of the service") { !serviceRunning() }
        Thread.sleep(1_000)
    }

    /** The core waits up to a minute between attempts without a network. The
     * first one to appear has to end that wait. */
    @Test fun connectsWhenTheFirstNetworkAppears() {
        val connectivity = context.getSystemService(ConnectivityManager::class.java)
        try {
            // With mobile data as well, a second change of network could end
            // the wait instead of the first one.
            shell("svc data disable")
            shell("cmd connectivity airplane-mode enable")
            until(20, "the loss of the network") { connectivity.activeNetwork == null }
            enable()
            WatchService.start(context)
            // Attempts at 0, 1, 3, 7, 15 and 31 s; the next one is at 63 s.
            Thread.sleep(33_000)
            assertFalse(listening())
            shell("cmd connectivity airplane-mode disable")
            until(20, "a network") { connectivity.activeNetwork != null }
            until(8, "the subscription") { listening() }
        } finally {
            shell("cmd connectivity airplane-mode disable")
            shell("svc data enable")
            until(30, "a network") { connectivity.activeNetwork != null }
        }
    }

    private fun enable() {
        PushStore.update(context) {
            it.put("owner", "a".repeat(64)).put("enabled", true).put("watch", credentials)
        }
    }

    private fun preferences() = context.getSharedPreferences("arveil.push", Context.MODE_PRIVATE)
    private fun forget() { preferences().edit().clear().commit() }

    private fun listening() = try { PushStore.read(context).optBoolean("listening") } catch (_: Exception) { false }

    @Suppress("DEPRECATION") // Still answers for the app's own services.
    private fun serviceRunning() = context.getSystemService(ActivityManager::class.java)
        .getRunningServices(100).any { it.service.className == WatchService::class.java.name }

    private fun shell(command: String) {
        ParcelFileDescriptor.AutoCloseInputStream(instrumentation.uiAutomation.executeShellCommand(command))
            .use { it.readBytes() }
    }

    private fun until(seconds: Int, what: String, check: () -> Boolean) {
        repeat(seconds * 10) { if (check()) return; Thread.sleep(100) }
        fail("timed out waiting for $what")
    }
}
