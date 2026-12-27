package {{field.packageName}};

import javafx.fxml.FXML;
import javafx.scene.control.Label;
import javafx.scene.control.TextField;

public class HelloController {
    @FXML
    private TextField nameField;
    @FXML
    private Label welcomeText;

    @FXML
    private void onHelloButtonClick() {
        String name = nameField.getText().strip();
        welcomeText.setText("Hello, " + (name.isEmpty() ? "JavaFX" : name) + "!");
    }
}
