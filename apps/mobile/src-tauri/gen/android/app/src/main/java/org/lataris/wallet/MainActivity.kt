package org.lataris.wallet

import android.os.Bundle
import android.view.WindowManager
import androidx.activity.enableEdgeToEdge
import androidx.core.view.ViewCompat
import androidx.core.view.WindowInsetsCompat

class MainActivity : TauriActivity() {
  override fun onCreate(savedInstanceState: Bundle?) {
    // The wallet's screens (balance, addresses, the recovery words and their quiz) are never in a
    // screenshot, a screen recording or the recent-apps picture. Always on, for the whole app: the
    // web wallet is not changed to say which screen is which. Only the emulator smoke build
    // (LATARIS_SMOKE=1 when it is built) turns it off, so the test can take screenshots.
    if (!BuildConfig.ALLOW_SCREENSHOTS) {
      window.setFlags(WindowManager.LayoutParams.FLAG_SECURE, WindowManager.LayoutParams.FLAG_SECURE)
    }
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
}
