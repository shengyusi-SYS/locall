package `fun`.eztools.locall

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Intent
import android.content.pm.ServiceInfo
import android.content.res.Configuration
import android.os.Build
import android.os.Bundle
import android.os.IBinder
import android.os.ResultReceiver
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.IntentCompat
import kotlinx.coroutines.Job
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import uniffi.locall_mobile.HostException

/** Native started Service owns forwarding availability independently of the WebView. */
class NodeHostService : Service() {
    private val runtime = NodeHostRuntime
    private var monitor: Job? = null
    private var latestStartId = 0
    private var notificationState: String? = null
    private lateinit var networks: NodeNetworks

    override fun onCreate() {
        super.onCreate()
        networks = NodeNetworks(applicationContext)
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        latestStartId = startId
        val result = intent?.let { IntentCompat.getParcelableExtra(it, EXTRA_RESULT, ResultReceiver::class.java) }
        // A null intent is Android restoring this previously active sticky Service.
        // It needs only applicationContext, never a bridge or an Activity.
        val start = intent?.action != ACTION_STOP
        if (start) {
            // Promote before key-store access or Rust startup, which may take time.
            showNotification(notificationState ?: "starting")
        }
        runtime.scope.launch(Dispatchers.Main.immediate, start = CoroutineStart.UNDISPATCHED) {
            try {
                val info = when (intent?.action) {
                    ACTION_STOP -> runtime.stop(applicationContext)
                    else -> runtime.resume(applicationContext, networks)
                }
                result?.send(RESULT_OK, Bundle().apply { putString("info", runtime.json(info).toString()) })
                if (startId == latestStartId && start && info.state in listOf("starting", "running", "waiting", "failed")) {
                    networks.discovery(info.lanDiscoveryActive)
                    showNotification(info.state)
                    watchRuntime(startId)
                } else {
                    finishIfCurrent(startId)
                }
            } catch (error: Exception) {
                result?.send(RESULT_ERROR, Bundle().apply {
                    putString("code", (error as? HostException.Failure)?.code ?: "HOST_UNAVAILABLE")
                    putString("message", (error as? HostException.Failure)?.reason ?: "Local forwarding unavailable")
                })
                finishIfCurrent(startId)
            }
        }
        // Explicit stop removes this started Service. Only an active Service is
        // eligible for Android's normal process-reclamation recovery.
        return if (start) START_STICKY else START_NOT_STICKY
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        notificationState?.let(::showNotification)
    }

    private fun showNotification(state: String) {
        notificationState = state
        val manager = getSystemService(NotificationManager::class.java)
        if (Build.VERSION.SDK_INT >= 26) {
            manager.createNotificationChannel(NotificationChannel(CHANNEL, getString(R.string.forwarding_channel), NotificationManager.IMPORTANCE_LOW))
        }
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        val stop = PendingIntent.getService(this, 1,
            Intent(this, NodeHostService::class.java).setAction(ACTION_STOP),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
        val notification = NotificationCompat.Builder(this, CHANNEL)
            .setSmallIcon(R.drawable.ic_stat_locall)
            .setContentTitle(getString(R.string.forwarding_title))
            .setContentText(getString(when (state) {
                "running" -> R.string.forwarding_running
                "waiting" -> R.string.forwarding_waiting
                "failed" -> R.string.forwarding_retry
                else -> R.string.forwarding_starting
            }))
            .setContentIntent(open)
            .setOngoing(true)
            .addAction(0, getString(R.string.forwarding_stop), stop)
            .build()
        ServiceCompat.startForeground(this, NOTIFICATION, notification,
            if (Build.VERSION.SDK_INT >= 34) ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE else 0)
    }

    private fun watchRuntime(startId: Int) {
        monitor?.cancel()
        monitor = runtime.scope.launch(Dispatchers.Main.immediate) {
            while (true) {
                delay(1000)
                val info = runCatching { runtime.status() }.getOrNull()
                networks.discovery(info?.lanDiscoveryActive == true)
                when (val state = info?.state) {
                    "starting", "running", "waiting" -> {
                        if (state != notificationState) showNotification(state)
                        continue
                    }
                    "stopping" -> continue
                    "failed" -> {
                        if (state != notificationState) showNotification(state)
                        delay(9000)
                    }
                }
                val restored = runCatching { runtime.resume(applicationContext, networks) }.getOrNull()
                if (restored?.state == "stopped") {
                    finishIfCurrent(startId)
                    break
                }
            }
        }
    }

    private fun finishIfCurrent(startId: Int) {
        if (startId == latestStartId) {
            monitor?.cancel()
            notificationState = null
            ServiceCompat.stopForeground(this, ServiceCompat.STOP_FOREGROUND_REMOVE)
            stopSelfResult(startId)
        }
    }

    override fun onDestroy() {
        monitor?.cancel()
        networks.close()
        // Only explicit stop changes saved intent. A reclaimed sticky Service resumes it.
        super.onDestroy()
    }

    companion object {
        const val ACTION_RESUME = "fun.eztools.locall.node.RESUME"
        const val ACTION_STOP = "fun.eztools.locall.node.STOP"
        const val EXTRA_RESULT = "result"
        const val RESULT_OK = 0
        const val RESULT_ERROR = 1
        private const val CHANNEL = "locall-forwarding"
        private const val NOTIFICATION = 3001
    }
}
