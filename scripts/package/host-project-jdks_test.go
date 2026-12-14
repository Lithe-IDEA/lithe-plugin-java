// Java-owned host integration. Run via test-host-project-jdks.mjs with the
// matching desktop and Core. Only archive transport is replaced with local files.
package pluginservice_test

import (
	"context"
	"encoding/json"
	"fmt"
	"net/http"
	"os"
	"path/filepath"
	"runtime"
	"slices"
	"sync/atomic"
	"testing"
	"time"

	"github.com/1lck/Lithe-IDEA/desktop/internal/core"
	"github.com/1lck/Lithe-IDEA/desktop/internal/marketplace"
	"github.com/1lck/Lithe-IDEA/desktop/internal/pluginpkg"
	"github.com/1lck/Lithe-IDEA/desktop/internal/pluginservice"
	"github.com/1lck/Lithe-IDEA/desktop/internal/pluginstate"
	"github.com/1lck/Lithe-IDEA/desktop/internal/store"
	"github.com/1lck/Lithe-IDEA/desktop/internal/toolchain"
)

type projectArchive func(*http.Request) (*http.Response, error)

func (f projectArchive) RoundTrip(r *http.Request) (*http.Response, error) { return f(r) }

func TestProjectJDKs(t *testing.T) {
	ctx, cancel := context.WithTimeout(context.Background(), 320*time.Second)
	defer cancel()
	manifest, err := os.ReadFile(os.Getenv("PROJECT_JDK_MANIFEST"))
	if err != nil {
		t.Fatal(err)
	}
	var identity struct{ ID, Version string }
	if err := json.Unmarshal(manifest, &identity); err != nil {
		t.Fatal(err)
	}
	kernel := core.NewClient()
	prefs := store.At(t.TempDir())
	s, err := pluginservice.Open(kernel, prefs, t.TempDir())
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(s.Contexts.CloseAll)
	stage, err := pluginpkg.NewStaging(s.Root)
	if err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(stage, pluginpkg.ManifestFile), manifest, 0600); err != nil {
		t.Fatal(err)
	}
	if _, err := pluginpkg.Install(s.Root, identity.ID, identity.Version, stage); err != nil {
		t.Fatal(err)
	}
	if err := pluginstate.New(prefs).SetEnabled(identity.ID, true); err != nil {
		t.Fatal(err)
	}
	for _, osName := range []string{"macos", "linux", "windows"} {
		for _, arch := range []string{"x86_64", "arm64"} {
			platform := core.ManagedRuntimePlatform{OS: osName, Arch: arch}
			planned, err := kernel.PlanManagedRuntimes(ctx, manifest, platform)
			want := 10
			if osName == "windows" && arch == "arm64" {
				want = 4
			} else if osName == "macos" && arch == "arm64" {
				want = 9
			}
			if err != nil || len(planned.Dependencies) != 2 || len(planned.ToolDownloads) != want {
				t.Fatalf("plan for %v: %v %+v", platform, err, planned)
			}
			for _, offer := range planned.ToolDownloads {
				if offer.Tool != "java" || offer.OS != osName || offer.Arch != arch {
					t.Fatalf("unexpected project JDK for %v: %+v", platform, offer)
				}
			}
		}
	}
	plan, err := kernel.PlanManagedRuntimes(ctx, manifest, pluginservice.ArchivePlatform())
	if err != nil || len(plan.ToolDownloads) == 0 {
		t.Fatalf("native plan: %v %+v", err, plan)
	}
	manifests := []json.RawMessage{manifest}
	project := t.TempDir()
	discover := func() toolchain.Snapshot {
		t.Helper()
		opts := toolchain.Options{Downloads: make(map[string][]toolchain.Download), GlobalRoot: prefs.Dir(), Platform: toolchain.PlatformName(runtime.GOOS)}
		opts.ManagedHomes, opts.ManagedTools, opts.ManagedDependencies = s.ManagedToolchainFacts(ctx, manifests, opts.Downloads)
		if len(opts.ManagedHomes) > 0 || opts.ManagedTools["java"] != "" || opts.ManagedTools["jdtls-runtime"] != identity.ID {
			t.Fatal("service tool changed")
		}
		snapshot, err := toolchain.Load(ctx, kernel, project, ".", manifests, opts)
		if err != nil {
			t.Fatal(err)
		}
		return snapshot
	}
	java := func(snapshot toolchain.Snapshot) toolchain.Tool {
		t.Helper()
		for _, tool := range snapshot.Tools {
			if tool.ID == "java" && len(tool.Downloads) == len(plan.ToolDownloads) {
				return tool
			}
		}
		t.Fatal("missing Java choices")
		return toolchain.Tool{}
	}
	choose := func(snapshot toolchain.Snapshot, index int) {
		t.Helper()
		tool := java(snapshot)
		offer := plan.ToolDownloads[index]
		home := tool.Downloads[index].InstalledHome
		pos := slices.IndexFunc(tool.Installations, func(row core.ToolchainInstallation) bool { return row.Home == home && row.Version == offer.Version })
		if pos < 0 || !slices.Contains(tool.ManagedRuntimeHomes, home) {
			t.Fatalf("%s missing from %v; skipped: %v", home, tool.Installations, tool.Skipped)
		}
		if _, err := os.Stat(filepath.Join(home, "bin", "javac"+filepath.Ext(offer.Executable))); err != nil {
			t.Fatal(err)
		}
		pin := core.ToolchainPin{Home: home, Version: offer.Version, Provider: tool.Installations[pos].Provider}
		if _, _, err := snapshot.SavePins(ctx, kernel, []toolchain.Edit{{Tool: "java", Pin: &pin}}); err != nil {
			t.Fatal(err)
		}
		selection, err := toolchain.Resolve(ctx, kernel, project, ".", "java", "", nil, manifests, toolchain.Options{GlobalRoot: prefs.Dir()})
		if err != nil || selection.Home == nil || *selection.Home != home || selection.Version != pin.Version ||
			selection.Environment["JAVA_HOME"] != home || selection.Executable != filepath.Join(home, offer.Executable) {
			t.Fatalf("saved selection: %+v %v", selection, err)
		}
		t.Logf("verified %s %s, %d managed project installations", offer.ID, selection.Version, len(tool.ManagedRuntimeHomes))
	}
	for index, offer := range plan.ToolDownloads {
		var requests atomic.Int32
		s.RuntimeDownloader = marketplace.NewArchiveDownloader(&http.Client{Transport: projectArchive(func(request *http.Request) (*http.Response, error) {
			if request.URL.String() != offer.URL {
				return nil, fmt.Errorf("unexpected archive request")
			}
			requests.Add(1)
			file, err := os.Open(filepath.Join(os.Getenv("PROJECT_JDK_CACHE"), offer.SHA256))
			if err != nil {
				return nil, err
			}
			info, err := file.Stat()
			if err != nil {
				_ = file.Close()
				return nil, err
			}
			return &http.Response{StatusCode: http.StatusOK, Header: make(http.Header), Body: file, ContentLength: info.Size(), Request: request}, nil
		})})
		before := java(discover())
		if err := s.PrepareToolDownload(ctx, before.Downloads[index], nil); err != nil {
			t.Fatalf("install %s: %v", offer.ID, err)
		}
		snapshot := discover()
		tool := java(snapshot)
		if requests.Load() != 1 || len(tool.ManagedRuntimeHomes) != index+1 {
			t.Fatalf("transfers=%d, homes=%v", requests.Load(), tool.ManagedRuntimeHomes)
		}
		if (before.Pin == nil) != (tool.Pin == nil) || before.Pin != nil && *before.Pin != *tool.Pin {
			t.Fatal("install changed a pin")
		}
		choose(snapshot, index)
	}
	// Re-select the same version from two vendors after every installation is present.
	for _, id := range []string{"temurin-25", "microsoft-25", "zulu-8"} {
		index := slices.IndexFunc(plan.ToolDownloads, func(offer core.ToolDownload) bool { return offer.ID == id })
		if index >= 0 {
			choose(discover(), index)
		}
	}
}
