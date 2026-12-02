import { useEffect, useRef } from "react";
import { AlertCircle, CheckCircle2, Info, X } from "lucide-react";
import { useAppStore } from "../store/useAppStore";
import type { ToastKind } from "../types";

function ToastIcon({ kind }: { kind: ToastKind }) {
  switch (kind) {
    case "error":
      return <AlertCircle size={15} aria-hidden="true" />;
    case "success":
      return <CheckCircle2 size={15} aria-hidden="true" />;
    case "info":
      return <Info size={15} aria-hidden="true" />;
  }
}

export function ToastStack() {
  const toasts = useAppStore((s) => s.toasts);
  const dismissToast = useAppStore((s) => s.dismissToast);
  const timersRef = useRef<Map<string, ReturnType<typeof setTimeout>>>(new Map());

  useEffect(() => {
    const activeIds = new Set(toasts.map((t) => t.id));

    for (const [id, handle] of timersRef.current.entries()) {
      if (!activeIds.has(id)) {
        clearTimeout(handle);
        timersRef.current.delete(id);
      }
    }

    for (const toast of toasts) {
      if (toast.durationMs > 0 && !timersRef.current.has(toast.id)) {
        const handle = setTimeout(() => {
          timersRef.current.delete(toast.id);
          dismissToast(toast.id);
        }, toast.durationMs);
        timersRef.current.set(toast.id, handle);
      }
    }
  }, [toasts, dismissToast]);

  useEffect(() => {
    const timers = timersRef.current;
    return () => {
      for (const handle of timers.values()) {
        clearTimeout(handle);
      }
      timers.clear();
    };
  }, []);

  if (toasts.length === 0) {
    return null;
  }

  return (
    <div
      className="toast-stack"
      aria-live="polite"
      aria-relevant="additions removals"
    >
      {toasts.map((toast) => (
        <div
          key={toast.id}
          role={toast.kind === "error" ? "alert" : "status"}
          className={`toast-item toast-${toast.kind}`}
        >
          <span className="toast-icon">
            <ToastIcon kind={toast.kind} />
          </span>
          <span className="toast-message">{toast.message}</span>
          <button
            type="button"
            className="toast-close"
            aria-label="Dismiss notification"
            onClick={() => dismissToast(toast.id)}
          >
            <X size={13} aria-hidden="true" />
          </button>
        </div>
      ))}
    </div>
  );
}
