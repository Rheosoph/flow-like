import org.junit.Assert.assertEquals
import org.junit.Assert.assertThrows
import org.junit.Test

class CargoLockVersionTest {
    private fun lock(vararg packages: Pair<String, String>) = packages.joinToString("\n\n") { (name, version) ->
        "[[package]]\nname = \"$name\"\nversion = \"$version\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\""
    }

    @Test
    fun readsTheLockedVersionOfTheExactCrate() {
        val lock = lock(
            "rustls-platform-verifier" to "0.7.1",
            "rustls-platform-verifier-android" to "0.2.0",
        )
        assertEquals("0.2.0", cargoLockVersion(lock, "rustls-platform-verifier-android"))
        assertEquals("0.7.1", cargoLockVersion(lock, "rustls-platform-verifier"))
    }

    @Test
    fun refusesMissingOrAmbiguousCrates() {
        for (lock in listOf(
            lock("rustls" to "0.23.0"),
            lock("rustls-platform-verifier-android" to "0.1.1", "rustls-platform-verifier-android" to "0.2.0"),
        )) {
            assertThrows(IllegalStateException::class.java) {
                cargoLockVersion(lock, "rustls-platform-verifier-android")
            }
        }
    }
}
