import { existsSync } from 'node:fs';
import { copyFile, mkdir, rm } from 'node:fs/promises';
import { resolve } from 'node:path';
import { prepareNotices } from './prepare-notices';
import { artifacts, capture, cargoTargetDir, prepareWeb, root, run } from './run';
import { version, numericVersion } from './version';

export async function packageDesktop(target: string | undefined, reuseWeb: boolean, noBuild: boolean) {
  target ??= (await capture(['rustc', '-vV'])).match(/^host: (.+)$/m)?.[1];
  if (!target) throw new Error('Could not determine the Rust host target');

  const platform = target === 'x86_64-pc-windows-msvc' ? 'win32'
    : target.endsWith('-apple-darwin') ? 'darwin'
    : target.endsWith('-unknown-linux-gnu') ? 'linux' : undefined;
  if (platform !== process.platform) {
    throw new Error(`Build ${target} packages on the target OS`);
  }

  const output = resolve(artifacts, 'desktop', target);
  // cargo-dist uses the workspace distribution directory even with CARGO_TARGET_DIR.
  const distrib = resolve(root, 'target/distrib');
  const bundle = `locall-daemon-${target}`;
  const compiler = platform === 'win32' ? innoSetup() : undefined;
  if (!noBuild) {
    if (!reuseWeb) {
      await prepareWeb();
      await prepareNotices();
    }
    if (platform === 'darwin') {
      await run(['bash', 'packaging/macos/desktop.sh', 'bundle', version, 'packaging/macos/Locall.app']);
    }
    const launcher = platform === 'win32' ? resolve(root, 'packaging/windows/locall-launch.exe') : undefined;
    try {
      if (launcher) {
        await run(['cargo', 'build', '--locked', '--profile', 'dist', '--target', target, '-p', 'locall-launch']);
        await copyFile(resolve(cargoTargetDir, target, 'dist', 'locall-launch.exe'), launcher);
      }
      await run(['dist', 'build', '--artifacts=local', '--target', target]);
    } finally {
      if (launcher) await rm(launcher, { force: true });
    }
  }
  await mkdir(output, { recursive: true });
  if (platform === 'linux') {
    await run(['cargo', 'deb', '--no-build', '--profile', 'dist', '--target', target, '-p', 'locall-daemon', '--output', `${output}/`]);
  } else {
    const payload = resolve(distrib, bundle);
    if (compiler) {
      await run([compiler, `/DPayloadDir=${payload}`, `/DPackageVersion=${version}`, `/DNumericVersion=${numericVersion}`,
        `/O${output}`, 'packaging/windows/setup.iss']);
    } else {
      await run(['bash', 'packaging/macos/package.sh', payload, resolve(output, `Locall-${version}-${target}.pkg`), version]);
    }
  }

  if (!noBuild) {
    const archive = `${bundle}${platform === 'win32' ? '.zip' : '.tar.gz'}`;
    for (const name of [archive, `${archive}.sha256`]) {
      await copyFile(resolve(distrib, name), resolve(output, name));
    }
  }
  console.log(`Packages: ${output}`);
}

function innoSetup() {
  const compiler = Bun.which('ISCC.exe') ?? resolve(process.env['ProgramFiles(x86)'] ?? 'C:\\Program Files (x86)', 'Inno Setup 6', 'ISCC.exe');
  if (!existsSync(compiler)) throw new Error('Install Inno Setup 6 to build the Windows installer');
  return compiler;
}
