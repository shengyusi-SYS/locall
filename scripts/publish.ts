import { readdir } from 'node:fs/promises';
import { resolve } from 'node:path';
import { $ } from 'bun';

const tag = process.env.GITHUB_REF_NAME;
if (!tag || !process.env.GH_REPO) throw new Error('Missing release tag or repository');
const gh = $.cwd('release');
const manifest = 'SHA256SUMS';
const files = (await readdir('release')).filter((name) => name !== manifest).sort();
const current = await gh`gh release view ${tag} --json apiUrl --jq .apiUrl`.quiet().nothrow();

if (current.exitCode !== 0) {
  const notes = resolve('docs/releases', `${tag.replace(/^v/, '')}.md`);
  const description = await Bun.file(notes).exists()
    ? ['--notes-file', notes]
    : ['--generate-notes', '--notes', '[Installation](https://locall.eztools.fun/en/#start) · [安装说明](https://locall.eztools.fun/#start)'];
  const flags = tag.includes('-') ? ['--prerelease'] : [];
  await gh`sha256sum -- ${files} > SHA256SUMS`;
  await gh`gh release create ${tag} --verify-tag --title "Locall ${tag}" ${flags} ${description} ${files} ${manifest}`;
} else {
  // Rebuilt installers may differ from those already downloaded by users.
  type Asset = { name: string; state: string; digest: string | null };
  const release: { assets: Asset[]; draft: boolean } = await gh`gh api ${current.text().trim()}`.json();
  const published = new Map(release.assets.filter(a => a.state === 'uploaded').map(a => [a.name, a.digest]));
  const missing = files.filter(name => !published.has(name));
  const sums = [];
  for (const file of files) {
    if (published.has(file)) {
      const digest = published.get(file);
      if (!digest?.startsWith('sha256:')) throw new Error(`Missing SHA-256 for published ${file}`);
      sums.push(`${digest.slice(7)}  ${file}\n`);
    } else {
      sums.push(await gh`sha256sum -- ${file}`.text());
    }
  }
  if (missing.length) await gh`gh release upload ${tag} ${missing}`;
  const checksums = sums.join('');
  if (published.get(manifest) !== `sha256:${Bun.SHA256.hash(checksums, 'hex')}`) {
    await Bun.write(`release/${manifest}`, checksums);
    await gh`gh release upload ${tag} --clobber ${manifest}`;
  }
  if (release.draft) await gh`gh release edit ${tag} --draft=false`;
}
