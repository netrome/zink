package se.blankfors.zink

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.os.Process
import android.os.SystemClock
import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage
import java.io.File
import org.json.JSONObject

/**
 * The push wake (project 14). FCM starts this service when the push
 * gateway forwards a relay's wake, with or without the rest of the app
 * running. The push carries nothing: the Rust client drains the mailboxes,
 * decrypts locally and says which notifications to post.
 *
 * S3 spike: every wake also logs its timings and posts them on a
 * "Wake diagnostics" channel, and the token is written to logcat.
 */
class WakeService : FirebaseMessagingService() {
  override fun onNewToken(token: String) {
    savePushToken(token)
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

    val outcome =
      if (report.isNull("error")) "${report.getInt("received")} msgs"
      else "FAILED: ${report.getString("error")}"
    // Priority 1 is high, 2 is normal: a delivered priority below the
    // original means Google deprioritised the push.
    val summary =
      "wake: $outcome · drain $drainMs ms · process age $processAgeMs ms" +
        " · app running ${report.getBoolean("app_running")} · transit $transitMs ms" +
        " · priority ${message.originalPriority}→${message.priority}"
    diagLog(summary)
    postDiagnostics(summary)
  }

  private fun postMessage(title: String, body: String) {
    val manager = getSystemService(NotificationManager::class.java)
    manager.createNotificationChannel(
      NotificationChannel(MESSAGES, "Messages", NotificationManager.IMPORTANCE_HIGH)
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

  /** Drains the mailboxes; returns the wake report as JSON (src/wake.rs). */
  private external fun wake(dataDir: String): String

  companion object {
    private const val MESSAGES = "zink-messages"
    private const val DIAGNOSTICS = "zink-wake-diagnostics"

    init {
      // The Activity loads the same library; a second load is a no-op.
      System.loadLibrary("zink_app_lib")
    }
  }
}

/**
 * Keeps the current FCM token where the Rust side can read it when it
 * builds this device's wake URL, and (S3 spike) prints it to logcat.
 */
fun Context.savePushToken(token: String) {
  try {
    File(dataDir, "fcm-token").writeText(token)
  } catch (_: Exception) {}
  diagLog("fcm token: $token")
}
