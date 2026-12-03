import { getBrowserApi } from "../shared/browserApi.js";
import { DEFAULT_SETTINGS } from "../shared/constants.js";
import { DEFAULT_YTDLP_FORMAT } from "../shared/media.js";
import {
  extractAndFilterPageLinks,
  extractHostname,
  getLinkCategory,
  isLinkPreselected,
  isMagnetUrl,
} from "../shared/rules.js";
import type {
  ActiveTabInspection,
  ExtensionSettings,
  GrabMediaResponse,
  LinkCategory,
  PageLinkItem,
  PageLinkTag,
  PopupStatus,
  RuntimeMessage,
  SendBatchResponse,
} from "../shared/types.js";

export interface StatusViewModel {
  dotClass: "ok" | "warn" | "err";
  title: string;
  detail: string;
  countsText: string;
}

export interface StatusRenderElements {
  enabledToggle: { checked: boolean };
  enabledLabel: { textContent: string | null };
  statusDot: {
    classList: {
      remove: (...tokens: string[]) => void;
      add: (...tokens: string[]) => void;
    };
  };
  statusTitle: { textContent: string | null };
  statusDetail: { textContent: string | null };
  statusCounts?: { textContent: string | null; hidden: boolean };
}

export interface BatchViewItem {
  url: string;
  label: string;
  domain: string;
  tag: PageLinkTag;
  category: LinkCategory | "other";
  selected: boolean;
}

export interface PopupMessenger {
  sendRuntimeMessage<T>(message: RuntimeMessage): Promise<T>;
  openOptionsPage(): Promise<void>;
}

export interface PopupControllerState {
  status: PopupStatus;
  inspection: ActiveTabInspection;
  mediaFormat: string;
  mediaFeedback: { text: string; isError: boolean } | null;
  mediaBusy: boolean;
  batchOpen: boolean;
  filterText: string;
  categoryFilter: LinkCategory;
  showAllLinks: boolean;
  batchItems: BatchViewItem[];
  batchFeedback: { text: string; isError: boolean } | null;
  batchBusy: boolean;
}

export function formatStatusView(status: PopupStatus): StatusViewModel {
  if (status.hostConnected && status.appRunning) {
    let countsText = "";
    if (typeof status.activeCount === "number") {
      const active = status.activeCount;
      const queued = typeof status.queuedCount === "number" ? status.queuedCount : 0;
      if (active === 0 && queued === 0) {
        countsText = "Idle";
      } else if (queued > 0) {
        countsText = `${active} active, ${queued} queued`;
      } else {
        countsText = `${active} active`;
      }
    }

    return {
      dotClass: "ok",
      title: "Connected to Photon",
      detail: status.hostVersion
        ? `Native host v${status.hostVersion}. Desktop app is running.`
        : "Desktop app is running.",
      countsText,
    };
  }

  if (status.hostConnected) {
    return {
      dotClass: "warn",
      title: "Host ready, app stopped",
      detail: status.hostVersion
        ? `Native host v${status.hostVersion}. Photon will launch on the next download.`
        : "Photon will launch automatically on the next download.",
      countsText: "",
    };
  }

  return {
    dotClass: "err",
    title: "Native host unreachable",
    detail:
      status.error ??
      "Run scripts/install-native-host.sh to connect this browser to Photon.",
    countsText: "",
  };
}

export function renderStatus(
  elements: StatusRenderElements,
  status: PopupStatus,
): void {
  const vm = formatStatusView(status);
  elements.enabledToggle.checked = status.enabled;
  elements.enabledLabel.textContent = status.enabled ? "On" : "Off";

  elements.statusDot.classList.remove("ok", "warn", "err");
  elements.statusDot.classList.add(vm.dotClass);
  elements.statusTitle.textContent = vm.title;
  elements.statusDetail.textContent = vm.detail;

  if (elements.statusCounts) {
    elements.statusCounts.textContent = vm.countsText;
    elements.statusCounts.hidden = vm.countsText.length === 0;
  }
}

function deriveLinkLabel(item: PageLinkItem): string {
  if (item.filenameHint && item.filenameHint.trim().length > 0) {
    return item.filenameHint.trim();
  }
  if (isMagnetUrl(item.url)) {
    const match = /[?&]dn=([^&]+)/i.exec(item.url);
    if (match?.[1]) {
      try {
        return decodeURIComponent(match[1].replace(/\+/g, " "));
      } catch {
        return match[1];
      }
    }
    return item.text || "Magnet torrent";
  }
  if (item.text && item.text.trim().length > 0) {
    return item.text.trim();
  }
  try {
    const parsed = new URL(item.url);
    const seg = parsed.pathname.split("/").filter(Boolean).pop();
    if (seg) {
      return decodeURIComponent(seg);
    }
    return parsed.hostname;
  } catch {
    return item.url;
  }
}

function deriveLinkDomain(url: string): string {
  if (isMagnetUrl(url)) {
    return "magnet";
  }
  return extractHostname(url) ?? "";
}

export function buildBatchViewItems(
  links: PageLinkItem[],
  settings: ExtensionSettings,
  options?: {
    filterText?: string;
    categoryFilter?: LinkCategory;
    showAllLinks?: boolean;
    selectedUrls?: ReadonlySet<string>;
  },
): BatchViewItem[] {
  const filtered = extractAndFilterPageLinks(links, settings, {
    filterText: options?.filterText,
    categoryFilter: options?.categoryFilter,
    ignoreIncludedExtensions: options?.showAllLinks === true,
  });

  return filtered.map((item) => ({
    url: item.url,
    label: deriveLinkLabel(item),
    domain: deriveLinkDomain(item.url),
    tag: item.tag,
    category: getLinkCategory(item),
    selected: options?.selectedUrls
      ? options.selectedUrls.has(item.url)
      : isLinkPreselected(item, settings),
  }));
}

export function createPopupController(
  messenger: PopupMessenger,
  onChange?: (state: PopupControllerState) => void,
) {
  const state: PopupControllerState = {
    status: {
      enabled: true,
      hostConnected: false,
      appRunning: false,
    },
    inspection: {
      isVideoPage: false,
      videoReason: "none",
      links: [],
      matchedUrls: [],
      preselectedUrls: [],
    },
    mediaFormat: DEFAULT_YTDLP_FORMAT,
    mediaFeedback: null,
    mediaBusy: false,
    batchOpen: false,
    filterText: "",
    categoryFilter: "all",
    showAllLinks: false,
    batchItems: [],
    batchFeedback: null,
    batchBusy: false,
  };

  let selectedUrls = new Set<string>();
  let matchedUrlSet = new Set<string>();

  function emit(): void {
    onChange?.(getState());
  }

  function recomputeBatchItems(): void {
    const baseLinks = state.showAllLinks
      ? state.inspection.links
      : state.inspection.links.filter((item) => matchedUrlSet.has(item.url));

    state.batchItems = buildBatchViewItems(baseLinks, DEFAULT_SETTINGS, {
      filterText: state.filterText,
      categoryFilter: state.categoryFilter,
      showAllLinks: true,
      selectedUrls,
    });
  }

  function getState(): PopupControllerState {
    return {
      ...state,
      batchItems: state.batchItems.map((item) => ({ ...item })),
    };
  }

  async function refresh(): Promise<PopupControllerState> {
    const [statusResult, inspectionResult] = await Promise.allSettled([
      messenger.sendRuntimeMessage<PopupStatus>({ type: "get_status" }),
      messenger.sendRuntimeMessage<ActiveTabInspection>({
        type: "inspect_active_tab",
      }),
    ]);

    if (statusResult.status === "fulfilled" && statusResult.value) {
      state.status = statusResult.value;
    } else {
      state.status = {
        enabled: state.status.enabled,
        hostConnected: false,
        appRunning: false,
        error:
          statusResult.status === "rejected" && statusResult.reason instanceof Error
            ? statusResult.reason.message
            : "Failed to query background",
      };
    }

    if (inspectionResult.status === "fulfilled" && inspectionResult.value) {
      state.inspection = inspectionResult.value;
      matchedUrlSet = new Set(inspectionResult.value.matchedUrls);
      selectedUrls = new Set(inspectionResult.value.preselectedUrls);
      if (
        !state.showAllLinks &&
        matchedUrlSet.size === 0 &&
        inspectionResult.value.links.length > 0
      ) {
        state.showAllLinks = true;
      }
      recomputeBatchItems();
    }

    emit();
    return getState();
  }

  async function setEnabled(enabled: boolean): Promise<PopupControllerState> {
    try {
      state.status = await messenger.sendRuntimeMessage<PopupStatus>({
        type: "set_enabled",
        enabled,
      });
    } catch {
      await refresh();
      return getState();
    }
    emit();
    return getState();
  }

  function setMediaFormat(format: string): void {
    state.mediaFormat = format || DEFAULT_YTDLP_FORMAT;
    emit();
  }

  async function grabMedia(): Promise<GrabMediaResponse> {
    const tabUrl = state.inspection.tabUrl;
    if (!tabUrl || !/^https?:/i.test(tabUrl)) {
      const resp: GrabMediaResponse = {
        ok: false,
        error: "Open an HTTP(S) page to grab media.",
      };
      state.mediaFeedback = { text: resp.error!, isError: true };
      emit();
      return resp;
    }

    state.mediaBusy = true;
    state.mediaFeedback = null;
    emit();

    try {
      const resp = await messenger.sendRuntimeMessage<GrabMediaResponse>({
        type: "grab_media",
        url: tabUrl,
        referrer: tabUrl,
        ytdlpFormat: state.mediaFormat,
      });
      state.mediaBusy = false;
      if (resp.ok) {
        state.mediaFeedback = { text: "Sent to Photon", isError: false };
      } else {
        state.mediaFeedback = {
          text: resp.error ?? "Failed to send media",
          isError: true,
        };
      }
      emit();
      return resp;
    } catch (err) {
      state.mediaBusy = false;
      const error =
        err instanceof Error ? err.message : "Failed to communicate with background";
      state.mediaFeedback = { text: error, isError: true };
      emit();
      return { ok: false, error };
    }
  }

  function toggleBatchPanel(open?: boolean): void {
    state.batchOpen = open !== undefined ? open : !state.batchOpen;
    emit();
  }

  function setFilterText(text: string): void {
    state.filterText = text;
    recomputeBatchItems();
    emit();
  }

  function setCategoryFilter(category: LinkCategory): void {
    state.categoryFilter = category;
    recomputeBatchItems();
    emit();
  }

  function setShowAllLinks(showAll: boolean): void {
    state.showAllLinks = showAll;
    recomputeBatchItems();
    emit();
  }

  function toggleBatchItem(url: string, selected?: boolean): void {
    const next = selected !== undefined ? selected : !selectedUrls.has(url);
    if (next) {
      selectedUrls.add(url);
    } else {
      selectedUrls.delete(url);
    }
    recomputeBatchItems();
    emit();
  }

  function selectAllBatch(): void {
    for (const item of state.batchItems) {
      selectedUrls.add(item.url);
    }
    recomputeBatchItems();
    emit();
  }

  function selectNoneBatch(): void {
    for (const item of state.batchItems) {
      selectedUrls.delete(item.url);
    }
    recomputeBatchItems();
    emit();
  }

  async function sendSelectedBatch(): Promise<SendBatchResponse> {
    const chosen = state.batchItems.filter((item) => item.selected);
    if (chosen.length === 0) {
      const resp: SendBatchResponse = {
        ok: false,
        addedCount: 0,
        error: "Select at least one link first.",
      };
      state.batchFeedback = { text: resp.error!, isError: true };
      emit();
      return resp;
    }

    state.batchBusy = true;
    state.batchFeedback = null;
    emit();

    try {
      const resp = await messenger.sendRuntimeMessage<SendBatchResponse>({
        type: "send_batch",
        items: chosen.map((item) => ({
          url: item.url,
          referrer: state.inspection.tabUrl,
        })),
      });
      state.batchBusy = false;
      if (resp.ok) {
        const noun = resp.addedCount === 1 ? "link" : "links";
        state.batchFeedback = {
          text: `Queued ${resp.addedCount} ${noun} in Photon`,
          isError: false,
        };
      } else {
        state.batchFeedback = {
          text: resp.error ?? "Failed to queue links",
          isError: true,
        };
      }
      emit();
      return resp;
    } catch (err) {
      state.batchBusy = false;
      const error =
        err instanceof Error ? err.message : "Failed to communicate with background";
      state.batchFeedback = { text: error, isError: true };
      emit();
      return { ok: false, addedCount: 0, error };
    }
  }

  function openOptions(): Promise<void> {
    return messenger.openOptionsPage();
  }

  return {
    getState,
    refresh,
    setEnabled,
    setMediaFormat,
    grabMedia,
    toggleBatchPanel,
    setFilterText,
    setCategoryFilter,
    setShowAllLinks,
    toggleBatchItem,
    selectAllBatch,
    selectNoneBatch,
    sendSelectedBatch,
    openOptions,
  };
}

function initPopupDom(): void {
  const popupRoot = document.getElementById("popup-root") as HTMLElement;
  const enabledToggle = document.getElementById("enabled-toggle") as HTMLInputElement;
  const enabledLabel = document.getElementById("enabled-label") as HTMLSpanElement;
  const statusDot = document.getElementById("status-dot") as HTMLSpanElement;
  const statusTitle = document.getElementById("status-title") as HTMLSpanElement;
  const statusDetail = document.getElementById("status-detail") as HTMLParagraphElement;
  const statusCounts = document.getElementById("status-counts") as HTMLSpanElement;

  const mediaCard = document.getElementById("media-card") as HTMLElement;
  const mediaSite = document.getElementById("media-site") as HTMLSpanElement;
  const mediaStatus = document.getElementById("media-status") as HTMLParagraphElement;
  const mediaFormat = document.getElementById("media-format") as HTMLSelectElement;
  const grabMediaBtn = document.getElementById("grab-media-btn") as HTMLButtonElement;
  const mediaFeedback = document.getElementById("media-feedback") as HTMLParagraphElement;

  const openBatchBtn = document.getElementById("open-batch-btn") as HTMLButtonElement;
  const batchPanel = document.getElementById("batch-panel") as HTMLElement;
  const batchFilterInput = document.getElementById("batch-filter-input") as HTMLInputElement;
  const batchCategoryChips = document.getElementById("batch-category-chips") as HTMLElement;
  const batchShowAll = document.getElementById("batch-show-all") as HTMLInputElement;
  const batchSelectAll = document.getElementById("batch-select-all") as HTMLButtonElement;
  const batchSelectNone = document.getElementById("batch-select-none") as HTMLButtonElement;
  const batchList = document.getElementById("batch-list") as HTMLElement;
  const batchEmpty = document.getElementById("batch-empty") as HTMLParagraphElement;
  const batchFeedback = document.getElementById("batch-feedback") as HTMLParagraphElement;
  const batchSendBtn = document.getElementById("batch-send-btn") as HTMLButtonElement;

  const refreshBtn = document.getElementById("refresh-btn") as HTMLButtonElement;
  const optionsBtn = document.getElementById("options-btn") as HTMLButtonElement;

  const api = getBrowserApi();

  function renderFeedback(
    el: HTMLParagraphElement,
    feedback: { text: string; isError: boolean } | null,
  ): void {
    if (!feedback) {
      el.hidden = true;
      el.textContent = "";
      el.classList.remove("is-error");
      return;
    }
    el.hidden = false;
    el.textContent = feedback.text;
    el.classList.toggle("is-error", feedback.isError);
  }

  function render(state: PopupControllerState): void {
    renderStatus(
      {
        enabledToggle,
        enabledLabel,
        statusDot,
        statusTitle,
        statusDetail,
        statusCounts,
      },
      state.status,
    );

    const hasHttpTab = Boolean(
      state.inspection.tabUrl && /^https?:/i.test(state.inspection.tabUrl),
    );
    mediaCard.classList.toggle("is-detected", state.inspection.isVideoPage);
    if (state.inspection.isVideoPage) {
      mediaSite.hidden = false;
      mediaSite.textContent =
        state.inspection.siteLabel ?? "Page media";
    } else {
      mediaSite.hidden = true;
      mediaSite.textContent = "";
    }

    if (!hasHttpTab) {
      mediaStatus.textContent = "Open an HTTP(S) page to send media to yt-dlp.";
    } else if (state.status.ytdlpAvailable === false) {
      mediaStatus.textContent = "yt-dlp not found on PATH.";
    } else if (state.inspection.isVideoPage) {
      mediaStatus.textContent = "Video stream detected on this page.";
    } else {
      mediaStatus.textContent = "Send this page URL to Photon via yt-dlp.";
    }

    mediaFormat.value = state.mediaFormat;
    grabMediaBtn.disabled = !hasHttpTab || state.mediaBusy;
    grabMediaBtn.textContent = state.mediaBusy ? "Sending..." : "Grab video";
    renderFeedback(mediaFeedback, state.mediaFeedback);

    const totalVisible = state.batchItems.length;
    const totalPageLinks = state.inspection.links.length;
    openBatchBtn.textContent = state.batchOpen
      ? "Hide page links"
      : `Grab page links (${totalPageLinks})`;
    openBatchBtn.disabled = !hasHttpTab && totalPageLinks === 0;

    popupRoot.classList.toggle("batch-open", state.batchOpen);
    batchPanel.hidden = !state.batchOpen;
    batchFilterInput.value = state.filterText;
    batchShowAll.checked = state.showAllLinks;

    const chips = batchCategoryChips.querySelectorAll<HTMLButtonElement>(".chip");
    for (const chip of chips) {
      chip.classList.toggle(
        "active",
        chip.dataset.category === state.categoryFilter,
      );
    }

    batchList.replaceChildren();
    for (const item of state.batchItems) {
      const row = document.createElement("label");
      row.className = "batch-item";
      row.setAttribute("role", "listitem");
      row.title = item.url;

      const checkbox = document.createElement("input");
      checkbox.type = "checkbox";
      checkbox.checked = item.selected;
      checkbox.addEventListener("change", () => {
        controller.toggleBatchItem(item.url, checkbox.checked);
      });

      const meta = document.createElement("div");
      meta.className = "batch-item-meta";

      const title = document.createElement("span");
      title.className = "batch-item-label";
      title.textContent = item.label;

      const domain = document.createElement("span");
      domain.className = "batch-item-domain";
      domain.textContent = item.domain || item.url;

      meta.append(title, domain);
      row.append(checkbox, meta);
      batchList.append(row);
    }

    batchEmpty.hidden = totalVisible > 0;
    const selectedCount = state.batchItems.filter((i) => i.selected).length;
    batchSendBtn.disabled = selectedCount === 0 || state.batchBusy;
    batchSendBtn.textContent = state.batchBusy
      ? "Sending..."
      : `Send ${selectedCount} selected`;
    renderFeedback(batchFeedback, state.batchFeedback);
  }

  const controller = createPopupController(
    {
      sendRuntimeMessage: (msg) => api.sendRuntimeMessage(msg),
      openOptionsPage: () => api.openOptionsPage(),
    },
    render,
  );

  enabledToggle.addEventListener("change", () => {
    void controller.setEnabled(enabledToggle.checked);
  });

  mediaFormat.addEventListener("change", () => {
    controller.setMediaFormat(mediaFormat.value);
  });

  grabMediaBtn.addEventListener("click", () => {
    void controller.grabMedia();
  });

  openBatchBtn.addEventListener("click", () => {
    controller.toggleBatchPanel();
  });

  batchFilterInput.addEventListener("input", () => {
    controller.setFilterText(batchFilterInput.value);
  });

  batchCategoryChips.addEventListener("click", (event) => {
    const target = (event.target as Element | null)?.closest?.(
      "button[data-category]",
    ) as HTMLButtonElement | null;
    if (target?.dataset.category) {
      controller.setCategoryFilter(target.dataset.category as LinkCategory);
    }
  });

  batchShowAll.addEventListener("change", () => {
    controller.setShowAllLinks(batchShowAll.checked);
  });

  batchSelectAll.addEventListener("click", () => {
    controller.selectAllBatch();
  });

  batchSelectNone.addEventListener("click", () => {
    controller.selectNoneBatch();
  });

  batchSendBtn.addEventListener("click", () => {
    void controller.sendSelectedBatch();
  });

  refreshBtn.addEventListener("click", () => {
    statusDot.classList.remove("ok", "warn", "err");
    statusTitle.textContent = "Checking host...";
    statusDetail.textContent = "Querying local native messaging host.";
    void controller.refresh();
  });

  optionsBtn.addEventListener("click", () => {
    void controller.openOptions();
  });

  void controller.refresh();
}

if (
  typeof document !== "undefined" &&
  document.getElementById("enabled-toggle")
) {
  initPopupDom();
}
