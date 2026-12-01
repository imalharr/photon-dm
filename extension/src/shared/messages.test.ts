import { describe, expect, it } from "vitest";
import {
  buildAddMessage,
  buildHelloMessage,
  buildPingMessage,
  formatCookieHeader,
  sanitizeFilenameHint,
} from "./messages.js";

describe("message builder", () => {
  it("builds hello and ping messages", () => {
    expect(buildHelloMessage()).toEqual({ type: "hello" });
    expect(buildPingMessage()).toEqual({ type: "ping" });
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

  it("builds a complete add message with optional metadata", () => {
    const msg = buildAddMessage({
      url: "  https://example.org/file.iso  ",
      referrer: "https://example.org/downloads",
      cookies: [{ name: "sid", value: "xyz" }],
      userAgent: "Mozilla/5.0",
      filename: "/tmp/file.iso",
      size: 123456.8,
      mime: "application/x-iso9660-image",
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
    });
  });

  it("omits empty optional fields and negative sizes", () => {
    const msg = buildAddMessage({
      url: "https://example.org/file.bin",
      referrer: "   ",
      cookies: [],
      size: -1,
    });

    expect(msg).toEqual({
      type: "add",
      url: "https://example.org/file.bin",
    });
  });
});
