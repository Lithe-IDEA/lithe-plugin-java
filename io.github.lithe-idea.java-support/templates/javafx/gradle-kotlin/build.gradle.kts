plugins {
    application
    id("org.openjfx.javafxplugin") version "0.1.0"
}

group = "{{field.groupId}}"
version = "1.0-SNAPSHOT"

repositories {
    mavenCentral()
}

java {
    sourceCompatibility = JavaVersion.VERSION_17
    targetCompatibility = JavaVersion.VERSION_17
}

application {
    mainModule.set("{{field.packageName}}")
    mainClass.set("{{field.packageName}}.HelloApplication")
}

javafx {
    version = "17.0.16"
    modules("javafx.controls", "javafx.fxml"{{#field.libraries=tilesfx}}, "javafx.web", "javafx.swing"{{/field.libraries}}{{#field.libraries=fxgl}}, "javafx.media"{{/field.libraries}})
}

dependencies {
{{#field.libraries=controlsfx}}    implementation("org.controlsfx:controlsfx:11.2.1") {
        exclude(group = "org.openjfx")
    }
{{/field.libraries}}{{#field.libraries=formsfx}}    implementation("com.dlsc.formsfx:formsfx-core:11.6.0") {
        exclude(group = "org.openjfx")
    }
{{/field.libraries}}{{#field.libraries=validatorfx}}    implementation("net.synedra:validatorfx:0.5.0") {
        exclude(group = "org.openjfx")
    }
{{/field.libraries}}{{#field.libraries=ikonli}}    implementation("org.kordamp.ikonli:ikonli-javafx:12.3.1") {
        exclude(group = "org.openjfx")
    }
{{/field.libraries}}{{#field.libraries=bootstrapfx}}    implementation("org.kordamp.bootstrapfx:bootstrapfx-core:0.4.0") {
        exclude(group = "org.openjfx")
    }
{{/field.libraries}}{{#field.libraries=tilesfx}}    implementation("eu.hansolo:tilesfx:17.1.17") {
        exclude(group = "org.openjfx")
    }
    // TilesFX needs its four runtime dependencies on the compile module path.
    implementation("eu.hansolo:toolbox:17.0.35") {
        exclude(group = "org.openjfx")
    }
    implementation("eu.hansolo:toolboxfx:17.0.33") {
        exclude(group = "org.openjfx")
    }
    implementation("eu.hansolo.fx:heatmap:17.0.12") {
        exclude(group = "org.openjfx")
    }
    implementation("eu.hansolo.fx:countries:17.0.23") {
        exclude(group = "org.openjfx")
    }
{{/field.libraries}}{{#field.libraries=fxgl}}    implementation("com.github.almasb:fxgl:17.3") {
        exclude(group = "org.openjfx")
    }
{{/field.libraries}}}
