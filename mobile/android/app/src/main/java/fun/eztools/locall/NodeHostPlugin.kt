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

@CapacitorPlugin(
    name = "NodeHost",
    permissions = [Permission(alias = "notifications", strings = [Manifest.permission.POST_NOTIFICATIONS])]
)
class NodeHostPlugin : Plugin() {
    @PluginMethod
    fun initialize(call: PluginCall) {
        if (Build.VERSION.SDK_INT >= 33 && getPermissionState("notifications") != PermissionState.GRANTED) {
            requestPermissionForAlias("notifications", call, "resumePermissionResult")
        } else {
            resume(call)
        }
    }

    @PermissionCallback
    private fun resumePermissionResult(call: PluginCall) = resume(call)

    @PluginMethod
    fun resume(call: PluginCall) {
        try {
            ContextCompat.startForegroundService(context, serviceIntent(call))
        } catch (error: Exception) {
            call.reject("Could not resume forwarding. Return to the app and try again", "HOST_UNAVAILABLE", error)
        }
    }

    private fun serviceIntent(call: PluginCall): Intent =
        Intent(context, NodeHostService::class.java).setAction(NodeHostService.ACTION_RESUME).putExtra(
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
}
