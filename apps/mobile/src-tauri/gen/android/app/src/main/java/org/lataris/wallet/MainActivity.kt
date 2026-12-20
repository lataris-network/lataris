package org.lataris.wallet

import android.os.Bundle
import android.view.View
import android.view.WindowManager
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat

class MainActivity : TauriActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    // The window starts with FLAG_SECURE (no screenshot, screen recording or recent-apps picture), and
    // keeps it until the page says no secret is on screen (ScreenPlugin): every page load turns it on
    // again, and a screen that shows or takes secret material (the recovery words, their check, a
    // restore, a recovery passphrase) turns it on before it is drawn. Only the emulator smoke build
    // never sets it, so the test can take screenshots: the native library says so, from the Cargo
    // feature it was compiled with (`smoke`), never from the build's environment.
    if (!NativeBuild.allowsScreenshots()) {
      window.setFlags(WindowManager.LayoutParams.FLAG_SECURE, WindowManager.LayoutParams.FLAG_SECURE)
    }
    // Android's autofill is off for the whole window, the page's WebView included: with it on, the WebView
    // asks Google's autofill service about the fields of every form it shows (the wallet password's too),
    // over a connection of the app's own. A wallet connects to Lataris nodes only, and an offline signer
    // to nothing (docs/ANDROID.md, "Offline signer"). A password manager therefore cannot fill the wallet
    // password; the fingerprint unlock is the app's own way to spare typing it.
    window.decorView.importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO_EXCLUDE_DESCENDANTS
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    // The page is laid out between the status bar and the navigation bar (and above the keyboard):
    // Android's WebView gives a page no safe-area insets of its own.
    ViewCompat.setOnApplyWindowInsetsListener(findViewById(android.R.id.content)) { view, insets ->
      val bars = insets.getInsets(
        WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout() or WindowInsetsCompat.Type.ime()
      )
      view.setPadding(bars.left, bars.top, bars.right, bars.bottom)
      WindowInsetsCompat.CONSUMED
    }
  }

  // The RandomX caches (256 MiB each) are given back when the app stays off the screen (src/pow.rs).
  override fun onResume() {
    super.onResume()
    NativeBuild.onScreen(true)
  }

  override fun onPause() {
    NativeBuild.onScreen(false)
    super.onPause()
  }
}

/** What the app's native library was compiled as. */
object NativeBuild {
  init {
    System.loadLibrary("lataris_mobile_lib")
  }

  /** True only in the emulator smoke build (the library's `smoke` Cargo feature). */
  @JvmStatic external fun allowsScreenshots(): Boolean

  /** The activity came on the screen or left it: the library gives its RandomX caches back after a while away. */
  @JvmStatic external fun onScreen(visible: Boolean)
}
