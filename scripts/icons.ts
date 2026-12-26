import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import sharp from 'sharp';
import { root } from './run';

const svg = await readFile(resolve(root, 'branding/locall.svg'), 'utf8');
const mark = svg.match(/<g [^]*?<\/g>/)?.[0] ?? '';
if (!mark || !svg.includes('rx="23"')) throw Error('Expected the 100-unit Locall tile and its stroke group');
const tile = svg.replace('rx="23"', 'rx="0"');
const circle = svg.replace('rx="23"', 'rx="50"');
const background = tile.replace(mark, '').replace(/\s*<\/svg>/, '\n</svg>');
const layer = (body: string) => `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">${body}</svg>\n`;
const foreground = layer(`<g transform="translate(18 18) scale(.64)">${mark}</g>`);
// Keep the whole mark inside the central 80% circle on masked web shortcuts.
const maskable = tile.replace(mark, `<g transform="translate(8 8) scale(.84)">${mark}</g>`);
const template = layer(
  `<g transform="translate(-12.5 -12.5) scale(1.25)">${mark.replaceAll(/stroke="[^"]+"/g, 'stroke="black"')}</g>`,
);

function png(source: string, size: number, opaque = false) {
  const image = sharp(Buffer.from(source.replace('<svg ', `<svg width="${size}" height="${size}" `)));
  return (opaque ? image.removeAlpha() : image.ensureAlpha()).png({ compressionLevel: 9 }).toBuffer();
}

async function save(path: string, data: string | Buffer | Promise<Buffer>) {
  const file = resolve(root, path);
  await mkdir(dirname(file), { recursive: true });
  await writeFile(file, await data);
}

// ICO directory entries point to self-contained PNGs. A size byte of zero means 256.
async function ico() {
  const sizes = [16, 20, 24, 32, 40, 48, 64, 128, 256];
  const images = await Promise.all(sizes.map((size) => png(svg, size)));
  const directory = Buffer.alloc(6 + sizes.length * 16);
  directory.writeUInt16LE(1, 2);
  directory.writeUInt16LE(sizes.length, 4);
  let offset = directory.length;
  images.forEach((image, i) => {
    const at = 6 + i * 16;
    directory[at] = directory[at + 1] = sizes[i] % 256;
    directory.writeUInt16LE(1, at + 4);
    directory.writeUInt16LE(32, at + 6);
    directory.writeUInt32LE(image.length, at + 8);
    directory.writeUInt32LE(offset, at + 12);
    offset += image.length;
  });
  return Buffer.concat([directory, ...images]);
}

// ICNS uses big-endian lengths including the type and length fields.
function chunk(type: string, data: Buffer) {
  const header = Buffer.alloc(8);
  header.write(type);
  header.writeUInt32BE(data.length + 8, 4);
  return Buffer.concat([header, data]);
}

async function macIcon() {
  const sizes = {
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
  };
  const inset = layer(
    `<g transform="translate(10 10) scale(.8)">${svg.slice(svg.indexOf('<defs>'), svg.indexOf('</svg>'))}</g>`,
  );
  const images = await Promise.all(
    Object.entries(sizes).map(async ([type, size]) => chunk(type, await png(inset, size))),
  );
  return chunk('icns', Buffer.concat(images));
}

export async function icons() {
  const desktopIcon = await ico();
  await save('web/public/locall.svg', svg);
  await save('web/public/favicon.ico', desktopIcon);
  for (const size of [192, 512]) {
    await save(`web/public/locall-${size}.png`, png(svg, size));
  }
  await save('web/public/locall-maskable.png', png(maskable, 512, true));
  await save('web/public/apple-touch-icon.png', png(tile, 180, true));
  await save('packaging/desktop/tray.png', png(svg, 32));
  await save('packaging/desktop/tray-template.png', png(template, 36));
  await save('packaging/linux/fun.eztools.Locall.svg', svg);
  await save('packaging/windows/locall.ico', desktopIcon);
  await save('packaging/macos/Locall.icns', macIcon());

  await save('mobile/assets/icon-only.svg', tile);
  await save('mobile/assets/icon-background.svg', background);
  await save('mobile/assets/icon-foreground.svg', foreground);
  const ios = 'mobile/ios/App/App/Assets.xcassets';
  await save(ios + '/AppIcon.appiconset/AppIcon-512@2x.png', png(tile, 1024, true));
  for (const scale of [1, 2, 3]) {
    const logo = await png(svg, scale * 96);
    for (const suffix of ['', '-dark']) {
      await save(`${ios}/Splash.imageset/Default@${scale}x~universal~anyany${suffix}.png`, logo);
    }
  }

  const res = 'mobile/android/app/src/main/res';
  const densities = { ldpi: 0.75, mdpi: 1, hdpi: 1.5, xhdpi: 2, xxhdpi: 3, xxxhdpi: 4 };
  for (const [density, scale] of Object.entries(densities)) {
    const dir = `${res}/mipmap-${density}/ic_launcher`;
    await save(dir + '.png', png(svg, scale * 48));
    await save(dir + '_round.png', png(circle, scale * 48));
    await save(dir + '_foreground.png', png(foreground, scale * 108));
    await save(dir + '_background.png', png(background, scale * 108, true));
    await save(`${res}/drawable-${density}/locall_launch.png`, png(svg, scale * 96));
  }

  // Android notifications use only alpha. Themed icons use the same paths with adaptive padding.
  const paths = Array.from(
    mark.matchAll(/stroke-width="(\d+)" d="([^"]+)"/g),
    ([, width, d]) =>
      `    <path android:strokeColor="#FFFFFFFF" android:strokeWidth="${width}" android:strokeLineCap="round" android:strokeLineJoin="round" android:pathData="${d}" />`,
  );
  if (paths.length !== 3) throw Error('Expected three logo strokes');
  await save(
    res + '/drawable/ic_stat_locall.xml',
    `<vector xmlns:android="http://schemas.android.com/apk/res/android"
    android:width="24dp" android:height="24dp" android:viewportWidth="80" android:viewportHeight="80">
    <group android:translateX="-10" android:translateY="-10">
${paths.map((line) => '    ' + line).join('\n')}
    </group>
</vector>\n`,
  );
}
