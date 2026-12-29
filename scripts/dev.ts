import { mkdtemp, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { resolve } from 'node:path';
import { bun, capture, root, run, spawn } from './run';

const args = Bun.argv.slice(2);
const backend = ['cargo', 'run', '--quiet', '--locked', '-p', 'locall-daemon', '--'];

if (args[0] === '--locall') {
  process.exitCode = await spawn([...backend, ...(args.length > 1 ? args.slice(1) : ['--help'])]).exited;
} else if (args.includes('--help')) {
  console.log('bun run dev [Vite options]       Start the backend and WebUI\nbun run dev web [Vite options]   Start the WebUI only\nbun run locall [arguments]       Run the CLI with the shared node data');
} else {
  await run([bun, 'install', '--frozen-lockfile']);
  const web = resolve(root, 'web');
  const webOnly = args[0] === 'web';
  const frontend = [bun, 'run', '--bun', '--no-orphans', 'vite', '--host', '127.0.0.1', ...(webOnly ? args.slice(1) : args)];
  if (webOnly) {
    await run(frontend, { cwd: web });
  } else {
    await runDev(frontend, web);
  }
}

async function runDev(frontend: string[], web: string) {
  // Ask the daemon so Vite follows the same platform defaults and overrides as the CLI.
  const data = (await capture([...backend, 'print-data-dir'])).replace(/\r?\n$/, '');
  const config = resolve(data, 'host-config.json');
  const saved = await Bun.file(config).exists() ? ['--config', config] : [];
  const listen = process.env.LOCALL_DEV_LISTEN;
  const devWeb = await mkdtemp(resolve(tmpdir(), 'locall-dev-'));
  const env = { ...process.env, LOCALL_DEV_WEB_DIR: devWeb };
  const children: ReturnType<typeof spawn>[] = [];
  let stopping = false;
  const stop = () => {
    stopping = true;
    for (const child of children) child.kill();
  };
  process.once('SIGINT', stop);
  process.once('SIGTERM', stop);
  try {
    // Keep the management page usable while Vite is still choosing a port.
    await Bun.write(resolve(devWeb, 'index.html'), '<!doctype html><meta http-equiv="refresh" content="1"><title>Locall</title>Starting Vite…');
    const node = spawn([...backend, ...saved, 'run', ...(listen ? ['--listen', listen] : [])], { env });
    children.push(node);
    const ready = (async () => {
      while (!stopping) {
        try {
          const origin = new URL(await Bun.file(resolve(data, 'management.url')).text()).origin;
          if ((await fetch(`${origin}/api/v1/session`, { signal: AbortSignal.timeout(500) })).ok) return origin;
        } catch { /* The backend may still be compiling. */ }
        await Bun.sleep(100);
      }
      return false;
    })();
    const available = await Promise.race([ready, node.exited]);
    if (typeof available !== 'string') {
      if (typeof available === 'number') process.exitCode = available;
      return;
    }
    children.push(spawn(frontend, {
      cwd: web,
      env: { ...env, LOCALL_API_URL: available, LOCALL_LOCAL_TOKEN_FILE: resolve(data, 'local-management.token') },
    }));
    process.exitCode = await Promise.race(children.map((child) => child.exited));
  } finally {
    stop();
    await Promise.all(children.map((child) => child.exited));
    await rm(devWeb, { recursive: true, force: true });
  }
}
