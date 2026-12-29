package se.blankfors.zink

import android.app.NotificationManager
import android.content.Intent
import android.os.Bundle
import androidx.activity.enableEdgeToEdge
import com.google.firebase.messaging.FirebaseMessaging

class MainActivity : TauriActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    Notifications.start(this)
    super.onCreate(savedInstanceState)
    // A restored Activity gets its old intent again.
    if (savedInstanceState == null) Notifications.opened(intent)
    // The push token (project 14): fetched on every launch, since
    // `onNewToken` only fires when it changes.
    FirebaseMessaging.getInstance().token.addOnSuccessListener {
      PushRegistration.tokenIs(this, it)
    }
    // The foreground service that used to keep the process alive is gone
    // (push-wake.md §5); take its channel out of an upgraded install's
    // notification settings. A no-op where it never existed.
    getSystemService(NotificationManager::class.java).deleteNotificationChannel("zink-delivery")
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    Notifications.opened(intent)
  }
}
