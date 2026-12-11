// Raises transitive dependencies with published advisories (AGP and bundletool tooling, Tauri's
// jackson) to the patched release on the same line. Applied to every project's buildscript
// classpath and configurations; a version that is already higher is left alone.

data class PatchedLine(
    val group: String,
    val line: String,
    val version: String,
    val matches: (String) -> Boolean = { true },
)

val patchedLines = listOf(
    PatchedLine("io.netty", "4.1.", "4.1.141.Final") { it.startsWith("netty-") },
    PatchedLine("org.bouncycastle", "1.", "1.87") { it.endsWith("-jdk18on") },
    PatchedLine("org.jdom", "2.", "2.0.6.1") { it == "jdom2" },
    PatchedLine("org.apache.commons", "1.", "1.28.0") { it == "commons-compress" },
    PatchedLine("org.bitbucket.b_c", "0.9.", "0.9.7") { it == "jose4j" },
    PatchedLine("com.google.guava", "", "33.8.0") { it == "guava" },
    PatchedLine("com.google.protobuf", "3.", "3.25.9") { it in setOf("protobuf-java", "protobuf-java-util", "protobuf-kotlin") },
    PatchedLine("com.squareup.okio", "", "3.4.0") { it == "okio" || it == "okio-jvm" },
    PatchedLine("io.opentelemetry", "1.", "1.68.0") { it == "opentelemetry-api" || it == "opentelemetry-context" },
    PatchedLine("com.fasterxml.jackson", "2.", "2.18.12"),
    PatchedLine("com.fasterxml.jackson.core", "2.", "2.18.12"),
    PatchedLine("com.fasterxml.jackson.datatype", "2.", "2.18.12"),
)

val plainVersion = Regex("\\d[\\w.\\-]*")

fun numericParts(version: String): List<Int> =
    Regex("\\d+").findAll(version.substringBefore('-')).map { it.value.toInt() }.toList()

fun isLower(version: String, than: String): Boolean {
    val left = numericParts(version)
    val right = numericParts(than)
    left.zip(right).forEach { (l, r) -> if (l != r) return l < r }
    return left.size < right.size
}

val raiseToPatchedLine = Action<DependencyResolveDetails> {
    val requestedVersion = requested.version ?: return@Action
    if (!plainVersion.matches(requestedVersion)) return@Action
    val patch = patchedLines.firstOrNull {
        it.group == requested.group && it.matches(requested.name) && requestedVersion.startsWith(it.line)
    } ?: return@Action
    val target = if (requested.group == "com.google.guava") {
        "${patch.version}-${requestedVersion.substringAfter('-', "jre")}"
    } else {
        patch.version
    }
    if (isLower(requestedVersion, target)) {
        useVersion(target)
        because("$requestedVersion has published advisories, fixed in $target")
    }
}

gradle.beforeProject {
    buildscript.configurations.configureEach { resolutionStrategy.eachDependency(raiseToPatchedLine) }
    configurations.configureEach { resolutionStrategy.eachDependency(raiseToPatchedLine) }
}
