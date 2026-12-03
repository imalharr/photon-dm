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
  size = 64,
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

/* ============================================================================
 * TRANSITIONS (5 distinct, unorthodox transitions — never repeated)
 * ========================================================================== */

/** 1. Diagonal brutalist shear wipe */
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
  const x2 = x1 + 38;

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

/** 2. 4-frame hard polarity strobe flash (Genesis brass hit) */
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
    <AbsoluteFill
      style={{
        pointerEvents: "none",
        zIndex: 96,
        background: bg,
      }}
    />
  );
};

/** 3. Vertical split-shutter peeling outward from center */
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

/* ============================================================================
 * SCENE 1: 0 - 330 (5.5s) — Slow-Burn Genesis Intro + Typographic Zoom-Through
 * ========================================================================== */
const SceneIntro: React.FC<{ portrait: boolean }> = ({ portrait }) => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();

  // Beat A: 0..115 (1.92s) — Obsidian + Bone
  // Beat B: 115..215 (1.66s) — Bone + Pitch Black (polarity flip!)
  // Beat C: 215..330 (1.92s) — Obsidian + Giant PHOTON -> Zoom-Through at 312..330
  const phaseA = frame < 115;
  const phaseB = frame >= 115 && frame < 215;
  const phaseC = frame >= 215;

  const enterA = spring({ frame, fps, config: { damping: 20, stiffness: 120 } });
  const trackA = interpolate(frame, [0, 115], [0.02, -0.04], CLAMP);

  const enterB = spring({
    frame: Math.max(0, frame - 115),
    fps,
    config: { damping: 18, stiffness: 160 },
  });

  const enterC = spring({
    frame: Math.max(0, frame - 215),
    fps,
    config: { damping: 14, stiffness: 200 },
  });

  // Typographic zoom-through at the end of Scene 1 (frames 310..330)
  const zoomThrough = interpolate(frame, [310, 330], [1, 14], {
    ...CLAMP,
    easing: Easing.bezier(0.7, 0, 0.84, 0),
  });
  const zoomOpacity = interpolate(frame, [318, 330], [1, 0], CLAMP);

  // 2-frame vermilion hit right when PHOTON lands
  const hitFlash = frame >= 215 && frame < 218;

  const bg = hitFlash ? C.accent : phaseB ? C.bone : C.obsidian;

  return (
    <AbsoluteFill
      style={{
        background: bg,
        alignItems: "center",
        justifyContent: "center",
        padding: portrait ? "0 64px" : "0 120px",
        textAlign: "center",
      }}
    >
      {phaseA && (
        <div
          style={{
            fontFamily: DISPLAY,
            fontWeight: 700,
            fontSize: portrait ? 78 : 96,
            lineHeight: 1.04,
            letterSpacing: `${trackA}em`,
            color: C.bone,
            maxWidth: portrait ? 920 : 1480,
            opacity: enterA,
            transform: `translateY(${(1 - enterA) * 24}px)`,
          }}
        >
          Your browser wasn’t built for this.
        </div>
      )}

      {phaseB && (
        <div
          style={{
            fontFamily: DISPLAY,
            fontWeight: 800,
            fontSize: portrait ? 82 : 104,
            lineHeight: 1.02,
            letterSpacing: "-0.04em",
            color: C.ink,
            maxWidth: portrait ? 940 : 1520,
            opacity: enterB,
            transform: `scale(${0.92 + enterB * 0.08})`,
          }}
        >
          Your downloads deserve an engine.
        </div>
      )}

      {phaseC && !hitFlash && (
        <div
          style={{
            display: "flex",
            flexDirection: "column",
            alignItems: "center",
            gap: 24,
            transform: `scale(${(0.86 + enterC * 0.14) * zoomThrough})`,
            opacity: enterC * zoomOpacity,
          }}
        >
          <PhotonMark size={portrait ? 96 : 104} color={C.accent} />
          <div
            style={{
              fontFamily: DISPLAY,
              fontWeight: 800,
              fontSize: portrait ? 132 : 176,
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
              fontSize: portrait ? 24 : 22,
              color: C.muted,
              letterSpacing: "0.14em",
            }}
          >
            NATIVE LINUX · BUILT IN RUST
          </div>
        </div>
      )}
    </AbsoluteFill>
  );
};

/* ============================================================================
 * SCENE 2: 330 - 630 (5s) — Full-Bleed 16-Lane Multi-Mirror Racing
 * ========================================================================== */
const SceneMirrors: React.FC<{ portrait: boolean }> = ({ portrait }) => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();

  const enter = spring({ frame, fps, config: { damping: 18, stiffness: 180 } });
  const speed = interpolate(frame, [0, 220], [22.4, 118.6], {
    ...CLAMP,
    easing: Easing.bezier(0.16, 1, 0.3, 1),
  });

  return (
    <AbsoluteFill
      style={{
        background: C.obsidian,
        display: "flex",
        flexDirection: "column",
        justifyContent: "space-between",
        padding: portrait ? "140px 56px" : "72px 96px",
      }}
    >
      {/* Top raw display headline */}
      <div
        style={{
          display: "flex",
          flexDirection: portrait ? "column" : "row",
          justifyContent: "space-between",
          alignItems: portrait ? "flex-start" : "flex-end",
          gap: 16,
          opacity: enter,
          transform: `translateY(${(1 - enter) * 28}px)`,
        }}
      >
        <div
          style={{
            fontFamily: DISPLAY,
            fontWeight: 800,
            fontSize: portrait ? 72 : 76,
            lineHeight: 0.98,
            letterSpacing: "-0.045em",
            color: C.bone,
            maxWidth: portrait ? 940 : 960,
          }}
        >
          Race every mirror at once.
        </div>

        <div
          style={{
            fontFamily: MONO,
            fontWeight: 700,
            fontSize: portrait ? 58 : 64,
            color: C.accent,
            letterSpacing: "-0.04em",
            lineHeight: 1,
          }}
        >
          {speed.toFixed(1)}
          <span style={{ fontSize: portrait ? 28 : 26, color: C.muted }}>
            {" "}
            MiB/s
          </span>
        </div>
      </div>

      {/* Full-bleed 16-lane architectural racing bars — zero card chrome */}
      <div
        style={{
          display: "flex",
          flexDirection: "column",
          gap: portrait ? 14 : 10,
          margin: portrait ? "48px 0" : "24px 0",
        }}
      >
        {Array.from({ length: 16 }, (_, i) => {
          const rate = 0.72 + ((i * 29) % 9) * 0.075;
          const prog = Math.min(1, Math.max(0.04, ((frame - i * 2) / 185) * rate));
          const done = prog >= 0.99;
          return (
            <div
              key={i}
              style={{
                height: portrait ? 34 : 26,
                background: C.charcoal,
                position: "relative",
                overflow: "hidden",
              }}
            >
              <div
                style={{
                  position: "absolute",
                  inset: 0,
                  background: done ? C.bone : C.accent,
                  transformOrigin: "left center",
                  transform: `scaleX(${prog})`,
                }}
              />
            </div>
          );
        })}
      </div>

      {/* Bottom clean mono telemetry strip */}
      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          fontFamily: MONO,
          fontSize: portrait ? 20 : 18,
          color: C.muted,
          borderTop: `1px solid rgba(236, 231, 221, 0.16)`,
          paddingTop: 18,
        }}
      >
        <span>16 PARALLEL SEGMENTS</span>
        <span>AUTO MIRROR FAILOVER</span>
        {!portrait && <span>EMA THROUGHPUT SCORING</span>}
      </div>
    </AbsoluteFill>
  );
};

/* ============================================================================
 * SCENE 3: 630 - 930 (5s) — Bone-White Polarity Shift: Torrents Streamed Live
 * ========================================================================== */
const SceneTorrent: React.FC<{ portrait: boolean }> = ({ portrait }) => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();

  const enter = spring({ frame, fps, config: { damping: 16, stiffness: 180 } });
  const peers = Math.round(interpolate(frame, [0, 180], [14, 68], CLAMP));
  const streamPct = interpolate(frame, [30, 260], [0, 100], CLAMP);

  return (
    <AbsoluteFill
      style={{
        background: C.bone,
        color: C.ink,
        display: "flex",
        flexDirection: "column",
        justifyContent: "space-between",
        padding: portrait ? "140px 56px" : "76px 96px",
      }}
    >
      <div
        style={{
          opacity: enter,
          transform: `translateY(${(1 - enter) * 26}px)`,
        }}
      >
        <div
          style={{
            fontFamily: DISPLAY,
            fontWeight: 800,
            fontSize: portrait ? 86 : 96,
            lineHeight: 0.96,
            letterSpacing: "-0.05em",
            color: C.ink,
          }}
        >
          Torrents.
          <br />
          Streamed live.
        </div>
      </div>

      {/* 40-block sequential piece array locking in left-to-right */}
      <div style={{ display: "flex", flexDirection: "column", gap: 22 }}>
        <div
          style={{
            display: "flex",
            justifyContent: "space-between",
            fontFamily: MONO,
            fontWeight: 700,
            fontSize: portrait ? 24 : 22,
            color: C.ink,
          }}
        >
          <span>SEQUENTIAL PIECE BUFFER</span>
          <span style={{ color: C.accent }}>
            {peers} PEERS · MPV READY
          </span>
        </div>

        <div
          style={{
            display: "grid",
            gridTemplateColumns: portrait ? "repeat(10, 1fr)" : "repeat(20, 1fr)",
            gap: portrait ? 10 : 8,
          }}
        >
          {Array.from({ length: 40 }, (_, i) => {
            const threshold = (i / 40) * 100;
            const locked = streamPct >= threshold;
            const head = Math.abs(streamPct - threshold) < 5;
            return (
              <div
                key={i}
                style={{
                  height: portrait ? 72 : 84,
                  background: head
                    ? C.accent
                    : locked
                      ? C.ink
                      : "rgba(18, 17, 16, 0.12)",
                  transform: head ? "scaleY(1.12)" : "scaleY(1)",
                }}
              />
            );
          })}
        </div>
      </div>

      <div
        style={{
          display: "flex",
          justifyContent: "space-between",
          fontFamily: MONO,
          fontWeight: 700,
          fontSize: portrait ? 20 : 18,
          color: "rgba(18, 17, 16, 0.6)",
          borderTop: `2px solid ${C.ink}`,
          paddingTop: 18,
        }}
      >
        <span>LIBRQBIT CORE</span>
        <span>127.0.0.1 HTTP RANGE STREAM</span>
        {!portrait && <span>SELECTIVE FILES</span>}
      </div>
    </AbsoluteFill>
  );
};

/* ============================================================================
 * SCENE 4: 930 - 1230 (5s) — Bandwidth Yield (Full-Bleed Live Curve)
 * ========================================================================== */
const SceneYield: React.FC<{ portrait: boolean }> = ({ portrait }) => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();

  const yielding = frame >= 75 && frame < 225;
  const ribbonDrop = spring({
    frame: Math.max(0, frame - 75),
    fps,
    config: { damping: 14, stiffness: 260 },
  });

  const pts = Array.from({ length: 48 }, (_, i) => {
    const x = (i / 47) * 1200;
    let mbps = 92 + Math.sin(i * 0.65) * 5;
    if (i >= 13 && i <= 35) mbps = 4;
    else if (i === 12 || i === 36) mbps = 48;
    const y = 320 - (mbps / 108) * 285;
    return `${x.toFixed(1)},${y.toFixed(1)}`;
  });

  const count = Math.max(
    2,
    Math.min(48, Math.floor(interpolate(frame, [0, 270], [4, 48], CLAMP))),
  );
  const poly = pts.slice(0, count).join(" ");
  const last = pts[count - 1].split(",");

  return (
    <AbsoluteFill
      style={{
        background: C.obsidian,
        display: "flex",
        flexDirection: "column",
        justifyContent: "space-between",
        padding: portrait ? "140px 56px" : "72px 96px",
      }}
    >
      <div
        style={{
          display: "flex",
          flexDirection: portrait ? "column" : "row",
          justifyContent: "space-between",
          alignItems: portrait ? "flex-start" : "flex-end",
          gap: 20,
        }}
      >
        <div
          style={{
            fontFamily: DISPLAY,
            fontWeight: 800,
            fontSize: portrait ? 80 : 88,
            lineHeight: 0.96,
            letterSpacing: "-0.05em",
            color: C.bone,
          }}
        >
          Play without lag.
        </div>

        <div
          style={{
            fontFamily: MONO,
            fontWeight: 700,
            fontSize: portrait ? 38 : 34,
            color: yielding ? C.warn : C.ok,
          }}
        >
          {yielding ? "2.0 MiB/s · YIELDING" : "94.2 MiB/s · FULL"}
        </div>
      </div>

      {/* Caution ribbon slams in when game triggers */}
      <div style={{ height: portrait ? 68 : 56, display: "flex", alignItems: "center" }}>
        {frame >= 75 && (
          <div
            style={{
              width: "100%",
              padding: "12px 20px",
              background: yielding ? C.warn : C.ok,
              color: C.ink,
              fontFamily: MONO,
              fontWeight: 700,
              fontSize: portrait ? 22 : 20,
              display: "flex",
              justifyContent: "space-between",
              transform: `scaleX(${ribbonDrop})`,
              transformOrigin: "left center",
            }}
          >
            <span>
              {yielding
                ? "GAME DETECTED (CS2) — AUTO-THROTTLING"
                : "SESSION ENDED — CAP RESTORED"}
            </span>
            <span>PING 14ms</span>
          </div>
        )}
      </div>

      {/* Full-bleed edge-to-edge speed curve */}
      <svg
        viewBox="0 0 1200 340"
        style={{ width: "100%", height: portrait ? 420 : 340 }}
      >
        <defs>
          <linearGradient id="v3Fill" x1="0" y1="0" x2="0" y2="1">
            <stop
              offset="0%"
              stopColor={yielding ? C.warn : C.accent}
              stopOpacity="0.34"
            />
            <stop
              offset="100%"
              stopColor={yielding ? C.warn : C.accent}
              stopOpacity="0"
            />
          </linearGradient>
        </defs>
        <line
          x1="0"
          y1="320"
          x2="1200"
          y2="320"
          stroke="rgba(236,231,221,0.18)"
          strokeWidth="2"
        />
        <polygon
          points={`0,320 ${poly} ${last[0]},320`}
          fill="url(#v3Fill)"
        />
        <polyline
          fill="none"
          stroke={yielding ? C.warn : C.accent}
          strokeWidth="6"
          strokeLinejoin="miter"
          points={poly}
        />
        <rect
          x={Number(last[0]) - 8}
          y={Number(last[1]) - 8}
          width="16"
          height="16"
          fill={yielding ? C.warn : C.bone}
        />
      </svg>
    </AbsoluteFill>
  );
};

/* ============================================================================
 * SCENE 5: 1230 - 1440 (3.5s) — 3-Beat Full-Screen Statement Slams (1.16s each)
 * ========================================================================== */
const SceneStatements: React.FC<{ portrait: boolean }> = ({ portrait }) => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();

  const beat = frame < 70 ? 0 : frame < 140 ? 1 : 2;
  const local = frame - beat * 70;
  const s = spring({ frame: local, fps, config: { damping: 14, stiffness: 240 } });

  const slides = [
    { bg: C.accent, fg: C.ink, text: "YT-DLP BUILT IN.", sub: "4K VIDEO · FLAC AUDIO" },
    { bg: C.obsidian, fg: C.bone, text: "RUST CORE.", sub: "INSTANT · LOCAL-FIRST" },
    { bg: C.bone, fg: C.ink, text: "LINUX NATIVE.", sub: "ARCH · DEB · APPIMAGE" },
  ];
  const cur = slides[beat];

  return (
    <AbsoluteFill
      style={{
        background: cur.bg,
        alignItems: "center",
        justifyContent: "center",
        textAlign: "center",
        padding: portrait ? "0 48px" : "0 100px",
      }}
    >
      <div
        style={{
          transform: `scale(${0.88 + s * 0.12})`,
          opacity: s,
        }}
      >
        <div
          style={{
            fontFamily: DISPLAY,
            fontWeight: 800,
            fontSize: portrait ? 102 : 134,
            lineHeight: 0.94,
            letterSpacing: "-0.05em",
            color: cur.fg,
          }}
        >
          {cur.text}
        </div>
        <div
          style={{
            marginTop: 24,
            fontFamily: MONO,
            fontWeight: 700,
            fontSize: portrait ? 26 : 24,
            letterSpacing: "0.14em",
            color: cur.fg,
            opacity: 0.72,
          }}
        >
          {cur.sub}
        </div>
      </div>
    </AbsoluteFill>
  );
};

/* ============================================================================
 * SCENE 6: 1440 - 1680 (4s) — Monumental Closing Lockup
 * ========================================================================== */
const SceneOutro: React.FC<{ portrait: boolean }> = ({ portrait }) => {
  const frame = useCurrentFrame();
  const { fps } = useVideoConfig();

  const enter = spring({ frame, fps, config: { damping: 16, stiffness: 170 } });
  const lineW = interpolate(frame, [20, 52], [0, 100], {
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
          transform: `scale(${0.92 + enter * 0.08})`,
          opacity: enter,
        }}
      >
        <PhotonMark size={portrait ? 104 : 96} color={C.accent} />
        <div
          style={{
            marginTop: 24,
            fontFamily: DISPLAY,
            fontWeight: 800,
            fontSize: portrait ? 132 : 164,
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
            fontSize: portrait ? 36 : 34,
            color: C.bone,
            letterSpacing: "0.02em",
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
            fontSize: portrait ? 20 : 18,
            color: C.muted,
            letterSpacing: "0.1em",
          }}
        >
          OPEN SOURCE · LINUX NATIVE
        </div>
      </div>
    </AbsoluteFill>
  );
};

export const PhotonLaunch: React.FC<{
  orientation: "landscape" | "portrait";
}> = ({ orientation }) => {
  const portrait = orientation === "portrait";

  return (
    <AbsoluteFill style={{ background: C.obsidian }}>
      <Sequence from={0} durationInFrames={330}>
        <SceneIntro portrait={portrait} />
      </Sequence>
      <Sequence from={330} durationInFrames={300}>
        <SceneMirrors portrait={portrait} />
      </Sequence>
      <Sequence from={630} durationInFrames={300}>
        <SceneTorrent portrait={portrait} />
      </Sequence>
      <Sequence from={930} durationInFrames={300}>
        <SceneYield portrait={portrait} />
      </Sequence>
      <Sequence from={1230} durationInFrames={210}>
        <SceneStatements portrait={portrait} />
      </Sequence>
      <Sequence from={1440} durationInFrames={240}>
        <SceneOutro portrait={portrait} />
      </Sequence>

      {/* Distinct transitions — never repeating the same wipe */}
      <DiagonalShear at={622} />
      <PolarityStrobe at={926} />
      <SplitPeel at={1221} />
      <PolarityStrobe at={1436} />
    </AbsoluteFill>
  );
};
