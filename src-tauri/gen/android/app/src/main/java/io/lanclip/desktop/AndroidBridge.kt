package io.lanclip.desktop

import android.content.ClipData
import android.content.ClipDescription
import android.content.ClipboardManager
import android.content.Context
import android.net.Uri
import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Base64
import androidx.core.content.FileProvider
import org.json.JSONObject
import java.io.File
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** Small synchronous JNI facade used by crates/platform/src/android.rs. */
object AndroidBridge {
    private const val SECRETS_PREFS = "lanclip_secrets"
    private const val KEY_ALIAS = "lanclip.secrets.v1"
    private const val GCM_TAG_BITS = 128

    @JvmStatic
    fun snapshot(context: Context): String? {
        if (!MainActivity.inputFocused) return null
        val manager = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return null
        val clip = try { manager.primaryClip } catch (_: Exception) { return null }
            ?: return JSONObject().put("sensitive", false).toString()
        val description = clip.description
        val sensitive = description.extras?.getBoolean(ClipDescription.EXTRA_IS_SENSITIVE, false) ?: false
        val result = JSONObject()
        result.put("sensitive", sensitive)
        if (sensitive) return result.toString()
        val files = org.json.JSONArray()
        var textValue: String? = null
        for (index in 0 until clip.itemCount) {
            val item = clip.getItemAt(index)
            val uri = item.uri
            if (uri != null) {
                ownFileFromUri(context, uri)?.let { files.put(it) }
                continue
            }
            val text = try { item.coerceToText(context)?.toString() } catch (_: Exception) { null }
            if (textValue == null && !text.isNullOrEmpty()) textValue = text
        }
        if (files.length() > 0) {
            result.put("files", files)
        } else if (textValue != null) {
            result.put("text", textValue)
        }
        return result.toString()
    }

    /** Reverses our own FileProvider URI back to the private path for the clipboard round trip. */
    private fun ownFileFromUri(context: Context, uri: Uri): String? {
        if (uri.authority != context.packageName + ".fileprovider") return null
        val segments = uri.pathSegments
        if (segments.size < 2 || segments[0] != "inbox") return null
        val root = File(context.filesDir, "Inbox").canonicalFile
        val candidate = File(root, segments.drop(1).joinToString(File.separator)).canonicalFile
        val prefix = root.path + File.separator
        if (!candidate.path.startsWith(prefix) || !candidate.exists()) return null
        return candidate.path
    }

    @JvmStatic
    fun writeText(context: Context, text: String): Boolean = try {
        val manager = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return false
        manager.setPrimaryClip(ClipData.newPlainText("LanClip", text))
        true
    } catch (_: Exception) {
        false
    }

    @JvmStatic
    fun writeFiles(context: Context, paths: Array<String>): Boolean = try {
        val manager = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return false
        if (paths.isEmpty()) return false
        val uris: List<Uri> = paths.map { path ->
            FileProvider.getUriForFile(context, context.packageName + ".fileprovider", File(path))
        }
        val clip = ClipData.newUri(context.contentResolver, "LanClip", uris.first())
        for (uri in uris.drop(1)) clip.addItem(ClipData.Item(uri))
        manager.setPrimaryClip(clip)
        true
    } catch (_: Exception) {
        false
    }

    @JvmStatic
    fun getSecret(context: Context, account: String): String? = try {
        val stored = context.getSharedPreferences(SECRETS_PREFS, Context.MODE_PRIVATE)
            .getString(account, null) ?: return null
        val raw = Base64.decode(stored, Base64.NO_WRAP)
        if (raw.size <= 12) return null
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, getOrCreateSecretKey(), GCMParameterSpec(GCM_TAG_BITS, raw, 0, 12))
        String(cipher.doFinal(raw, 12, raw.size - 12), Charsets.UTF_8)
    } catch (_: Exception) {
        null
    }

    @JvmStatic
    fun storeSecret(context: Context, account: String, value: String): Boolean = try {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, getOrCreateSecretKey())
        val encrypted = cipher.doFinal(value.toByteArray(Charsets.UTF_8))
        val combined = cipher.iv + encrypted
        context.getSharedPreferences(SECRETS_PREFS, Context.MODE_PRIVATE)
            .edit().putString(account, Base64.encodeToString(combined, Base64.NO_WRAP)).commit()
    } catch (_: Exception) {
        false
    }

    @JvmStatic
    fun deleteSecret(context: Context, account: String): Boolean =
        context.getSharedPreferences(SECRETS_PREFS, Context.MODE_PRIVATE).edit().remove(account).commit()

    private fun getOrCreateSecretKey(): SecretKey {
        val keyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (keyStore.getKey(KEY_ALIAS, null) as? SecretKey)?.let { return it }
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        generator.init(
            KeyGenParameterSpec.Builder(
                KEY_ALIAS,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .build()
        )
        return generator.generateKey()
    }
}