import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { QueueManager } from "../components/QueueManager";
import { useAppStore } from "../store/useAppStore";
import type { QueueRecord } from "../types";

const mockCreateQueue = vi.fn();
const mockUpdateQueue = vi.fn();
const mockDeleteQueue = vi.fn();
const mockSetQueueSchedule = vi.fn();
const mockClearQueueSchedule = vi.fn();

vi.mock("../api/tauri", () => ({
  isTauriRuntime: () => false,
  api: {
    createQueue: (input: unknown) => mockCreateQueue(input),
    updateQueue: (input: unknown) => mockUpdateQueue(input),
    deleteQueue: (id: string) => mockDeleteQueue(id),
    setQueueSchedule: (input: unknown) => mockSetQueueSchedule(input),
    clearQueueSchedule: (queueId: string) => mockClearQueueSchedule(queueId),
  },
}));

function makeQueue(overrides: Partial<QueueRecord> = {}): QueueRecord {
  return {
    id: "default",
    name: "Default",
    max_concurrent: 3,
    speed_limit: 0,
    post_action: { type: "none" },
    is_default: true,
    created_at: 1,
    schedule: null,
    ...overrides,
  };
}

describe("QueueManager", () => {
  beforeEach(() => {
    vi.clearAllMocks();

    mockUpdateQueue.mockImplementation(
      (input: {
        id: string;
        name?: string;
        max_concurrent?: number;
        speed_limit?: number;
        post_action?: QueueRecord["post_action"];
      }) => {
        const existing =
          useAppStore.getState().queues.find((q) => q.id === input.id) ?? makeQueue();
        return Promise.resolve({
          ...existing,
          name: input.name ?? existing.name,
          max_concurrent: input.max_concurrent ?? existing.max_concurrent,
          speed_limit: input.speed_limit ?? existing.speed_limit,
          post_action: input.post_action ?? existing.post_action,
        });
      },
    );

    mockSetQueueSchedule.mockImplementation(
      (input: {
        queue_id: string;
        enabled: boolean;
        days_mask: number;
        start_minute: number;
        stop_minute: number;
      }) => {
        const existing =
          useAppStore.getState().queues.find((q) => q.id === input.queue_id) ??
          makeQueue({ id: input.queue_id });
        return Promise.resolve({
          ...existing,
          schedule: {
            id: `sched-${input.queue_id}`,
            queue_id: input.queue_id,
            enabled: input.enabled,
            days_mask: input.days_mask,
            start_minute: input.start_minute,
            stop_minute: input.stop_minute,
          },
        });
      },
    );

    mockClearQueueSchedule.mockImplementation((queueId: string) => {
      const existing =
        useAppStore.getState().queues.find((q) => q.id === queueId) ??
        makeQueue({ id: queueId });
      return Promise.resolve({
        ...existing,
        schedule: null,
      });
    });

    mockCreateQueue.mockImplementation((input: { name: string }) =>
      Promise.resolve(
        makeQueue({
          id: "q-created",
          name: input.name,
          is_default: false,
          created_at: 30,
        }),
      ),
    );

    mockDeleteQueue.mockResolvedValue(undefined);

    useAppStore.setState({
      queues: [
        makeQueue({ id: "default", name: "Default", is_default: true }),
        makeQueue({
          id: "q1",
          name: "Night",
          is_default: false,
          max_concurrent: 2,
          speed_limit: 2 * 1024 * 1024,
        }),
      ],
      filter: { kind: "status", value: "all" },
      toasts: [],
      errorBanner: null,
    });
  });

  it("removes manual Save Queue button and auto-saves discrete edits immediately", async () => {
    const user = userEvent.setup();
    render(<QueueManager />);

    expect(screen.queryByRole("button", { name: /Save Queue/i })).toBeNull();

    // Select custom queue "Night"
    await user.click(screen.getByRole("option", { name: /Night/i }));

    // Toggle post-action immediately
    await user.selectOptions(screen.getByLabelText("When queue finishes"), "notify");
    await waitFor(() => {
      expect(mockUpdateQueue).toHaveBeenCalledWith(
        expect.objectContaining({
          id: "q1",
          post_action: { type: "notify" },
        }),
      );
    });

    // Enable weekly schedule switch -> updates queue AND sets schedule
    const schedSwitch = screen.getByRole("switch", {
      name: /Enable weekly schedule window/i,
    });
    expect(schedSwitch).toHaveAttribute("aria-checked", "false");
    await user.click(schedSwitch);

    await waitFor(() => {
      expect(mockSetQueueSchedule).toHaveBeenCalledWith(
        expect.objectContaining({
          queue_id: "q1",
          enabled: true,
        }),
      );
    });
    expect(useAppStore.getState().queues.find((q) => q.id === "q1")?.schedule).not.toBeNull();

    // Toggle Monday day button -> persists updated days_mask immediately
    await user.click(screen.getByRole("button", { name: "Mon" }));
    await waitFor(() => {
      expect(mockSetQueueSchedule).toHaveBeenLastCalledWith(
        expect.objectContaining({
          queue_id: "q1",
          days_mask: 0b0111_1110,
        }),
      );
    });
  });

  it("guards empty custom queue names and flushes text/number drafts on blur and queue switch", async () => {
    const user = userEvent.setup();
    render(<QueueManager />);

    await user.click(screen.getByRole("option", { name: /Night/i }));
    const nameInput = screen.getByLabelText("Queue name") as HTMLInputElement;

    await user.clear(nameInput);
    expect(nameInput.value).toBe("");
    expect(screen.getByText("Queue name cannot be empty")).toBeInTheDocument();

    // Blur while empty should not send an empty string name
    fireEvent.blur(nameInput);
    await waitFor(() => {
      expect(mockUpdateQueue).toHaveBeenCalledWith(
        expect.objectContaining({
          id: "q1",
          name: undefined,
        }),
      );
    });

    mockUpdateQueue.mockClear();
    await user.type(nameInput, "Overnight");
    expect(nameInput.value).toBe("Overnight");

    // Switching back to Default flushes the pending "Overnight" edit for q1
    await user.click(screen.getByRole("option", { name: /Default/i }));
    await waitFor(() => {
      expect(mockUpdateQueue).toHaveBeenCalledWith(
        expect.objectContaining({
          id: "q1",
          name: "Overnight",
        }),
      );
    });
  });

  it("places queue creation in .queue-rail .queue-create-card and emits creation/deletion toasts", async () => {
    const user = userEvent.setup();
    const { container } = render(<QueueManager />);

    const createCard = container.querySelector(".queue-rail .queue-create-card");
    expect(createCard).not.toBeNull();

    const newInput = screen.getByLabelText("New queue name");
    const createBtn = screen.getByRole("button", { name: "Create" });
    expect(createBtn).toBeDisabled();

    await user.type(newInput, "Linux ISOs");
    expect(createBtn).toBeEnabled();
    await user.click(createBtn);

    await waitFor(() => {
      expect(mockCreateQueue).toHaveBeenCalledWith({
        name: "Linux ISOs",
        max_concurrent: 3,
        speed_limit: 0,
        post_action: { type: "none" },
      });
      expect(useAppStore.getState().toasts).toEqual(
        expect.arrayContaining([
          expect.objectContaining({
            kind: "success",
            message: 'Created queue "Linux ISOs"',
          }),
        ]),
      );
    });

    // Newly created queue is selected and can be deleted with a toast
    await user.click(screen.getByRole("button", { name: "Delete Queue" }));
    await waitFor(() => {
      expect(mockDeleteQueue).toHaveBeenCalledWith("q-created");
      expect(useAppStore.getState().toasts).toEqual(
        expect.arrayContaining([
          expect.objectContaining({
            kind: "success",
            message: 'Deleted queue "Linux ISOs"',
          }),
        ]),
      );
    });
  });

  it("displays Always active, Schedule active, and Outside window badges and list dots", async () => {
    const user = userEvent.setup();
    useAppStore.setState({
      queues: [
        makeQueue({ id: "default", name: "Default", is_default: true, schedule: null }),
        makeQueue({
          id: "q-active",
          name: "AlwaysOnWindow",
          is_default: false,
          schedule: {
            id: "s1",
            queue_id: "q-active",
            enabled: true,
            days_mask: 0b0111_1111,
            start_minute: 0,
            stop_minute: 0,
          },
        }),
        makeQueue({
          id: "q-inactive",
          name: "PausedWindow",
          is_default: false,
          schedule: {
            id: "s2",
            queue_id: "q-inactive",
            enabled: true,
            days_mask: 0,
            start_minute: 0,
            stop_minute: 0,
          },
        }),
      ],
    });

    const { container } = render(<QueueManager />);

    expect(
      container.querySelector(".queue-editor-head .schedule-badge.always"),
    ).toHaveTextContent("Always active");
    expect(container.querySelector(".queue-list-dot.always")).not.toBeNull();
    expect(container.querySelector(".queue-list-dot.active")).not.toBeNull();
    expect(container.querySelector(".queue-list-dot.inactive")).not.toBeNull();

    await user.click(screen.getByRole("option", { name: /AlwaysOnWindow/i }));
    expect(
      container.querySelector(".queue-editor-head .schedule-badge.active"),
    ).toHaveTextContent("Schedule active");

    await user.click(screen.getByRole("option", { name: /PausedWindow/i }));
    expect(
      container.querySelector(".queue-editor-head .schedule-badge.inactive"),
    ).toHaveTextContent("Outside window");
  });

  it("supports KiB/s and MiB/s unit selector and speed presets for queue speed cap", async () => {
    const user = userEvent.setup();
    render(<QueueManager />);

    await user.click(screen.getByRole("option", { name: /Night/i }));

    const speedInput = screen.getByLabelText("Speed cap");
    const speedUnit = screen.getByLabelText("Speed unit for queue cap");
    expect(speedInput).toHaveValue(2);
    expect(speedUnit).toHaveValue("mib");

    await user.selectOptions(speedUnit, "kib");
    expect(speedInput).toHaveValue(2048);
    await waitFor(() => {
      expect(mockUpdateQueue).toHaveBeenLastCalledWith(
        expect.objectContaining({
          id: "q1",
          speed_limit: 2 * 1024 * 1024,
        }),
      );
    });

    await user.click(screen.getByRole("button", { name: "5 MiB/s" }));
    expect(speedInput).toHaveValue(5);
    expect(speedUnit).toHaveValue("mib");
    await waitFor(() => {
      expect(mockUpdateQueue).toHaveBeenLastCalledWith(
        expect.objectContaining({
          id: "q1",
          speed_limit: 5 * 1024 * 1024,
        }),
      );
    });
  });
});
