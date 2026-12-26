import { expect, test } from 'bun:test';
import { readFileSync } from 'node:fs';
import { DEFAULT_THEME, getPrimaryShade, luminance, mergeMantineTheme } from '@mantine/core';
import { theme } from '../src/theme';

const app = mergeMantineTheme(DEFAULT_THEME, theme);
const read = (path: string) => readFileSync(new URL(path, import.meta.url), 'utf8');

test('primary actions use Locall blue with readable white labels', () => {
  for (const scheme of ['light', 'dark'] as const) {
    const color = app.colors[app.primaryColor][getPrimaryShade(app, scheme)];
    expect(color).toBe('#1467e5');
    expect((luminance(app.white) + 0.05) / (luminance(color) + 0.05)).toBeGreaterThanOrEqual(4.5);
  }
});

function iosColors(name: string) {
  const asset = JSON.parse(read(`../../mobile/ios/App/App/Assets.xcassets/${name}.colorset/Contents.json`));
  return asset.colors.map(({ color: { components } }: { color: { components: Record<string, string> } }) =>
    '#' + ['red', 'green', 'blue'].map((key) => Number(components[key]).toString(16).padStart(2, '0')).join(''));
}

test('browser chrome and native launch surfaces match the app in both schemes', () => {
  const canvas = [app.colors.blue[0], app.colors.dark[9]];
  const tint = [app.colors.blue[7], app.colors.blue[3]];
  expect(iosColors('LocallCanvas')).toEqual(canvas);
  expect(iosColors('LocallTint')).toEqual(tint);
  for (const [i, scheme] of ['light', 'dark'].entries()) {
    const folder = scheme === 'dark' ? 'values-night' : 'values';
    const colors = read(`../../mobile/android/app/src/main/res/${folder}/colors.xml`).toLowerCase();
    expect(colors).toContain(`name="locall_canvas">${canvas[i]}<`);
    expect(colors).toContain(`name="coloraccent">${tint[i]}<`);
    expect(read('../index.html')).toContain(`(prefers-color-scheme: ${scheme})" content="${canvas[i]}"`);
  }
});
