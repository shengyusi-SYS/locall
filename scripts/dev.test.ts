import { expect, test } from 'bun:test';
import { cp, mkdir, mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { bun, root } from './run';

test('a fresh workspace uses Vite’s next available port when 5173 is occupied', async () => {
  const fixture = await mkdtemp(join(tmpdir(), 'locall-dev-test-'));
  for (const dir of ['scripts', 'web', 'mobile']) await mkdir(join(fixture, dir));
  for (const path of ['package.json', 'bun.lock', 'scripts/dev.ts', 'scripts/run.ts', 'web/package.json', 'web/vite.config.ts', 'mobile/package.json']) {
    await cp(join(root, path), join(fixture, path));
  }
  await writeFile(join(fixture, 'web/index.html'), '<div id="root"></div><script type="module" src="/main.tsx"></script>');
  await writeFile(join(fixture, 'web/main.tsx'), 'import React from "react"; import {createRoot} from "react-dom/client"; createRoot(document.getElementById("root")!).render(<p>ready</p>);');
  let occupied;
  try {
    occupied = Bun.serve({ hostname: '127.0.0.1', port: 5173, fetch: () => new Response() });
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== 'EADDRINUSE') throw error;
  }
  const child = Bun.spawn([bun, '--no-orphans', 'run', 'dev', 'web'], {
    cwd: fixture, stdout: 'pipe', stderr: 'pipe', env: { ...process.env, LOCALL_LOCAL_TOKEN_FILE: '' },
  });
  let output = '';
  const collect = async (stream: ReadableStream<Uint8Array>) => {
    const decoder = new TextDecoder();
    for await (const chunk of stream) output += decoder.decode(chunk, { stream: true });
  };
  const reading = Promise.all([collect(child.stdout), collect(child.stderr)]);
  let started = false;
  try {
    const deadline = Date.now() + 25000;
    while (Date.now() < deadline && child.exitCode === null) {
      const address = output.match(/Local:\s+(http:\/\/127\.0\.0\.1:\d+\/)/)?.[1];
      if (address) {
        const transformed = await fetch(new URL('main.tsx', address));
        expect(transformed.status).toBe(200);
        expect(await transformed.text()).toContain('/node_modules/');
        expect(output).toContain('Port 5173 is in use');
        expect(Number(new URL(address).port)).toBeGreaterThan(5173);
        started = true;
        break;
      }
      await Bun.sleep(100);
    }
    expect(started, output).toBe(true);
    expect(output).not.toContain('UNRESOLVED_IMPORT');
    expect(output).not.toContain('Failed to resolve dependency');
  } finally {
    child.kill();
    await occupied?.stop();
    await child.exited;
    await reading;
    await rm(fixture, { recursive: true, force: true });
  }
}, 30000);

test('development CLI uses the daemon data directory and honors explicit overrides', async () => {
  const fixture = await mkdtemp(join(tmpdir(), 'locall shared-'));
  try {
    const env: NodeJS.ProcessEnv = { ...process.env, XDG_DATA_HOME: fixture };
    delete env.LOCALL_DATA_DIR;
    const path = async (args: string[], options: NodeJS.ProcessEnv) => {
      const child = Bun.spawn(args, { cwd: root, env: options, stdout: 'pipe', stderr: 'inherit' });
      const output = await new Response(child.stdout).text();
      expect(await child.exited).toBe(0);
      return output.trimEnd();
    };
    const cli = [bun, 'run', 'locall', 'print-data-dir'];
    const expected = await path(['cargo', 'run', '--locked', '-p', 'locall-daemon', '--', 'print-data-dir'], env);
    expect(await path(cli, env)).toBe(expected);
    expect(await path(cli, { ...env, LOCALL_DATA_DIR: fixture })).toBe(fixture);
    expect(await path([...cli, '--data-dir', fixture], env)).toBe(fixture);
  } finally {
    await rm(fixture, { recursive: true, force: true });
  }
}, 300000);
