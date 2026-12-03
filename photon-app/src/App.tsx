import { useEffect, useState } from "react";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { api, isTauriRuntime } from "./api/tauri";
import { AddDownloadDialog } from "./components/AddDownloadDialog";
import { DetailPanel } from "./components/DetailPanel";
import { DownloadsTable } from "./components/DownloadsTable";
import { QueueManager } from "./components/QueueManager";
import { SettingsView } from "./components/SettingsView";
import { Sidebar } from "./components/Sidebar";
import { ToastStack } from "./components/ToastStack";
import { Toolbar } from "./components/Toolbar";
import { useAppStore } from "./store/useAppStore";
import { parseUrlLines } from "./utils/format";

function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName;
  if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") {
    return true;
  }
  return (
    target.isContentEditable ||
    target.closest('[contenteditable="true"]') !== null
  );
}

function isInteractiveTarget(target: EventTarget | null): boolean {
  if (isEditableTarget(target)) return true;
  if (!(target instanceof Element)) return false;
  return (
    target.closest(
      'button, a, [role="button"], [role="menuitem"], [role="switch"], [role="option"], summary',
    ) !== null
  );
}

export function App() {
  const activeView = useAppStore((s) => s.activeView);
  const setActiveView = useAppStore((s) => s.setActiveView);
  const settings = useAppStore((s) => s.settings);
  const setErrorBanner = useAppStore((s) => s.setErrorBanner);
  const refreshAll = useAppStore((s) => s.refreshAll);
  const applyEventBatch = useAppStore((s) => s.applyEventBatch);
  const openAddDialog = useAppStore((s) => s.openAddDialog);
  const clearSelection = useAppStore((s) => s.clearSelection);
  const addDialogOpen = useAppStore((s) => s.addDialogOpen);
  const sidebarOpen = useAppStore((s) => s.sidebarOpen);
  const toggleSidebar = useAppStore((s) => s.toggleSidebar);
  const closeSidebar = useAppStore((s) => s.closeSidebar);

  const [draggingOver, setDraggingOver] = useState(false);
  const [displayedView, setDisplayedView] = useState(activeView);
  const [transitionPhase, setTransitionPhase] = useState<
    "idle" | "covering" | "revealing"
  >("idle");

  useEffect(() => {
    if (activeView === displayedView) return;
    const reduced =
      typeof window !== "undefined" &&
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    if (reduced) {
      setDisplayedView(activeView);
      setTransitionPhase("idle");
      return;
    }

    setTransitionPhase("covering");
    let revealTimer: ReturnType<typeof setTimeout> | null = null;
    const coverTimer = setTimeout(() => {
      setDisplayedView(activeView);
      setTransitionPhase("revealing");
      revealTimer = setTimeout(() => {
        setTransitionPhase("idle");
      }, 240);
    }, 170);

    return () => {
      clearTimeout(coverTimer);
      if (revealTimer) clearTimeout(revealTimer);
    };
  }, [activeView, displayedView]);

  useEffect(() => {
    const focusAndSelectSearch = () => {
      const input = document.getElementById(
        "downloads-search-input",
      ) as HTMLInputElement | null;
      if (input) {
        input.focus();
        input.select();
      }
    };

    const focusSearchInput = () => {
      if (sidebarOpen) {
        closeSidebar();
      }
      if (activeView !== "downloads") {
        setActiveView("downloads");
        window.requestAnimationFrame(() => {
          focusAndSelectSearch();
        });
      } else {
        focusAndSelectSearch();
      }
    };

    const onKeyDown = (e: KeyboardEvent) => {
      const keyLower = e.key.toLowerCase();

      if (
        (e.ctrlKey || e.metaKey) &&
        !e.altKey &&
        !e.shiftKey &&
        keyLower === "n"
      ) {
        e.preventDefault();
        if (!addDialogOpen) {
          openAddDialog("");
        }
        return;
      }

      if (
        (e.ctrlKey || e.metaKey) &&
        !e.altKey &&
        !e.shiftKey &&
        keyLower === "f" &&
        !addDialogOpen
      ) {
        e.preventDefault();
        focusSearchInput();
        return;
      }

      if (
        e.key === "/" &&
        !e.ctrlKey &&
        !e.metaKey &&
        !e.altKey &&
        !isEditableTarget(e.target) &&
        !addDialogOpen &&
        activeView === "downloads"
      ) {
        e.preventDefault();
        focusSearchInput();
        return;
      }

      if (
        e.key === " " &&
        !e.ctrlKey &&
        !e.metaKey &&
        !e.altKey &&
        !addDialogOpen &&
        !sidebarOpen &&
        activeView === "downloads" &&
        !isInteractiveTarget(e.target)
      ) {
        const { selectedIds, downloads } = useAppStore.getState();
        if (selectedIds.length === 0) return;

        e.preventDefault();
        const selectedRecords = downloads.filter((d) =>
          selectedIds.includes(d.id),
        );
        const pausable = selectedRecords.filter(
          (d) =>
            d.status === "downloading" ||
            d.status === "probing" ||
            d.status === "queued" ||
            d.status === "seeding",
        );
        const resumable = selectedRecords.filter(
          (d) =>
            d.status === "paused" ||
            d.status === "failed" ||
            d.status === "auth_required",
        );

        const targets = pausable.length > 0 ? pausable : resumable;
        if (targets.length === 0) return;

        void (async () => {
          const errors: string[] = [];
          for (const dl of targets) {
            try {
              if (pausable.length > 0) {
                await api.pauseDownload(dl.id);
              } else {
                await api.resumeDownload(dl.id);
              }
            } catch (err) {
              errors.push(String(err));
            }
          }
          if (errors.length > 0) {
            setErrorBanner(errors[0] ?? "Action failed");
          }
        })();
        return;
      }

      if (
        e.key === "[" &&
        !e.ctrlKey &&
        !e.metaKey &&
        !e.altKey &&
        !isEditableTarget(e.target) &&
        !addDialogOpen &&
        activeView === "downloads"
      ) {
        e.preventDefault();
        toggleSidebar();
        return;
      }

      if (e.key === "Escape" && !addDialogOpen) {
        if (sidebarOpen) {
          closeSidebar();
        } else if (activeView === "downloads") {
          clearSelection();
        }
      }
    };

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    addDialogOpen,
    activeView,
    sidebarOpen,
    setActiveView,
    toggleSidebar,
    closeSidebar,
    clearSelection,
    openAddDialog,
    setErrorBanner,
  ]);

  useEffect(() => {
    const theme = settings?.theme ?? "system";
    document.documentElement.setAttribute("data-theme", theme);
  }, [settings?.theme]);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    void refreshAll();

    let unlistenEvents: (() => void) | undefined;
    let unlistenClip: (() => void) | undefined;
    let unlistenDrop: (() => void) | undefined;

    void api
      .listenCoreEvents((batch) => {
        if (batch.resync) {
          void refreshAll();
        } else {
          applyEventBatch(batch);
        }
      })
      .then((fn) => {
        unlistenEvents = fn;
      });

    void api
      .listenClipboardUrl((url) => {
        openAddDialog(url);
      })
      .then((fn) => {
        unlistenClip = fn;
      });

    void getCurrentWebview()
      .onDragDropEvent(async (event) => {
        if (event.payload.type === "over") {
          setDraggingOver(true);
        } else if (event.payload.type === "leave") {
          setDraggingOver(false);
        } else if (event.payload.type === "drop") {
          setDraggingOver(false);
          const collected: string[] = [];
          for (const path of event.payload.paths) {
            if (/\.torrent$/i.test(path)) {
              collected.push(path);
              continue;
            }
            try {
              const urls = await api.readUrlsFromFile(path);
              collected.push(...urls);
            } catch {
              // Ignore non-text files
            }
          }
          if (collected.length > 0) {
            openAddDialog(collected.join("\n"));
          }
        }
      })
      .then((fn) => {
        unlistenDrop = fn;
      })
      .catch(() => {});

    return () => {
      unlistenEvents?.();
      unlistenClip?.();
      unlistenDrop?.();
    };
  }, [refreshAll, applyEventBatch, openAddDialog]);

  const handleDragOver = (e: React.DragEvent) => {
    e.preventDefault();
    setDraggingOver(true);
  };

  const handleDragLeave = (e: React.DragEvent) => {
    if (e.currentTarget === e.target) {
      setDraggingOver(false);
    }
  };

  const handleDrop = async (e: React.DragEvent) => {
    e.preventDefault();
    setDraggingOver(false);

    const collected: string[] = [];
    const uriList = e.dataTransfer.getData("text/uri-list");
    const plain = e.dataTransfer.getData("text/plain");
    if (uriList) {
      collected.push(...parseUrlLines(uriList).valid);
    } else if (plain) {
      collected.push(...parseUrlLines(plain).valid);
    }

    if (e.dataTransfer.files && e.dataTransfer.files.length > 0) {
      for (const file of Array.from(e.dataTransfer.files)) {
        if (file.size <= 2 * 1024 * 1024) {
          try {
            const text = await file.text();
            collected.push(...parseUrlLines(text).valid);
          } catch {
            // Ignore unreadable dropped file
          }
        }
      }
    }

    const unique = Array.from(new Set(collected));
    if (unique.length > 0) {
      openAddDialog(unique.join("\n"));
    }
  };

  return (
    <div
      className="app-shell"
      onDragOver={handleDragOver}
      onDragLeave={handleDragLeave}
      onDrop={(e) => void handleDrop(e)}
    >
      <Toolbar />

      <div className="app-body">
        <Sidebar />
        <main className="workspace workspace-column">
          <div
            className={`panel-stage ${
              transitionPhase === "covering"
                ? "panel-covering"
                : transitionPhase === "revealing"
                  ? "panel-revealing"
                  : ""
            }`}
          >
            {displayedView === "downloads" && (
              <>
                <DownloadsTable />
                <DetailPanel />
              </>
            )}
            {displayedView === "queues" && <QueueManager />}
            {displayedView === "settings" && <SettingsView />}
          </div>
        </main>
      </div>

      <AddDownloadDialog />

      <ToastStack />

      {draggingOver && (
        <div className="drop-overlay">
          Drop URL or text file with URLs to add downloads
        </div>
      )}
    </div>
  );
}
