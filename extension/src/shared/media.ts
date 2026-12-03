export type VideoDetectionReason = "url_pattern" | "video_element" | "none";

export interface VideoPageInfo {
  isVideoPage: boolean;
  reason: VideoDetectionReason;
  siteLabel?: string;
}

export interface YtdlpFormatPreset {
  value: string;
  label: string;
}

export const DEFAULT_YTDLP_FORMAT = "bestvideo+bestaudio/best";

export const YTDLP_FORMAT_PRESETS: readonly YtdlpFormatPreset[] = [
  { value: "bestvideo+bestaudio/best", label: "Best (video + audio)" },
  {
    value: "bestvideo[height<=1080]+bestaudio/best[height<=1080]",
    label: "1080p max",
  },
  {
    value: "bestvideo[height<=720]+bestaudio/best[height<=720]",
    label: "720p max",
  },
  { value: "bestaudio/best", label: "Audio only" },
];

function matchKnownVideoSite(parsed: URL): string | undefined {
  const host = parsed.hostname.toLowerCase();
  const path = parsed.pathname;

  // YouTube
  if (host === "youtu.be" || host === "www.youtu.be") {
    if (path.length > 1) {
      return "YouTube";
    }
  }
  if (
    host === "youtube.com" ||
    host.endsWith(".youtube.com") ||
    host === "youtube-nocookie.com" ||
    host.endsWith(".youtube-nocookie.com")
  ) {
    if (
      path.startsWith("/watch") ||
      path.startsWith("/shorts/") ||
      path.startsWith("/live/") ||
      path.startsWith("/embed/")
    ) {
      return "YouTube";
    }
  }

  // Vimeo
  if (
    host === "vimeo.com" ||
    host === "www.vimeo.com" ||
    host === "player.vimeo.com"
  ) {
    if (/^\/(video\/)?\d+/.test(path) || /^\/channels\/.+\/\d+/.test(path)) {
      return "Vimeo";
    }
  }

  // Twitch
  if (host === "clips.twitch.tv" && path.length > 1) {
    return "Twitch";
  }
  if (
    host === "twitch.tv" ||
    host === "www.twitch.tv" ||
    host === "m.twitch.tv"
  ) {
    if (
      /^\/videos\/\d+/.test(path) ||
      /^\/[^/]+\/clip\//.test(path) ||
      (/^\/[a-zA-Z0-9_]{2,}$/.test(path) &&
        !/^\/(directory|settings|downloads|jobs|p|products|turbo|prime)\b/i.test(
          path,
        ))
    ) {
      return "Twitch";
    }
  }

  // Dailymotion
  if (host === "dai.ly" && path.length > 1) {
    return "Dailymotion";
  }
  if (
    (host === "dailymotion.com" || host === "www.dailymotion.com") &&
    /^\/video\/[a-zA-Z0-9]+/.test(path)
  ) {
    return "Dailymotion";
  }

  // Bilibili
  if (host === "b23.tv" && path.length > 1) {
    return "Bilibili";
  }
  if (
    (host === "bilibili.com" ||
      host === "www.bilibili.com" ||
      host === "m.bilibili.com") &&
    (path.startsWith("/video/") || path.startsWith("/bangumi/play/"))
  ) {
    return "Bilibili";
  }

  // Reddit
  if (host === "v.redd.it" && path.length > 1) {
    return "Reddit";
  }
  if (
    (host === "reddit.com" || host.endsWith(".reddit.com")) &&
    /^\/r\/[^/]+\/comments\/[^/]+/.test(path)
  ) {
    return "Reddit";
  }

  // X / Twitter
  if (
    host === "x.com" ||
    host === "www.x.com" ||
    host === "mobile.x.com" ||
    host === "twitter.com" ||
    host === "www.twitter.com" ||
    host === "mobile.twitter.com"
  ) {
    if (/^\/[^/]+\/status\/\d+/.test(path)) {
      return "X / Twitter";
    }
  }

  // TikTok
  if (host === "vm.tiktok.com" && path.length > 1) {
    return "TikTok";
  }
  if (
    (host === "tiktok.com" ||
      host === "www.tiktok.com" ||
      host === "m.tiktok.com") &&
    /^\/@[^/]+\/video\/\d+/.test(path)
  ) {
    return "TikTok";
  }

  // PeerTube instances
  if (path.startsWith("/w/") || path.startsWith("/videos/watch/")) {
    return "PeerTube";
  }

  // Odysee
  if (
    (host === "odysee.com" || host === "www.odysee.com") &&
    /^\/@[^/]+\/[^/]+/.test(path)
  ) {
    return "Odysee";
  }

  // Rumble
  if (
    (host === "rumble.com" || host === "www.rumble.com") &&
    (/^\/v[a-z0-9]+/i.test(path) || path.startsWith("/embed/"))
  ) {
    return "Rumble";
  }

  return undefined;
}

export function detectVideoPage(
  url: string,
  hasDomVideo: boolean,
): VideoPageInfo {
  let parsed: URL;
  try {
    parsed = new URL(url.trim());
  } catch {
    return { isVideoPage: false, reason: "none" };
  }

  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
    return { isVideoPage: false, reason: "none" };
  }

  const siteLabel = matchKnownVideoSite(parsed);
  if (siteLabel) {
    return {
      isVideoPage: true,
      reason: "url_pattern",
      siteLabel,
    };
  }

  if (hasDomVideo) {
    return {
      isVideoPage: true,
      reason: "video_element",
    };
  }

  return { isVideoPage: false, reason: "none" };
}
