import { createHash } from "node:crypto";
import { access, readFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const rootDir = path.resolve(__dirname, "..");

const EXPECTED_CHROME_ID = "pkpcmnhjddlikjkcncbkkbbmhnlfhfjc";
const EXPECTED_GECKO_ID = "photon@imalharr.github.io";

function computeChromeIdFromBase64Key(base64Key) {
  const der = Buffer.from(base64Key, "base64");
  const digest = createHash("sha256").update(der).digest().subarray(0, 16);
  let id = "";
  for (const byte of digest) {
    id += String.fromCharCode(97 + (byte >> 4));
    id += String.fromCharCode(97 + (byte & 0x0f));
  }
  return id;
}

function assert(condition, message) {
  if (!condition) {
    throw new Error(message);
  }
}

async function assertFileExists(baseDir, relPath) {
  const full = path.join(baseDir, relPath);
  try {
    await access(full);
  } catch {
    throw new Error(`Referenced file missing: ${full}`);
  }
}

async function validateCommon(targetDir, manifest, expectedVersion, label) {
  assert(
    manifest.manifest_version === 3,
    `${label}: manifest_version must be 3`,
  );
  assert(
    typeof manifest.name === "string" && manifest.name.length > 0,
    `${label}: missing name`,
  );
  assert(
    typeof manifest.version === "string" && /^\d+\.\d+\.\d+$/.test(manifest.version),
    `${label}: invalid version`,
  );
  assert(
    manifest.version === expectedVersion,
    `${label}: manifest version ${manifest.version} does not match package.json version ${expectedVersion}`,
  );
  assert(
    Array.isArray(manifest.permissions) &&
      manifest.permissions.includes("downloads") &&
      manifest.permissions.includes("cookies") &&
      manifest.permissions.includes("nativeMessaging") &&
      manifest.permissions.includes("storage") &&
      manifest.permissions.includes("contextMenus") &&
      manifest.permissions.includes("scripting") &&
      manifest.permissions.includes("activeTab") &&
      manifest.permissions.includes("alarms"),
    `${label}: missing required permissions`,
  );

  for (const iconPath of Object.values(manifest.icons ?? {})) {
    await assertFileExists(targetDir, iconPath);
  }
  await assertFileExists(targetDir, manifest.action?.default_popup);
  await assertFileExists(targetDir, manifest.options_ui?.page);

  for (const cs of manifest.content_scripts ?? []) {
    for (const jsFile of cs.js ?? []) {
      await assertFileExists(targetDir, jsFile);
    }
  }
}

async function main() {
  const pkg = JSON.parse(
    await readFile(path.join(rootDir, "package.json"), "utf8"),
  );
  const expectedVersion = pkg.version;

  const chromeDir = path.join(rootDir, "dist/chrome");
  const firefoxDir = path.join(rootDir, "dist/firefox");

  const chromeManifest = JSON.parse(
    await readFile(path.join(chromeDir, "manifest.json"), "utf8"),
  );
  const firefoxManifest = JSON.parse(
    await readFile(path.join(firefoxDir, "manifest.json"), "utf8"),
  );

  await validateCommon(chromeDir, chromeManifest, expectedVersion, "chrome");
  assert(
    typeof chromeManifest.background?.service_worker === "string",
    "chrome: background.service_worker is required",
  );
  await assertFileExists(chromeDir, chromeManifest.background.service_worker);
  assert(
    typeof chromeManifest.key === "string" && chromeManifest.key.length > 0,
    "chrome: deterministic public key is required",
  );
  const computedId = computeChromeIdFromBase64Key(chromeManifest.key);
  assert(
    computedId === EXPECTED_CHROME_ID,
    `chrome: computed extension ID ${computedId} does not match expected ${EXPECTED_CHROME_ID}`,
  );
  assert(
    !("browser_specific_settings" in chromeManifest),
    "chrome: must not contain browser_specific_settings",
  );

  await validateCommon(firefoxDir, firefoxManifest, expectedVersion, "firefox");
  assert(
    Array.isArray(firefoxManifest.background?.scripts) &&
      firefoxManifest.background.scripts.length > 0,
    "firefox: background.scripts is required",
  );
  for (const script of firefoxManifest.background.scripts) {
    await assertFileExists(firefoxDir, script);
  }
  assert(
    firefoxManifest.browser_specific_settings?.gecko?.id === EXPECTED_GECKO_ID,
    "firefox: browser_specific_settings.gecko.id mismatch",
  );
  assert(!("key" in firefoxManifest), "firefox: must not contain Chrome key");

  console.log(
    `Manifests validated: Chrome ID=${computedId}, Firefox Gecko ID=${EXPECTED_GECKO_ID}`,
  );
}

main().catch((err) => {
  console.error(err.message);
  process.exit(1);
});
