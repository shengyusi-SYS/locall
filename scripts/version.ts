import manifest from '../Cargo.toml' with { type: 'toml' };

export const version: string = manifest.workspace.package.version;
export const numericVersion = version.split(/[-+]/, 1)[0];

if (import.meta.main) console.log(version);
