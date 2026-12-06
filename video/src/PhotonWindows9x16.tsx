import React from "react";
import {
  AbsoluteFill,
  Easing,
  Sequence,
  interpolate,
  spring,
  useCurrentFrame,
  useVideoConfig,
} from "remotion";

const C = {
  obsidian: "#0e0d0c",
  charcoal: "#171513",
  bone: "#ece7dd",
  ink: "#121110",
  muted: "#8c857a",
  accent: "#e85d3f",
  ok: "#3fb676",
  warn: "#e5a93c",
};

const DISPLAY = '"Syne", sans-serif';
const MONO = '"Space Mono", monospace';
const CLAMP = { extrapolateLeft: "clamp", extrapolateRight: "clamp" } as const;

const PhotonMark: React.FC<{ size?: number; color?: string }> = ({
  size = 84,
  color = C.accent,
}) => (
  <svg
    width={size}
    height={size}
    viewBox="0 0 24 24"
    fill="none"
    stroke={color}
    strokeWidth="2.2"
    strokeLinecap="square"
    strokeLinejoin="miter"
  >
    <path d="M2 12h7l5-6h8M9 12h13M9 12l5 6h8" />
  </svg>
);

const DiagonalShear: React.FC<{ at: number; dur?: number }> = ({
  at,
  dur = 16,
}) => {
  const frame = useCurrentFrame();
  const local = frame - at;
  if (local < 0 || local > dur) return null;
  const p = interpolate(local, [0, dur], [0, 1], {
    ...CLAMP,
    easing: Easing.bezier(0.77, 0, 0.175, 1),
  });
  const x1 = -30 + p * 160;
  const x2 = x1 + 40;
  return (
    <AbsoluteFill
      style={{
        pointerEvents: "none",
        zIndex: 95,
        background: C.accent,
        clipPath: `polygon(${x1}% 0%, ${x2}% 0%, ${x2 - 22}% 100%, ${x1 - 22}% 100%)`,
      }}
    />
  );
};

const PolarityStrobe: React.FC<{ at: number }> = ({ at }) => {
  const frame = useCurrentFrame();
  const local = frame - at;
  if (local < 0 || local > 7) return null;
  const bg =
    local < 2
      ? C.accent
      : local < 4
        ? C.bone
        : local < 6
          ? C.obsidian
          : "transparent";
  return (
    <AbsoluteFill style={{ pointerEvents: "none", zIndex: 96, background: bg }} />
  );
};

const SplitPeel: React.FC<{ at: number; dur?: number }> = ({ at, dur = 18 }) => {
  const frame = useCurrentFrame();
  const local = frame - at;
  if (local < 0 || local > dur) return null;
  const half = dur / 2;
  const ease = Easing.bezier(0.77, 0, 0.175, 1);
  const open =
    local <= half
      ? interpolate(local, [0, half], [100, 0], { ...CLAMP, easing: ease })
      : interpolate(local, [half, dur], [0, 100], { ...CLAMP, easing: ease });
  return (
    <AbsoluteFill style={{ pointerEvents: "none", zIndex: 95 }}>
      <div
        style={{
          position: "absolute",
          top: 0,
          bottom: 0,
          left: 0,
          width: "50%",
          background: C.obsidian,
          borderRight: `3px solid ${C.bone}`,
          transform: `translateX(-${open}%)`,
        }}
      />
      <div
        style={{
          position: "absolute",
          top: 0,
          bottom: 0,
          right: 0,
          width: "50%",
          background: C.obsidian,
          borderLeft: `3px solid ${C.bone}`,
          transform: `translateX(${open}%)`,
        }}
      />
    </AbsoluteFill>
  );
};

/* SCENE 1: 0 - 270 (4.5s) — Windows Hook + Typographic Zoom-Through */
const SceneWinHook: React.FC = () => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();

  const phaseA = frame < 90;
  const phaseB = frame >= 90 && frame < 175;
  const phaseC = frame >= 175;

  const enterA = spring({ frame, fps, config: { damping: 18, stiffness: 130 } });
  const enterB = spring({
    frame: Math.max(0, frame - 90),
    fps,
    config: { damping: 16, stiffness: 170 },
  });
  const enterC = spring({
    frame: Math.max(0, frame - 175),
    fps,
    config: { damping: 14, stiffness: 210 },
  });

  const zoom = interpolate(frame, [248, 270], [1, 14], {
    ...CLAMP,
    easing: Easing.bezier(0.7, 0, 0.84, 0),
  });
  const zoomOp = interpolate(frame, [256, 270], [1, 0], CLAMP);
  const hit = frame >= 175 && frame < 178;

  return (
    <AbsoluteFill
      style={{
        background: hit ? C.accent : phaseB ? C.bone : C.obsidian,
        alignItems: "center",
        justifyContent: "center",
        padding: "0 64px",
        textAlign: "center",
      }}
    >
      {phaseA && (
        <div
          style={{
            fontFamily: DISPLAY,
            fontWeight: 700,
            fontSize: 88,
            lineHeight: 1.02,
            letterSpacing: "-0.04em",
            color: C.bone,
            opacity: enterA,
            transform: `translateY(${(1 - enterA) * 26}px)`,
          }}
        >
          Linux had it first.
        </div>
      )}

      {phaseB && (
        <div
          style={{
            fontFamily: DISPLAY,
            fontWeight: 800,
            fontSize: 92,
            lineHeight: 0.98,
            letterSpacing: "-0.045em",
            color: C.ink,
            opacity: enterB,
            transform: `scale(${0.92 + enterB * 0.08})`,
          }}
        >
          Now Windows gets an engine.
        </div>
      )}

      {phaseC && !hit && (
        <div
          style={{
            display: "flex",
            flexDirection: "column",
            alignItems: "center",
            gap: 24,
            transform: `scale(${(0.86 + enterC * 0.14) * zoom})`,
            opacity: enterC * zoomOp,
          }}
        >
          <PhotonMark size={104} color={C.accent} />
          <div
            style={{
              fontFamily: DISPLAY,
              fontWeight: 800,
              fontSize: 136,
              letterSpacing: "-0.06em",
              lineHeight: 0.9,
              color: C.bone,
            }}
          >
            PHOTON
          </div>
          <div
            style={{
              fontFamily: MONO,
              fontWeight: 700,
              fontSize: 24,
              color: C.accent,
              letterSpacing: "0.14em",
            }}
          >
            WINDOWS x64 · .EXE · .MSI
          </div>
        </div>
      )}
    </AbsoluteFill>
  );
};

/* SCENE 2: 270 - 540 (4.5s) — Selective Multi-File Torrents & Seeding */
const SceneSelectiveTorrents: React.FC = () => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();

  const files = [
    { name: "Dune.2160p.HDR10.mkv", size: "18.4 GiB", keep: true, at: 10 },
    { name: "English.Subtitles.srt", size: "142 KiB", keep: true, at: 26 },
    { name: "Sample_Preview.mkv", size: "420 MiB", keep: false, at: 44 },
    { name: "Bonus_Extras_4K.zip", size: "12.1 GiB", keep: false, at: 62 },
  ];

  return (
    <AbsoluteFill
      style={{
        background: C.obsidian,
        display: "flex",
        flexDirection: "column",
        justifyContent: "space-between",
        padding: "148px 56px",
      }}
    >
      <div
        style={{
          fontFamily: DISPLAY,
          fontWeight: 800,
          fontSize: 80,
          lineHeight: 0.96,
          letterSpacing: "-0.045em",
          color: C.bone,
        }}
      >
        Pick the files.
        <br />
        Skip the junk.
      </div>

      <div style={{ display: "flex", flexDirection: "column", gap: 18 }}>
        {files.map((f) => {
          const s = spring({
            frame: Math.max(0, frame - f.at),
            fps,
            config: { damping: 16, stiffness: 200 },
          });
          return (
            <div
              key={f.name}
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                padding: "28px 26px",
                background: f.keep ? C.charcoal : "transparent",
                border: `2px solid ${f.keep ? C.accent : "rgba(236,231,221,0.14)"}`,
                opacity: s * (f.keep ? 1 : 0.42),
                transform: `translateX(${(1 - s) * 40}px)`,
              }}
            >
              <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                <span
                  style={{
                    fontFamily: MONO,
                    fontWeight: 700,
                    fontSize: 24,
                    color: C.bone,
                    textDecoration: f.keep ? "none" : "line-through",
                  }}
                >
                  {f.name}
                </span>
                <span style={{ fontFamily: MONO, fontSize: 18, color: C.muted }}>
                  {f.size}
                </span>
              </div>
              <span
                style={{
                  fontFamily: MONO,
                  fontWeight: 700,
                  fontSize: 20,
                  padding: "8px 14px",
                  background: f.keep ? C.accent : "transparent",
                  color: f.keep ? C.ink : C.muted,
                }}
              >
                {f.keep ? "KEEP" : "SKIP"}
              </span>
            </div>
          );
        })}
      </div>

      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          fontFamily: MONO,
          fontWeight: 700,
          fontSize: 20,
          color: C.muted,
          borderTop: `2px solid rgba(236,231,221,0.16)`,
          paddingTop: 18,
        }}
      >
        <span>UPLOAD CAP · 2.5 MiB/s</span>
        <span style={{ color: C.ok }}>SEED RATIO · 1.5x</span>
      </div>
    </AbsoluteFill>
  );
};

/* SCENE 3: 540 - 810 (4.5s) — Bone-White Polarity: Smart Rules + Extension v2 */
const SceneRulesExt: React.FC = () => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();

  const rules = [
    { match: "*.iso", dest: "D:\\ISOs · Fast Queue", at: 12 },
    { match: "youtube.com", dest: "yt-dlp 4K · Videos", at: 36 },
    { match: "*.torrent", dest: "Torrents · 2.5 MiB/s up", at: 60 },
  ];

  const badgeCount = Math.min(7, Math.max(1, Math.floor(interpolate(frame, [0, 180], [1, 7], CLAMP))));

  return (
    <AbsoluteFill
      style={{
        background: C.bone,
        color: C.ink,
        display: "flex",
        flexDirection: "column",
        justifyContent: "space-between",
        padding: "148px 56px",
      }}
    >
      <div
        style={{
          fontFamily: DISPLAY,
          fontWeight: 800,
          fontSize: 82,
          lineHeight: 0.96,
          letterSpacing: "-0.05em",
          color: C.ink,
        }}
      >
        Rules that route themselves.
      </div>

      <div style={{ display: "flex", flexDirection: "column", gap: 22 }}>
        {rules.map((r) => {
          const s = spring({
            frame: Math.max(0, frame - r.at),
            fps,
            config: { damping: 16, stiffness: 200 },
          });
          return (
            <div
              key={r.match}
              style={{
                padding: "28px 26px",
                borderLeft: `6px solid ${C.accent}`,
                background: "rgba(18, 17, 16, 0.06)",
                display: "flex",
                flexDirection: "column",
                gap: 8,
                opacity: s,
                transform: `translateY(${(1 - s) * 24}px)`,
              }}
            >
              <span style={{ fontFamily: MONO, fontWeight: 700, fontSize: 28, color: C.ink }}>
                {r.match}
              </span>
              <span style={{ fontFamily: MONO, fontSize: 21, color: C.accent }}>
                → {r.dest}
              </span>
            </div>
          );
        })}
      </div>

      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          alignItems: "center",
          borderTop: `3px solid ${C.ink}`,
          paddingTop: 22,
          fontFamily: MONO,
          fontWeight: 700,
          fontSize: 22,
        }}
      >
        <span>CHROME · EDGE · FIREFOX</span>
        <span
          style={{
            padding: "8px 16px",
            background: C.ink,
            color: C.bone,
          }}
        >
          ACTIVE · {badgeCount}
        </span>
      </div>
    </AbsoluteFill>
  );
};

/* SCENE 4: 810 - 1080 (4.5s) — Win32 Bandwidth Yield */
const SceneWinYield: React.FC = () => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();

  const yielding = frame >= 65 && frame < 200;
  const ribbon = spring({
    frame: Math.max(0, frame - 65),
    fps,
    config: { damping: 14, stiffness: 260 },
  });

  const pts = Array.from({ length: 44 }, (_, i) => {
    const x = (i / 43) * 1000;
    let mbps = 96 + Math.sin(i * 0.65) * 4;
    if (i >= 12 && i <= 32) mbps = 4;
    else if (i === 11 || i === 33) mbps = 46;
    const y = 340 - (mbps / 110) * 300;
    return `${x.toFixed(1)},${y.toFixed(1)}`;
  });

  const count = Math.max(2, Math.min(44, Math.floor(interpolate(frame, [0, 240], [4, 44], CLAMP))));
  const poly = pts.slice(0, count).join(" ");
  const last = pts[count - 1].split(",");

  return (
    <AbsoluteFill
      style={{
        background: C.obsidian,
        display: "flex",
        flexDirection: "column",
        justifyContent: "space-between",
        padding: "148px 56px",
      }}
    >
      <div>
        <div
          style={{
            fontFamily: DISPLAY,
            fontWeight: 800,
            fontSize: 80,
            lineHeight: 0.96,
            letterSpacing: "-0.05em",
            color: C.bone,
          }}
        >
          Full speed.
          <br />
          Until you queue up.
        </div>
        <div
          style={{
            marginTop: 24,
            fontFamily: MONO,
            fontWeight: 700,
            fontSize: 38,
            color: yielding ? C.warn : C.ok,
          }}
        >
          {yielding ? "2.0 MiB/s · YIELDING" : "96.4 MiB/s · UNCAPPED"}
        </div>
      </div>

      <div style={{ height: 76, display: "flex", alignItems: "center" }}>
        {frame >= 65 && (
          <div
            style={{
              width: "100%",
              padding: "16px 22px",
              background: yielding ? C.warn : C.ok,
              color: C.ink,
              fontFamily: MONO,
              fontWeight: 700,
              fontSize: 22,
              display: "flex",
              justifyContent: "space-between",
              transform: `scaleX(${ribbon})`,
              transformOrigin: "left center",
            }}
          >
            <span>{yielding ? "VALORANT.EXE — THROTTLED" : "MATCH OVER — RESTORED"}</span>
            <span>11ms</span>
          </div>
        )}
      </div>

      <svg viewBox="0 0 1000 360" style={{ width: "100%", height: 420 }}>
        <defs>
          <linearGradient id="winFill" x1="0" y1="0" x2="0" y2="1">
            <stop offset="0%" stopColor={yielding ? C.warn : C.accent} stopOpacity="0.34" />
            <stop offset="100%" stopColor={yielding ? C.warn : C.accent} stopOpacity="0" />
          </linearGradient>
        </defs>
        <line x1="0" y1="340" x2="1000" y2="340" stroke="rgba(236,231,221,0.18)" strokeWidth="2" />
        <polygon points={`0,340 ${poly} ${last[0]},340`} fill="url(#winFill)" />
        <polyline fill="none" stroke={yielding ? C.warn : C.accent} strokeWidth="6" points={poly} />
        <rect x={Number(last[0]) - 8} y={Number(last[1]) - 8} width="16" height="16" fill={yielding ? C.warn : C.bone} />
      </svg>
    </AbsoluteFill>
  );
};

/* SCENE 5: 1080 - 1260 (3s) — Mobile Version Incoming Tease */
const SceneMobileTease: React.FC = () => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();

  const enter = spring({ frame, fps, config: { damping: 15, stiffness: 200 } });
  const tagEnter = spring({
    frame: Math.max(0, frame - 24),
    fps,
    config: { damping: 14, stiffness: 240 },
  });

  return (
    <AbsoluteFill
      style={{
        background: C.obsidian,
        alignItems: "center",
        justifyContent: "center",
        padding: "0 64px",
        textAlign: "center",
      }}
    >
      <div
        style={{
          display: "flex",
          flexDirection: "column",
          alignItems: "center",
          gap: 32,
          opacity: enter,
          transform: `scale(${0.88 + enter * 0.12})`,
        }}
      >
        {/* Minimal brutalist phone outline */}
        <div
          style={{
            width: 148,
            height: 268,
            borderRadius: 24,
            border: `4px solid ${C.bone}`,
            display: "flex",
            flexDirection: "column",
            alignItems: "center",
            justifyContent: "center",
            position: "relative",
          }}
        >
          <div
            style={{
              position: "absolute",
              top: 16,
              width: 44,
              height: 5,
              borderRadius: 3,
              background: C.muted,
            }}
          />
          <PhotonMark size={56} color={C.accent} />
        </div>

        <div
          style={{
            fontFamily: DISPLAY,
            fontWeight: 800,
            fontSize: 108,
            letterSpacing: "-0.05em",
            lineHeight: 0.92,
            color: C.bone,
          }}
        >
          MOBILE
        </div>

        <div
          style={{
            padding: "14px 32px",
            background: C.accent,
            color: C.ink,
            fontFamily: MONO,
            fontWeight: 700,
            fontSize: 30,
            letterSpacing: "0.14em",
            opacity: tagEnter,
            transform: `translateY(${(1 - tagEnter) * 20}px)`,
          }}
        >
          INCOMING.
        </div>
      </div>
    </AbsoluteFill>
  );
};

/* SCENE 6: 1260 - 1440 (3s) — Closing Lockup */
const SceneWinOutro: React.FC = () => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();

  const enter = spring({ frame, fps, config: { damping: 16, stiffness: 180 } });
  const lineW = interpolate(frame, [16, 46], [0, 100], {
    ...CLAMP,
    easing: Easing.bezier(0.16, 1, 0.3, 1),
  });

  return (
    <AbsoluteFill
      style={{
        background: C.obsidian,
        alignItems: "center",
        justifyContent: "center",
        textAlign: "center",
        padding: 64,
      }}
    >
      <div
        style={{
          display: "flex",
          flexDirection: "column",
          alignItems: "center",
          opacity: enter,
          transform: `scale(${0.92 + enter * 0.08})`,
        }}
      >
        <PhotonMark size={104} color={C.accent} />
        <div
          style={{
            marginTop: 24,
            fontFamily: DISPLAY,
            fontWeight: 800,
            fontSize: 132,
            letterSpacing: "-0.06em",
            lineHeight: 0.9,
            color: C.bone,
          }}
        >
          PHOTON
        </div>
        <div
          style={{
            marginTop: 40,
            position: "relative",
            paddingBottom: 10,
            fontFamily: MONO,
            fontWeight: 700,
            fontSize: 36,
            color: C.bone,
          }}
        >
          photon.imalharr.dev
          <div
            style={{
              position: "absolute",
              left: 0,
              bottom: 0,
              height: 4,
              width: `${lineW}%`,
              background: C.accent,
            }}
          />
        </div>
        <div
          style={{
            marginTop: 28,
            fontFamily: MONO,
            fontSize: 20,
            color: C.muted,
            letterSpacing: "0.1em",
          }}
        >
          LINUX · WINDOWS · MOBILE NEXT
        </div>
      </div>
    </AbsoluteFill>
  );
};

export const PhotonWindows9x16: React.FC = () => (
  <AbsoluteFill style={{ background: C.obsidian }}>
    <Sequence from={0} durationInFrames={270}>
      <SceneWinHook />
    </Sequence>
    <Sequence from={270} durationInFrames={270}>
      <SceneSelectiveTorrents />
    </Sequence>
    <Sequence from={540} durationInFrames={270}>
      <SceneRulesExt />
    </Sequence>
    <Sequence from={810} durationInFrames={270}>
      <SceneWinYield />
    </Sequence>
    <Sequence from={1080} durationInFrames={180}>
      <SceneMobileTease />
    </Sequence>
    <Sequence from={1260} durationInFrames={180}>
      <SceneWinOutro />
    </Sequence>

    <DiagonalShear at={532} />
    <PolarityStrobe at={806} />
    <SplitPeel at={1071} />
    <PolarityStrobe at={1256} />
  </AbsoluteFill>
);
