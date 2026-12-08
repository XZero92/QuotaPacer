import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(scriptDir, "..");
const manifestPath = path.join(repoRoot, "src-tauri", "Cargo.toml");
const binariesDir = path.join(repoRoot, "src-tauri", "binaries");
const SIDECAR_BIN_NAME = "quotapacer-bridge";
const BRIDGE_PACKAGE_NAME = "quotapacer-bridge-cli";

const isRelease =
  process.argv.includes("--release") || process.env.RELEASE === "1";

function assertNoSidecarPackageCollision() {
  const raw = execFileSync(
    "cargo",
    [
      "metadata",
      "--no-deps",
      "--format-version",
      "1",
      "--manifest-path",
      manifestPath,
    ],
    { cwd: repoRoot, encoding: "utf8" },
  );
  const metadata = JSON.parse(raw);
  const colliding = (metadata.packages ?? []).find(
    (pkg) => pkg.name === SIDECAR_BIN_NAME,
  );
  if (colliding) {
    throw new Error(
      `Cargo workspace package "${colliding.name}" collides with sidecar binary name "${SIDECAR_BIN_NAME}". ` +
        `Under Cargo 1.100+ build-dir layout, tauri-build copies the sidecar into target/<profile>/build/${SIDECAR_BIN_NAME}, ` +
        `which conflicts with the package build directory on macOS/Linux. Rename the package (e.g. "${BRIDGE_PACKAGE_NAME}") ` +
        `while keeping [[bin]] name = "${SIDECAR_BIN_NAME}".`,
    );
  }
}

function detectTargetTriple() {
  const fromEnv =
    process.env.TAURI_ENV_TARGET_TRIPLE || process.env.CARGO_BUILD_TARGET;
  if (fromEnv && fromEnv.trim()) {
    return fromEnv.trim();
  }
  const output = execFileSync("rustc", ["-vV"], { encoding: "utf8" });
  const hostLine = output
    .split(/\r?\n/)
    .find((line) => line.startsWith("host:"));
  if (!hostLine) {
    throw new Error(
      "Could not determine Rust host target triple from rustc -vV",
    );
  }
  return hostLine.slice("host:".length).trim();
}

assertNoSidecarPackageCollision();

const targetTriple = detectTargetTriple();
const isWindowsTarget = targetTriple.includes("windows");
const isLinuxTarget = targetTriple.includes("linux");
const exeSuffix = isWindowsTarget ? ".exe" : "";

const cargoArgs = [
  "build",
  "--manifest-path",
  manifestPath,
  "--package",
  BRIDGE_PACKAGE_NAME,
  "--bin",
  SIDECAR_BIN_NAME,
];
if (isRelease) {
  cargoArgs.push("--release");
}
if (process.env.TAURI_ENV_TARGET_TRIPLE) {
  cargoArgs.push("--target", targetTriple);
}

execFileSync("cargo", cargoArgs, {
  cwd: repoRoot,
  stdio: "inherit",
});

const profileDir = isRelease ? "release" : "debug";
const builtBinary = process.env.TAURI_ENV_TARGET_TRIPLE
  ? path.join(
      repoRoot,
      "src-tauri",
      "target",
      targetTriple,
      profileDir,
      `${SIDECAR_BIN_NAME}${exeSuffix}`,
    )
  : path.join(
      repoRoot,
      "src-tauri",
      "target",
      profileDir,
      `${SIDECAR_BIN_NAME}${exeSuffix}`,
    );

if (!fs.existsSync(builtBinary)) {
  throw new Error(`Expected bridge binary was not found: ${builtBinary}`);
}

fs.mkdirSync(binariesDir, { recursive: true });
const destination = path.join(
  binariesDir,
  `${SIDECAR_BIN_NAME}-${targetTriple}${exeSuffix}`,
);
fs.copyFileSync(builtBinary, destination);
if (!isWindowsTarget) {
  fs.chmodSync(destination, 0o755);
}
process.stdout.write(
  `Prepared sidecar: ${path.relative(repoRoot, destination)}\n`,
);

if (isWindowsTarget || isLinuxTarget) {
  const fontSourceDir = path.join(
    repoRoot,
    "node_modules",
    "pretendard",
    "dist",
    "public",
    "static",
    "alternative",
  );
  const fontDestDir = path.join(repoRoot, "src-tauri", "resources", "fonts");
  fs.mkdirSync(fontDestDir, { recursive: true });
  for (const fontFile of ["Pretendard-SemiBold.ttf", "Pretendard-Bold.ttf"]) {
    const src = path.join(fontSourceDir, fontFile);
    if (!fs.existsSync(src)) {
      throw new Error(`Expected Pretendard font file was not found: ${src}`);
    }
    const dst = path.join(fontDestDir, fontFile);
    fs.copyFileSync(src, dst);
    process.stdout.write(
      `Prepared font resource: ${path.relative(repoRoot, dst)}\n`,
    );
  }
}
