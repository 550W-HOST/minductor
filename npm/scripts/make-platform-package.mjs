#!/usr/bin/env node
import fs from 'node:fs';
import path from 'node:path';
import process from 'node:process';
import { fileURLToPath } from 'node:url';

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const MAIN_PACKAGE = path.join(SCRIPT_DIR, '..', 'minductor-mcp', 'package.json');

const PLATFORMS = {
  'linux-x64': { os: 'linux', cpu: 'x64', exe: false },
  'linux-arm64': { os: 'linux', cpu: 'arm64', exe: false },
  'darwin-x64': { os: 'darwin', cpu: 'x64', exe: false },
  'darwin-arm64': { os: 'darwin', cpu: 'arm64', exe: false },
  'win32-x64': { os: 'win32', cpu: 'x64', exe: true }
};

function usage(message) {
  if (message) console.error(`error: ${message}`);
  console.error(
    'usage: make-platform-package.mjs --platform <key> --bin-dir <dir> --mod-jar <file> --out-dir <dir> [--version <ver>]'
  );
  process.exit(message ? 1 : 0);
}

const args = {};
for (let i = 2; i < process.argv.length; i++) {
  const raw = process.argv[i];
  if (!raw.startsWith('--')) usage(`unexpected argument: ${raw}`);
  const key = raw.slice(2);
  if (key === 'help') usage();
  const value = process.argv[++i];
  if (value === undefined) usage(`missing value for --${key}`);
  args[key] = value;
}

if (!args.platform) usage('--platform is required');
const spec = PLATFORMS[args.platform];
if (!spec) {
  usage(`unsupported platform ${args.platform} (supported: ${Object.keys(PLATFORMS).join(', ')})`);
}
if (!args['bin-dir']) usage('--bin-dir is required');
if (!args['out-dir']) usage('--out-dir is required');

const mainPkg = JSON.parse(fs.readFileSync(MAIN_PACKAGE, 'utf8'));
const version = args.version || mainPkg.version;
const binDir = path.resolve(args['bin-dir']);
const outDir = path.resolve(args['out-dir']);
const suffix = spec.exe ? '.exe' : '';

if (args['mod-jar'] && !fs.existsSync(args['mod-jar'])) {
  usage(`mod jar not found: ${args['mod-jar']}`);
}

fs.rmSync(outDir, { recursive: true, force: true });
fs.mkdirSync(path.join(outDir, 'bin'), { recursive: true });
fs.mkdirSync(path.join(outDir, 'share'), { recursive: true });

for (const name of ['minductor', 'minductor-mcp', 'minductord']) {
  const src = path.join(binDir, `${name}${suffix}`);
  if (!fs.existsSync(src)) {
    usage(`missing binary: ${src}`);
  }
  const dest = path.join(outDir, 'bin', `${name}${suffix}`);
  fs.copyFileSync(src, dest);
  if (!spec.exe) fs.chmodSync(dest, 0o755);
}

if (args['mod-jar']) {
  fs.copyFileSync(path.resolve(args['mod-jar']), path.join(outDir, 'share', 'minductor-mod.jar'));
} else {
  console.warn('warning: --mod-jar omitted; --print-mod-jar will be unavailable');
}
const rootDir = path.join(SCRIPT_DIR, '..', '..');
for (const name of ['LICENSE', 'LICENSE-MIT', 'LICENSE-GPL-3.0', 'THIRD_PARTY_NOTICES.md']) {
  const src = path.join(rootDir, name);
  if (fs.existsSync(src)) fs.copyFileSync(src, path.join(outDir, 'share', name));
}

const pkgName = `@puqing-works/minductor-mcp-${args.platform}`;
const pkg = {
  name: pkgName,
  version,
  description: `Native binaries (minductor, minductor-mcp, minductord${args['mod-jar'] ? ', minductor-mod.jar' : ''}) for ${args.platform}`,
  license: mainPkg.license,
  repository: mainPkg.repository,
  homepage: mainPkg.homepage,
  bugs: mainPkg.bugs,
  os: [spec.os],
  cpu: [spec.cpu],
  files: ['bin/', 'share/'],
  engines: mainPkg.engines
};
fs.writeFileSync(path.join(outDir, 'package.json'), `${JSON.stringify(pkg, null, 2)}\n`);

console.log(`built ${pkgName}@${version} at ${outDir}`);
