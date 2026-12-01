import { useEffect, useState } from "react";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { X } from "lucide-react";
import { api, isTauriRuntime } from "./api/tauri";
import { AddDownloadDialog } from "./components/AddDownloadDialog";
import { DetailPanel } from "./components/DetailPanel";
import { DownloadsTable } from "./components/DownloadsTable";
import { QueueManager } from "./components/QueueManager";
import { SettingsView } from "./components/SettingsView";
import { Sidebar } from "./components/Sidebar";
import { Toolbar } from "./components/Toolbar";
import { useAppStore } from "./store/useAppStore";
import { parseUrlLines } from "./utils/format";

export function App() {
  const activeView = useAppStore((s) => s.activeView);
  const settings = useAppStore((s) => s.settings);
  const errorBanner = useAppStore((s) => s.errorBanner);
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

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const tag = (e.target as HTMLElement | null)?.tagName;
      const inInput = tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT";
      if (e.key === "[" && !inInput && !addDialogOpen && activeView === "downloads") {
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
  }, [addDialogOpen, activeView, sidebarOpen, toggleSidebar, closeSidebar, clearSelection]);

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

      {errorBanner && (
        <div className="error-banner" role="alert">
          <span>{errorBanner}</span>
          <button
            type="button"
            className="btn btn-ghost"
            onClick={() => setErrorBanner(null)}
            aria-label="Dismiss error"
          >
            <X size={13} aria-hidden="true" />
          </button>
        </div>
      )}

      <div className="app-body">
        <Sidebar />
        <main className="workspace workspace-column">
          {activeView === "downloads" && (
            <>
              <DownloadsTable />
              <DetailPanel />
            </>
          )}
          {activeView === "queues" && <QueueManager />}
          {activeView === "settings" && <SettingsView />}
        </main>
      </div>

      <AddDownloadDialog />

      {draggingOver && (
        <div className="drop-overlay">
          Drop URL or text file with URLs to add downloads
        </div>
      )}
    </div>
  );
}
