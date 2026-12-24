#!/usr/bin/env node
'use strict';

const { spawn } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const { createRequire } = require('node:module');

const PLATFORM_KEYS = { linux: 'linux', darwin: 'darwin', win32: 'win32' };
const ARCH_KEYS = { x64: 'x64', arm64: 'arm64' };
const SUPPORTED = ['linux-x64', 'linux-arm64', 'darwin-x64', 'darwin-arm64', 'win32-x64'];

function fail(message) {
  console.error(`[minductor] ${message}`);
  process.exit(1);
}

function platformKey() {
  const os = PLATFORM_KEYS[process.platform];
  const arch = ARCH_KEYS[process.arch];
  return os && arch ? `${os}-${arch}` : null;
}

function resolveBinary() {
  if (process.env.MINDUCTOR_CLI_BIN) {
    const custom = path.resolve(process.env.MINDUCTOR_CLI_BIN);
    if (!fs.existsSync(custom)) fail(`MINDUCTOR_CLI_BIN does not exist: ${custom}`);
    return { bin: custom, dir: path.dirname(custom), key: platformKey() || 'custom' };
  }
  const key = platformKey();
  if (!key || !SUPPORTED.includes(key)) {
    fail(`Unsupported platform ${process.platform}/${process.arch}. Supported: ${SUPPORTED.join(', ')}.`);
  }
  const pkgName = `@puqing-works/minductor-mcp-${key}`;
  const requireFromHere = createRequire(__filename);
  let pkgJson;
  try {
    pkgJson = requireFromHere.resolve(`${pkgName}/package.json`);
  } catch {
    fail(
      `Missing optional platform package ${pkgName} for ${key}.\n` +
        'Reinstall with optional dependencies enabled, or set MINDUCTOR_CLI_BIN.'
    );
  }
  const dir = path.dirname(pkgJson);
  const exe = process.platform === 'win32' ? 'minductor.exe' : 'minductor';
  const bin = path.join(dir, 'bin', exe);
  if (!fs.existsSync(bin)) fail(`Platform package ${pkgName} is missing binary ${bin}`);
  return { bin, dir, key };
}

const platform = resolveBinary();
const env = { ...process.env };
const bundledJar = path.join(platform.dir, 'share', 'minductor-mod.jar');
if (!env.MINDUCTOR_MOD_JAR && fs.existsSync(bundledJar)) env.MINDUCTOR_MOD_JAR = bundledJar;

const child = spawn(platform.bin, process.argv.slice(2), { stdio: 'inherit', env, windowsHide: false });
for (const signal of ['SIGINT', 'SIGTERM']) {
  process.on(signal, () => {
    if (!child.killed) child.kill(signal);
  });
}
child.on('error', (err) => fail(`Failed to launch ${platform.bin}: ${err.message}`));
child.on('exit', (code, signal) => {
  if (signal) {
    process.kill(process.pid, signal);
    return;
  }
  process.exit(code === null ? 1 : code);
});
