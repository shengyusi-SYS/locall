import { watch } from 'node:fs';
import { cp, mkdir, readdir } from 'node:fs/promises';
import { basename, join, resolve } from 'node:path';
import { parseArgs } from 'node:util';
import i18next from 'i18next';
import en from './locales/en.json';
import zh from './locales/zh-CN.json';
import { artifacts, root, spawn } from '../run';

const { t } = i18next;
const example = join(root, 'examples/adapters/supercollider');
const idPattern = /^[a-zA-Z0-9_.-]{1,48}$/;

async function init(directory: string) {
  const id = basename(directory);
  if (!idPattern.test(id)) throw new Error(t('directory'));
  await mkdir(directory, { recursive: true });
  if ((await readdir(directory)).length) throw new Error(t('empty'));
  await cp(example, directory, { recursive: true, force: false, errorOnExist: true });
  const file = Bun.file(join(directory, 'adapter.json'));
  await Bun.write(file, JSON.stringify({ ...await file.json(), id, name: id }, null, 2) + '\n');
  console.log(t('created', { directory }));
}

async function build(directory: string) {
  const manifest = await Bun.file(join(directory, 'adapter.json')).json();
  if (typeof manifest.id !== 'string' || !idPattern.test(manifest.id)) throw new Error(t('id'));
  for (const role of ['provider', 'client']) {
    const entry = `${role}.ts`;
    if (!await Bun.file(join(directory, entry)).exists()) continue;
    const key = `${role}_script`;
    if (manifest[key] != null) throw new Error(t('conflict', { entry, key }));
    const built = await Bun.build({
      root: directory, entrypoints: [join(directory, entry)], target: 'browser', format: 'esm', throw: false,
    });
    if (!built.success) throw new Error(built.logs.join('\n'));
    if (built.outputs.length !== 1) throw new Error(t('module', { entry }));
    manifest[key] = await built.outputs[0].text();
  }
  const file = join(artifacts, 'adapters', `${manifest.id}.json`);
  await Bun.write(file, JSON.stringify(manifest, null, 2) + '\n');
  return { file, manifest };
}

type Options = { channel?: string; role?: string; packet?: string };

async function dev(directory: string, options: Options) {
  const role = options.role ?? 'provider';
  if (role !== 'provider' && role !== 'client') throw new Error(t('role'));
  const debug = resolve(root, process.env.CARGO_TARGET_DIR ?? 'target', 'debug', process.platform === 'win32' ? 'locall.exe' : 'locall');
  const locall = process.env.LOCALL_BIN || (await Bun.file(debug).exists() ? debug : Bun.which('locall'));
  if (!locall) throw new Error(t('binary'));

  const replay = async () => {
    const { file, manifest } = await build(directory);
    const channel = options.channel ?? manifest.channels.find((c: { protocol: string }) => c.protocol === 'udp')?.key;
    if (!channel) throw new Error(t('channel'));
    const packet = options.packet ?? (await Bun.file(join(directory, 'packet.hex')).text()).trim();
    console.log(`[${new Date().toLocaleTimeString(i18next.language)}] ${role} · ${channel} · ${packet.length / 2} B`);
    await spawn([locall, '--lang', i18next.language, 'adapter', 'test', file, '--channel', channel, '--packet', packet, '--role', role]).exited;
  };

  let timer: Timer;
  let queue = Promise.resolve();
  const refresh = () => {
    clearTimeout(timer);
    timer = setTimeout(() => {
      queue = queue.then(replay).catch(report);
    }, 100);
  };
  watch(directory, { recursive: true }, (_, path) => {
    if (path?.match(/\.(?:[cm]?[tj]s|json|hex)$/)) refresh();
  });
  console.log(t('watch'));
  refresh();
}

function report(error: unknown) {
  console.error(error instanceof Error ? error.message : error);
}

try {
  const { values, positionals: [command, path, extra] } = parseArgs({
    args: Bun.argv.slice(2),
    allowPositionals: true,
    options: {
      help: { type: 'boolean', short: 'h' },
      lang: { type: 'string' },
      role: { type: 'string' },
      channel: { type: 'string' },
      packet: { type: 'string' },
    },
  });
  const lang = values.lang ?? process.env.LOCALL_LANG ?? process.env.LC_ALL ?? process.env.LC_MESSAGES
    ?? Intl.DateTimeFormat().resolvedOptions().locale;
  await i18next.init({
    lng: /^zh(?:[-_.]|$)/i.test(lang) ? 'zh-CN' : 'en',
    resources: { en: { translation: en }, 'zh-CN': { translation: zh } },
    interpolation: { escapeValue: false },
  });
  const usage = t('usage');
  if (values.help || !command) console.log(usage);
  else if (!path || extra) throw new Error(usage);
  else if (command === 'init') await init(resolve(path));
  else if (command === 'dev' || command === 'build') {
    // Keep Bun's module labels stable when the project moves.
    process.chdir(path);
    if (command === 'dev') await dev(process.cwd(), values);
    else console.log((await build(process.cwd())).file);
  } else throw new Error(usage);
} catch (error) {
  report(error);
  process.exitCode = 1;
}
