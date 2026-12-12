package org.lataris.wallet

import androidx.biometric.BiometricManager
import androidx.biometric.BiometricPrompt
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class BiometricRulesTest {
  @Test
  fun aPassiveFaceUnlockNeedsATap() {
    // Security review D, L3: with a strong face sensor the prompt would otherwise succeed as soon as the owner looks.
    assertTrue(BiometricRules.CONFIRMATION_REQUIRED)
  }

  @Test
  fun onlyAStrongSensorWithAFingerprintOrFaceIsOffered() {
    assertEquals("strong", BiometricRules.sensor(BiometricManager.BIOMETRIC_SUCCESS))
    assertEquals("none_enrolled", BiometricRules.sensor(BiometricManager.BIOMETRIC_ERROR_NONE_ENROLLED))
    assertEquals("unavailable", BiometricRules.sensor(BiometricManager.BIOMETRIC_ERROR_NO_HARDWARE))
    assertEquals("unavailable", BiometricRules.sensor(BiometricManager.BIOMETRIC_ERROR_HW_UNAVAILABLE))
    assertEquals("unavailable", BiometricRules.sensor(BiometricManager.BIOMETRIC_ERROR_SECURITY_UPDATE_REQUIRED))
  }

  @Test
  fun aPromptClosedByThePersonIsCancelled() {
    for (code in listOf(
      BiometricPrompt.ERROR_USER_CANCELED,
      BiometricPrompt.ERROR_NEGATIVE_BUTTON,
      BiometricPrompt.ERROR_CANCELED,
    )) {
      assertEquals("code $code", "cancelled", BiometricRules.ending(code, stoppedByApp = false))
    }
  }

  @Test
  fun aPromptTheAppClosedAtTheLimitIsTooMany() {
    assertEquals("too_many", BiometricRules.ending(BiometricPrompt.ERROR_CANCELED, stoppedByApp = true))
  }

  @Test
  fun aLockedSensorIsALockout() {
    assertEquals("lockout", BiometricRules.ending(BiometricPrompt.ERROR_LOCKOUT, stoppedByApp = false))
    assertEquals("lockout", BiometricRules.ending(BiometricPrompt.ERROR_LOCKOUT_PERMANENT, stoppedByApp = true))
  }

  @Test
  fun anythingElseFailed() {
    assertEquals("failed", BiometricRules.ending(BiometricPrompt.ERROR_HW_UNAVAILABLE, stoppedByApp = false))
    assertEquals("failed", BiometricRules.ending(BiometricPrompt.ERROR_NO_BIOMETRICS, stoppedByApp = false))
  }

  @Test
  fun theCounterStopsThePromptAtTheFailuresAllowed() {
    val c = FailureCounter(allowed = 2)
    assertFalse(c.failed())
    assertEquals(1, c.count)
    assertTrue("the second failure is the last allowed", c.failed())
    assertEquals(2, c.count)
  }

  @Test
  fun noFailuresAllowedStopsAtTheFirst() {
    assertTrue(FailureCounter(allowed = 0).failed())
  }
}
