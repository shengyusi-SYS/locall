import { expect, test } from 'bun:test';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import sharp from 'sharp';
import { root } from './run';
import { numericVersion, version } from './version';

const read = (path: string) => readFileSync(resolve(root, path));

test('the WebUI and Linux launcher use the current SVG', () => {
  const source = read('branding/locall.svg');
  expect(read('web/public/locall.svg')).toEqual(source);
  expect(read('packaging/linux/fun.eztools.Locall.svg')).toEqual(source);
});

test('browser shortcuts resolve to packaged icons', async () => {
  expect(read('web/public/favicon.ico')).toEqual(read('packaging/windows/locall.ico'));
  const manifest = JSON.parse(read('web/public/manifest.webmanifest').toString());
  for (const { src, sizes } of manifest.icons) {
    const { width, height } = await sharp(read(`web/public${src}`)).metadata();
    expect(sizes).toBe(`${width}x${height}`);
  }
});

test.skipIf(process.platform !== 'darwin')('the signed macOS launcher uses the Locall icon', () => {
  const dir = mkdtempSync(resolve(tmpdir(), 'locall-icon-'));
  try {
    const app = resolve(dir, 'Locall.app');
    execFileSync('bash', [resolve(root, 'packaging/macos/desktop.sh'), 'bundle', version, app]);
    const plist = resolve(app, 'Contents/Info.plist');
    const info = JSON.parse(execFileSync('plutil', ['-convert', 'json', '-o', '-', plist], { encoding: 'utf8' }));
    expect(info.CFBundleShortVersionString).toBe(numericVersion);
    expect(info.CFBundleIconName).toBeUndefined();
    const icon = resolve(app, 'Contents/Resources', info.CFBundleIconFile);
    expect(readFileSync(icon)).toEqual(read('packaging/macos/Locall.icns'));
    execFileSync('codesign', ['--verify', '--strict', app]);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test('the macOS menu bar template has a transparent background and only black strokes', async () => {
  const icon = sharp(read('packaging/desktop/tray-template.png'));
  const { channels } = await icon.stats();
  expect(channels.map((c) => c.max)).toEqual([0, 0, 0, 255]);
  expect(channels[3].min).toBe(0);
});

test('Windows icon directory points to all nine PNG sizes', async () => {
  const data = read('packaging/windows/locall.ico');
  expect(data.readUInt16LE(2)).toBe(1);
  const sizes = [];
  for (let i = 0; i < data.readUInt16LE(4); i++) {
    const entry = 6 + 16 * i;
    const start = data.readUInt32LE(entry + 12);
    const png = data.subarray(start, start + data.readUInt32LE(entry + 8));
    const { width, height } = await sharp(png).metadata();
    expect(width).toBe(data[entry] || 256);
    expect(height).toBe(width);
    sizes.push(width);
  }
  expect(sizes).toEqual([16, 20, 24, 32, 40, 48, 64, 128, 256]);
});

test('Mac application icon includes normal and Retina representations', async () => {
  const data = read('packaging/macos/Locall.icns');
  expect(data.toString('ascii', 0, 4)).toBe('icns');
  expect(data.readUInt32BE(4)).toBe(data.length);
  const icons: Record<string, number> = {};
  for (let at = 8; at < data.length; ) {
    const type = data.toString('ascii', at, at + 4);
    const end = at + data.readUInt32BE(at + 4);
    expect(end).toBeGreaterThan(at + 8);
    expect(end).toBeLessThanOrEqual(data.length);
    const { width, height } = await sharp(data.subarray(at + 8, end)).metadata();
    expect(width).toBe(height);
    icons[type] = width;
    at = end;
  }
  expect(icons).toEqual({
    icp4: 16,
    icp5: 32,
    icp6: 64,
    ic07: 128,
    ic08: 256,
    ic09: 512,
    ic10: 1024,
    ic11: 32,
    ic12: 64,
    ic13: 256,
    ic14: 512,
  });
});

test('mobile assets have an opaque iOS tile and separate Android layers', async () => {
  const ios = read('mobile/ios/App/App/Assets.xcassets/AppIcon.appiconset/AppIcon-512@2x.png');
  expect(await sharp(ios).metadata()).toMatchObject({ width: 1024, height: 1024, hasAlpha: false });
  const mip = 'mobile/android/app/src/main/res/mipmap-mdpi/ic_launcher';
  for (const part of ['background', 'foreground']) {
    const meta = await sharp(read(mip + '_' + part + '.png')).metadata();
    expect(meta).toMatchObject({ width: 108, height: 108, hasAlpha: part === 'foreground' });
  }
});
