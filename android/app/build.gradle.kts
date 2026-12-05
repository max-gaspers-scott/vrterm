import javax.inject.Inject

// ABIs to build: arm64-v8a (the phone). Add x86_64 for an emulator with
// `./gradlew assembleDebug -PvrtermAbis=arm64-v8a,x86_64`.
val vrtermAbis: List<String> =
    (providers.gradleProperty("vrtermAbis").orNull ?: "arm64-v8a")
        .split(',').map { it.trim() }.filter { it.isNotEmpty() }

plugins {
    alias(libs.plugins.android.application)
    alias(libs.plugins.kotlin.compose)
}

android {
    namespace = "dev.vrterm"
    compileSdk = 37
    ndkVersion = libs.versions.ndk.get()

    defaultConfig {
        applicationId = "dev.vrterm"
        minSdk = 35
        targetSdk = 37
        versionCode = 1
        versionName = "0.1.0"
        ndk { abiFilters += vrtermAbis }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            // Sideloaded: sign release with the debug key until we have a real one.
            signingConfig = signingConfigs.getByName("debug")
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    buildFeatures { compose = true }
}

dependencies {
    implementation(libs.androidx.core.ktx)
    implementation(libs.androidx.activity.compose)
    implementation(platform(libs.androidx.compose.bom))
    implementation(libs.androidx.compose.ui)
    implementation(libs.androidx.compose.material3)
}

// ---------------------------------------------------------------------------
// Rust: build libvrterm.so (crate vrterm-android) with cargo-ndk and feed it to
// the variant's jniLibs, so it is built before native libs are merged.
// ---------------------------------------------------------------------------

abstract class CargoNdkBuild : DefaultTask() {
    @get:Inject abstract val execOps: ExecOperations

    /** Rust workspace root (contains Cargo.toml). */
    @get:Internal abstract val workspaceDir: DirectoryProperty

    @get:Internal abstract val ndkDir: DirectoryProperty

    @get:Input abstract val cargo: Property<String>

    @get:Input abstract val cargoTargetDir: Property<String>

    @get:Input abstract val minApi: Property<Int>

    @get:Input abstract val abis: ListProperty<String>

    /** jniLibs-style output: <dir>/arm64-v8a/libvrterm.so */
    @get:OutputDirectory abstract val outputDir: DirectoryProperty

    init {
        // cargo does its own incremental build; always ask it.
        outputs.upToDateWhen { false }
    }

    @TaskAction
    fun build() {
        execOps.exec {
            workingDir = workspaceDir.get().asFile
            environment("ANDROID_NDK_HOME", ndkDir.get().asFile.absolutePath)
            environment("CARGO_TARGET_DIR", cargoTargetDir.get())
            commandLine(
                cargo.get(), "ndk",
                *abis.get().flatMap { listOf("-t", it) }.toTypedArray(),
                "-P", minApi.get().toString(),
                "-o", outputDir.get().asFile.absolutePath,
                "build", "--release", "-p", "vrterm-android",
            )
        }
    }
}

val rustWorkspace = rootProject.layout.projectDirectory.dir("../rust")

val cargoNdkBuild = tasks.register<CargoNdkBuild>("cargoNdkBuild") {
    group = "build"
    description = "Builds libvrterm.so (Rust crate vrterm-android) with cargo-ndk"
    workspaceDir.set(rustWorkspace)
    ndkDir.set(androidComponents.sdkComponents.ndkDirectory)
    val home = System.getProperty("user.home")
    cargo.set(
        providers.environmentVariable("CARGO").orElse(
            providers.provider {
                val rustup = File(home, ".cargo/bin/cargo")
                if (rustup.canExecute()) rustup.absolutePath else "cargo"
            }
        )
    )
    cargoTargetDir.set(
        providers.environmentVariable("VRTERM_CARGO_TARGET_DIR")
            .orElse(rustWorkspace.dir("target-android").asFile.absolutePath)
    )
    minApi.set(35)
    abis.set(vrtermAbis)
    outputDir.set(layout.buildDirectory.dir("rustJniLibs"))
}

androidComponents {
    onVariants { variant ->
        variant.sources.jniLibs?.addGeneratedSourceDirectory(cargoNdkBuild, CargoNdkBuild::outputDir)
    }
}
