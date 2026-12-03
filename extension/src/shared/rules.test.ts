import { describe, expect, it } from "vitest";
import { DEFAULT_SETTINGS } from "./constants.js";
import {
  domainMatches,
  extractAndFilterPageLinks,
  extractExtension,
  filterBatchLinks,
  getLinkCategory,
  isLinkPreselected,
  parseListInput,
  shouldInterceptDownload,
} from "./rules.js";
import type { ExtensionSettings, PageLinkItem } from "./types.js";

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

  it("extracts and filters page links by deduplication, rules, category, and search text", () => {
    const items: PageLinkItem[] = [
      {
        url: "https://cdn.example.org/ubuntu-24.04.iso#mirror",
        text: "Ubuntu ISO",
        tag: "a",
      },
      {
        url: "https://cdn.example.org/ubuntu-24.04.iso",
        text: "Ubuntu ISO duplicate",
        tag: "a",
      },
      {
        url: "https://cdn.example.org/clip.mp4",
        text: "Demo video",
        tag: "video",
      },
      {
        url: "https://cdn.example.org/soundtrack.flac",
        text: "OST",
        tag: "a",
      },
      {
        url: "https://cdn.example.org/manual.pdf",
        text: "User manual",
        tag: "a",
      },
      {
        url: "magnet:?xt=urn:btih:0123456789abcdef",
        text: "Magnet mirror",
        tag: "a",
      },
      {
        url: "https://cdn.example.org/index.html",
        text: "Home",
        tag: "a",
      },
      {
        url: "https://blocked.example/secret.zip",
        text: "Blocked",
        tag: "a",
      },
      {
        url: "javascript:void(0)",
        text: "JS link",
        tag: "a",
      },
    ];

    const settings = makeSettings({
      excludedDomains: ["blocked.example"],
      excludedExtensions: ["html"],
      includedExtensions: [],
    });

    const allValid = extractAndFilterPageLinks(items, settings);
    expect(allValid.map((i) => i.url)).toEqual([
      "https://cdn.example.org/ubuntu-24.04.iso",
      "https://cdn.example.org/clip.mp4",
      "https://cdn.example.org/soundtrack.flac",
      "https://cdn.example.org/manual.pdf",
      "magnet:?xt=urn:btih:0123456789abcdef",
    ]);

    expect(
      extractAndFilterPageLinks(items, settings, { categoryFilter: "archives" }).map(
        (i) => i.url,
      ),
    ).toEqual(["https://cdn.example.org/ubuntu-24.04.iso"]);

    expect(
      extractAndFilterPageLinks(items, settings, { categoryFilter: "torrents" }).map(
        (i) => i.url,
      ),
    ).toEqual(["magnet:?xt=urn:btih:0123456789abcdef"]);

    expect(
      extractAndFilterPageLinks(items, settings, { filterText: "*.flac" }).map(
        (i) => i.url,
      ),
    ).toEqual(["https://cdn.example.org/soundtrack.flac"]);

    expect(
      extractAndFilterPageLinks(items, settings, { filterText: "manual" }).map(
        (i) => i.url,
      ),
    ).toEqual(["https://cdn.example.org/manual.pdf"]);

    const strictSettings = makeSettings({
      excludedDomains: ["blocked.example"],
      excludedExtensions: ["html"],
      includedExtensions: ["iso"],
    });
    expect(
      extractAndFilterPageLinks(items, strictSettings).map((i) => i.url),
    ).toEqual([
      "https://cdn.example.org/ubuntu-24.04.iso",
      "magnet:?xt=urn:btih:0123456789abcdef",
    ]);
    expect(
      extractAndFilterPageLinks(items, strictSettings, {
        ignoreIncludedExtensions: true,
      }).length,
    ).toBe(5);
  });

  it("categorizes and pre-selects downloadable page links", () => {
    const settings = makeSettings();
    expect(
      getLinkCategory({ url: "https://ex.com/a.tar.gz", text: "", tag: "a" }),
    ).toBe("archives");
    expect(
      getLinkCategory({ url: "https://ex.com/stream", text: "", tag: "video" }),
    ).toBe("video");
    expect(
      getLinkCategory({ url: "https://ex.com/about", text: "About", tag: "a" }),
    ).toBe("other");

    expect(
      isLinkPreselected(
        { url: "https://ex.com/release.zip", text: "ZIP", tag: "a" },
        settings,
      ),
    ).toBe(true);
    expect(
      isLinkPreselected(
        { url: "https://ex.com/about", text: "About", tag: "a" },
        settings,
      ),
    ).toBe(false);
  });

  it("excludes javascript/mailto/data schemes, fragment duplicates, and lookalike domains", () => {
    const settings = makeSettings({
      excludedDomains: ["*.example.com"],
      excludedExtensions: [".exe"],
      includedExtensions: [],
    });

    const extracted = extractAndFilterPageLinks(
      [
        { url: "javascript:void(0)", text: "JS", tag: "a" },
        { url: "mailto:user@example.com", text: "Mail", tag: "a" },
        { url: "data:text/plain;base64,SGVsbG8=", text: "Data", tag: "a" },
        { url: "https://sub.example.com/file.zip", text: "Blocked", tag: "a" },
        { url: "https://notexample.com/archive.zip#m1", text: "Ok1", tag: "a" },
        { url: "https://notexample.com/archive.zip#m2", text: "Ok2", tag: "a" },
        { url: "https://notexample.com/setup.EXE", text: "Exe", tag: "a" },
      ],
      settings,
    );

    expect(extracted.map((i) => i.url)).toEqual([
      "https://notexample.com/archive.zip",
    ]);
  });
});
