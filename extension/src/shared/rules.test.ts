import { describe, expect, it } from "vitest";
import { DEFAULT_SETTINGS } from "./constants.js";
import {
  domainMatches,
  extractExtension,
  filterBatchLinks,
  parseListInput,
  shouldInterceptDownload,
} from "./rules.js";
import type { ExtensionSettings } from "./types.js";

function makeSettings(
  overrides: Partial<ExtensionSettings> = {},
): ExtensionSettings {
  return {
    ...DEFAULT_SETTINGS,
    ...overrides,
  };
}

describe("rules engine", () => {
  it("intercepts matching HTTP(S) downloads above minimum size", () => {
    const decision = shouldInterceptDownload(
      {
        url: "https://cdn.example.org/releases/distro.iso",
        filename: "distro.iso",
        size: 10 * 1024 * 1024,
      },
      makeSettings(),
    );
    expect(decision).toEqual({ intercept: true, reason: "matched" });
  });

  it("skips when extension is disabled", () => {
    const decision = shouldInterceptDownload(
      {
        url: "https://cdn.example.org/distro.iso",
        size: 50 * 1024 * 1024,
      },
      makeSettings({ enabled: false }),
    );
    expect(decision).toEqual({ intercept: false, reason: "disabled" });
  });

  it("skips when Alt key bypass is active", () => {
    const decision = shouldInterceptDownload(
      {
        url: "https://cdn.example.org/distro.iso",
        size: 50 * 1024 * 1024,
        altHeld: true,
      },
      makeSettings(),
    );
    expect(decision).toEqual({ intercept: false, reason: "alt_bypass" });
  });

  it("skips non-HTTP(S) schemes such as blob and data URLs", () => {
    for (const url of [
      "blob:https://example.org/1234",
      "data:application/octet-stream;base64,AAAA",
      "file:///tmp/test.iso",
    ]) {
      expect(
        shouldInterceptDownload({ url, size: 10 * 1024 * 1024 }, makeSettings()),
      ).toEqual({ intercept: false, reason: "unsupported_scheme" });
    }
  });

  it("respects minimum file size threshold and allows unknown size", () => {
    const settings = makeSettings({ minSizeBytes: 2 * 1024 * 1024 });

    expect(
      shouldInterceptDownload(
        { url: "https://example.org/small.zip", size: 512 * 1024 },
        settings,
      ),
    ).toEqual({ intercept: false, reason: "below_min_size" });

    expect(
      shouldInterceptDownload(
        { url: "https://example.org/exact.zip", size: 2 * 1024 * 1024 },
        settings,
      ),
    ).toEqual({ intercept: true, reason: "matched" });

    expect(
      shouldInterceptDownload(
        { url: "https://example.org/stream.zip", size: undefined },
        settings,
      ),
    ).toEqual({ intercept: true, reason: "matched" });
  });

  it("enforces excluded and included file extensions", () => {
    const settings = makeSettings({
      includedExtensions: [".iso", "tar", "xz"],
      excludedExtensions: ["html", ".tar"],
    });

    // Excluded wins over included.
    expect(
      shouldInterceptDownload(
        { url: "https://example.org/archive.tar", size: 5 * 1024 * 1024 },
        settings,
      ),
    ).toEqual({ intercept: false, reason: "excluded_extension" });

    // Included passes.
    expect(
      shouldInterceptDownload(
        { url: "https://example.org/image.ISO", size: 5 * 1024 * 1024 },
        settings,
      ),
    ).toEqual({ intercept: true, reason: "matched" });

    // Not in included list is rejected.
    expect(
      shouldInterceptDownload(
        { url: "https://example.org/doc.pdf", size: 5 * 1024 * 1024 },
        settings,
      ),
    ).toEqual({ intercept: false, reason: "not_in_included_extensions" });
  });

  it("matches excluded domains exactly and by subdomain", () => {
    expect(domainMatches("example.com", "example.com")).toBe(true);
    expect(domainMatches("cdn.example.com", "example.com")).toBe(true);
    expect(domainMatches("cdn.example.com", "*.example.com")).toBe(true);
    expect(domainMatches("notexample.com", "example.com")).toBe(false);

    const settings = makeSettings({ excludedDomains: ["intranet.local"] });
    expect(
      shouldInterceptDownload(
        {
          url: "https://files.intranet.local/release.iso",
          size: 50 * 1024 * 1024,
        },
        settings,
      ),
    ).toEqual({ intercept: false, reason: "excluded_domain" });
  });

  it("extracts extension preferring filename over URL path", () => {
    expect(
      extractExtension("dir/linux-6.12.tar.xz", "https://example.org/download?id=1"),
    ).toBe("xz");
    expect(extractExtension(undefined, "https://example.org/a/b/video.MKV?sig=1")).toBe(
      "mkv",
    );
    expect(extractExtension(undefined, "https://example.org/noext")).toBeNull();
  });

  it("filters batch selection links with deduplication and rules", () => {
    const settings = makeSettings({
      includedExtensions: ["iso", "zip"],
      excludedExtensions: ["html"],
      excludedDomains: ["blocked.example"],
    });

    const filtered = filterBatchLinks(
      [
        "https://cdn.example.org/a.iso",
        "https://cdn.example.org/a.iso",
        "https://cdn.example.org/b.zip",
        "https://cdn.example.org/readme.pdf",
        "https://blocked.example/c.iso",
        "javascript:void(0)",
        "mailto:test@example.org",
      ],
      settings,
    );

    expect(filtered).toEqual([
      "https://cdn.example.org/a.iso",
      "https://cdn.example.org/b.zip",
    ]);
  });

  it("parses comma, space, and newline separated lists", () => {
    expect(parseListInput("iso, zip\nxz; tar")).toEqual([
      "iso",
      "zip",
      "xz",
      "tar",
    ]);
  });
});
