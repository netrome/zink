package se.blankfors.zink

import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.os.PowerManager
import android.provider.Settings
import androidx.activity.enableEdgeToEdge
import com.google.firebase.messaging.FirebaseMessaging

class MainActivity : TauriActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    // Keep the process (and its Rust subscription loops) alive when the
    // activity is backgrounded. Starting an FGS is allowed here — the app
    // is in the foreground during onCreate.
    startForegroundService(Intent(this, DeliveryService::class.java))
    requestBatteryExemption()
    // The push token (project 14): fetched on every launch, since
    // `onNewToken` only fires when it changes.
    FirebaseMessaging.getInstance().token.addOnSuccessListener {
      PushRegistration.tokenIs(this, it)
    }
  }

  /**
   * Doze throttles background network for optimized apps; connection-based
   * delivery without a push service needs the exemption (the Signal/Molly
   * pattern — live-delivery.md §5). One system prompt, remembered.
   */
  private fun requestBatteryExemption() {
    val power = getSystemService(PowerManager::class.java)
    val granted = power.isIgnoringBatteryOptimizations(packageName)
    // C4c-i: the single most likely reason background delivery dies is
    // this exemption not actually being in effect — log it every launch.
    diagLog("battery exemption granted: $granted")
    if (!granted) {
      startActivity(
        Intent(
          Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
          Uri.parse("package:$packageName"),
        )
      )
    }
  }
}
