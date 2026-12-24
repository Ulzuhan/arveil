package io.github.ulzuhan.arveil

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.Network
import android.os.Build
import android.os.IBinder
import android.os.SystemClock
import androidx.core.app.NotificationCompat
import org.json.JSONObject
import java.util.UUID
import kotlin.concurrent.thread

/** Keeps one watch session open while notices are enabled (ADR-014). The
 * relay says only that this device's mailbox stopped being empty; the
 * notification is generic and the profile stays closed. */
class WatchService : Service() {
    @Volatile private var running = false
    /** A new network asked for a fresh connection, with no pause. */
    @Volatile private var reconnect = false
    /** The session that is ending had subscribed. Worker thread only. */
    private var listened = false
    private val pauseLock = Object()
    private var worker: Thread? = null
    private var network: ConnectivityManager.NetworkCallback? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        // Android closes the whole app if a service it started for the
        // foreground does not get there, so nothing that can fail or decide
        // comes first. The worker checks whether notices are on.
        try { startInForeground() } catch (_: Exception) { stopSelf(); return START_NOT_STICKY }
        if (worker == null) {
            running = true
            worker = thread(name = "arveil-watch") { loop() }
            watchNetwork()
        }
        return START_STICKY
    }

    private fun loop() {
        var pause = FIRST_PAUSE
        while (running) {
            // Cleared before the reservation: a network that appears in
            // between is not mistaken for a stop nobody asked for.
            reconnect = false
            listened = false
            val ended = try {
                val generation = WatchNative.reserve()
                // Empty once notices are off. An unreadable store throws: it
                // is usually the Keystore failing for a moment.
                val credentials = if (WatchState.enabled(this)) WatchState.credentials(this) else null
                if (credentials == null || !running) break
                WatchNative.run(generation, credentials, keepaliveSeconds) { onEvent(it) }
            } catch (_: Exception) { WatchNative.STOPPED
            } catch (_: Throwable) { WatchNative.PANICKED } // The library did not load.
            if (!running) break
            when (ended) {
                WatchNative.REFUSED, WatchNative.INVALID -> {
                    // The key is gone (rotated, revoked or removed). The
                    // app registers a new one the next time it opens.
                    record { it.put("error", "refused").put("listening", false) }
                    break
                }
                WatchNative.PANICKED, WatchNative.CALLBACK_FAILED -> {
                    record { it.put("error", "native").put("listening", false) }
                    rest(LONGEST_PAUSE)
                }
                else -> {
                    if (listened) pause = FIRST_PAUSE
                    rest(pause)
                    pause = minOf(pause * 2, LONGEST_PAUSE)
                }
            }
        }
        if (running) stopSelf()
    }

    /** Wait before the next attempt, unless a new network or the end of the
     * service comes first. */
    private fun rest(millis: Long) = synchronized(pauseLock) {
        val end = SystemClock.elapsedRealtime() + millis
        while (running && !reconnect) {
            val left = end - SystemClock.elapsedRealtime()
            if (left <= 0) break
            pauseLock.wait(left)
        }
    }

    /** End the current session, or the pause before the next one. In this
     * order, so that it cannot stop the session the worker wakes up to open. */
    private fun interrupt() {
        try { WatchNative.stop() } catch (_: Throwable) { /* The library did not load; nothing waits in it. */ }
        synchronized(pauseLock) { pauseLock.notifyAll() }
    }

    /** Never throws and never logs: the store may be the thing that fails,
     * and the app shows the state it holds. */
    private fun record(change: (JSONObject) -> Unit) {
        try { WatchState.update(this, change) } catch (_: Exception) { }
        PushChannel.changed()
    }

    private fun onEvent(event: Int): Boolean {
        when (event) {
            WatchNative.LISTENING -> {
                listened = true
                record { it.put("listening", true).put("error", "") }
            }
            WatchNative.DISCONNECTED -> record { it.put("listening", false) }
            WatchNative.ACTIVITY -> {
                record {
                    if (!it.optBoolean("pending")) it.put("presented", false)
                    it.put("pending", true).put("hintRevision", UUID.randomUUID().toString())
                }
                PushNotice.deliverPending(this, PushChannel.foreground)
            }
        }
        return running
    }

    /** A new network usually means the old socket is dead: reconnect now
     * rather than after the next failed keepalive. */
    private fun watchNetwork() {
        val manager = getSystemService(ConnectivityManager::class.java) ?: return
        // Registering reports the network in use, if there is one. Started
        // without any, the first report is the network this waits for.
        var first = manager.activeNetwork != null
        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                if (first) { first = false; return }
                reconnect = true
                interrupt()
            }
        }
        try { manager.registerDefaultNetworkCallback(callback); network = callback } catch (_: Exception) { }
    }

    override fun onDestroy() {
        running = false
        interrupt()
        network?.let { getSystemService(ConnectivityManager::class.java)?.unregisterNetworkCallback(it) }
        network = null
        worker = null
        record { it.put("listening", false) }
        super.onDestroy()
    }

    private fun startInForeground() {
        val manager = getSystemService(NotificationManager::class.java)
        if (Build.VERSION.SDK_INT >= 26) {
            manager.createNotificationChannel(NotificationChannel(channel,
                getString(R.string.watch_channel), NotificationManager.IMPORTANCE_MIN).apply { setShowBadge(false) })
        }
        val open = PendingIntent.getActivity(this, 141,
            Intent(this, MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE)
        val notice: Notification = NotificationCompat.Builder(this, channel)
            .setSmallIcon(R.drawable.ic_notification).setContentTitle("Arveil")
            .setContentText(getString(R.string.watch_running)).setContentIntent(open)
            .setOngoing(true).setSilent(true).setPriority(NotificationCompat.PRIORITY_MIN)
            .setVisibility(NotificationCompat.VISIBILITY_SECRET).build()
        if (Build.VERSION.SDK_INT >= 34) startForeground(id, notice, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        else startForeground(id, notice)
    }

    companion object {
        const val id = 141
        const val channel = "arveil.watch"
        /** Below the idle limits of common tunnels and NATs; measured per
         * route during device acceptance (ADR-014, open questions). */
        const val keepaliveSeconds = 90
        private const val FIRST_PAUSE = 1_000L
        private const val LONGEST_PAUSE = 60_000L

        fun start(context: Context) {
            val intent = Intent(context, WatchService::class.java)
            if (Build.VERSION.SDK_INT >= 26) context.startForegroundService(intent) else context.startService(intent)
        }
        fun stop(context: Context) { context.stopService(Intent(context, WatchService::class.java)) }
    }
}

/** Starts the service again after a reboot or an update, if enabled. */
class WatchBootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action != Intent.ACTION_BOOT_COMPLETED && intent.action != Intent.ACTION_MY_PACKAGE_REPLACED) return
        try { if (WatchState.enabled(context)) WatchService.start(context) } catch (_: Exception) { }
    }
}
