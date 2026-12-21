plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
    id("org.jetbrains.kotlin.plugin.compose")
    id("org.jetbrains.kotlin.plugin.serialization")
}

// Assinatura: no CI vem dos secrets (ver README); sem eles, o release sai com a chave de debug.
val keystorePath: String? = System.getenv("KOBBO_KEYSTORE")
val hasReleaseKey = !keystorePath.isNullOrBlank() && file(keystorePath).exists()

android {
    namespace = "br.com.kobbo.search"
    compileSdk = 35

    defaultConfig {
        applicationId = "br.com.kobbo.search"
        minSdk = 26
        targetSdk = 35
        versionCode = (System.getenv("KOBBO_VERSION_CODE") ?: "1").toInt()
        versionName = System.getenv("KOBBO_VERSION_NAME") ?: "1.0.0"
        buildConfigField("String", "API_BASE", "\"${System.getenv("KOBBO_API_BASE") ?: "https://search.kobbo.com.br"}\"")
        // Conta Kobbo (login com AppAuth); a volta do Custom Tab usa o esquema do app
        buildConfigField("String", "KOBBO_ISSUER", "\"${System.getenv("KOBBO_ISSUER") ?: "https://accounts.kobbo.com.br"}\"")
        manifestPlaceholders["appAuthRedirectScheme"] = "br.com.kobbo.search"
    }

    signingConfigs {
        if (hasReleaseKey) {
            create("release") {
                storeFile = file(keystorePath!!)
                storePassword = System.getenv("KOBBO_KEYSTORE_PASSWORD")
                keyAlias = System.getenv("KOBBO_KEY_ALIAS")
                keyPassword = System.getenv("KOBBO_KEY_PASSWORD")
            }
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = true
            isShrinkResources = true
            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")
            signingConfig = if (hasReleaseKey) signingConfigs.getByName("release") else signingConfigs.getByName("debug")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions {
        jvmTarget = "17"
    }
    buildFeatures {
        compose = true
        buildConfig = true
    }
    packaging {
        resources.excludes += "/META-INF/{AL2.0,LGPL2.1}"
    }
}

dependencies {
    val composeBom = platform("androidx.compose:compose-bom:2025.06.00")
    implementation(composeBom)
    implementation("androidx.compose.ui:ui")
    implementation("androidx.compose.ui:ui-text")
    implementation("androidx.compose.material3:material3")
    implementation("androidx.compose.material:material-icons-extended")
    implementation("androidx.compose.ui:ui-tooling-preview")
    debugImplementation("androidx.compose.ui:ui-tooling")

    implementation("androidx.core:core-ktx:1.16.0")
    implementation("androidx.activity:activity-compose:1.10.1")
    implementation("androidx.lifecycle:lifecycle-viewmodel-compose:2.9.1")
    implementation("androidx.lifecycle:lifecycle-runtime-compose:2.9.1")
    implementation("androidx.browser:browser:1.8.0")
    implementation("net.openid:appauth:0.11.1")

    implementation("com.squareup.okhttp3:okhttp:4.12.0")
    implementation("com.squareup.okhttp3:okhttp-sse:4.12.0")
    implementation("org.jetbrains.kotlinx:kotlinx-serialization-json:1.8.1")
    implementation("org.jetbrains.kotlinx:kotlinx-coroutines-android:1.10.2")
    implementation("io.coil-kt:coil-compose:2.7.0")
}
