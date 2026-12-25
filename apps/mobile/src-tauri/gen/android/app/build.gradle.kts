import java.util.Properties
import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("rust")
}

val tauriProperties = Properties().apply {
    val propFile = file("tauri.properties")
    if (propFile.exists()) {
        propFile.inputStream().use { load(it) }
    }
}

// The signer preview (build-apk.sh --signer-preview, the `signer-preview` feature): an app of its own, installed
// beside the wallet, under another application id and name and always signed with the debug key.
val signerPreview = System.getenv("LATARIS_SIGNER_PREVIEW") == "1"

android {
    compileSdk = 37
    namespace = "org.lataris.wallet"
    defaultConfig {
        manifestPlaceholders["usesCleartextTraffic"] = "false"
        applicationId = if (signerPreview) "org.lataris.signerpreview" else "org.lataris.wallet"
        minSdk = 26
        targetSdk = 37
        versionCode = tauriProperties.getProperty("tauri.android.versionCode", "1").toInt()
        versionName = tauriProperties.getProperty("tauri.android.versionName", "1.0")
    }
    // Release signing: keystore.properties (storeFile, storePassword, keyAlias, keyPassword) next to
    // this project's settings.gradle holds the release key (not in git). Without it, the release APK is
    // left unsigned, unless LATARIS_DEBUG_SIGN=1 signs it with the debug key (a test build only:
    // scripts/build-apk.sh sets it for --debug-sign and --smoke, and scripts/check-apk.sh fails a
    // debug-signed APK unless told it is a test build).
    val keystoreProps = Properties().apply {
        val f = rootProject.file("keystore.properties")
        if (f.exists()) f.inputStream().use { load(it) }
    }
    signingConfigs {
        if (keystoreProps.getProperty("storeFile") != null) {
            create("release") {
                storeFile = file(keystoreProps.getProperty("storeFile"))
                storePassword = keystoreProps.getProperty("storePassword")
                keyAlias = keystoreProps.getProperty("keyAlias")
                keyPassword = keystoreProps.getProperty("keyPassword")
            }
        }
    }
    sourceSets {
        // The smoke build (LATARIS_SMOKE=1) only: the local-network permission (src/smoke/AndroidManifest.xml).
        if (System.getenv("LATARIS_SMOKE") == "1") {
            getByName("release").manifest.srcFile("src/smoke/AndroidManifest.xml")
        }
        // The preview's name ("Lataris Signer Preview") over the wallet's: src/signerPreview/res.
        if (signerPreview) {
            getByName("release").res.srcDir("src/signerPreview/res")
        }
    }
    buildTypes {
        getByName("debug") {
            manifestPlaceholders["usesCleartextTraffic"] = "true"
            isDebuggable = true
            isJniDebuggable = true
            isMinifyEnabled = false
            packaging {
                jniLibs.keepDebugSymbols.add("*/arm64-v8a/*.so")
                jniLibs.keepDebugSymbols.add("*/armeabi-v7a/*.so")
                jniLibs.keepDebugSymbols.add("*/x86/*.so")
                jniLibs.keepDebugSymbols.add("*/x86_64/*.so")
            }
        }
        getByName("release") {
            signingConfig = when {
                signerPreview -> signingConfigs.getByName("debug")
                signingConfigs.findByName("release") != null -> signingConfigs.getByName("release")
                System.getenv("LATARIS_DEBUG_SIGN") == "1" -> signingConfigs.getByName("debug")
                else -> null
            }
            optimization {
               enable = true
            }
            proguardFiles(
                *fileTree(".") {
                  include("**/*.pro")
                  exclude("build/**")
                }.files.toTypedArray()
            )
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_1_8
        targetCompatibility = JavaVersion.VERSION_1_8
    }
    buildFeatures {
        buildConfig = true
    }
    packaging {
        // Native libraries stay uncompressed in the APK and 16 KB aligned: Android 15+ with 16 KB pages.
        jniLibs.useLegacyPackaging = false
    }
}

kotlin {
    compilerOptions {
        jvmTarget = JvmTarget.JVM_1_8
    }
}

rust {
    rootDirRel = "../../../"
}

dependencies {
    implementation("androidx.webkit:webkit:1.14.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("androidx.activity:activity-ktx:1.10.1")
    implementation("com.google.android.material:material:1.12.0")
    implementation("androidx.lifecycle:lifecycle-process:2.10.0")
    // Biometric unlock (BiometricPlugin.kt): BiometricPrompt with a Keystore CryptoObject. Its manifest adds
    // USE_BIOMETRIC and, for Android 8 and 8.1, USE_FINGERPRINT (both normal permissions; check-apk.sh).
    implementation("androidx.biometric:biometric:1.1.0")
    testImplementation("junit:junit:4.13.2")
    androidTestImplementation("androidx.test.ext:junit:1.1.4")
    androidTestImplementation("androidx.test.espresso:espresso-core:3.5.0")
}

apply(from = file("tauri.build.gradle.kts"))
