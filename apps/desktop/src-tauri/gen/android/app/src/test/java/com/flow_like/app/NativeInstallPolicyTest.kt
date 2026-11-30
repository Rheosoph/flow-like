package com.flow_like.app

import org.junit.Assert.*
import org.junit.Test

class NativeInstallPolicyTest {
    @Test fun setupRequiresTheRuntimeFeature() {
        assertEquals(setOf("runtime"), NativeInstallPolicy.missingModules(true, emptySet(), emptySet()))
        assertTrue(NativeInstallPolicy.missingModules(true, setOf("runtime"), emptySet()).isEmpty())
    }

    @Test fun fusedApkMarkersAndInstalledSplitsCanEachSatisfySetup() {
        assertTrue(NativeInstallPolicy.missingModules(true, emptySet(), setOf("runtime")).isEmpty())
        assertEquals(setOf("runtime"), NativeInstallPolicy.missingModules(true, setOf("unrelated"), setOf("unrelated")))
    }

    @Test fun developerBuildDoesNotNeedPlayOrFeatureMarkers() {
        assertTrue(NativeInstallPolicy.missingModules(false, emptySet(), emptySet()).isEmpty())
    }

    @Test fun resumesAnActiveRelevantSessionAfterActivityRecreation() {
        val sessions = listOf(
            NativeInstallSession(3, setOf("runtime"), NativeInstallPhase.DOWNLOADING),
            NativeInstallSession(7, setOf("other"), NativeInstallPhase.DOWNLOADING),
            NativeInstallSession(8, setOf("runtime"), NativeInstallPhase.FAILED),
        )
        assertEquals(3, NativeInstallPolicy.selectSession(sessions, 0)?.id)
        assertEquals(8, NativeInstallPolicy.selectSession(sessions, 8)?.id)
        assertNull(NativeInstallPolicy.selectSession(sessions.filter { it.id == 7 }, 7))
    }

    @Test fun oldFailedAndCanceledSessionsDoNotBlockANewAttempt() {
        val sessions = listOf(
            NativeInstallSession(1, setOf("runtime"), NativeInstallPhase.FAILED),
            NativeInstallSession(2, setOf("runtime"), NativeInstallPhase.CANCELED),
        )
        assertNull(NativeInstallPolicy.selectSession(sessions, 0))
        assertEquals(2, NativeInstallPolicy.selectSession(sessions, 2)?.id)
    }

    @Test fun progressHandlesUnknownTotalsAndBoundsWithoutIntegerOverflow() {
        assertNull(NativeInstallPolicy.progress(0, 0))
        assertEquals(50, NativeInstallPolicy.progress(500_000_000, 1_000_000_000))
        assertEquals(100, NativeInstallPolicy.progress(Long.MAX_VALUE, Long.MAX_VALUE))
        assertEquals(100, NativeInstallPolicy.progress(20, 10))
        assertEquals(0, NativeInstallPolicy.progress(-1, 10))
    }
}
