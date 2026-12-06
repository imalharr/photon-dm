import React from "react";
import { Composition } from "remotion";
import { PhotonLaunch } from "./PhotonLaunch";
import { PhotonWindows9x16 } from "./PhotonWindows9x16";

export const RemotionRoot: React.FC = () => {
  return (
    <>
      <Composition
        id="PhotonLaunch16x9"
        component={PhotonLaunch}
        durationInFrames={1680}
        fps={60}
        width={1920}
        height={1080}
        defaultProps={{ orientation: "landscape" as const }}
      />
      <Composition
        id="PhotonLaunch9x16"
        component={PhotonLaunch}
        durationInFrames={1680}
        fps={60}
        width={1080}
        height={1920}
        defaultProps={{ orientation: "portrait" as const }}
      />
      <Composition
        id="PhotonWindows9x16"
        component={PhotonWindows9x16}
        durationInFrames={1440}
        fps={60}
        width={1080}
        height={1920}
      />
    </>
  );
};
