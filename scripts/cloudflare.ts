import { copyFile, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { parseArgs } from 'node:util';
import template from '../cloudflare/wrangler.json';
import { capture, root, run, spawn } from './run';

export function workerConfig(name: string, ids: string[]) {
  if (!/^[a-z][a-z0-9-]{0,61}[a-z0-9]$/.test(name)) throw new Error('Specify a Worker name with --name');
  const allow = [...new Set(ids.map((id) => id.toLowerCase()))];
  if (!allow.length || !allow.every((id) => /^[0-9a-f]{64}$/.test(id))) {
    throw new Error('Pass --allow with a full 64-digit hex device ID for each device');
  }
  return { config: { ...template, name }, secrets: { RELAY_ALLOWLIST: allow.join(',') } };
}

async function main() {
  const { values } = parseArgs({ args: Bun.argv.slice(2), options: {
    name: { type: 'string' }, allow: { type: 'string', multiple: true },
    local: { type: 'boolean' }, port: { type: 'string' }, 'dry-run': { type: 'boolean' },
    help: { type: 'boolean' },
  } });
  if (values.help) {
    console.log('bun run cloudflare --name NAME --allow DEVICE_ID [--allow DEVICE_ID ...] [--dry-run | --local [--port PORT]]');
    return;
  }
  if (values.local && values['dry-run'] || values.port && !values.local) throw new Error('Choose --dry-run or --local [--port PORT]');
  if (values.port !== undefined && (!/^\d+$/.test(values.port) || Number(values.port) < 1 || Number(values.port) > 65535)) {
    throw new Error('Choose a local port between 1 and 65535');
  }
  const { config, secrets } = workerConfig(values.name ?? '', values.allow ?? []);
  const cwd = await mkdtemp(join(tmpdir(), 'locall-worker-'));
  try {
    // Stage only the template runtime. Do not inherit local credentials or Wrangler state.
    for (const file of ['worker.mjs', 'pkarr.mjs', 'NOTICE.txt', 'package.json', 'package-lock.json']) {
      await copyFile(join(root, 'cloudflare', file), join(cwd, file));
    }
    await writeFile(join(cwd, 'wrangler.json'), JSON.stringify(config));
    await run(['npm', 'ci', '--omit=dev', '--ignore-scripts', '--no-audit', '--no-fund'], { cwd });
    if (values.local) {
      await writeFile(join(cwd, '.dev.vars'), `RELAY_ALLOWLIST=${secrets.RELAY_ALLOWLIST}\n`, { mode: 0o600 });
    } else {
      await writeFile(join(cwd, 'secrets.json'), JSON.stringify(secrets), { mode: 0o600 });
    }
    const args = values.local
      ? ['dev', '--local', '--ip', '127.0.0.1', '--port', values.port ?? '8787']
      : ['deploy', '--secrets-file', 'secrets.json', ...(values['dry-run'] ? ['--dry-run'] : [])];
    const command = ['wrangler', ...args, '--config', 'wrangler.json'];
    if (values.local) {
      // Let finally clean up the temporary files when the user stops Wrangler.
      const child = spawn(command, { cwd });
      let stopping = false;
      const stop = () => {
        if (!stopping) child.kill();
        stopping = true;
      };
      process.on('SIGINT', stop);
      process.on('SIGTERM', stop);
      try {
        const code = await child.exited;
        if (!stopping) process.exitCode = code;
      } finally {
        process.off('SIGINT', stop);
        process.off('SIGTERM', stop);
      }
      return;
    }
    if (values['dry-run']) return await run(command, { cwd });
    const output = await capture(command, { cwd });
    console.log(output);
    const url = output.match(/https:\/\/[a-z0-9.-]+\.workers\.dev\b/i)?.[0];
    if (url) console.log(JSON.stringify({
      infrastructure_mode: 'hybrid', relay_urls: [url], discovery_urls: [url + '/pkarr'],
    }, null, 2));
  } finally {
    await rm(cwd, { recursive: true, force: true });
  }
}

if (import.meta.main) await main();
