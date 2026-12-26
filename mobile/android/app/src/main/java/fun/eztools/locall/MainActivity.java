package fun.eztools.locall;

import android.content.Intent;
import android.os.Bundle;
import android.util.Log;
import androidx.core.content.ContextCompat;
import com.getcapacitor.BridgeActivity;

public class MainActivity extends BridgeActivity {
    @Override
    public void onCreate(Bundle savedInstanceState) {
        registerPlugin(NodeHostPlugin.class);
        super.onCreate(savedInstanceState);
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
