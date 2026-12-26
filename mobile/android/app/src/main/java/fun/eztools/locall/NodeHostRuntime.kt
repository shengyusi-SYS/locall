package `fun`.eztools.locall

import android.content.Context
import android.os.Build
import android.provider.Settings
import com.getcapacitor.JSObject
import java.io.File
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import uniffi.locall_mobile.HostInfo
import uniffi.locall_mobile.HostNetwork
import uniffi.locall_mobile.MobileHost

/** Process-owned Rust handle. A WebView/Activity never closes or replaces it. */
internal object NodeHostRuntime {
    val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    @Volatile private var host: MobileHost? = null
    private val operations = Mutex()

    private external fun initializeContext(context: Context)

    @Synchronized
    private fun host(context: Context): MobileHost {
        host?.let { return it }
        System.loadLibrary("locall_mobile")
        // This is the only JNI call; UniFFI generates all lifecycle calls and records.
        initializeContext(context.applicationContext)
        val defaultName = Settings.Global.getString(context.contentResolver, "device_name")
            ?.takeIf { it.isNotBlank() } ?: Build.MODEL
        return MobileHost(File(context.noBackupFilesDir, "locall").absolutePath, defaultName).also { host = it }
    }

    suspend fun launch(context: Context, networks: NodeNetworks, start: Boolean): HostInfo = operations.withLock {
        val current = host(context)
        current.setNetworks(networks.snapshot())
        if (start) current.start() else current.resume()
    }
    suspend fun startOnBoot(context: Context): Boolean = operations.withLock { host(context).startOnBoot() }
    suspend fun setStartOnBoot(context: Context, enabled: Boolean): Boolean = operations.withLock {
        host(context).setStartOnBoot(enabled)
    }
    suspend fun stop(context: Context): HostInfo = operations.withLock { host(context).stop() }
    suspend fun status(): HostInfo = operations.withLock { host?.status() ?: stopped() }
    suspend fun networkChanged(networks: List<HostNetwork>) = operations.withLock {
        host?.let {
            it.setNetworks(networks)
            it.networkChanged()
        }
    }

    private fun stopped() = HostInfo(null, "stopped", false, null, null)

    fun json(info: HostInfo): JSObject = JSObject().apply {
        put("state", info.state)
        info.managementUrl?.let { put("managementUrl", it) }
        info.setupToken?.let { put("setupToken", it) }
        info.lastError?.let {
            put("lastError", JSObject().put("code", it.code).put("message", it.message))
        }
    }
}
