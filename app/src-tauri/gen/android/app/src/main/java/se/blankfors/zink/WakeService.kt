package se.blankfors.zink

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Intent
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
    val report = JSONObject(wake(dataDir.absolutePath))
    val drainMs = SystemClock.elapsedRealtime() - arrived

    val notifications = report.getJSONArray("notifications")
    for (i in 0 until notifications.length()) {
      val notification = notifications.getJSONObject(i)
      postMessage(notification.getString("title"), notification.getString("body"))
    }
    val failed = !report.isNull("error")
    if (failed) {
      // A relay asked for this wake because mail is waiting, and it could
      // not be fetched in time. Say so without content, which is all that
      // is known here.
      postMessage("zink", "New messages")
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
    diagLog(summary)
    if (BuildConfig.DEBUG) postDiagnostics(summary)
  }

  private fun postMessage(title: String, body: String) {
    val manager = getSystemService(NotificationManager::class.java)
    // The channel the app's own notifications use (the Tauri notification
    // plugin's default), so a message looks the same whichever path
    // posted it and the user has one setting for both.
    manager.createNotificationChannel(
      NotificationChannel(MESSAGES, "Default", NotificationManager.IMPORTANCE_DEFAULT)
    )
    val open =
      PendingIntent.getActivity(
        this,
        0,
        Intent(this, MainActivity::class.java),
        PendingIntent.FLAG_IMMUTABLE,
      )
    val notification =
      Notification.Builder(this, MESSAGES)
        .setContentTitle(title)
        .setContentText(body)
        .setSmallIcon(R.mipmap.ic_launcher)
        .setContentIntent(open)
        .setAutoCancel(true)
        .build()
    manager.notify(nextId(), notification)
  }

  /** Debug builds only: each wake's timings, readable without a cable. */
  private fun postDiagnostics(summary: String) {
    val manager = getSystemService(NotificationManager::class.java)
    manager.createNotificationChannel(
      NotificationChannel(DIAGNOSTICS, "Wake diagnostics", NotificationManager.IMPORTANCE_LOW)
    )
    val notification =
      Notification.Builder(this, DIAGNOSTICS)
        .setContentTitle("zink wake")
        .setContentText(summary)
        .setStyle(Notification.BigTextStyle().bigText(summary))
        .setSmallIcon(R.mipmap.ic_launcher)
        .build()
    manager.notify(nextId(), notification)
  }

  /** Distinct per notification, so one never replaces another. */
  private fun nextId(): Int = (SystemClock.elapsedRealtimeNanos() and 0x7fffffff).toInt()

  /**
   * Drains the mailboxes and returns the wake report as JSON: what to
   * notify, or why it failed (src/wake.rs). Answers within 10 seconds.
   */
  private external fun wake(dataDir: String): String

  /** Heals what `wake` drained, within what is left of the wake's time. */
  private external fun settle()

  companion object {
    private const val MESSAGES = "default"
    private const val DIAGNOSTICS = "zink-wake-diagnostics"

    init {
      // The Activity loads the same library; a second load is a no-op.
      System.loadLibrary("zink_app_lib")
    }
  }
}
