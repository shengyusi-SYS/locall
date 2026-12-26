package `fun`.eztools.locall

import android.Manifest
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.ResultReceiver
import androidx.core.content.ContextCompat
import com.getcapacitor.JSObject
import com.getcapacitor.PermissionState
import com.getcapacitor.Plugin
import com.getcapacitor.PluginCall
import com.getcapacitor.PluginMethod
import com.getcapacitor.annotation.CapacitorPlugin
import com.getcapacitor.annotation.Permission
import com.getcapacitor.annotation.PermissionCallback
import kotlinx.coroutines.launch
import uniffi.locall_mobile.HostException
import uniffi.locall_mobile.HostInfo

@CapacitorPlugin(
    name = "NodeHost",
    permissions = [Permission(alias = "notifications", strings = [Manifest.permission.POST_NOTIFICATIONS])]
)
class NodeHostPlugin : Plugin() {
    @PluginMethod
    fun initialize(call: PluginCall) = resumeService(call)

    @PluginMethod
    fun resume(call: PluginCall) = launchResume(call)

    @PluginMethod
    fun status(call: PluginCall) = execute(call) { NodeHostRuntime.status() }

    @PluginMethod
    fun getHosting(call: PluginCall) = hosting(call)

    @PluginMethod
    fun setHosting(call: PluginCall) = hosting(call, call.getBoolean("enabled") ?: false)

    private fun hosting(call: PluginCall, enabled: Boolean? = null) {
        NodeHostRuntime.scope.launch {
            try {
                val saved = if (enabled == null) NodeHostRuntime.startOnBoot(context)
                    else NodeHostRuntime.setStartOnBoot(context, enabled)
                call.resolve(JSObject().put("supported", true).put("enabled", saved))
            } catch (error: Exception) {
                call.reject("Could not save startup settings", "HOST_UNAVAILABLE", error)
            }
        }
    }

    private fun resumeService(call: PluginCall) {
        if (Build.VERSION.SDK_INT >= 33 && getPermissionState("notifications") != PermissionState.GRANTED) {
            requestPermissionForAlias("notifications", call, "resumePermissionResult")
        } else {
            launchResume(call)
        }
    }

    @PermissionCallback
    private fun resumePermissionResult(call: PluginCall) = launchResume(call)

    private fun launchResume(call: PluginCall) {
        try {
            ContextCompat.startForegroundService(context, serviceIntent(NodeHostService.ACTION_RESUME, call))
        } catch (error: Exception) {
            call.reject("Could not resume forwarding. Return to the app and try again", "HOST_UNAVAILABLE", error)
        }
    }

    @PluginMethod
    fun start(call: PluginCall) {
        if (Build.VERSION.SDK_INT >= 33 && getPermissionState("notifications") != PermissionState.GRANTED) {
            requestPermissionForAlias("notifications", call, "notificationPermissionResult")
        } else {
            startService(call)
        }
    }

    @PermissionCallback
    private fun notificationPermissionResult(call: PluginCall) {
        // Android permits a foreground service after notification denial; its task-manager
        // stop control remains available. The service still always supplies a notification.
        startService(call)
    }

    private fun startService(call: PluginCall) {
        try {
            ContextCompat.startForegroundService(context, serviceIntent(NodeHostService.ACTION_START, call))
        } catch (error: Exception) {
            call.reject("Could not start forwarding. Return to the app and try again", "HOST_UNAVAILABLE", error)
        }
    }

    @PluginMethod
    fun stop(call: PluginCall) {
        try {
            context.startService(serviceIntent(NodeHostService.ACTION_STOP, call))
        } catch (error: Exception) {
            call.reject("Could not stop forwarding", "HOST_UNAVAILABLE", error)
        }
    }

    private fun serviceIntent(action: String, call: PluginCall): Intent =
        Intent(context, NodeHostService::class.java).setAction(action).putExtra(
            NodeHostService.EXTRA_RESULT,
            object : ResultReceiver(Handler(Looper.getMainLooper())) {
                override fun onReceiveResult(resultCode: Int, resultData: Bundle?) {
                    if (resultCode == NodeHostService.RESULT_OK) {
                        call.resolve(JSObject(resultData?.getString("info") ?: "{}"))
                    } else {
                        call.reject(resultData?.getString("message") ?: "Local forwarding unavailable",
                            resultData?.getString("code") ?: "HOST_UNAVAILABLE")
                    }
                }
            }
        )

    private fun execute(call: PluginCall, operation: suspend () -> HostInfo) {
        NodeHostRuntime.scope.launch {
            try {
                call.resolve(NodeHostRuntime.json(operation()))
            } catch (error: HostException.Failure) {
                call.reject(error.reason, error.code, error)
            } catch (error: Exception) {
                call.reject("Local forwarding unavailable. Reopen the app", "HOST_UNAVAILABLE", error)
            }
        }
    }
}
