package io.github.ulzuhan.arveil

import android.app.Activity
import android.app.ActivityManager
import android.app.Application
import android.content.Intent
import android.os.Bundle
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.fail
import org.junit.Before
import org.junit.Test
import org.junit.runner.RunWith
import java.util.Collections

/** A link opened from another app reaches the Arveil window that exists. A
 * second one could not open the profile, which only one window can hold. */
@RunWith(AndroidJUnit4::class)
class SingleWindowTest {
    private val instrumentation = InstrumentationRegistry.getInstrumentation()
    private val context = instrumentation.targetContext
    private val application = context.applicationContext as Application
    private val windows: MutableList<Activity> = Collections.synchronizedList(mutableListOf())
    private var created = 0
    private var resumed: Activity? = null

    private val watcher = object : Application.ActivityLifecycleCallbacks {
        override fun onActivityCreated(activity: Activity, state: Bundle?) { if (activity is MainActivity) { created++; windows.add(activity) } }
        override fun onActivityDestroyed(activity: Activity) { windows.remove(activity) }
        override fun onActivityResumed(activity: Activity) { resumed = activity }
        override fun onActivityPaused(activity: Activity) { if (resumed === activity) resumed = null }
        override fun onActivityStarted(activity: Activity) {}
        override fun onActivityStopped(activity: Activity) {}
        override fun onActivitySaveInstanceState(activity: Activity, state: Bundle) {}
    }

    @Before fun setUp() { application.registerActivityLifecycleCallbacks(watcher) }

    @After fun tearDown() {
        instrumentation.runOnMainSync { windows.toList().forEach(Activity::finishAndRemoveTask) }
        until("the windows to close") { windows.isEmpty() }
        application.unregisterActivityLifecycleCallbacks(watcher)
    }

    @Test fun aLinkThenTheLauncherLeaveOneWindow() {
        openLink("arveil://contact#first")
        until("the link") { shown() == "arveil://contact#first" }

        launch()
        // The launcher brings the window back without the link: it was
        // delivered once.
        until("the launcher's start") { resumed?.intent?.action == Intent.ACTION_MAIN }
        assertOneWindow()
    }

    @Test fun linksOpenInTheWindowThatIsAlreadyOpen() {
        launch()
        until("the window") { resumed is MainActivity }
        for (link in listOf("arveil://contact#one", "arveil://contact#two", "arveil://contact#three")) {
            openLink(link)
            until(link) { shown() == link }
        }
        assertOneWindow()
    }

    private fun shown() = (resumed as? MainActivity)?.intent?.dataString

    private fun openLink(link: String) {
        // CLEAR_TASK: a new request each time, instead of the previous one
        // coming back to the front.
        context.startActivity(Intent().setClassName(instrumentation.context.packageName, "io.github.ulzuhan.arveil.LinkCaller")
            .putExtra("link", link).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK))
    }

    private fun launch() {
        context.startActivity(context.packageManager.getLaunchIntentForPackage(context.packageName)!!)
    }

    private fun assertOneWindow() {
        // Long enough for a second window to appear.
        Thread.sleep(1_500)
        assertEquals("windows alive", 1, windows.size)
        assertEquals("windows created", 1, created)
        assertEquals("tasks", 1, context.getSystemService(ActivityManager::class.java).appTasks.size)
    }

    private fun until(what: String, check: () -> Boolean) {
        repeat(200) { if (check()) return; Thread.sleep(100) }
        fail("timed out waiting for $what")
    }
}
