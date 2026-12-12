/**
 * Copies optional package icons from `ports/<publisher>/<slug>/assets/icon.png`
 * into `public/apps/<file-stem>.png` so the site stays synced with verified ports.
 * Succeeds cleanly even when no GUI port icons are present yet.
 */
import { existsSync, mkdirSync, readdirSync, rmSync } from 'node:fs';
import { dirname, join, relative } from 'node:path';
import { fileURLToPath } from 'node:url';
import sharp from 'sharp';

const ICON_SIZE = 512;

const siteRoot = dirname(dirname(fileURLToPath(import.meta.url)));
const portsDir = join(siteRoot, '../../ports');
const iconsDir = join(siteRoot, 'public/apps');

rmSync(iconsDir, { recursive: true, force: true });
mkdirSync(iconsDir, { recursive: true });

async function walk(dir, depth) {
  if (depth > 6 || !existsSync(dir)) return;
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (!entry.isDirectory() || entry.name.startsWith('_') || entry.name.startsWith('.')) {
      continue;
    }
    const child = join(dir, entry.name);
    const manifestPath = join(child, 'manifest.toml');
    if (existsSync(manifestPath)) {
      const iconPath = join(child, 'assets/icon.png');
      if (existsSync(iconPath)) {
        const stem = relative(portsDir, child).split('/').join('-');
        await sharp(iconPath).resize(ICON_SIZE, ICON_SIZE).png().toFile(join(iconsDir, `${stem}.png`));
      }
      continue;
    }
    await walk(child, depth + 1);
  }
}

await walk(portsDir, 0);
