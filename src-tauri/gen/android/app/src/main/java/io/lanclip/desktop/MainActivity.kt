package io.lanclip.desktop

import android.Manifest
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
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
    handleShareIntent(intent)
    requestRuntimePermissionsOnce()
    SyncService.start(this)
    acquireMulticastLock()
  }

  override fun onWindowFocusChanged(hasFocus: Boolean) {
    inputFocused = hasFocus
    super.onWindowFocusChanged(hasFocus)
  }

  override fun onNewIntent(intent: Intent) {
    super.onNewIntent(intent)
    setIntent(intent)
    handleShareIntent(intent)
  }

  private fun handleShareIntent(intent: Intent?) {
    if (intent?.action != Intent.ACTION_SEND) return
    val type = intent.type ?: return
    if (!type.startsWith("text/")) return
    val text = intent.getStringExtra(Intent.EXTRA_TEXT)
    if (text.isNullOrEmpty()) return
    try {
      val manager = getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return
      manager.setPrimaryClip(ClipData.newPlainText("LanClip share", text))
    } catch (_: Exception) {
      // The user can still paste the shared text in LanClip manually.
    }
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

  private fun requestRuntimePermissionsOnce() {
    val needed = mutableListOf<String>()
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
      checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED) {
      needed.add(Manifest.permission.POST_NOTIFICATIONS)
    }
    // Android 16+ local-network protection is opt-in when the permission is declared.
    // Tauri's debug manifest declares it, so ask for it explicitly (targetSdk 36).
    if (Build.VERSION.SDK_INT >= 36 &&
      checkSelfPermission(Manifest.permission.ACCESS_LOCAL_NETWORK) != PackageManager.PERMISSION_GRANTED) {
      needed.add(Manifest.permission.ACCESS_LOCAL_NETWORK)
    }
    if (needed.isEmpty()) return
    val prefs = getSharedPreferences("lanclip_permissions", Context.MODE_PRIVATE)
    val key = needed.joinToString(",")
    if (prefs.getString("asked_permissions", null) == key) return
    prefs.edit().putString("asked_permissions", key).apply()
    requestPermissions(needed.toTypedArray(), 1001)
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