import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { SettingsView } from "../components/SettingsView";
import { useAppStore } from "../store/useAppStore";
import type { AppSettings } from "../types";

const mockUpdateSettings = vi.fn();
const mockClearHostLimits = vi.fn();
const mockListHostLimits = vi.fn();

vi.mock("../api/tauri", () => ({
  isTauriRuntime: () => false,
  api: {
    updateSettings: (s: AppSettings) => mockUpdateSettings(s),
    clearHostLimits: () => mockClearHostLimits(),
    listHostLimits: () => mockListHostLimits(),
    pickDirectory: vi.fn().mockResolvedValue(null),
  },
}));

const BASE_SETTINGS: AppSettings = {
  default_download_dir: "/home/user/Downloads",
  global_speed_limit: 0,
  default_max_connections: 8,
  auto_resume_on_startup: false,
  keep_cookies_for_resume: false,
  allow_power_actions: false,
  category_dirs: {
    video: "/home/user/Downloads/Video",
    audio: "/home/user/Downloads/Audio",
    documents: "/home/user/Downloads/Documents",
    archives: "/home/user/Downloads/Archives",
    programs: "/home/user/Downloads/Programs",
    disk_images: "/home/user/Downloads/Disk Images",
    other: "/home/user/Downloads",
  },
  start_minimized_to_tray: false,
  close_to_tray: true,
  notifications_enabled: true,
  theme: "dark",
  clipboard_watcher: false,
  language: "en",
};

describe("SettingsView", () => {
  beforeEach(() => {
    mockUpdateSettings.mockReset();
    mockClearHostLimits.mockReset();
    mockListHostLimits.mockReset();
    mockUpdateSettings.mockImplementation((s: AppSettings) => Promise.resolve(s));
    mockClearHostLimits.mockResolvedValue(undefined);
    mockListHostLimits.mockResolvedValue([]);

    useAppStore.setState({
      settings: BASE_SETTINGS,
      hostLimits: [{ host: "mirror.example.com", max_connections: 4 }],
      toasts: [],
      errorBanner: null,
    });
  });

  it("saves updated connections, speed limit, theme, and toggles", async () => {
    const user = userEvent.setup();
    render(<SettingsView />);

    const langInput = screen.getByLabelText("Language");
    expect(langInput).toHaveValue("English");
    expect(langInput).toBeDisabled();

    const connsInput = screen.getByLabelText(/Connections per download/i);
    await user.clear(connsInput);
    await user.type(connsInput, "16");

    const speedInput = screen.getByLabelText(/Global speed limit/i);
    await user.clear(speedInput);
    await user.type(speedInput, "500");

    await user.selectOptions(screen.getByLabelText("Theme"), "light");
    await user.click(screen.getByLabelText(/Keep browser cookies/i));
    await user.click(screen.getByLabelText(/Watch clipboard/i));

    await waitFor(() => {
      const lastCall =
        mockUpdateSettings.mock.calls[mockUpdateSettings.mock.calls.length - 1]?.[0] as
          | AppSettings
          | undefined;
      expect(lastCall?.default_max_connections).toBe(16);
      expect(lastCall?.global_speed_limit).toBe(500 * 1024);
      expect(lastCall?.theme).toBe("light");
      expect(lastCall?.keep_cookies_for_resume).toBe(true);
      expect(lastCall?.clipboard_watcher).toBe(true);
      expect(lastCall?.language).toBe("en");
    });
  });

  it("clears learned host limits when requested", async () => {
    const user = userEvent.setup();
    render(<SettingsView />);

    expect(screen.getByText("mirror.example.com")).toBeInTheDocument();
    await user.click(
      screen.getByRole("button", { name: /Clear learned host limits/i }),
    );

    await waitFor(() => {
      expect(mockClearHostLimits).toHaveBeenCalledTimes(1);
      expect(mockListHostLimits).toHaveBeenCalledTimes(1);
      expect(useAppStore.getState().toasts).toEqual(
        expect.arrayContaining([
          expect.objectContaining({
            kind: "success",
            message: "Learned host limits cleared",
          }),
        ]),
      );
    });
  });

  it("uses ToggleSwitch role=switch controls (zero raw checkboxes) and groups Behavior and tray", async () => {
    const user = userEvent.setup();
    const { container } = render(<SettingsView />);

    expect(container.querySelectorAll('input[type="checkbox"]')).toHaveLength(0);
    const switches = screen.getAllByRole("switch");
    expect(switches).toHaveLength(10);

    expect(screen.getByRole("heading", { name: "Startup and window" })).toBeInTheDocument();
    expect(
      screen.getByRole("heading", { name: "Automation and notifications" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("heading", { name: "Privacy and power" })).toBeInTheDocument();

    const cookiesSwitch = screen.getByRole("switch", {
      name: /Keep browser cookies/i,
    });
    expect(cookiesSwitch).toHaveAttribute("aria-checked", "false");

    await user.click(cookiesSwitch);
    expect(cookiesSwitch).toHaveAttribute("aria-checked", "true");

    await waitFor(() => {
      expect(mockUpdateSettings).toHaveBeenCalledWith(
        expect.objectContaining({ keep_cookies_for_resume: true }),
      );
    });
  });

  it("starts Category folders collapsed and toggles open on click", async () => {
    const user = userEvent.setup();
    render(<SettingsView />);

    const toggleBtn = screen.getByRole("button", { name: /Category folders/i });
    expect(toggleBtn).toHaveAttribute("aria-expanded", "false");
    expect(screen.getByText("7 categories")).toBeInTheDocument();
    expect(screen.queryByLabelText("Video")).toBeNull();
    expect(screen.queryByLabelText("Disk Images")).toBeNull();

    await user.click(toggleBtn);
    expect(toggleBtn).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByLabelText("Video")).toHaveValue("/home/user/Downloads/Video");
    expect(screen.getByLabelText("Disk Images")).toHaveValue(
      "/home/user/Downloads/Disk Images",
    );
  });

  it("supports KiB/s <-> MiB/s unit switching and speed presets for Global speed limit and Yield speed cap", async () => {
    const user = userEvent.setup();
    useAppStore.setState({
      settings: {
        ...BASE_SETTINGS,
        global_speed_limit: 2 * 1024 * 1024,
        bandwidth_yield_enabled: true,
        bandwidth_yield_limit_bps: 1024 * 1024,
      },
    });

    render(<SettingsView />);

    const globalInput = screen.getByLabelText("Global speed limit");
    const globalUnit = screen.getByLabelText("Speed unit for global limit");
    expect(globalInput).toHaveValue(2);
    expect(globalUnit).toHaveValue("mib");

    await user.selectOptions(globalUnit, "kib");
    expect(globalInput).toHaveValue(2048);
    await waitFor(() => {
      expect(mockUpdateSettings).toHaveBeenLastCalledWith(
        expect.objectContaining({ global_speed_limit: 2 * 1024 * 1024 }),
      );
    });

    const presetButtons5Mib = screen.getAllByRole("button", { name: "5 MiB/s" });
    await user.click(presetButtons5Mib[0]!);
    expect(globalInput).toHaveValue(5);
    expect(globalUnit).toHaveValue("mib");
    await waitFor(() => {
      expect(mockUpdateSettings).toHaveBeenLastCalledWith(
        expect.objectContaining({ global_speed_limit: 5 * 1024 * 1024 }),
      );
    });

    const yieldInput = screen.getByLabelText("Yield speed cap");
    const yieldUnit = screen.getByLabelText("Speed unit for yield cap");
    expect(yieldInput).toHaveValue(1024);
    expect(yieldUnit).toHaveValue("kib");

    await user.selectOptions(yieldUnit, "mib");
    expect(yieldInput).toHaveValue(1);
    await waitFor(() => {
      expect(mockUpdateSettings).toHaveBeenLastCalledWith(
        expect.objectContaining({ bandwidth_yield_limit_bps: 1024 * 1024 }),
      );
    });

    const presetButtons256 = screen.getByRole("button", { name: "256 KiB/s" });
    await user.click(presetButtons256);
    expect(yieldInput).toHaveValue(256);
    expect(yieldUnit).toHaveValue("kib");
    await waitFor(() => {
      expect(mockUpdateSettings).toHaveBeenLastCalledWith(
        expect.objectContaining({ bandwidth_yield_limit_bps: 256 * 1024 }),
      );
    });
  });

  it("saves BitTorrent global upload limit and default seeding ratio", async () => {
    const user = userEvent.setup();
    render(<SettingsView />);

    const uploadInput = screen.getByLabelText("Global upload speed limit");
    await user.clear(uploadInput);
    await user.type(uploadInput, "512");

    await user.selectOptions(
      screen.getByLabelText("Default seeding ratio"),
      "1.5",
    );

    await waitFor(() => {
      expect(mockUpdateSettings).toHaveBeenLastCalledWith(
        expect.objectContaining({
          torrent_global_upload_limit: 512 * 1024,
          torrent_default_seed_ratio: 1.5,
        }),
      );
    });

    await user.selectOptions(
      screen.getByLabelText("Default seeding ratio"),
      "unlimited",
    );
    await waitFor(() => {
      expect(mockUpdateSettings).toHaveBeenLastCalledWith(
        expect.objectContaining({
          torrent_default_seed_ratio: null,
        }),
      );
    });
  });
});
