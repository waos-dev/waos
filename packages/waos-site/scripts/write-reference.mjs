/**
 * Writes the WIT API reference pages into `content/docs/reference` directly from WaOS4's
 * `bridges/<crate>/wit/<pkg>` directories so the reference never drifts from the real WIT.
 *
 * `npm run dev` and `npm run build` run this script first. Generated package directories are
 * gitignored and recreated cleanly on every build.
 */
import { existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { readPackage } from './read-wit.mjs';

const REFERENCE_ROUTE = '/docs/reference';

/** Ordered list of WaOS4 WIT packages shown in the reference. */
const WIT_PACKAGES = [
  // Portable platform interfaces (`wasdk::*`)
  { dir: 'bridges/waos-views/wit/wasdk-views', rustPrefix: 'wasdk' },
  { dir: 'bridges/waos-gpu/wit/wasdk-gpu', rustPrefix: 'wasdk' },
  { dir: 'bridges/waos-audio/wit/wasdk-audio', rustPrefix: 'wasdk' },
  { dir: 'bridges/waos-fonts/wit/wasdk-fonts', rustPrefix: 'wasdk' },
  { dir: 'bridges/waos-clipboard/wit/wasdk-clipboard', rustPrefix: 'wasdk' },
  { dir: 'bridges/waos-data-transfer/wit/wasdk-data-transfer', rustPrefix: 'wasdk' },
  { dir: 'bridges/waos-file-picker/wit/wasdk-file-picker', rustPrefix: 'wasdk' },
  { dir: 'bridges/waos-file-watcher/wit/wasdk-file-watcher', rustPrefix: 'wasdk' },
  { dir: 'bridges/waos-opener/wit/wasdk-opener', rustPrefix: 'wasdk' },
  { dir: 'bridges/waos-system/wit/wasdk-system', rustPrefix: 'wasdk' },
  // Low-level WaOS OS interfaces (`wasdk::os::*`)
  { dir: 'bridges/waos-kernel/wit/waos-kernel', rustPrefix: 'wasdk::os' },
  { dir: 'bridges/waos-permissions/wit/waos-permissions', rustPrefix: 'wasdk::os' },
  { dir: 'bridges/waos-terminal/wit/waos-terminal', rustPrefix: 'wasdk::os' },
  { dir: 'bridges/waos-packages/wit/waos-packages', rustPrefix: 'wasdk::os' },
];

/** Explicit Rust module aliases where `sdk/wasdk/src/lib.rs` renames a WIT interface. */
const RUST_MODULE_ALIASES = {
  'wasdk:gpu/types': 'wasdk::gpu_types',
  'wasdk:data-transfer/transfer': 'wasdk::data_transfer',
  'wasdk:file-picker/picker': 'wasdk::file_picker',
  'wasdk:file-watcher/watcher': 'wasdk::file_watcher',
  'waos:permissions/broker': 'wasdk::os::permissions',
  'waos:terminal/control': 'wasdk::os::terminal_control',
  'waos:terminal/pty': 'wasdk::os::terminal_pty',
};

const siteRoot = dirname(dirname(fileURLToPath(import.meta.url)));
const repoRoot = join(siteRoot, '../..');
const referenceDir = join(siteRoot, 'content/docs/reference');

// Clean previously generated package directories before regenerating.
for (const entry of readdirSync(referenceDir, { withFileTypes: true })) {
  if (entry.isDirectory() && (entry.name.startsWith('wasdk-') || entry.name.startsWith('waos-'))) {
    rmSync(join(referenceDir, entry.name), { recursive: true, force: true });
  }
}

const wasdkSlugs = [];
const waosSlugs = [];

for (const spec of WIT_PACKAGES) {
  const fullDir = join(repoRoot, spec.dir);
  if (!existsSync(fullDir)) {
    throw new Error(`WIT package directory not found: ${fullDir}`);
  }
  const pkg = readPackage(fullDir);
  const slug = packageSlug(pkg.name);
  writePackage(pkg, slug, spec.rustPrefix);
  if (pkg.name.startsWith('wasdk:')) wasdkSlugs.push(slug);
  else waosSlugs.push(slug);
}

const referenceMeta = {
  title: 'Reference',
  defaultOpen: false,
  pages: ['---Platform (`wasdk:*`)---', ...wasdkSlugs, '---OS (`waos:*`)---', ...waosSlugs],
};
writeFileSync(join(referenceDir, 'meta.json'), `${JSON.stringify(referenceMeta, null, 2)}\n`);

function writePackage(pkg, slug, rustPrefix) {
  const dir = join(referenceDir, slug);
  mkdirSync(dir, { recursive: true });
  const meta = { title: pkg.name, pages: pkg.interfaces.map((iface) => iface.name) };
  writeFileSync(join(dir, 'meta.json'), `${JSON.stringify(meta, null, 2)}\n`);
  writeFileSync(join(dir, 'index.md'), packagePage(pkg, slug));
  for (const iface of pkg.interfaces) {
    writeFileSync(join(dir, `${iface.name}.md`), interfacePage(pkg, iface, rustPrefix));
  }
}

function packagePage(pkg, slug) {
  const list = pkg.interfaces.map((iface) => {
    const summary = firstSentence(iface.docs);
    return `- [\`${iface.name}\`](${REFERENCE_ROUTE}/${slug}/${iface.name})${summary ? `: ${summary}` : ''}`;
  });
  return page({ title: pkg.name, description: pkg.id }, [pkg.docs, list.join('\n')]);
}

function interfacePage(pkg, iface, rustPrefix) {
  const uses = iface.uses.length > 0 ? blocks(['## use', witBlock(iface.uses.join('\n'))]) : '';
  return page({ title: iface.name, description: interfaceId(pkg, iface) }, [
    iface.docs,
    rustApiNote(pkg, iface, rustPrefix),
    uses,
    ...iface.items.map(itemSection),
  ]);
}

function rustApiNote(pkg, iface, rustPrefix) {
  const key = `${pkg.name}/${iface.name}`;
  const modPath = RUST_MODULE_ALIASES[key] ?? `${rustPrefix}::${iface.name.replaceAll('-', '_')}`;
  return `Rust SDK module: \`${modPath}\` (WIT interface \`${interfaceId(pkg, iface)}\`).`;
}

function itemSection(item) {
  const members = (item.members ?? []).map((member) =>
    blocks([`### \`${member.name}\``, member.docs, witBlock(member.wit)]),
  );
  return blocks([`## \`${item.name}\``, item.docs, witBlock(item.wit), ...members]);
}

function page(frontmatter, parts) {
  const header = Object.entries(frontmatter)
    .filter(([, value]) => value)
    .map(([key, value]) => `${key}: ${JSON.stringify(value)}`)
    .join('\n');
  return `---\n${header}\n---\n\n${blocks(parts)}\n`;
}

function blocks(parts) {
  return parts.filter(Boolean).join('\n\n');
}

function witBlock(code) {
  return `\`\`\`wit\n${code}\n\`\`\``;
}

function interfaceId(pkg, iface) {
  return `${pkg.name}/${iface.name}${pkg.version ? `@${pkg.version}` : ''}`;
}

function packageSlug(name) {
  return name.replace(':', '-');
}

function firstSentence(docs) {
  if (!docs) return '';
  const paragraph = docs.split(/\n\n/)[0].replace(/\s+/g, ' ').trim();
  const sentence = /^.+?\.(?=\s|$)/.exec(paragraph);
  return sentence ? sentence[0] : paragraph;
}
