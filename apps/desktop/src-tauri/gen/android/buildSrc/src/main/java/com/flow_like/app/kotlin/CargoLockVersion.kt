import org.gradle.api.file.RegularFileProperty
import org.gradle.api.provider.Property
import org.gradle.api.provider.ValueSource
import org.gradle.api.provider.ValueSourceParameters

internal fun cargoLockVersion(lock: String, crate: String): String {
    val versions = lock.split("[[package]]").mapNotNull { block ->
        val lines = block.lines().map(String::trim)
        if ("name = \"$crate\"" !in lines) return@mapNotNull null
        lines.firstOrNull { it.startsWith("version = \"") }?.removePrefix("version = \"")?.removeSuffix("\"")
    }.distinct()
    return versions.singleOrNull()
        ?: error("Cargo.lock must pin exactly one version of $crate, found ${versions.ifEmpty { listOf("none") }}")
}

/** Resolves a Cargo-locked crate version at configuration time, invalidated when Cargo.lock changes. */
abstract class CargoLockVersion : ValueSource<String, CargoLockVersion.Params> {
    interface Params : ValueSourceParameters {
        val lockFile: RegularFileProperty
        val crate: Property<String>
    }

    override fun obtain(): String =
        cargoLockVersion(parameters.lockFile.get().asFile.readText(), parameters.crate.get())
}
