package se.blankfors.zink

import android.app.NotificationManager
import android.os.Bundle
import androidx.activity.enableEdgeToEdge
import com.google.firebase.messaging.FirebaseMessaging

class MainActivity : TauriActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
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
}
