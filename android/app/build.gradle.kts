plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "dev.zerodice0.beardr"
    buildFeatures { buildConfig = true }
    compileSdk = 35
    ndkVersion = "28.2.13676358"
    defaultConfig {
        applicationId = "dev.zerodice0.beardr"
        minSdk = 26
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0-spike"
        ndk { abiFilters += listOf("arm64-v8a", "x86_64") }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlin { jvmToolchain(17) }
    packaging { jniLibs.useLegacyPackaging = false }
    sourceSets["main"].jniLibs.srcDir(rootProject.layout.buildDirectory.dir("native/jniLibs"))
    sourceSets["main"].assets.srcDir(layout.buildDirectory.dir("generated/notices"))
}

dependencies { implementation("com.squareup.okhttp3:okhttp:4.12.0") }

val buildNative by tasks.registering(Exec::class) {
    workingDir = rootProject.projectDir
    environment("ANDROID_NDK_HOME", "${android.sdkDirectory}/ndk/${android.ndkVersion}")
    commandLine("bash", "build-native.sh")
}
val copyNotices by tasks.registering(Copy::class) {
    from(rootProject.file("../THIRD_PARTY_NOTICES.md"), rootProject.file("../LICENSE"), rootProject.file("licenses"))
    from(rootProject.layout.buildDirectory.file("native/ghostty/LICENSE")) { rename { "Ghostty-LICENSE.txt" } }
    into(layout.buildDirectory.dir("generated/notices"))
    dependsOn(buildNative)
}
tasks.named("preBuild") { dependsOn(copyNotices) }
