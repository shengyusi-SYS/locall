package fun.eztools.locall;

import android.content.Intent;
import android.os.Bundle;
import android.util.Log;
import androidx.core.content.ContextCompat;
import com.getcapacitor.BridgeActivity;

public class MainActivity extends BridgeActivity {
    private static boolean isShare(Intent intent) {
        return intent != null && (Intent.ACTION_SEND.equals(intent.getAction())
            || Intent.ACTION_SEND_MULTIPLE.equals(intent.getAction()));
    }

    @Override
    public void onCreate(Bundle savedInstanceState) {
        // Capacitor caches the launch URI and forwards the launch intent to every plugin.
        Intent launch = getIntent();
        if (isShare(launch)) setIntent(new Intent(Intent.ACTION_MAIN));
        registerPlugin(NodeHostPlugin.class);
        super.onCreate(savedInstanceState);
        if (isShare(launch)) onNewIntent(launch);
    }

    @Override
    protected void onNewIntent(Intent intent) {
        if (isShare(intent)) {
            // The share plugin copies attached streams to disk. Only text is needed by the inbox.
            CharSequence text = intent.getCharSequenceExtra(Intent.EXTRA_TEXT);
            if (text == null || text.length() == 0) return;
            intent = new Intent(Intent.ACTION_SEND).setType("text/plain")
                .putExtra(Intent.EXTRA_TEXT, text.toString());
        }
        super.onNewIntent(intent);
    }

    @Override
    public void onStart() {
        super.onStart();
        try {
            ContextCompat.startForegroundService(this,
                new Intent(this, NodeHostService.class).setAction(NodeHostService.ACTION_RESUME));
        } catch (RuntimeException error) {
            Log.w("Locall", "Could not resume forwarding", error);
        }
    }
}
