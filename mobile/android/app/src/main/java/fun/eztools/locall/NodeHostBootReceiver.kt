package `fun`.eztools.locall

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.util.Log
import androidx.core.content.ContextCompat
import kotlinx.coroutines.launch

/** Reads the core's saved preference without launching an Activity or forwarding. */
class NodeHostBootReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent?) {
        if (intent?.action != Intent.ACTION_BOOT_COMPLETED) return
        val pending = goAsync()
        NodeHostRuntime.scope.launch {
            try {
                if (NodeHostRuntime.startOnBoot(context)) {
                    ContextCompat.startForegroundService(context,
                        Intent(context, NodeHostService::class.java).setAction(NodeHostService.ACTION_RESUME))
                }
            } catch (error: Exception) {
                Log.w("Locall", "Could not resume after system startup", error)
            } finally {
                pending.finish()
            }
        }
    }
}
