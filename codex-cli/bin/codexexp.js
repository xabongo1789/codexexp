#!/usr/bin/env node
// Installer for the bundled VS Code extension.

import fs from "node:fs/promises";
import { existsSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __filename = fileURLToPath(import.meta.url);
const __dirname = path.dirname(__filename);

function printHelp() {
  // eslint-disable-next-line no-console
  console.log(`Usage:
  codexexp [install] [--insiders]
  codexexp uninstall [--insiders]
  codexexp --help

Installs the bundled Codex VS Code extension into your local VS Code profile.

Options:
  --insiders  Install into VS Code Insiders (~/.vscode-insiders)
`);
}

function parseArgs(argv) {
  const args = argv.slice(2);
  let command = "install";
  let channel = "stable";

  for (const arg of args) {
    if (arg === "--help" || arg === "-h") {
      command = "help";
      continue;
    }
    if (arg === "--insiders") {
      channel = "insiders";
      continue;
    }
    if (arg === "install" || arg === "uninstall") {
      command = arg;
      continue;
    }
    throw new Error(`Unknown argument: ${arg}`);
  }

  return { command, channel };
}

async function copyDir(srcDir, destDir) {
  await fs.mkdir(destDir, { recursive: true });
  const entries = await fs.readdir(srcDir, { withFileTypes: true });
  for (const entry of entries) {
    const srcPath = path.join(srcDir, entry.name);
    const destPath = path.join(destDir, entry.name);
    if (entry.isDirectory()) {
      await copyDir(srcPath, destPath);
      continue;
    }
    if (entry.isSymbolicLink()) {
      const linkTarget = await fs.readlink(srcPath);
      await fs.symlink(linkTarget, destPath);
      continue;
    }
    await fs.copyFile(srcPath, destPath);
  }
}

async function readJson(filePath) {
  const raw = await fs.readFile(filePath, "utf8");
  return JSON.parse(raw);
}

function resolveVsCodeExtensionsDir(channel) {
  const vscodeAgentFolder = process.env.VSCODE_AGENT_FOLDER;
  if (vscodeAgentFolder) {
    return path.join(vscodeAgentFolder, "extensions");
  }

  const portableRoot = process.env.VSCODE_PORTABLE;
  if (portableRoot && channel === "stable") {
    const portableExtensions = path.join(portableRoot, "extensions");
    if (existsSync(portableExtensions)) {
      return portableExtensions;
    }

    const portableDataExtensions = path.join(portableRoot, "data", "extensions");
    if (existsSync(portableDataExtensions)) {
      return portableDataExtensions;
    }
  }

  const homeDir = os.homedir();
  const vscodeDir = channel === "insiders" ? ".vscode-insiders" : ".vscode";
  return path.join(homeDir, vscodeDir, "extensions");
}

async function resolveBundledExtension() {
  const extensionDir = path.join(__dirname, "..", "vscode-extension");
  const packageJsonPath = path.join(extensionDir, "package.json");
  const packageJson = await readJson(packageJsonPath);

  const name = packageJson?.name;
  const publisher = packageJson?.publisher;
  const version = packageJson?.version;
  if (!name || !publisher || !version) {
    throw new Error(
      `Invalid extension manifest: missing name/publisher/version in ${packageJsonPath}`,
    );
  }

  return {
    extensionDir,
    extensionId: `${publisher}.${name}`,
    version,
  };
}

async function installExtension(channel) {
  const { extensionDir, extensionId, version } = await resolveBundledExtension();
  const extensionsDir = resolveVsCodeExtensionsDir(channel);
  await fs.mkdir(extensionsDir, { recursive: true });

  const destDir = path.join(extensionsDir, `${extensionId}-${version}`);
  await fs.rm(destDir, { recursive: true, force: true });
  await copyDir(extensionDir, destDir);

  // eslint-disable-next-line no-console
  console.log(`Installed ${extensionId}@${version} -> ${destDir}`);
}

async function uninstallExtension(channel) {
  const { extensionId } = await resolveBundledExtension();
  const extensionsDir = resolveVsCodeExtensionsDir(channel);
  if (!existsSync(extensionsDir)) {
    // eslint-disable-next-line no-console
    console.log(`VS Code extensions directory not found: ${extensionsDir}`);
    return;
  }

  const entries = await fs.readdir(extensionsDir, { withFileTypes: true });
  const toRemove = entries
    .filter((entry) => entry.isDirectory())
    .map((entry) => entry.name)
    .filter((name) => name.startsWith(`${extensionId}-`))
    .map((name) => path.join(extensionsDir, name));

  if (toRemove.length === 0) {
    // eslint-disable-next-line no-console
    console.log(`No installed copies of ${extensionId} found in ${extensionsDir}`);
    return;
  }

  for (const dir of toRemove) {
    await fs.rm(dir, { recursive: true, force: true });
    // eslint-disable-next-line no-console
    console.log(`Removed ${dir}`);
  }
}

async function main() {
  const { command, channel } = parseArgs(process.argv);

  if (command === "help") {
    printHelp();
    return;
  }

  if (command === "uninstall") {
    await uninstallExtension(channel);
    return;
  }

  await installExtension(channel);
}

try {
  await main();
} catch (err) {
  // eslint-disable-next-line no-console
  console.error(err?.stack || String(err));
  process.exit(1);
}
