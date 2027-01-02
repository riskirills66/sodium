#!/usr/bin/env bun
import { spawnSync } from "node:child_process";
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const scriptDir = dirname(fileURLToPath(import.meta.url));
const repoRoot = dirname(scriptDir);
const outputDir = join(repoRoot, "dist");

function findIscc(): string {
  const candidates = [
    process.env.INNO_SETUP_ISCC,
    process.env.LOCALAPPDATA
      ? join(process.env.LOCALAPPDATA, "Programs", "Inno Setup 6", "ISCC.exe")
      : undefined,
    process.env["ProgramFiles(x86)"]
      ? join(process.env["ProgramFiles(x86)"], "Inno Setup 6", "ISCC.exe")
      : undefined,
    process.env.ProgramFiles
      ? join(process.env.ProgramFiles, "Inno Setup 6", "ISCC.exe")
      : undefined,
    Bun.which("ISCC.exe") ?? undefined,
  ].filter((candidate): candidate is string => Boolean(candidate));
  for (const candidate of candidates) {
    if (existsSync(candidate)) {
      return candidate;
    }
  }
  throw new Error(
    "Inno Setup 6 not found; install it with: winget install -e --id JRSoftware.InnoSetup",
  );
}

const iscc = findIscc();
const cargo = spawnSync("cargo", ["build", "--release"], {
  cwd: repoRoot,
  stdio: "inherit",
});
if (cargo.error) {
  throw cargo.error;
}
if (cargo.status !== 0) {
  throw new Error("cargo build --release failed");
}
const manifestPath = join(repoRoot, "crates", "sodium-cli", "Cargo.toml");
const versionMatch = /^version\s*=\s*"([^"]+)"/m.exec(readFileSync(manifestPath, "utf8"));
if (!versionMatch) {
  throw new Error(`could not read version from ${manifestPath}`);
}
const version = versionMatch[1];
const releaseDir = join(repoRoot, "target", "release");
const binaries = ["sodium.exe", "sodium-gui.exe", "sodiumd.exe"];
for (const name of binaries) {
  const binary = join(releaseDir, name);
  if (!existsSync(binary)) {
    throw new Error(`missing release binary: ${binary}`);
  }
}
const licensePath = join(repoRoot, "LICENSE");
const noticesPath = join(repoRoot, "THIRD_PARTY_NOTICES.txt");
for (const path of [licensePath, noticesPath]) {
  if (!existsSync(path)) {
    throw new Error(`missing package notice: ${path}`);
  }
}
const packageName = `sodium-${version}-windows-x86_64`;
const setupExe = join(outputDir, `${packageName}-setup.exe`);
const portableZip = join(outputDir, `${packageName}-portable.zip`);
const buildRoot = join(outputDir, ".build");
const installerStage = join(buildRoot, "installer");
const portableName = `${packageName}-portable`;
const portableStage = join(buildRoot, portableName);
rmSync(buildRoot, { recursive: true, force: true });
mkdirSync(installerStage, { recursive: true });
mkdirSync(portableStage, { recursive: true });
rmSync(setupExe, { force: true });
rmSync(portableZip, { force: true });
try {
  const pngPath = join(repoRoot, "crates", "sodium-gui", "assets", "sodium-256.png");
  const png = readFileSync(pngPath);
  if (png.length < 24) {
    throw new Error(`icon source is too small: ${pngPath}`);
  }
  const width = png.readUInt32BE(16);
  const height = png.readUInt32BE(20);
  if (width !== 256 || height !== 256) {
    throw new Error(`expected a 256x256 icon source, got ${width}x${height}`);
  }
  const icon = Buffer.alloc(22 + png.length);
  icon.writeUInt16LE(0, 0);
  icon.writeUInt16LE(1, 2);
  icon.writeUInt16LE(1, 4);
  icon.writeUInt8(0, 6);
  icon.writeUInt8(0, 7);
  icon.writeUInt8(0, 8);
  icon.writeUInt8(0, 9);
  icon.writeUInt16LE(1, 10);
  icon.writeUInt16LE(32, 12);
  icon.writeUInt32LE(png.length, 14);
  icon.writeUInt32LE(22, 18);
  png.copy(icon, 22);
  const iconPath = join(buildRoot, "sodium.ico");
  writeFileSync(iconPath, icon);
  const conptyDir = join(scriptDir, "conpty");
  for (const name of ["conpty.dll", "OpenConsole.exe"]) {
    const source = join(conptyDir, name);
    if (!existsSync(source)) {
      throw new Error(`missing bundled ConPTY file: ${source}`);
    }
  }
  for (const stage of [installerStage, portableStage]) {
    for (const name of binaries) {
      copyFileSync(join(releaseDir, name), join(stage, name));
    }
    for (const name of ["conpty.dll", "OpenConsole.exe"]) {
      copyFileSync(join(conptyDir, name), join(stage, name));
    }
    copyFileSync(iconPath, join(stage, "sodium.ico"));
    copyFileSync(join(scriptDir, "README.txt"), join(stage, "README.txt"));
    copyFileSync(licensePath, join(stage, "LICENSE"));
    copyFileSync(noticesPath, join(stage, "THIRD_PARTY_NOTICES.txt"));
    writeFileSync(join(stage, "VERSION"), `${version}\n`);
  }
  const tar = spawnSync(
    "tar.exe",
    ["-a", "-c", "-f", portableZip, portableName],
    { cwd: buildRoot, encoding: "utf8" },
  );
  if (tar.error) {
    throw tar.error;
  }
  if (tar.status !== 0) {
    throw new Error(`tar.exe failed: ${(tar.stderr || tar.stdout || "").trim()}`);
  }
  const compile = spawnSync(
    iscc,
    [
      `/DAppVersion=${version}`,
      `/DLicenseFile=${licensePath}`,
      `/DStageDir=${installerStage}`,
      `/DOutputDir=${outputDir}`,
      `/DOutputBaseFilename=${packageName}-setup`,
      join(scriptDir, "sodium.iss"),
    ],
    { cwd: repoRoot, encoding: "utf8", windowsHide: true },
  );
  if (compile.error) {
    throw compile.error;
  }
  if (compile.status !== 0) {
    throw new Error(`Inno Setup failed:\n${(compile.stdout || "") + (compile.stderr || "")}`);
  }
  if (!existsSync(setupExe)) {
    throw new Error(`Inno Setup did not create ${setupExe}`);
  }
  console.log(setupExe);
  console.log(portableZip);
} finally {
  rmSync(buildRoot, { recursive: true, force: true });
}
