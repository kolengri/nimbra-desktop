import groovy.json.JsonSlurper

plugins {
    id("com.android.application") version "8.13.2"
    id("org.jetbrains.kotlin.android") version "2.2.20"
}

val nativeOutput = layout.buildDirectory.dir("generated/nimbra")
val portalDirectory = rootProject.file("../portal")
val portalOutput = portalDirectory.resolve("dist")
val projectDefaults = JsonSlurper().parse(portalDirectory.resolve("project.json")) as Map<*, *>
val urlOverride = providers.environmentVariable("NIMBRA_SUPABASE_URL").orElse("")
val keyOverride = providers.environmentVariable("NIMBRA_SUPABASE_PUBLISHABLE_KEY").orElse("")
val hasOverride = urlOverride.get().isNotEmpty() || keyOverride.get().isNotEmpty()
val syncUrl = if (hasOverride) urlOverride else providers.provider { projectDefaults["url"] as String }
val syncPublishableKey = if (hasOverride) keyOverride else providers.provider { projectDefaults["publishableKey"] as String }

fun javaString(value: String): String {
    require(value.none { it.isISOControl() }) { "Device workspace configuration contains control characters." }
    return "\"" + value.replace("\\", "\\\\").replace("\"", "\\\"") + "\""
}

val buildPortal by tasks.registering(Exec::class) {
    inputs.files(fileTree(portalDirectory) { exclude("node_modules/**", "dist/**") })
    inputs.files(listOf("app-icon.png", "fonts/Geist-Regular.ttf", "fonts/InstrumentSerif-Regular.ttf")
        .map { rootProject.file("../assets/$it") })
    inputs.property("syncUrl", syncUrl)
    inputs.property("syncPublishableKey", syncPublishableKey)
    outputs.dir(portalOutput)
    commandLine("node", portalDirectory.resolve("build.mjs").absolutePath)
}
val buildNative by tasks.registering(Exec::class) {
    val script = rootProject.file("build-native.sh")
    inputs.file(script)
    inputs.file(rootProject.file("uniffi.toml"))
    inputs.files(fileTree(rootProject.file("native")))
    inputs.files(fileTree(rootProject.file("../device-sync")) { exclude("target/**") })
    inputs.files(fileTree(rootProject.file("../mail-oauth")) { exclude("target/**") })
    inputs.property("ndkHome", providers.environmentVariable("ANDROID_NDK_HOME").orElse(""))
    inputs.property("sdkHome", providers.environmentVariable("ANDROID_SDK_ROOT")
        .orElse(providers.environmentVariable("ANDROID_HOME")).orElse(""))
    outputs.dir(nativeOutput)
    commandLine(
        "bash", script.absolutePath,
        rootProject.layout.buildDirectory.dir("native").get().asFile.absolutePath,
        nativeOutput.get().asFile.absolutePath,
    )
}

android {
    namespace = "mail.nimbra.android"
    compileSdk = 36
    buildToolsVersion = "36.0.0"
    ndkVersion = "28.2.13676358"
    ndkPath = providers.environmentVariable("ANDROID_NDK_HOME").orNull
    buildFeatures.buildConfig = true

    defaultConfig {
        applicationId = "mail.nimbra.android"
        minSdk = 26
        targetSdk = 36
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        manifestPlaceholders["providerReturnScheme"] = "nimbrafork"
        buildConfigField("String", "PROVIDER_RETURN_SCHEME", javaString("nimbrafork"))
        buildConfigField("String", "PROVIDER_RETURN_KIND", javaString("app"))
        versionCode = providers.gradleProperty("nimbraVersionCode").orElse("1").get().toInt()
        versionName = providers.gradleProperty("nimbraVersionName").orElse("0.1.0").get()
        ndk.abiFilters += listOf("arm64-v8a", "x86_64")
        buildConfigField("String", "NIMBRA_SUPABASE_URL", javaString(syncUrl.get()))
        buildConfigField("String", "NIMBRA_SUPABASE_PUBLISHABLE_KEY", javaString(syncPublishableKey.get()))
    }

    buildTypes.named("debug") {
        applicationIdSuffix = ".debug"
        manifestPlaceholders["providerReturnScheme"] = "nimbrafork-debug"
        buildConfigField("String", "PROVIDER_RETURN_SCHEME", javaString("nimbrafork-debug"))
        buildConfigField("String", "PROVIDER_RETURN_KIND", javaString("app-debug"))
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    sourceSets.named("main") {
        java.srcDir(nativeOutput.map { it.dir("kotlin") })
        jniLibs.srcDir(nativeOutput.map { it.dir("jniLibs") })
        assets.srcDir(nativeOutput.map { it.dir("assets") })
        assets.srcDir(portalOutput)
    }
}

kotlin.compilerOptions.jvmTarget.set(org.jetbrains.kotlin.gradle.dsl.JvmTarget.JVM_17)

tasks.named("preBuild") {
    dependsOn(buildNative, buildPortal)
}

dependencies {
    androidTestImplementation("androidx.test.ext:junit:1.3.0")
    androidTestImplementation("androidx.test:runner:1.7.0")
    implementation("androidx.browser:browser:1.9.0")
    // UniFFI's Android bindings load the Rust library using JNA's Android native bridge.
    implementation("net.java.dev.jna:jna:5.18.1@aar")
}
