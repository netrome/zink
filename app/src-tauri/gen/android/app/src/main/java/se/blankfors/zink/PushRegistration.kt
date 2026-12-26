package se.blankfors.zink

import android.content.Context
import java.io.File

/**
 * This device's wake URL (project 14): the push gateway's address with
 * the FCM token in its path. The Rust client hands it to every relay it
 * registers with, and a relay POSTs it, empty, when mail sits undrained.
 *
 * The URL is kept in a file as well as handed to the running client: a
 * process started by a push has no Activity to fetch the token, and must
 * know the URL before it registers anywhere.
 */
object PushRegistration {
  init {
    // The Activity loads the same library; a second load is a no-op.
    System.loadLibrary("zink_app_lib")
  }

  /** The current FCM token, as Firebase last reported it. */
  fun tokenIs(context: Context, token: String) {
    val wakeUrl = context.getString(R.string.zink_push_gateway).trimEnd('/') + "/fcm/" + token
    try {
      File(context.dataDir, "wake-url").writeText(wakeUrl)
    } catch (_: Exception) {}
    wakeUrlChanged(context.dataDir.absolutePath, wakeUrl)
  }

  /** Tells the client; it registers again if the URL is new to it. */
  private external fun wakeUrlChanged(dataDir: String, wakeUrl: String)
}
