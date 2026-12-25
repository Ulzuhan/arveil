package io.github.ulzuhan.arveil;

import android.app.Activity;
import android.content.Intent;
import android.net.Uri;
import android.os.Bundle;

/** Opens a link the way a tapped link in a text does: from its own task and
 * without FLAG_ACTIVITY_NEW_TASK. Java, because it runs in the test
 * package's own process, where the app's Kotlin library is not present. */
public class LinkCaller extends Activity {
    @Override protected void onCreate(Bundle state) {
        super.onCreate(state);
        if (state == null) {
            startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(getIntent().getStringExtra("link")))
                .setPackage("io.github.ulzuhan.arveil"));
        }
    }
}
