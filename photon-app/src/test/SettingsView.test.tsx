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

    await user.click(screen.getByRole("button", { name: "Save Settings" }));

    await waitFor(() => {
      expect(mockUpdateSettings).toHaveBeenCalledTimes(1);
    });

    const saved = mockUpdateSettings.mock.calls[0]?.[0] as AppSettings;
    expect(saved.default_max_connections).toBe(16);
    expect(saved.global_speed_limit).toBe(500 * 1024);
    expect(saved.theme).toBe("light");
    expect(saved.keep_cookies_for_resume).toBe(true);
    expect(saved.clipboard_watcher).toBe(true);
    expect(saved.language).toBe("en");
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
    });
  });
});
