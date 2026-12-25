package io.lanclip.desktop

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.net.wifi.WifiManager
import android.os.Build
import android.os.Bundle
import androidx.activity.enableEdgeToEdge

class MainActivity : TauriActivity() {
  private var multicastLock: WifiManager.MulticastLock? = null

  override fun onCreate(savedInstanceState: Bundle?) {
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    requestNotificationPermissionOnce()
    SyncService.start(this)
    acquireMulticastLock()
  }

  override fun onWindowFocusChanged(hasFocus: Boolean) {
    inputFocused = hasFocus
    super.onWindowFocusChanged(hasFocus)
  }

  override fun onPause() {
    inputFocused = false
    super.onPause()
  }

  override fun onDestroy() {
    multicastLock?.release()
    multicastLock = null
    super.onDestroy()
  }

  private fun requestNotificationPermissionOnce() {
    if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
    if (checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED) return
    val prefs = getSharedPreferences("lanclip_permissions", Context.MODE_PRIVATE)
    if (prefs.getBoolean("notification_asked", false)) return
    prefs.edit().putBoolean("notification_asked", true).apply()
    requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), 1001)
  }

  private fun acquireMulticastLock() {
    try {
      val wifi = applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager ?: return
      val lock = wifi.createMulticastLock("lanclip-mdns")
      lock.setReferenceCounted(false)
      lock.acquire()
      multicastLock = lock
    } catch (_: Exception) {
      // Discovery falls back to UDP broadcast and manual addresses.
    }
  }

  companion object {
    @Volatile var inputFocused: Boolean = false
  }
}
