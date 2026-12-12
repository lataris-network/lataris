package org.lataris.wallet

import android.app.Activity
import android.content.pm.PackageManager
import android.os.Build
import android.provider.Settings
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.KeyProperties
import android.util.Base64
import androidx.biometric.BiometricManager
import androidx.biometric.BiometricManager.Authenticators.BIOMETRIC_STRONG
import androidx.biometric.BiometricPrompt
import androidx.core.content.ContextCompat
import androidx.fragment.app.FragmentActivity
import app.tauri.annotation.Command
import app.tauri.annotation.InvokeArg
import app.tauri.annotation.TauriPlugin
import app.tauri.plugin.Invoke
import app.tauri.plugin.JSObject
import app.tauri.plugin.Plugin
import java.security.KeyStore
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

// Biometric unlock's phone side (docs/ANDROID.md, "Biometric unlock"): the sensor, one Keystore key and the
// prompt. The rules (when it may be used, what turns it off) and the sealed password are the native library's
// (src/biometric.rs); it calls these commands, the page never does. The key is AES-256-GCM in the Android
// Keystore (StrongBox when the phone has one), usable only after a strong biometric for each operation, and
// invalidated by Android when a fingerprint or face is added. The opened password goes back to the library.

/** The words that do not depend on Android: how the sensor and a prompt's ending are named for the library. */
object BiometricRules {
  /**
   * A face (or iris) that recognises the person passively must still be confirmed with a tap, so that a phone
   * pointed at its owner's face does not unlock the wallet for a page that opened the prompt.
   */
  const val CONFIRMATION_REQUIRED = true

  /** `BiometricManager.canAuthenticate(BIOMETRIC_STRONG)` as the library names it. */
  fun sensor(canAuthenticate: Int): String = when (canAuthenticate) {
    BiometricManager.BIOMETRIC_SUCCESS -> "strong"
    BiometricManager.BIOMETRIC_ERROR_NONE_ENROLLED -> "none_enrolled"
    else -> "unavailable"
  }

  /** A prompt's error `code` as the library names it; `stoppedByApp`: the app closed it at the failures allowed. */
  fun ending(code: Int, stoppedByApp: Boolean): String = when (code) {
    BiometricPrompt.ERROR_LOCKOUT, BiometricPrompt.ERROR_LOCKOUT_PERMANENT -> "lockout"
    BiometricPrompt.ERROR_CANCELED -> if (stoppedByApp) "too_many" else "cancelled"
    BiometricPrompt.ERROR_USER_CANCELED, BiometricPrompt.ERROR_NEGATIVE_BUTTON -> "cancelled"
    else -> "failed"
  }
}

/** Failed attempts in one prompt; [failed] says when the last one allowed is reached. */
class FailureCounter(private val allowed: Int) {
  var count = 0
    private set

  /** One more failed attempt: true when no more are allowed (the prompt is then closed). */
  fun failed(): Boolean {
    count += 1
    return count >= allowed
  }
}

@InvokeArg
class SealArgs {
  lateinit var secret: String
  lateinit var title: String
  lateinit var cancel: String
}

@InvokeArg
class OpenArgs {
  lateinit var iv: String
  lateinit var data: String
  var failuresLeft: Int = 0
  lateinit var title: String
  lateinit var cancel: String
}

/** The one Keystore key. */
private object UnlockKey {
  const val ALIAS = "org.lataris.wallet.biometric-unlock"
  const val TRANSFORMATION = "AES/GCM/NoPadding"

  private fun store(): KeyStore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }

  fun exists(): Boolean = runCatching { store().containsAlias(ALIAS) }.getOrDefault(false)

  fun delete() {
    runCatching { store().deleteEntry(ALIAS) }
  }

  /** The key, or null when there is none (Android also deletes it when the screen lock is removed). */
  fun get(): SecretKey? = runCatching { store().getKey(ALIAS, null) as? SecretKey }.getOrNull()

  /** A new key, in StrongBox when the phone has one. */
  fun create(activity: Activity) {
    delete()
    val strongBox = Build.VERSION.SDK_INT >= Build.VERSION_CODES.P &&
      activity.packageManager.hasSystemFeature(PackageManager.FEATURE_STRONGBOX_KEYSTORE)
    try {
      generate(strongBox)
    } catch (e: Exception) {
      if (!strongBox) throw e
      generate(false)
    }
  }

  private fun generate(strongBox: Boolean) {
    val spec = KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
      .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
      .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
      .setKeySize(256)
      .setUserAuthenticationRequired(true)
      .setInvalidatedByBiometricEnrollment(true)
    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
      // A strong biometric for every use (timeout 0). Before Android 11 an auth-bound key without a validity
      // duration is already per use, and only a biometric CryptoObject can authorise it.
      spec.setUserAuthenticationParameters(0, KeyProperties.AUTH_BIOMETRIC_STRONG)
    }
    if (strongBox && Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) spec.setIsStrongBoxBacked(true)
    KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").run {
      init(spec.build())
      generateKey()
    }
  }
}

@TauriPlugin
class BiometricPlugin(private val activity: Activity) : Plugin(activity) {
  private fun ending(outcome: String, failures: Int = 0): JSObject =
    JSObject().put("outcome", outcome).put("failures", failures)

  private fun failed(message: String?, failures: Int = 0): JSObject =
    ending("failed", failures).put("message", message ?: "unknown")

  private fun b64(bytes: ByteArray): String = Base64.encodeToString(bytes, Base64.NO_WRAP)

  /** The sensor (`strong`, `none_enrolled`, `unavailable`) and whether the key exists. */
  @Command
  fun status(invoke: Invoke) {
    val can = BiometricManager.from(activity).canAuthenticate(BIOMETRIC_STRONG)
    invoke.resolve(
      JSObject()
        .put("sensor", BiometricRules.sensor(can))
        .put("has_key", UnlockKey.exists())
        .put("boot_count", bootCount()),
    )
  }

  /**
   * Android's boot count: it changes at every restart, so the library asks for the password again after one even
   * when the clocks were set to look the same. -1 when the phone does not say.
   */
  private fun bootCount(): Int =
    runCatching { Settings.Global.getInt(activity.contentResolver, Settings.Global.BOOT_COUNT) }.getOrDefault(-1)

  /** A new key, then `secret` sealed with it after a prompt: `{iv, data}` (base64). */
  @Command
  fun seal(invoke: Invoke) {
    val args = invoke.parseArgs(SealArgs::class.java)
    val cipher = try {
      UnlockKey.create(activity)
      Cipher.getInstance(UnlockKey.TRANSFORMATION).apply { init(Cipher.ENCRYPT_MODE, UnlockKey.get()) }
    } catch (e: Exception) {
      UnlockKey.delete()
      invoke.resolve(failed(e.message))
      return
    }
    prompt(invoke, args.title, args.cancel, cipher, MAX_FAILURES) { c ->
      val secret = args.secret.toByteArray(Charsets.UTF_8)
      try {
        val data = c.doFinal(secret)
        JSObject().put("iv", b64(c.iv)).put("data", b64(data))
      } finally {
        secret.fill(0)
      }
    }
  }

  /** The sealed password opened after a prompt, which closes itself after `failuresLeft` failed attempts. */
  @Command
  fun open(invoke: Invoke) {
    val args = invoke.parseArgs(OpenArgs::class.java)
    val key = UnlockKey.get()
    if (key == null) {
      // Deleted by Android (the screen lock was removed): the sealed password cannot be opened again.
      invoke.resolve(ending("invalidated"))
      return
    }
    val cipher = try {
      Cipher.getInstance(UnlockKey.TRANSFORMATION).apply {
        init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, Base64.decode(args.iv, Base64.NO_WRAP)))
      }
    } catch (e: KeyPermanentlyInvalidatedException) {
      invoke.resolve(ending("invalidated"))
      return
    } catch (e: Exception) {
      invoke.resolve(failed(e.message))
      return
    }
    prompt(invoke, args.title, args.cancel, cipher, args.failuresLeft) { c ->
      val opened = c.doFinal(Base64.decode(args.data, Base64.NO_WRAP))
      try {
        String(opened, Charsets.UTF_8)
      } finally {
        opened.fill(0)
      }
    }
  }

  /** Delete the key. */
  @Command
  fun forget(invoke: Invoke) {
    UnlockKey.delete()
    invoke.resolve(JSObject())
  }

  /**
   * Show the prompt for `cipher` (strong biometrics only, no device PIN: the password is the other way in), and
   * answer `invoke` once with how it ended; on success `value` is what `use` made with the authorised cipher.
   */
  private fun prompt(invoke: Invoke, title: String, cancel: String, cipher: Cipher, allowed: Int, use: (Cipher) -> Any) {
    activity.runOnUiThread {
      val counter = FailureCounter(allowed)
      var stoppedByApp = false
      var answered = false
      fun answer(o: JSObject) {
        if (!answered) {
          answered = true
          invoke.resolve(o)
        }
      }
      val host = activity as? FragmentActivity
      if (host == null) {
        answer(failed("the activity cannot show a prompt"))
        return@runOnUiThread
      }
      lateinit var shown: BiometricPrompt
      shown = BiometricPrompt(host, ContextCompat.getMainExecutor(activity), object : BiometricPrompt.AuthenticationCallback() {
        override fun onAuthenticationSucceeded(result: BiometricPrompt.AuthenticationResult) {
          val c = result.cryptoObject?.cipher
          if (c == null) {
            answer(failed("no cipher after the prompt", counter.count))
            return
          }
          try {
            answer(ending("done", counter.count).put("value", use(c)))
          } catch (e: Exception) {
            answer(failed(e.message, counter.count))
          }
        }

        override fun onAuthenticationFailed() {
          if (counter.failed()) {
            stoppedByApp = true
            shown.cancelAuthentication()
          }
        }

        override fun onAuthenticationError(errorCode: Int, errString: CharSequence) {
          val o = ending(BiometricRules.ending(errorCode, stoppedByApp), counter.count)
          answer(if (o.getString("outcome") == "failed") failed(errString.toString(), counter.count) else o)
        }
      })
      if (allowed <= 0) {
        answer(ending("too_many"))
        return@runOnUiThread
      }
      val info = BiometricPrompt.PromptInfo.Builder()
        .setTitle(title)
        .setNegativeButtonText(cancel)
        .setAllowedAuthenticators(BIOMETRIC_STRONG)
        .setConfirmationRequired(BiometricRules.CONFIRMATION_REQUIRED)
        .build()
      try {
        shown.authenticate(info, BiometricPrompt.CryptoObject(cipher))
      } catch (e: Exception) {
        answer(failed(e.message))
      }
    }
  }

  private companion object {
    /** Failed attempts allowed while turning it on (the library counts only those of unlocking). */
    const val MAX_FAILURES = 5
  }
}
