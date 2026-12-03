import { describe, expect, it } from "vitest";
import {
  DEFAULT_YTDLP_FORMAT,
  detectVideoPage,
  YTDLP_FORMAT_PRESETS,
} from "./media.js";

describe("media detection", () => {
  it("recognizes known video page URLs with site labels", () => {
    expect(
      detectVideoPage("https://www.youtube.com/watch?v=dQw4w9WgXcQ", false),
    ).toEqual({
      isVideoPage: true,
      reason: "url_pattern",
      siteLabel: "YouTube",
    });

    expect(detectVideoPage("https://youtu.be/dQw4w9WgXcQ", false)).toEqual({
      isVideoPage: true,
      reason: "url_pattern",
      siteLabel: "YouTube",
    });

    expect(
      detectVideoPage("https://www.youtube.com/shorts/abc123", false),
    ).toEqual({
      isVideoPage: true,
      reason: "url_pattern",
      siteLabel: "YouTube",
    });

    expect(detectVideoPage("https://vimeo.com/123456789", false)).toEqual({
      isVideoPage: true,
      reason: "url_pattern",
      siteLabel: "Vimeo",
    });

    expect(
      detectVideoPage("https://www.twitch.tv/videos/987654321", false),
    ).toEqual({
      isVideoPage: true,
      reason: "url_pattern",
      siteLabel: "Twitch",
    });

    expect(
      detectVideoPage("https://www.dailymotion.com/video/x8abcde", false),
    ).toEqual({
      isVideoPage: true,
      reason: "url_pattern",
      siteLabel: "Dailymotion",
    });

    expect(
      detectVideoPage("https://www.bilibili.com/video/BV1xx411c7mD", false),
    ).toEqual({
      isVideoPage: true,
      reason: "url_pattern",
      siteLabel: "Bilibili",
    });

    expect(
      detectVideoPage(
        "https://www.reddit.com/r/linux/comments/1abcde/cool_clip/",
        false,
      ),
    ).toEqual({
      isVideoPage: true,
      reason: "url_pattern",
      siteLabel: "Reddit",
    });

    expect(
      detectVideoPage("https://x.com/user/status/1234567890", false),
    ).toEqual({
      isVideoPage: true,
      reason: "url_pattern",
      siteLabel: "X / Twitter",
    });

    expect(
      detectVideoPage("https://www.tiktok.com/@creator/video/1234567890", false),
    ).toEqual({
      isVideoPage: true,
      reason: "url_pattern",
      siteLabel: "TikTok",
    });

    expect(
      detectVideoPage("https://peertube.example.org/w/xyz123", false),
    ).toEqual({
      isVideoPage: true,
      reason: "url_pattern",
      siteLabel: "PeerTube",
    });

    expect(
      detectVideoPage("https://odysee.com/@channel/video-slug", false),
    ).toEqual({
      isVideoPage: true,
      reason: "url_pattern",
      siteLabel: "Odysee",
    });

    expect(
      detectVideoPage("https://rumble.com/v1abcde-sample-video.html", false),
    ).toEqual({
      isVideoPage: true,
      reason: "url_pattern",
      siteLabel: "Rumble",
    });
  });

  it("falls back to DOM video element detection on arbitrary HTTP(S) pages", () => {
    expect(detectVideoPage("https://example.org/article/demo", true)).toEqual({
      isVideoPage: true,
      reason: "video_element",
    });

    expect(detectVideoPage("https://example.org/article/demo", false)).toEqual({
      isVideoPage: false,
      reason: "none",
    });
  });

  it("rejects non-HTTP(S) and invalid URLs even when hasDomVideo is true", () => {
    expect(detectVideoPage("chrome://extensions", true)).toEqual({
      isVideoPage: false,
      reason: "none",
    });
    expect(detectVideoPage("not-a-url", true)).toEqual({
      isVideoPage: false,
      reason: "none",
    });
  });

  it("exports expected yt-dlp format presets", () => {
    expect(DEFAULT_YTDLP_FORMAT).toBe("bestvideo+bestaudio/best");
    expect(YTDLP_FORMAT_PRESETS.map((p) => p.value)).toEqual([
      "bestvideo+bestaudio/best",
      "bestvideo[height<=1080]+bestaudio/best[height<=1080]",
      "bestvideo[height<=720]+bestaudio/best[height<=720]",
      "bestaudio/best",
    ]);
  });
});
