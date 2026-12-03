import { describe, expect, it } from "vitest";
import {
  buildAddBatchMessage,
  buildAddMessage,
  buildHelloMessage,
  buildPingMessage,
  buildStatusMessage,
  formatCookieHeader,
  sanitizeFilenameHint,
} from "./messages.js";

describe("message builder", () => {
  it("builds hello, ping, and status messages", () => {
    expect(buildHelloMessage()).toEqual({ type: "hello" });
    expect(buildPingMessage()).toEqual({ type: "ping" });
    expect(buildStatusMessage()).toEqual({ type: "status" });
  });

  it("formats cookies into a single Cookie header value", () => {
    expect(
      formatCookieHeader([
        { name: "session", value: "abc123" },
        { name: "theme", value: "dark" },
        { name: "  ", value: "ignored" },
      ]),
    ).toBe("session=abc123; theme=dark");

    expect(formatCookieHeader([])).toBeUndefined();
  });

  it("sanitizes filename hints to basenames", () => {
    expect(sanitizeFilenameHint("/home/user/Downloads/file.iso")).toBe("file.iso");
    expect(sanitizeFilenameHint("C:\\Users\\test\\archive.zip")).toBe("archive.zip");
    expect(sanitizeFilenameHint("..")).toBeUndefined();
    expect(sanitizeFilenameHint("")).toBeUndefined();
  });

  it("builds a complete add message with optional metadata and ytdlp_format", () => {
    const msg = buildAddMessage({
      url: "  https://example.org/file.iso  ",
      referrer: "https://example.org/downloads",
      cookies: [{ name: "sid", value: "xyz" }],
      userAgent: "Mozilla/5.0",
      filename: "/tmp/file.iso",
      size: 123456.8,
      mime: "application/x-iso9660-image",
      ytdlpFormat: "  bestvideo+bestaudio/best  ",
    });

    expect(msg).toEqual({
      type: "add",
      url: "https://example.org/file.iso",
      referrer: "https://example.org/downloads",
      cookies: "sid=xyz",
      user_agent: "Mozilla/5.0",
      filename: "file.iso",
      size: 123456,
      mime: "application/x-iso9660-image",
      ytdlp_format: "bestvideo+bestaudio/best",
    });
  });

  it("omits empty optional fields and negative sizes", () => {
    const msg = buildAddMessage({
      url: "https://example.org/file.bin",
      referrer: "   ",
      cookies: [],
      size: -1,
      ytdlpFormat: "   ",
    });

    expect(msg).toEqual({
      type: "add",
      url: "https://example.org/file.bin",
    });
  });

  it("builds add_batch message and skips blank URLs", () => {
    const msg = buildAddBatchMessage([
      {
        url: "https://example.org/a.iso",
        referrer: "https://example.org/",
        cookies: [{ name: "sid", value: "123" }],
        filename: "/tmp/a.iso",
      },
      { url: "   " },
      { url: "magnet:?xt=urn:btih:abcdef" },
    ]);

    expect(msg).toEqual({
      type: "add_batch",
      items: [
        {
          url: "https://example.org/a.iso",
          referrer: "https://example.org/",
          cookies: "sid=123",
          filename: "a.iso",
        },
        {
          url: "magnet:?xt=urn:btih:abcdef",
        },
      ],
    });
  });
});
