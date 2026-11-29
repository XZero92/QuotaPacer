import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

const scriptDir = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(scriptDir, "..");
const manifestPath = path.join(repoRoot, "src-tauri", "Cargo.toml");
const binariesDir = path.join(repoRoot, "src-tauri", "binaries");

const isRelease =
  process.argv.includes("--release") || process.env.RELEASE === "1";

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

const targetTriple = detectTargetTriple();
const isWindowsTarget = targetTriple.includes("windows");
const exeSuffix = isWindowsTarget ? ".exe" : "";

const cargoArgs = [
  "build",
  "--manifest-path",
  manifestPath,
  "--package",
  "quotapacer-bridge",
  "--bin",
  "quotapacer-bridge",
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
      `quotapacer-bridge${exeSuffix}`,
    )
  : path.join(
      repoRoot,
      "src-tauri",
      "target",
      profileDir,
      `quotapacer-bridge${exeSuffix}`,
    );

if (!fs.existsSync(builtBinary)) {
  throw new Error(`Expected bridge binary was not found: ${builtBinary}`);
}

fs.mkdirSync(binariesDir, { recursive: true });
const destination = path.join(
  binariesDir,
  `quotapacer-bridge-${targetTriple}${exeSuffix}`,
);
fs.copyFileSync(builtBinary, destination);
if (!isWindowsTarget) {
  fs.chmodSync(destination, 0o755);
}
process.stdout.write(
  `Prepared sidecar: ${path.relative(repoRoot, destination)}\n`,
);
