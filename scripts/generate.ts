import { bindings } from './mobile';
import { prepareNotices } from './prepare-notices';
import { bun, run } from './run';

const [kind, argument] = Bun.argv.slice(2);
if (!kind || kind === '--help' || argument === '--help') {
  console.log('bun run generate api\nbun run generate bindings [existing-library-path]\nbun run generate notices\nbun run generate icons\nbun run generate version');
} else if (kind === 'api' || kind === 'version') {
  if (kind === 'version') {
    await run(['cargo', 'update', '--workspace']);
    await run([bun, 'mobile/scripts/configure-ios-share.ts', '--sync-version']);
  }
  await run(['cargo', 'run', '--locked', '-p', 'locall-daemon', '--', 'export-openapi', '--output', 'web/src/api/openapi.json']);
  await run([bun, 'run', '--filter', 'locall-web', 'generate:types']);
} else if (kind === 'bindings') {
  await bindings(argument);
} else if (kind === 'icons') {
  const { icons } = await import('./icons');
  await icons();
} else if (kind === 'notices') {
  await prepareNotices();
} else {
  throw new Error('Choose api, bindings, icons, notices, or version');
}
