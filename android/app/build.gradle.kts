import java.net.URI

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
}

buildscript {
    if (file("google-services.json").isFile) {
        repositories { google(); mavenCentral() }
        dependencies {
            classpath("com.google.gms:google-services:4.4.4")
            classpath("com.google.firebase:firebase-crashlytics-gradle:3.0.8")
        }
    }
}

val pushRelayOrigin = providers.gradleProperty("beardrPushRelayOrigin")
    .orElse(providers.environmentVariable("BEARDR_PUSH_RELAY_ORIGIN")).getOrElse("")
val pushRelayLiteral = if (pushRelayOrigin.isEmpty()) "\"\"" else {
    val uri = runCatching { URI(pushRelayOrigin) }.getOrNull()
    require(uri != null && uri.scheme == "https" && !uri.host.isNullOrEmpty() && uri.userInfo == null &&
        uri.rawQuery == null && uri.rawFragment == null && (uri.rawPath.isEmpty() || uri.rawPath == "/") &&
        (uri.port == -1 || uri.port in 1..65535)) { "Push relay must be an HTTPS origin" }
    "\"${uri.toASCIIString()}\""
}

val privacyPolicyUrl = providers.gradleProperty("BEARDR_PRIVACY_POLICY_URL")
    .orElse(providers.environmentVariable("BEARDR_PRIVACY_POLICY_URL")).getOrElse("").trim()
val privacyPolicyLiteral = if (privacyPolicyUrl.isEmpty()) "\"\"" else {
    val uri = runCatching { URI(privacyPolicyUrl) }.getOrNull()
    require(uri != null && uri.scheme == "https" && !uri.host.isNullOrEmpty() && uri.userInfo == null &&
        (uri.port == -1 || uri.port in 1..65535)) { "The privacy policy must use a public HTTPS URL" }
    "\"${uri.toASCIIString()}\""
}

// Play signs the distributed APKs. These credentials are only for signing the upload.
val uploadStore = providers.environmentVariable("BEARDR_UPLOAD_STORE_FILE").orNull?.takeIf { it.isNotBlank() }?.let {
    val store = File(it)
    require(store.isAbsolute) { "BEARDR_UPLOAD_STORE_FILE must be an absolute path" }
    val checkout = rootProject.projectDir.toPath().toRealPath().parent
    require(!store.toPath().normalize().startsWith(checkout)) { "Keep the upload keystore outside the repository" }
    require(store.isFile) { "BEARDR_UPLOAD_STORE_FILE must point to a keystore file" }
    val resolved = store.toPath().toRealPath()
    require(!resolved.startsWith(checkout)) { "Keep the upload keystore outside the repository" }
    resolved.toFile()
}
val uploadPassword = providers.environmentVariable("BEARDR_UPLOAD_STORE_PASSWORD").orNull?.takeIf { it.isNotEmpty() }
val uploadPasswordFile = providers.environmentVariable("BEARDR_UPLOAD_STORE_PASSWORD_FILE").orNull?.takeIf { it.isNotBlank() }
require(uploadPassword == null || uploadPasswordFile == null) { "Configure only one upload password source" }
require((uploadStore != null) == (uploadPassword != null || uploadPasswordFile != null)) {
    "Configure both the upload keystore and its password, or neither for an unsigned release"
}
require(uploadStore == null || privacyPolicyUrl.isNotEmpty()) {
    "Set BEARDR_PRIVACY_POLICY_URL for builds signed with the upload key"
}

val firebaseConfigured = file("google-services.json").isFile
if (firebaseConfigured) {
    apply(plugin = "com.google.gms.google-services")
    apply(plugin = "com.google.firebase.crashlytics")
}

android {
    namespace = "io.github.zerodice0.beardr"
    buildFeatures { buildConfig = true; compose = true }
    compileSdk = 36
    ndkVersion = "28.2.13676358"
    defaultConfig {
        applicationId = "io.github.zerodice0.beardr"
        minSdk = 26
        targetSdk = 36
        versionCode = 1
        versionName = "0.1.1"
        buildConfigField("String", "PUSH_RELAY_ORIGIN", pushRelayLiteral)
        buildConfigField("String", "PRIVACY_POLICY_URL", privacyPolicyLiteral)
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
        ndk { abiFilters += listOf("arm64-v8a", "x86_64") }
    }
    if (uploadStore != null) {
        val password = uploadPassword ?: file(checkNotNull(uploadPasswordFile)).readText().trimEnd('\r', '\n')
        require(password.isNotEmpty()) { "The upload keystore password must not be empty" }
        val upload = signingConfigs.create("upload") {
            storeFile = uploadStore
            storeType = "PKCS12"
            storePassword = password
            keyAlias = "beardr-upload"
            keyPassword = password
        }
        buildTypes.named("release") { signingConfig = upload }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlin { jvmToolchain(17) }
    packaging { jniLibs.useLegacyPackaging = false }
    sourceSets["main"].jniLibs.srcDir(rootProject.layout.buildDirectory.dir("native/jniLibs"))
    sourceSets["main"].java.srcDir(if (firebaseConfigured) "src/firebase/java" else "src/noFirebase/java")
    if (firebaseConfigured) {
        sourceSets["test"].java.srcDir("src/firebase/test")
        buildTypes.configureEach {
            sourceSets[name].manifest.srcFile("src/firebase/AndroidManifest.xml")
        }
    }
    sourceSets["main"].assets.srcDir(layout.buildDirectory.dir("generated/notices"))
    sourceSets["main"].assets.srcDir(layout.buildDirectory.dir("generated/demo"))
}

dependencies {
    implementation(platform("androidx.compose:compose-bom:2025.05.01"))
    implementation("androidx.activity:activity-compose:1.10.1")
    implementation("androidx.compose.material3:material3")
    implementation("com.squareup.okhttp3:okhttp:4.12.0")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.9.0")
    implementation("com.journeyapps:zxing-android-embedded:4.3.0")
    if (firebaseConfigured) {
        implementation("com.google.firebase:firebase-crashlytics-ndk:21.1.0")
        implementation("com.google.firebase:firebase-messaging:25.0.1")
    }
    androidTestImplementation(platform("androidx.compose:compose-bom:2025.05.01"))
    androidTestImplementation("androidx.compose.ui:ui-test-junit4")
    androidTestImplementation("androidx.test:runner:1.6.2")
    debugImplementation("androidx.compose.ui:ui-test-manifest")
    testImplementation("junit:junit:4.13.2")
    testImplementation("org.jetbrains.kotlinx:kotlinx-coroutines-test:1.9.0")
    testImplementation("com.squareup.okhttp3:mockwebserver:4.12.0")
    testImplementation("com.squareup.okhttp3:okhttp-tls:4.12.0")
    testImplementation("org.json:json:20240303")
    // The JVM suite has no Android ICU implementation. Keep the stand-in out of the APK.
    testImplementation("com.ibm.icu:icu4j:77.1")
}

val demoFixture = rootProject.file("../frontend/fixtures/herdr-0.9.5.json")
val demoPanes = rootProject.file("../frontend/fixtures/demo-panes.json")
val copyDemoFixture by tasks.registering(Sync::class) {
    from(demoFixture) { rename { "terminal-recording.json" } }
    from(demoPanes)
    into(layout.buildDirectory.dir("generated/demo/demo"))
}

tasks.withType<Test>().configureEach {
    inputs.files(demoFixture, demoPanes).withPathSensitivity(PathSensitivity.RELATIVE)
    systemProperty("beardr.demoFixture", demoFixture.absolutePath)
    systemProperty("beardr.demoPanes", demoPanes.absolutePath)
    val linkCases = rootProject.file("../frontend/tests/fixtures/link-compare-cases.json")
    inputs.file(linkCases).withPathSensitivity(PathSensitivity.RELATIVE)
    systemProperty("beardr.linkCompareCases", linkCases.absolutePath)
    val piEditorCases = rootProject.file("../frontend/tests/fixtures/pi-editor-rows.json")
    inputs.file(piEditorCases).withPathSensitivity(PathSensitivity.RELATIVE)
    systemProperty("beardr.piEditorCases", piEditorCases.absolutePath)
    val appAuthCases = rootProject.file("../crates/beardr-gateway/tests/fixtures/app-auth-vectors.json")
    inputs.file(appAuthCases).withPathSensitivity(PathSensitivity.RELATIVE)
    systemProperty("beardr.appAuthCases", appAuthCases.absolutePath)
    val pushCases = rootProject.file("../frontend/tests/fixtures/push-relay-vectors.json")
    inputs.files(pushCases).withPathSensitivity(PathSensitivity.RELATIVE)
    systemProperty("beardr.pushRelayCases", pushCases.absolutePath)
    val lanQr = rootProject.file("../frontend/tests/fixtures/lan-qr.json")
    inputs.file(lanQr).withPathSensitivity(PathSensitivity.RELATIVE)
    systemProperty("beardr.lanQr", lanQr.absolutePath)
}

val buildNative by tasks.registering(Exec::class) {
    workingDir = rootProject.projectDir
    environment("ANDROID_NDK_HOME", "${android.sdkDirectory}/ndk/${android.ndkVersion}")
    commandLine("bash", "build-native.sh")
}
val copyNotices by tasks.registering(Sync::class) {
    from(rootProject.file("../THIRD_PARTY_NOTICES.md"), rootProject.file("../LICENSE"), rootProject.file("licenses"))
    from(rootProject.layout.buildDirectory.file("native/ghostty/LICENSE")) { rename { "Ghostty-LICENSE.txt" } }
    into(layout.buildDirectory.dir("generated/notices/licenses"))
    dependsOn(buildNative)
}
tasks.named("preBuild") { dependsOn(copyNotices, copyDemoFixture) }

// The Rust target directory contains the unstripped renderer, not cargo-ndk's packaged copy.
if (firebaseConfigured) {
    android.buildTypes.named("release") {
        val crashlytics = (this as org.gradle.api.plugins.ExtensionAware).extensions.getByName("firebaseCrashlytics")
        crashlytics.withGroovyBuilder {
            setProperty("nativeSymbolUploadEnabled", true)
            setProperty("unstrippedNativeLibsDir", files(
                "../native/target/aarch64-linux-android/release/libbeardr_android.so",
                "../native/target/x86_64-linux-android/release/libbeardr_android.so",
                "../build/native/zig-arm64-v8a/lib/libghostty-vt.so",
                "../build/native/zig-x86_64/lib/libghostty-vt.so"
            ))
        }
    }
    tasks.matching { it.name == "uploadCrashlyticsSymbolFileRelease" }.configureEach { dependsOn(buildNative) }
}
