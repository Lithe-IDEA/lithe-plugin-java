package pluginservice_test

import (
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/1lck/Lithe-IDEA/desktop/internal/core"
)

// The project JDK belongs to the new workspace, independently of the
// managed runtime used to start the language server.
func TestProjectJDKsForGenerators(t *testing.T) {
	file := os.Getenv("PROJECT_JDK_MANIFEST")
	manifest, err := os.ReadFile(file)
	if err != nil {
		t.Fatal(err)
	}
	kernel := core.NewClient()
	for _, key := range []string{"java", "spring-boot", "javafx"} {
		t.Run(key, func(t *testing.T) {
			home := t.TempDir()
			in := core.ProjectGeneratorFormInput{
				ProjectName: "demo",
				Values:      map[string]any{"jdk": home},
				Edited:      []string{"jdk"},
				Tools:       map[string][]core.ProjectToolInstallation{"jdk": {{Home: t.TempDir(), Version: "17.0.12"}, {Home: home, Version: "21.0.11"}}},
			}
			plan, err := kernel.ProjectGenerationPlanOf(t.Context(), manifest, key, filepath.Dir(file), in)
			if err != nil {
				t.Fatal(err)
			}
			if len(plan.ToolPins) != 1 || plan.ToolPins[0].PinAs != "project" || plan.ToolPins[0].Home != home {
				t.Fatalf("expected the selected JDK for this project, got %+v", plan.ToolPins)
			}
		})
	}
}

// The same actions appear under the ordinary settings pages and the desktop's
// project-scoped dialog. Core supplies localized labels before a backend starts.
func TestProjectJDKsStructure(t *testing.T) {
	file := os.Getenv("PROJECT_JDK_MANIFEST")
	manifest, err := os.ReadFile(file)
	if err != nil {
		t.Fatal(err)
	}
	zh, err := os.ReadFile(filepath.Join(filepath.Dir(file), "l10n", "zh-Hans.json"))
	if err != nil {
		t.Fatal(err)
	}
	for _, locale := range []struct{ code, modules, compiler string }{
		{"en", "Modules", "Java Compiler"}, {"zh-Hans", "模块", "Java 编译器"},
	} {
		t.Run(locale.code, func(t *testing.T) {
			files := map[string]string{}
			if locale.code == "zh-Hans" {
				files["l10n/zh-Hans.json"] = string(zh)
			}
			result, err := core.NewClient().ReadPluginSettingsState(t.Context(), manifest, nil, nil, &core.PluginSettingsLocalizationRequest{Language: locale.code, Files: files})
			if err != nil {
				t.Fatal(err)
			}
			seen := map[string]string{}
			for index, action := range result.Actions {
				if action.SourceEditor == nil || action.SourceEditor.LanguageID != "java" || action.Page == nil {
					continue
				}
				if action.Page.LanguageID == "java" || action.Page.CompilerID == "java" {
					for _, section := range result.Sections {
						if len(section.Actions) == 1 && section.Actions[0] == index {
							seen[action.Function] = section.Title
						}
					}
				}
			}
			if seen["libraries.settings"] != locale.modules || seen["compiler.settings"] != locale.compiler {
				t.Fatalf("missing project structure providers or translation: %#v", seen)
			}
		})
	}
}

// The wizard, headless generation and CLI builds must agree on the class,
// package path, build recipe and optional JPMS modules.
func TestProjectJDKsJavaFX(t *testing.T) {
	file := os.Getenv("PROJECT_JDK_MANIFEST")
	manifest, err := os.ReadFile(file)
	if err != nil {
		t.Fatal(err)
	}
	kernel := core.NewClient()
	for _, bc := range []struct{ kind, build, setting string }{
		{"maven", "pom.xml", ""},
		{"gradle", "build.gradle", "settings.gradle"},
		{"gradle-kotlin", "build.gradle.kts", "settings.gradle.kts"},
	} {
		for _, tc := range []struct {
			name    string
			choices []string
			want    bool
		}{
			{"base", []string{}, false},
			{"two", []string{"controlsfx", "ikonli"}, true},
		} {
			t.Run(bc.kind+"/"+tc.name, func(t *testing.T) {
				home := t.TempDir()
				in := core.ProjectGeneratorFormInput{
					ProjectName: "desktop-app",
					Values:      map[string]any{"jdk": home, "type": bc.kind, "libraries": tc.choices, "packageName": "org.example.viewer"},
					Edited:      []string{"jdk", "type", "libraries", "packageName"},
					Tools:       map[string][]core.ProjectToolInstallation{"jdk": {{Home: home, Version: "17.0.18"}}},
				}
				plan, err := kernel.ProjectGenerationPlanOf(t.Context(), manifest, "javafx", filepath.Dir(file), in)
				if err != nil {
					t.Fatal(err)
				}
				const main = "src/main/java/org/example/viewer/HelloApplication.java"
				if plan.UsesNetwork || len(plan.OpenFiles) != 1 || plan.OpenFiles[0] != main {
					t.Fatalf("offline plan expected, opens %v", plan.OpenFiles)
				}
				files := make(map[string]string)
				for _, step := range plan.Steps {
					if step.Kind != "writeFiles" {
						t.Fatalf("unexpected generation step %q", step.Kind)
					}
					for _, f := range step.Files {
						if strings.Contains(f.Contents, "{{") {
							t.Fatalf("unexpanded template %q", f.Path)
						}
						files[f.Path] = f.Contents
					}
				}
				for path, need := range map[string]string{
					main: "package org.example.viewer;",
					"src/main/java/org/example/viewer/HelloController.java": "class HelloController",
					"src/main/resources/org/example/viewer/hello-view.fxml": "org.example.viewer.HelloController",
					"src/main/java/module-info.java":                        "opens org.example.viewer to javafx.fxml;",
					bc.build:                                                "org.example.viewer.HelloApplication",
				} {
					if !strings.Contains(files[path], need) {
						t.Errorf("%s missing %q", path, need)
					}
				}
				if bc.setting != "" && !strings.Contains(files[bc.setting], "desktop-app") {
					t.Errorf("wrong %s", bc.setting)
				}
				for _, path := range []string{bc.build, "src/main/java/module-info.java"} {
					got := files[path]
					if strings.Contains(got, "org.controlsfx") != tc.want || strings.Contains(got, "org.kordamp.ikonli") != tc.want || strings.Contains(got, "formsfx") {
						t.Errorf("unexpected dependencies in %s\n%s", path, got)
					}
				}
			})
		}
	}
}
