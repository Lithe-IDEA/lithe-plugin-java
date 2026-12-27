//go:build vivahead && lithevisual

package workbench

import (
	"context"
	"encoding/json"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/1lck/Lithe-IDEA/desktop/internal/core"
	"github.com/1lck/Lithe-IDEA/desktop/internal/pluginbackend"
	"github.com/1lck/Lithe-IDEA/desktop/internal/pluginlsp"
	"github.com/1lck/Lithe-IDEA/desktop/internal/pluginservice"
	"github.com/1lck/Lithe-IDEA/desktop/internal/store"
	"github.com/vivaui/viva/app"
	"github.com/vivaui/viva/gfx"
	"github.com/vivaui/viva/headless"
)

// TestPluginEditorActions uses real Core requests and edits. Drive the ordered
// event stream on the test thread so no server goroutine outlives the window.
func TestPluginEditorActions(t *testing.T) {
	ctx, cancel := context.WithTimeout(t.Context(), 140*time.Second)
	defer cancel()
	check := func(err error) {
		t.Helper()
		if err != nil {
			t.Fatal(err)
		}
	}
	config, err := os.ReadFile(os.Getenv("LITHE_JAVA_EDITOR_SESSION"))
	check(err)
	var launch core.PluginBackendStart
	check(json.Unmarshal(config, &launch))
	client := core.NewClient()
	started, err := client.StartPluginLanguageServer(ctx, launch)
	check(err)
	id := started.SessionID
	t.Cleanup(func() {
		cleanup, stop := context.WithTimeout(context.Background(), 12*time.Second)
		defer stop()
		_, stopErr := client.StopPluginBackend(cleanup, id, 3000)
		check(stopErr)
		for cleanup.Err() == nil {
			receipt, destroyErr := client.DestroyPluginBackend(cleanup, id)
			check(destroyErr)
			if receipt.Destroyed {
				return
			}
			_, err := client.WaitBackendEvents(cleanup, id, 250)
			check(err)
		}
		check(cleanup.Err())
	})
	prefs := store.At(t.TempDir())
	check(prefs.Save(settingsFile, settings{Theme: themeChoice("dark"), Language: "zh-Hans", DisableAutoSave: true}))
	var window *headless.Session
	h := newHarnessWithDriver(t, Options{Kernel: &testKernel{Client: client}, Store: prefs}, func(config app.Config) (*app.Driver, func(), error) {
		config.Width, config.Height = 1440, 900
		var err error
		window, err = headless.Open(config, nil, headless.Options{})
		if err != nil {
			return nil, nil, err
		}
		return window.Driver(), window.Close, nil
	})
	root := launch.WorkingDirectory
	path := filepath.Join(root, "demo", "src", "Sample.java")
	h.open(root)
	p := h.app.project
	h.app.openFile(p, path)
	h.settleChain()
	d := p.docs.byPath(path)
	if d == nil {
		t.Fatal("Sample.java not opened")
	}
	h.app.focusDocument(d.id)
	h.app.plugins, err = pluginservice.Open(client, prefs, t.TempDir())
	check(err)
	tracker := pluginlsp.New(client, id)
	server := &pluginServer{session: &pluginservice.LanguageSession{PluginID: launch.PluginID, Session: pluginbackend.Session{ID: id}, Documents: tracker}, project: p, cancel: func() {}}
	h.app.pluginServerMu.Lock()
	h.app.pluginServers = map[string]*pluginServer{launch.PluginID: server}
	h.app.pluginServerLanguages = map[string]string{"java": launch.PluginID}
	h.app.pluginServerMu.Unlock()
	t.Cleanup(func() {
		h.app.pluginServerMu.Lock()
		delete(h.app.pluginServers, launch.PluginID)
		delete(h.app.pluginServerLanguages, "java")
		h.app.pluginServerMu.Unlock()
	})
	d.languageID = "java"
	text := func() string { return d.view.TextSnapshot().String() }
	await := func(label string, done func() bool) {
		t.Helper()
		deadline, release := context.WithTimeout(ctx, 40*time.Second)
		defer release()
		for deadline.Err() == nil {
			// Workspace edit workers post to the window and wait for acknowledgement.
			// Pump first instead of joining all workers before each frame.
			check(h.driver.Pump())
			if done() {
				return
			}
			events, err := client.WaitBackendEvents(deadline, id, 200)
			check(err)
			for _, event := range events {
				switch event.Type {
				case "stateChanged":
					if event.State == "failed" {
						t.Fatal("JDT failed", event.Message)
					}
					server.buildReady = event.State == "ready"
				case pluginFeaturesChanged:
					h.app.applyServerFeatures(server, event)
				case pluginbackend.EventDiagnostics:
					diagnostics, err := core.PluginDiagnosticsFromEvent(event)
					check(err)
					h.app.applyServerDiagnostics(server, diagnostics)
				case pluginSemanticCompleted:
					t.Logf("%s: %s", label, event.Method)
					if event.Method == pluginMethodCodeActions {
						actions, err := core.PluginSemanticCodeActions(event)
						check(err)
						if len(actions) == 0 {
							t.Fatalf("%s: no actions, error=%s result=%.200s selection=%q", label, event.Error, event.Result, d.view.SelectedText())
						}
					}
					h.app.applyPluginSemanticEvent(server, event)
				}
			}
			h.app.invalidator.Invalidate()
		}
		t.Fatalf("timed out: %s; features=%v, text=%s", label, server.features, text())
	}
	await("initialize", func() bool {
		return server.isReady() && server.features["completionResolve"] && server.features["codeAction.source.organizeImports"]
	})
	uri, err := client.PluginDocumentURI(ctx, path, "auto")
	check(err)
	uri, err = tracker.Open(ctx, pluginlsp.Document{URI: uri, LanguageID: "java", Text: text()})
	check(err)
	d.sync.opened, d.sync.pluginID, d.sync.uri = true, launch.PluginID, uri
	await("diagnostics", func() bool { return len(h.app.diagnosticsOnLine(launch.PluginID, path, 3)) > 0 })
	photo := func(scene string) {
		t.Helper()
		h.app.invalidator.Invalidate()
		h.settleWithin(ctx)
		check(window.Screenshot(filepath.Join(os.Getenv("LITHE_JAVA_EDITOR_OUTPUT"), scene+".png")))
	}
	selectText := func(needle string, selectAll bool) {
		t.Helper()
		start := strings.Index(text(), needle)
		if start < 0 {
			t.Fatalf("missing %s in %s", needle, text())
		}
		end := start + len(needle)
		if !selectAll {
			start = end
		}
		d.view.SetSelection(start, end)
		h.app.invalidator.Invalidate()
		h.settleWithin(ctx)
	}
	selectText("ArrayLis", false)
	check(h.driver.Key(gfx.KeySpace, gfx.ModifierControl))
	await("completion", func() bool { return h.app.semantics.completion.open })
	choice := -1
	for i, item := range h.app.semantics.completion.items {
		if item.Label == "ArrayList" && item.Detail == "java.util.ArrayList" && len(item.ResolvePayload) > 0 {
			choice = i
			break
		}
	}
	if choice < 0 {
		t.Fatal("missing lazy ArrayList completion")
	}
	for range choice {
		check(h.driver.Key(gfx.KeyDown, 0))
	}
	photo("completion")
	check(h.driver.Key(gfx.KeyEnter, 0))
	await("auto import", func() bool {
		return strings.Contains(text(), "import java.util.ArrayList;") && strings.Contains(text(), "ArrayList items;") && h.app.semanticDocumentReady(d)
	})
	await("diagnostics after import", func() bool {
		line, _ := d.view.PositionOf(strings.Index(text(), "LocalDate"))
		for _, problem := range h.app.diagnosticsOnLine(launch.PluginID, path, line) {
			if strings.Contains(problem.Message, "LocalDate") {
				return true
			}
		}
		return false
	})
	photo("auto-import")
	action := func(label, title, after string) {
		t.Helper()
		cell, ok := d.view.CaretRect()
		if !ok {
			t.Fatal("no caret")
		}
		cell.X -= 2
		h.rightClickAt(cell)
		h.popupClick(h.shared("desktop.contextMenu.code"))
		if label == "quickFix" {
			photo("menu")
		}
		h.popupClick(h.shared("desktop.intentions." + label))
		await(label, func() bool { return h.app.semantics.codeActions.open })
		index := -1
		var titles []string
		for i, a := range h.app.semantics.codeActions.actions {
			titles = append(titles, a.Title)
			if label == "quickFix" && strings.HasPrefix(a.Title, "Create ") && strings.Contains(a.Title, "LocalDate") {
				t.Fatalf("unsupported creation offered: %s", a.Title)
			}
			if a.Title == title && a.Edit != nil {
				index = i
			}
		}
		if index < 0 {
			t.Fatalf("missing %q in %v", title, titles)
		}
		for range index {
			check(h.driver.Key(gfx.KeyDown, 0))
		}
		photo(label)
		check(h.driver.Key(gfx.KeyEnter, 0))
		await(label+" applied", func() bool {
			return strings.Contains(text(), after) && (label != "organizeImports" || !strings.Contains(text(), "import java.util.Set;")) && h.app.semanticDocumentReady(d)
		})
		photo(label + "-applied")
	}
	selectText("LocalDate", true)
	action("quickFix", "Import 'LocalDate' (java.time)", "import java.time.LocalDate;")
	selectText("String name", false)
	action("organizeImports", "Organize imports", "import java.util.ArrayList;")
	if strings.Contains(text(), "import java.util.Set;") {
		t.Fatal("unused import remains")
	}
	selectText("String name", false)
	action("source", "Generate Getters and Setters", "public String getName()")
	if !strings.Contains(text(), "void setName(") {
		t.Fatal("missing setter")
	}
	selectText("n + n", true)
	action("refactor", "Extract to method", "private int extracted(")
	if !strings.Contains(text(), "return extracted(n);") {
		t.Fatal("call site not updated")
	}
	// Compile a copy of the edited buffer, not the original incomplete source on disk.
	check(os.WriteFile(filepath.Join(filepath.Dir(root), "Sample.java"), []byte(text()), 0o600))
}
