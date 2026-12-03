import { describe, expect, it, vi } from "vitest";
import { DEFAULT_SETTINGS } from "../shared/constants.js";
import type {
  ActiveTabInspection,
  PopupStatus,
  RuntimeMessage,
} from "../shared/types.js";
import {
  buildBatchViewItems,
  createPopupController,
  formatStatusView,
  type PopupMessenger,
  renderStatus,
} from "./popup.js";

describe("popup helpers and controller", () => {
  it("formats status view models and renders status elements without DOM", () => {
    expect(
      formatStatusView({
        enabled: true,
        hostConnected: true,
        hostVersion: "0.4.0",
        appRunning: true,
        activeCount: 2,
        queuedCount: 1,
      }),
    ).toEqual({
      dotClass: "ok",
      title: "Connected to Photon",
      detail: "Native host v0.4.0. Desktop app is running.",
      countsText: "2 active, 1 queued",
    });

    const classes = new Set<string>();
    const elements = {
      enabledToggle: { checked: false },
      enabledLabel: { textContent: null as string | null },
      statusDot: {
        classList: {
          remove: (...tokens: string[]) => {
            for (const t of tokens) classes.delete(t);
          },
          add: (...tokens: string[]) => {
            for (const t of tokens) classes.add(t);
          },
        },
      },
      statusTitle: { textContent: null as string | null },
      statusDetail: { textContent: null as string | null },
      statusCounts: { textContent: null as string | null, hidden: true },
    };

    renderStatus(elements, {
      enabled: true,
      hostConnected: true,
      hostVersion: "0.4.0",
      appRunning: true,
      activeCount: 0,
      queuedCount: 0,
    });

    expect(elements.enabledToggle.checked).toBe(true);
    expect(elements.enabledLabel.textContent).toBe("On");
    expect(classes.has("ok")).toBe(true);
    expect(elements.statusCounts.textContent).toBe("Idle");
    expect(elements.statusCounts.hidden).toBe(false);
  });

  it("builds batch view items with labels, domains, categories, and pre-selection", () => {
    const items = buildBatchViewItems(
      [
        {
          url: "https://cdn.example.org/releases/ubuntu.iso",
          text: "",
          tag: "a",
        },
        {
          url: "https://cdn.example.org/docs/guide.pdf",
          text: "Install guide",
          tag: "a",
        },
        {
          url: "https://cdn.example.org/about",
          text: "About",
          tag: "a",
        },
      ],
      DEFAULT_SETTINGS,
    );

    expect(items).toEqual([
      {
        url: "https://cdn.example.org/releases/ubuntu.iso",
        label: "ubuntu.iso",
        domain: "cdn.example.org",
        tag: "a",
        category: "archives",
        selected: true,
      },
      {
        url: "https://cdn.example.org/docs/guide.pdf",
        label: "Install guide",
        domain: "cdn.example.org",
        tag: "a",
        category: "documents",
        selected: true,
      },
      {
        url: "https://cdn.example.org/about",
        label: "About",
        domain: "cdn.example.org",
        tag: "a",
        category: "other",
        selected: false,
      },
    ]);
  });

  it("drives video grab, batch filtering, selection, and send_batch through controller", async () => {
    const sendRuntimeMessage = vi.fn(async (msg: RuntimeMessage) => {
      if (msg.type === "get_status") {
        return {
          enabled: true,
          hostConnected: true,
          hostVersion: "0.4.0",
          appRunning: true,
          activeCount: 1,
          queuedCount: 0,
          ytdlpAvailable: true,
        } satisfies PopupStatus;
      }
      if (msg.type === "inspect_active_tab") {
        return {
          tabUrl: "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
          tabTitle: "Sample Video",
          isVideoPage: true,
          videoReason: "url_pattern",
          siteLabel: "YouTube",
          links: [
            {
              url: "https://cdn.example.org/archive.zip",
              text: "Source zip",
              tag: "a",
            },
            {
              url: "https://cdn.example.org/video.mp4",
              text: "Direct MP4",
              tag: "video",
            },
            {
              url: "https://cdn.example.org/about",
              text: "About",
              tag: "a",
            },
          ],
          matchedUrls: [
            "https://cdn.example.org/archive.zip",
            "https://cdn.example.org/video.mp4",
            "https://cdn.example.org/about",
          ],
          preselectedUrls: [
            "https://cdn.example.org/archive.zip",
            "https://cdn.example.org/video.mp4",
          ],
        } satisfies ActiveTabInspection;
      }
      if (msg.type === "grab_media") {
        return { ok: true };
      }
      if (msg.type === "send_batch") {
        return { ok: true, addedCount: msg.items.length };
      }
      return { ok: true };
    });

    const messenger: PopupMessenger = {
      sendRuntimeMessage: sendRuntimeMessage as PopupMessenger["sendRuntimeMessage"],
      openOptionsPage: vi.fn(async () => {}),
    };

    const controller = createPopupController(messenger);
    const initial = await controller.refresh();

    expect(initial.inspection.isVideoPage).toBe(true);
    expect(initial.inspection.siteLabel).toBe("YouTube");
    expect(initial.batchItems.filter((i) => i.selected)).toHaveLength(2);

    controller.setMediaFormat("bestaudio/best");
    const grabResult = await controller.grabMedia();
    expect(grabResult).toEqual({ ok: true });
    expect(sendRuntimeMessage).toHaveBeenCalledWith({
      type: "grab_media",
      url: "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
      referrer: "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
      ytdlpFormat: "bestaudio/best",
    });
    expect(controller.getState().mediaFeedback).toEqual({
      text: "Sent to Photon",
      isError: false,
    });

    controller.toggleBatchPanel(true);
    controller.setCategoryFilter("archives");
    expect(controller.getState().batchItems.map((i) => i.url)).toEqual([
      "https://cdn.example.org/archive.zip",
    ]);

    const batchRes = await controller.sendSelectedBatch();
    expect(batchRes).toEqual({ ok: true, addedCount: 1 });
    expect(sendRuntimeMessage).toHaveBeenLastCalledWith({
      type: "send_batch",
      items: [
        {
          url: "https://cdn.example.org/archive.zip",
          referrer: "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
        },
      ],
    });
    expect(controller.getState().batchFeedback).toEqual({
      text: "Queued 1 link in Photon",
      isError: false,
    });

    controller.selectNoneBatch();
    expect(controller.getState().batchItems.every((i) => !i.selected)).toBe(true);
    controller.selectAllBatch();
    expect(controller.getState().batchItems.every((i) => i.selected)).toBe(true);
  });
});
