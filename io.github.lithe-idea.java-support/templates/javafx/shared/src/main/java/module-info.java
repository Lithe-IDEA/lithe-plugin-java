module {{field.packageName}} {
    requires javafx.controls;
    requires javafx.fxml;
{{#field.libraries=controlsfx}}    requires org.controlsfx.controls;
{{/field.libraries}}{{#field.libraries=formsfx}}    requires com.dlsc.formsfx;
{{/field.libraries}}{{#field.libraries=validatorfx}}    requires net.synedra.validatorfx;
{{/field.libraries}}{{#field.libraries=ikonli}}    requires org.kordamp.ikonli.javafx;
{{/field.libraries}}{{#field.libraries=bootstrapfx}}    requires org.kordamp.bootstrapfx.core;
{{/field.libraries}}{{#field.libraries=tilesfx}}    requires eu.hansolo.tilesfx;
{{/field.libraries}}{{#field.libraries=fxgl}}    requires com.almasb.fxgl.all;
{{/field.libraries}}
    opens {{field.packageName}} to javafx.fxml;
    exports {{field.packageName}};
}
