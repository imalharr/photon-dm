import { cp, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import * as esbuild from "esbuild";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const rootDir = path.resolve(__dirname, "..");
const distDir = path.join(rootDir, "dist");

const CHROME_PUBLIC_KEY =
  "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAwFjdK3Ew/t0tI+37+AcEbAofeyZaT1kDJarWgRQfWToYq7il9Aa4FdcikdleUZh/Bu25H0XNP5mAqr4cm18wkykmt6Y1pxSAD0rfyX0SajNyeu1RVuG1+hQfUzAaz6e7m3uiVthIZYg+Aews6n7muBoEPJ5jCt36OlmiMo71vMBMpTBvmlLs5HaPFKLLXUsgFrwrVSJgNhI6tyP33J/Yt1tP2saQw3H4mg7SwMfA7s965/9kZDiGU61mrZhhA/mmurKRzYJqeX2u5y+TkkTHKaRyud5rSdcWGdGNaBkZBSSEkxviflO5xYT2BrXieWqYQWB9uGtGjLzQBLHtZYAfyQIDAQAB";

const FIREFOX_GECKO_ID = "photon@imalharr.github.io";

function createCommonManifest(version) {
  return {
    manifest_version: 3,
    name: "Photon Download Manager",
    short_name: "Photon",
    version,
    description:
      "Hand off browser downloads and links to the local Photon download manager.",
    icons: {
      16: "icons/icon-16.png",
      32: "icons/icon-32.png",
      48: "icons/icon-48.png",
      128: "icons/icon-128.png",
    },
    permissions: [
      "downloads",
      "cookies",
      "nativeMessaging",
      "storage",
      "contextMenus",
      "scripting",
      "activeTab",
      "alarms",
    ],
    host_permissions: ["http://*/*", "https://*/*"],
    action: {
      default_title: "Photon",
      default_popup: "popup.html",
      default_icon: {
        16: "icons/icon-16.png",
        32: "icons/icon-32.png",
      },
    },
    options_ui: {
      page: "options.html",
      open_in_tab: true,
    },
    content_scripts: [
      {
        matches: ["http://*/*", "https://*/*"],
        js: ["altTracker.js"],
        run_at: "document_start",
      },
    ],
  };
}

function buildManifest(target, version) {
  const commonManifest = createCommonManifest(version);
  if (target === "chrome") {
    return {
      ...commonManifest,
      key: CHROME_PUBLIC_KEY,
      background: {
        service_worker: "background.js",
        type: "module",
      },
    };
  }

  return {
    ...commonManifest,
    background: {
      scripts: ["background.js"],
    },
    browser_specific_settings: {
      gecko: {
        id: FIREFOX_GECKO_ID,
        strict_min_version: "142.0",
        data_collection_permissions: {
          required: ["none"],
        },
      },
    },
  };
}

async function buildTarget(target, version) {
  const outDir = path.join(distDir, target);
  await mkdir(outDir, { recursive: true });

  const commonEsbuild = {
    bundle: true,
    target: "es2022",
    sourcemap: false,
    minify: false,
    logLevel: "info",
  };

  await esbuild.build({
    ...commonEsbuild,
    entryPoints: {
      background: path.join(rootDir, "src/background/index.ts"),
    },
    format: target === "chrome" ? "esm" : "iife",
    outdir: outDir,
  });

  await esbuild.build({
    ...commonEsbuild,
    entryPoints: {
      altTracker: path.join(rootDir, "src/content/altTracker.ts"),
      popup: path.join(rootDir, "src/popup/popup.ts"),
      options: path.join(rootDir, "src/options/options.ts"),
    },
    format: "iife",
    outdir: outDir,
  });

  await cp(path.join(rootDir, "icons"), path.join(outDir, "icons"), {
    recursive: true,
  });
  await cp(
    path.join(rootDir, "src/styles/tokens.css"),
    path.join(outDir, "tokens.css"),
  );
  await cp(
    path.join(rootDir, "src/popup/popup.html"),
    path.join(outDir, "popup.html"),
  );
  await cp(
    path.join(rootDir, "src/popup/popup.css"),
    path.join(outDir, "popup.css"),
  );
  await cp(
    path.join(rootDir, "src/options/options.html"),
    path.join(outDir, "options.html"),
  );
  await cp(
    path.join(rootDir, "src/options/options.css"),
    path.join(outDir, "options.css"),
  );

  const manifest = buildManifest(target, version);
  await writeFile(
    path.join(outDir, "manifest.json"),
    `${JSON.stringify(manifest, null, 2)}\n`,
    "utf8",
  );
}

async function main() {
  const pkg = JSON.parse(
    await readFile(path.join(rootDir, "package.json"), "utf8"),
  );
  const version = typeof pkg.version === "string" ? pkg.version : "0.1.0";
  await rm(distDir, { recursive: true, force: true });
  await buildTarget("chrome", version);
  await buildTarget("firefox", version);
  console.log(
    `Built Chrome and Firefox MV3 bundles (v${version}) in dist/chrome and dist/firefox`,
  );
}

main().catch((err) => {
  console.error(err);
  process.exit(1);
});
