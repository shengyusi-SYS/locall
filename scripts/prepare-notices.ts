import { copyFile, mkdir, writeFile } from "node:fs/promises";
import { resolve } from "node:path";
import { bun, capture, root, run } from './run';

export async function prepareNotices() {
  const output = resolve(root, "packaging/third-party");
  await mkdir(output, { recursive: true });
  await copyFile(resolve(root, "mobile/assets/LICENSE.tabler.txt"), resolve(output, "Tabler.txt"));

  await run([
    "cargo", "about", "generate", "--locked", "--manifest-path", "crates/daemon/Cargo.toml",
    "--config", "packaging/about.toml", "--output-file", resolve(output, "rust.txt"), "packaging/about.hbs",
  ]);

  const javascript = await capture([
    bun, "x", "--bun", "license-checker-rseidelsohn@5.0.1", "--production", "--json", "--excludePrivatePackages",
    "--start", resolve(root, "web"), "--customPath", resolve(root, "packaging/license-format.json"),
  ]);
  const packages = JSON.parse(javascript) as Record<string, { licenses?: string; repository?: string; licenseText?: string }>;
  if (!Object.keys(packages).length) throw new Error("WebUI dependency inventory is empty");
  const notices = Object.entries(packages).sort(([a], [b]) => a.localeCompare(b)).map(([name, info]) => {
    if (!info.licenses || info.licenses === "UNKNOWN" || !info.licenseText) {
      throw new Error(`Missing WebUI license information for ${name}`);
    }
    return `${name}\nLicense: ${info.licenses}\nSource: ${info.repository ?? "declared in package metadata"}\n\n${info.licenseText}\n`;
  });
  await writeFile(resolve(output, "web.txt"), notices.join("\n===============================================================================\n"));
  console.log(`Prepared third-party notices in ${output}`);
}
