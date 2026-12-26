import { parseArgs } from 'node:util';
import { buildAndroid, buildIos } from './mobile';
import { packageDesktop } from './package-desktop';

const usage = `bun run package desktop [--target TRIPLE] [--reuse-web | --no-build]
bun run package android [--reuse-web] [--release]
bun run package ios [--reuse-web]

Packages are written under artifacts/.
--reuse-web  Use the existing WebUI and, for desktop, license notices.
--release    Build an unsigned Android release APK for signing.
--no-build   Create only the desktop installer from an existing build.`;

try {
  const { positionals, values } = parseArgs({
    args: Bun.argv.slice(2),
    allowPositionals: true,
    options: {
      help: { type: 'boolean', short: 'h' },
      target: { type: 'string' },
      release: { type: 'boolean', default: false },
      'reuse-web': { type: 'boolean', default: false },
      'no-build': { type: 'boolean', default: false },
    },
  });
  const [platform] = positionals;
  if (values.help || !platform) {
    console.log(usage);
  } else {
    if (positionals.length !== 1) throw new Error('Choose one packaging target');
    if (values.release && platform !== 'android') throw new Error('--release applies to Android packaging');
    if (platform !== 'desktop' && (values.target || values['no-build'])) {
      throw new Error('--target and --no-build apply to desktop packaging');
    }
    if (platform === 'desktop') {
      await packageDesktop(values.target, values['reuse-web'], values['no-build']);
    } else if (platform === 'android') {
      await buildAndroid(values['reuse-web'], values.release);
    } else if (platform === 'ios') {
      await buildIos(values['reuse-web']);
    } else {
      throw new Error('Choose desktop, android, or ios');
    }
  }
} catch (error) {
  console.error(error instanceof Error ? error.message : error);
  process.exitCode = 1;
}
