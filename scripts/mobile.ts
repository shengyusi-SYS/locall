import { copyFile, mkdir, readdir, rm } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { artifacts, bun, capture, prepareWeb, root, run } from './run';

const target = resolve(root, process.env.CARGO_TARGET_DIR ?? 'target');
const android = resolve(root, 'mobile/android');

async function requireFile(path: string) {
  if (!(await Bun.file(path).exists()) || Bun.file(path).size === 0) {
    throw new Error(`Missing or empty file: ${path}`);
  }
}

export async function bindings(library?: string) {
  const windows = process.platform === 'win32';
  if (!library) {
    await run(['cargo', 'build', '--locked', '-p', 'locall-mobile', '--lib', '--bin', 'locall-bindgen', '--features', 'bindgen']);
    const filename = windows ? 'locall_mobile.dll' : process.platform === 'darwin' ? 'liblocall_mobile.dylib' : 'liblocall_mobile.so';
    library = join(target, 'debug', filename);
  }
  await requireFile(resolve(root, library));
  const bindgen = process.env.LOCALL_BINDGEN ?? join(target, 'debug', windows ? 'locall-bindgen.exe' : 'locall-bindgen');
  const outputs = {
    kotlin: 'mobile/android/app/src/main/uniffi',
    swift: 'mobile/ios/App/App/Generated',
  };
  for (const [language, output] of Object.entries(outputs)) {
    await run([bindgen, 'generate', '--no-format', '--metadata-no-deps', library,
      '--config', 'crates/mobile/uniffi.toml', '--language', language, '--out-dir', output]);
  }
}

async function verifyApk(jar: string, apk: string) {
  const files = new Map<string, number>();
  for (const line of (await capture([jar, '--list', '--verbose', '--file', apk])).split('\n')) {
    const match = line.match(/^\s*(\d+)\s+.+\s+(lib\/\S+\.so)\s*$/);
    if (match) files.set(match[2], Number(match[1]));
  }
  const core = 'lib/arm64-v8a/liblocall_mobile.so';
  for (const name of [core, 'lib/arm64-v8a/libjnidispatch.so']) {
    const size = files.get(name);
    if (!size) throw new Error(`Missing or empty APK entry: ${name}`);
    console.log(`${name}: ${size} bytes`);
  }
  if ([...files.keys()].some((name) => name.endsWith('/liblocall_mobile.so') && name !== core)) {
    throw new Error('The APK contains an unexpected Rust ABI');
  }
}

export async function buildAndroid(reuseWeb: boolean, release: boolean) {
  if (process.platform !== 'linux' && process.platform !== 'darwin') {
    throw new Error('Build Android from Linux, WSL, or macOS');
  }
  const sdk = process.env.ANDROID_HOME ?? process.env.ANDROID_SDK_ROOT;
  const version = process.env.LOCALL_NDK_VERSION ?? '29.0.14206865';
  const ndk = process.env.ANDROID_NDK_HOME ?? process.env.ANDROID_NDK_ROOT ?? (sdk && join(sdk, 'ndk', version));
  if (!ndk || !(await Bun.file(resolve(root, ndk, 'source.properties')).exists())) {
    throw new Error(`Set ANDROID_HOME with NDK ${version} installed, or set ANDROID_NDK_HOME`);
  }
  const jar = process.env.JAVA_HOME ? join(process.env.JAVA_HOME, 'bin/jar') : Bun.which('jar');
  if (!jar || !Bun.which('node')) throw new Error('Install JDK and Node.js before building Android');
  const env: NodeJS.ProcessEnv = { ...process.env, ANDROID_NDK_HOME: resolve(root, ndk) };
  const ndkArgs = ['-t', 'arm64-v8a', '--platform', '24'];
  // cargo-ndk supplies bindgen's sysroot but omits the API level required by newer NDKs.
  const flags = JSON.parse(await capture(['cargo', 'ndk-env', ...ndkArgs, '--json'], { env }));
  const triple = flags.CARGO_NDK_SYSROOT_TARGET;
  const sysroot = flags.CARGO_NDK_SYSROOT_PATH;
  env[`BINDGEN_EXTRA_CLANG_ARGS_${triple}`] ??= `${flags[`CFLAGS_${triple}`]} --sysroot="${sysroot}"`;
  env.LIBCLANG_PATH ??= resolve(sysroot, '../lib');
  await prepareWeb(reuseWeb);
  await bindings();

  const stage = join(target, 'locall-android-jni');
  const output = join(android, 'app/src/main/jniLibs/arm64-v8a');
  const library = join(stage, 'arm64-v8a/liblocall_mobile.so');
  await run(['cargo', 'ndk', ...ndkArgs, '-o', stage,
    'build', '--locked', '-p', 'locall-mobile', '--lib', '--release'], { env });
  await requireFile(library);
  await mkdir(output, { recursive: true });
  // cargo-ndk also collects dependency libraries. Copy only the core into the generated directory.
  for (const name of await readdir(output)) {
    if (name.startsWith('lib') && name.endsWith('.so')) await rm(join(output, name));
  }
  await copyFile(library, join(output, 'liblocall_mobile.so'));
  await run([bun, 'run', '--cwd', 'mobile', 'sync', 'android']);
  const variant = release ? 'release/app-release-unsigned.apk' : 'debug/app-debug.apk';
  const apk = join(android, 'app/build/outputs/apk', variant);
  // Recreate the APK to keep unused entries from earlier builds out of the ZIP.
  await rm(apk, { force: true });
  await rm(`${apk}.idsig`, { force: true });
  await run(['./gradlew', '--no-daemon', '--stacktrace', release ? 'assembleRelease' : 'assembleDebug'], { cwd: android });
  await verifyApk(jar, apk);

  const destination = join(artifacts, 'android');
  await mkdir(destination, { recursive: true });
  const packagedApk = join(destination, `Locall-android-arm64-${release ? 'unsigned' : 'debug'}.apk`);
  await copyFile(apk, packagedApk);
  console.log(`APK: ${packagedApk}`);
}

export async function buildIos(reuseWeb: boolean) {
  if (process.platform !== 'darwin') throw new Error('The iOS archive requires macOS and Xcode');
  if (!Bun.which('node')) throw new Error('Install Node.js before building iOS');
  await prepareWeb(reuseWeb);
  await bindings();
  await run([bun, 'run', '--cwd', 'mobile', 'sync', 'ios']);
  await run([bun, 'mobile/scripts/configure-ios-share.ts', '--check']);
  const destination = join(artifacts, 'ios');
  await mkdir(destination, { recursive: true });
  const archive = join(destination, 'Locall-unsigned.xcarchive');
  await run(['xcodebuild', '-workspace', 'mobile/ios/App/App.xcworkspace', '-scheme', 'App',
    '-configuration', 'Release', '-destination', 'generic/platform=iOS', '-archivePath', archive,
    'CODE_SIGNING_ALLOWED=NO', 'archive'], { env: { ...process.env, CARGO_TARGET_DIR: target } });
  const app = join(archive, 'Products/Applications/App.app');
  await requireFile(join(app, 'App'));
  await requireFile(join(app, 'PlugIns/ShareExtension.appex/ShareExtension'));
  console.log(`Archive: ${archive}`);
}
