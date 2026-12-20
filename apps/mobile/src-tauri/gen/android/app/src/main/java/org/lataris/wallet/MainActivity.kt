package org.lataris.wallet

import android.os.Bundle
import android.util.Log
import android.view.WindowManager
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.webkit.ProxyConfig
import androidx.webkit.ProxyController
import androidx.webkit.WebViewFeature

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
    // The WebView is cut off from the network before it exists: every request it would make itself is sent
    // to a proxy address on this phone where nothing listens, and fails there. The page needs none: its
    // files come from the app (the WebView client answers them) and it talks to the wallet through the
    // app's own channel. Without this the WebView asks Google's autofill service about the fields of every
    // form it shows (content-autofill.googleapis.com, seen in the emulator test), over a connection of the
    // app's own. Only the light client connects, to Lataris nodes, and an offline signer connects to
    // nothing (docs/ANDROID.md, "What the app connects to").
    cutTheWebViewOffTheNetwork()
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

  /**
   * Every request of the WebView's own goes to 127.0.0.1:9, where nothing listens, with no direct way as a
   * second choice. A WebView too old to take a proxy (before version 72) is left as it is, and the log says so.
   */
  private fun cutTheWebViewOffTheNetwork() {
    if (!WebViewFeature.isFeatureSupported(WebViewFeature.PROXY_OVERRIDE)) {
      Log.w("lataris", "this WebView takes no proxy: its own requests are not blocked")
      return
    }
    val nowhere = ProxyConfig.Builder().addProxyRule("127.0.0.1:9").build()
    ProxyController.getInstance().setProxyOverride(nowhere, { it.run() }, {})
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
