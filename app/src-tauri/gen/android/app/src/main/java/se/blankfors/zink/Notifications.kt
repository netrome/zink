package se.blankfors.zink

import android.annotation.SuppressLint
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.os.SystemClock
import androidx.annotation.Keep

/**
 * Message notifications, and what a tap on one opens. Every one is posted
 * here, by a push wake and by the running app alike: Tauri's plugin loses
 * the notification's data before the tap, and with it which chat it was.
 */
// Holds the application context, which lives as long as the process.
@SuppressLint("StaticFieldLeak")
object Notifications {
  /** The channel's id: Tauri's plugin created it first, under this name. */
  private const val MESSAGES = "default"

  /** The intent extra naming the conversation, as hex. */
  private const val CHAT = "chat"

  private lateinit var app: Context

  init {
    // The Activity loads the same library; a second load is a no-op.
    System.loadLibrary("zink_app_lib")
  }

  /** Has to come before anything posts. Again is harmless. */
  fun start(context: Context) {
    app = context.applicationContext
    attach(app)
  }

  /** Without a `conversation`, a tap only opens the app. Rust calls this. */
  @Keep
  fun post(title: String, body: String, conversation: String?) {
    val manager = app.getSystemService(NotificationManager::class.java)
    manager.createNotificationChannel(
      NotificationChannel(MESSAGES, "Default", NotificationManager.IMPORTANCE_DEFAULT)
    )
    // Distinct per notification, so one never replaces another; and as the
    // request code, so none opens another's chat.
    val id = (SystemClock.elapsedRealtimeNanos() and 0x7fffffff).toInt()
    val open =
      PendingIntent.getActivity(
        app,
        id,
        Intent(app, MainActivity::class.java).putExtra(CHAT, conversation),
        PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
      )
    val notification =
      Notification.Builder(app, MESSAGES)
        .setContentTitle(title)
        .setContentText(body)
        .setSmallIcon(R.mipmap.ic_launcher)
        .setContentIntent(open)
        .setAutoCancel(true)
        .build()
    manager.notify(id, notification)
  }

  /** The Activity was started, or brought forward, by `intent`. */
  fun opened(intent: Intent) {
    // Reopened from the recent apps, an Activity gets its old intent again.
    if (intent.flags and Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY != 0) return
    intent.getStringExtra(CHAT)?.let { chatTapped(it) }
  }

  /**
   * Hands this object to Rust, for `post`, and the application context,
   * which iroh reads the network's DNS servers through.
   */
  private external fun attach(context: Context)

  /** Tells the UI, now or once it is up. */
  private external fun chatTapped(conversation: String)
}
