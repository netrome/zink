package se.blankfors.zink

import android.os.Process
import android.os.SystemClock
import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage
import org.json.JSONObject

/**
 * The push wake (project 14, docs/design/push-wake.md). FCM starts this
 * service when the push gateway forwards a relay's wake, with or without
 * the rest of the app running. The push carries nothing: the Rust client
 * drains the mailboxes, decrypts locally and says which notifications to
 * post.
 */
class WakeService : FirebaseMessagingService() {
  override fun onNewToken(token: String) {
    PushRegistration.tokenIs(this, token)
  }

  override fun onMessageReceived(message: RemoteMessage) {
    val arrived = SystemClock.elapsedRealtime()
    // Small when this push is what started the process.
    val processAgeMs = arrived - Process.getStartElapsedRealtime()
    val transitMs = System.currentTimeMillis() - message.sentTime
    Notifications.start(this)
    val report = JSONObject(wake(dataDir.absolutePath))
    val drainMs = SystemClock.elapsedRealtime() - arrived

    val notifications = report.getJSONArray("notifications")
    for (i in 0 until notifications.length()) {
      val notification = notifications.getJSONObject(i)
      Notifications.post(
        notification.getString("title"),
        notification.getString("body"),
        notification.getString("conversation"),
      )
    }
    val failed = !report.isNull("error")
    if (failed) {
      // A relay asked for this wake because mail is waiting, and it could
      // not be fetched in time. Say so without content, which is all that
      // is known here.
      Notifications.post("zink", "New messages", null)
    }

    // The slower work, once the notifications are up.
    settle()
    val totalMs = SystemClock.elapsedRealtime() - arrived

    val outcome =
      if (failed) "FAILED: ${report.getString("error")}" else "${report.getInt("received")} msgs"
    // Priority 1 is high, 2 is normal: a delivered priority below the
    // original means Google deprioritised the push.
    val summary =
      "wake: $outcome · drain $drainMs ms · total $totalMs ms · process age $processAgeMs ms" +
        " · app running ${report.getBoolean("app_running")} · transit $transitMs ms" +
        " · priority ${message.originalPriority}→${message.priority}"
    // Shown on the app's Diagnostics page.
    diagLog(summary)
  }

  /**
   * Drains the mailboxes and returns the wake report as JSON: what to
   * notify, or why it failed (src/wake.rs). Answers within 10 seconds.
   */
  private external fun wake(dataDir: String): String

  /** Heals what `wake` drained, within what is left of the wake's time. */
  private external fun settle()

  companion object {
    init {
      // The Activity loads the same library; a second load is a no-op.
      System.loadLibrary("zink_app_lib")
    }
  }
}
