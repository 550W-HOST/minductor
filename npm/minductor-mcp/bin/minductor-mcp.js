#!/usr/bin/env node
'use strict';

const { spawn } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');
const { createRequire } = require('node:module');

const PLATFORM_KEYS = {
  linux: 'linux',
  darwin: 'darwin',
  win32: 'win32'
};
const ARCH_KEYS = {
  x64: 'x64',
  arm64: 'arm64'
};
const SUPPORTED = [
  'linux-x64',
  'linux-arm64',
  'darwin-x64',
  'darwin-arm64',
  'win32-x64'
];

function platformKey() {
  const os = PLATFORM_KEYS[process.platform];
  const arch = ARCH_KEYS[process.arch];
  return os && arch ? `${os}-${arch}` : null;
}

function requirePlatformDir() {
  if (process.env.MINDUCTOR_MCP_BIN) {
    const custom = path.resolve(process.env.MINDUCTOR_MCP_BIN);
    if (!fs.existsSync(custom)) {
      fail(`MINDUCTOR_MCP_BIN does not exist: ${custom}`);
    }
    return { dir: path.dirname(custom), bin: custom, key: platformKey() || 'custom' };
  }

  const key = platformKey();
  if (!key || !SUPPORTED.includes(key)) {
    fail(
      `Unsupported platform ${process.platform}/${process.arch}. ` +
        `Supported: ${SUPPORTED.join(', ')}. ` +
        'Set MINDUCTOR_MCP_BIN to use a local minductor-mcp binary.'
    );
  }

  const pkgName = `@puqing-works/minductor-mcp-${key}`;
  const requireFromHere = createRequire(__filename);
  let pkgJson;
  try {
    pkgJson = requireFromHere.resolve(`${pkgName}/package.json`);
  } catch {
    fail(
      `Missing optional platform package ${pkgName} for ${key}.\n` +
        'Reinstall with optional dependencies enabled (avoid --omit=optional / --no-optional),\n' +
        `or install it explicitly: npm install ${pkgName}\n` +
        'Alternatively set MINDUCTOR_MCP_BIN to a local minductor-mcp executable.'
    );
  }

  const dir = path.dirname(pkgJson);
  const exe = process.platform === 'win32' ? 'minductor-mcp.exe' : 'minductor-mcp';
  const bin = path.join(dir, 'bin', exe);
  if (!fs.existsSync(bin)) {
    fail(`Platform package ${pkgName} is missing binary ${bin}`);
  }
  return { dir, bin, key };
}

function fail(message) {
  console.error(`[minductor-mcp] ${message}`);
  process.exit(1);
}

const platform = requirePlatformDir();
const args = process.argv.slice(2);

if (args.includes('--print-mod-jar')) {
  const jar = path.join(platform.dir, 'share', 'minductor-mod.jar');
  if (!fs.existsSync(jar)) {
    fail(`Bundled mod jar not found at ${jar}`);
  }
  process.stdout.write(`${jar}\n`);
  process.exit(0);
}

if (args.includes('--print-platform')) {
  process.stdout.write(`${platform.key}\n`);
  process.exit(0);
}

const child = spawn(platform.bin, args, {
  stdio: 'inherit',
  env: process.env,
  windowsHide: false
});

for (const signal of ['SIGINT', 'SIGTERM']) {
  process.on(signal, () => {
    if (!child.killed) child.kill(signal);
  });
}

child.on('error', (err) => {
  fail(`Failed to launch ${platform.bin}: ${err.message}`);
});

child.on('exit', (code, signal) => {
  if (signal) {
    process.kill(process.pid, signal);
    return;
  }
  process.exit(code === null ? 1 : code);
});
