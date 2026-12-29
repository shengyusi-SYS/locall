import { basename, resolve } from 'node:path';

export const root = resolve(import.meta.dir, '..');
export const artifacts = resolve(root, 'artifacts');
export const cargoTargetDir = resolve(root, process.env.CARGO_TARGET_DIR ?? 'target');
export const bun = process.execPath;

type Options = { cwd?: string; env?: NodeJS.ProcessEnv };

export function spawn(command: string[], options: Options = {}) {
  return Bun.spawn(command, { cwd: root, stdin: 'inherit', stdout: 'inherit', stderr: 'inherit', ...options });
}

function checkExit(executable: string, code: number) {
  if (code !== 0) throw new Error(`${basename(executable)} exited with code ${code}`);
}

export async function run(command: string[], options?: Options) {
  const code = await spawn(command, options).exited;
  checkExit(command[0], code);
}

export async function capture(command: string[], options: Options = {}) {
  const child = Bun.spawn(command, { cwd: root, stdout: 'pipe', stderr: 'inherit', ...options });
  const [output, code] = await Promise.all([new Response(child.stdout).text(), child.exited]);
  checkExit(command[0], code);
  return output;
}

export async function prepareWeb(reuse = false) {
  await run([bun, 'install', '--frozen-lockfile']);
  if (!reuse) {
    await run([bun, 'run', '--filter', 'locall-web', 'typecheck']);
    await run([bun, 'run', 'build:web']);
  }
}
