package org.lataris.miner

import android.os.Bundle
import android.util.Log
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat
import androidx.webkit.ProxyConfig
import androidx.webkit.ProxyController
import androidx.webkit.WebViewFeature

class MainActivity : TauriActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    // The WebView is cut off from the network before it exists, as in the wallet app (docs/ANDROID.md, "What the
    // app connects to"): the page's files come from the app and its calls are the app's own, and left alone the
    // WebView asks Google's autofill service about the fields of every form it shows, the payout address's included.
    // Only the miner's own code connects, to the node it mines on.
    cutTheWebViewOffTheNetwork()
    enableEdgeToEdge()
    super.onCreate(savedInstanceState)
    // The page is laid out between the status bar and the navigation bar (and above the keyboard): Android's WebView
    // gives a page no safe-area insets of its own.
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
}
