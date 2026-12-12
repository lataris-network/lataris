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
    // web wallet is not changed to say which screen is which. Only the emulator smoke build turns it
    // off, so the test can take screenshots: the native library says so, from the Cargo feature it was
    // compiled with (`smoke`), never from the build's environment.
    if (!NativeBuild.allowsScreenshots()) {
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
