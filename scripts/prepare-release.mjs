// Build-time only. Never invoked by the installed application.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const read = p => fs.readFileSync(path.join(root, p), 'utf8');
const json = p => JSON.parse(read(p));
const fail = message => { throw new Error(message); };
const version = json('src-tauri/tauri.conf.json').version;
const npmLock = json('package-lock.json');
const cargoVersion = read('src-tauri/Cargo.toml').match(/^version\s*=\s*"([^"]+)"/m)?.[1];
if (json('package.json').version !== version || npmLock.version !== version || npmLock.packages?.['']?.version !== version || cargoVersion !== version) fail('Source versions do not match');
const tag = process.env.GITHUB_REF_TYPE === 'tag' ? process.env.GITHUB_REF_NAME : null;
if (tag && tag !== `v${version}`) fail(`Expected tag v${version}, got ${tag}`);
const resolve = process.argv.includes('--resolve');
const manifest = path.join(root, 'src-tauri', 'Cargo.toml');
const args = ['metadata', '--format-version', '1', '--manifest-path', manifest, '--filter-platform', 'x86_64-pc-windows-msvc'];
if (!resolve) args.push('--locked');
console.log(resolve ? 'Resolving Cargo.lock for Windows; review and commit the resulting lockfile.' : 'Checking locked Windows dependencies.');
const metadata = JSON.parse(execFileSync('cargo', args, { cwd: root, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024, stdio: ['ignore', 'pipe', 'inherit'] }));
const own = metadata.packages.find(p => p.name === 'konkan-archiver' && p.version === version && !p.source);
if (!own) fail('Cargo package version mismatch');
const nodes = new Map(metadata.resolve.nodes.map(n => [n.id, n]));
const reachable = new Set();
function visit(id) { if (reachable.has(id)) return; reachable.add(id); for (const dep of nodes.get(id)?.dependencies ?? []) visit(dep); }
visit(own.id);
const deps = metadata.packages.filter(p => reachable.has(p.id) && p.id !== own.id).sort((a,b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version));
const rar = deps.find(p => p.name === 'rar-reader' && p.version === '0.1.0');
if (!rar) fail('Pinned RAR decoder is missing from the resolved dependency graph');
const out = path.join(root, 'src-tauri', 'licenses', 'generated');
fs.rmSync(out, { recursive: true, force: true });
fs.mkdirSync(out, { recursive: true });
for (const file of ['LICENSE', 'LICENSE-MIT-LEGACY.txt', 'THIRD_PARTY.md']) fs.copyFileSync(path.join(root, file), path.join(out, file));
const inventory = ['Konkan Archiver ' + version + ' - resolved Windows Rust dependency notices', 'Includes build dependencies. SPDX expressions are upstream declarations, not a legal review.', 'Packages without copied notices require manual review; bundled native components may have additional obligations.', ''];
const missing = [];
const mplSources = ['MPL-2.0 source availability', 'The covered source remains available under MPL-2.0. The following exact registry packages are available without charge from crates.io. Konkan uses the locked upstream packages; any modifications to MPL-covered code must also be made available.', ''];
function upstreamNotices(p, base) {
  const dir = path.join(root, 'src-tauri', 'licenses', 'upstream', `${p.name}-${p.version}`);
  const provenance = path.join(dir, 'PROVENANCE.json');
  if (!fs.existsSync(provenance)) return [];
  const record = JSON.parse(fs.readFileSync(provenance,'utf8'));
  const vcs = JSON.parse(fs.readFileSync(path.join(base,'.cargo_vcs_info.json'),'utf8'));
  if (record.name !== p.name || record.version !== p.version || record.repository !== p.repository || record.commit !== vcs.git?.sha1 || vcs.git?.dirty || !record.files?.length) fail(`Invalid upstream provenance for ${p.name} ${p.version}`);
  for (const f of record.files) {
    if (!/^LICENSE(?:-[A-Z0-9.-]+)?$/.test(f.filename)) fail(`Invalid notice filename: ${f.filename}`);
    const data = fs.readFileSync(path.join(dir,f.filename));
    if (createHash('sha256').update(data).digest('hex') !== f.sha256) fail(`Upstream notice hash mismatch: ${p.name} ${f.filename}`);
  }
  return record.files.map(f=>path.join(dir,f.filename));
}
function noticeFiles(base, dir = base, depth = 0) {
  const found = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isFile() && /^(licen[cs]e|copying|copyright|notice|unlicense)(?:$|[._-])/i.test(entry.name)) found.push(full);
    else if (entry.isDirectory() && depth < 4 && (depth > 0 || /^(licen[cs]es?|legal|notices?|vendor|third[-_]?party|lib|src|[a-z0-9]+[-_]sys)$/i.test(entry.name))) found.push(...noticeFiles(base, full, depth+1));
  }
  return found;
}
for (const p of deps) {
  const base = path.dirname(p.manifest_path);
  const files = new Set(noticeFiles(base));
  if (p.license_file) {
    const f = path.resolve(base, p.license_file);
    if (fs.existsSync(f) && fs.statSync(f).isFile()) files.add(f);
  }
  const upstream = upstreamNotices(p, base);
  if (p.license?.includes('MPL-2.0')) {
    if (p.source?.startsWith('registry+')) mplSources.push(`${p.name} ${p.version} | https://crates.io/crates/${p.name}/${p.version} | https://static.crates.io/crates/${p.name}/${p.name}-${p.version}.crate`);
    else mplSources.push(`${p.name} ${p.version} | ${p.repository ?? 'source location requires review'}`);
  }
  const folder = path.join(out, `${p.name}-${p.version}`);
  let i = 0;
  for (const file of [...files].sort()) {
    fs.mkdirSync(folder, { recursive: true });
    const rel = path.relative(base, file);
    const safe = rel.replace(/[^a-zA-Z0-9._-]/g, '_');
    fs.copyFileSync(file, path.join(folder, `${++i}-${safe}`));
  }
  for (const file of upstream) {
    fs.mkdirSync(folder,{recursive:true});
    fs.copyFileSync(file,path.join(folder,`upstream-${path.basename(file)}`));
  }
  if ((!files.size && !upstream.length) || (!p.license && !p.license_file)) missing.push(`${p.name} ${p.version}: ${p.license ?? 'no declared license'}; ${files.size} notice files`);
  inventory.push(`${p.name} ${p.version} | ${p.license ?? p.license_file ?? 'not declared'} | ${p.repository ?? p.homepage ?? ''} | ${files.size + upstream.length} notice files`);
  if (p.id === rar.id && !files.size) fail('rar-reader license/notice text is missing from its published package. Obtain the exact upstream notice before building installers.');
}
fs.writeFileSync(path.join(out, 'MPL-SOURCE.txt'), mplSources.join('\n') + '\n');
fs.writeFileSync(path.join(out, 'DEPENDENCIES.txt'), inventory.join('\n') + '\n');
fs.writeFileSync(path.join(out, 'REVIEW-REQUIRED.txt'), ['Review these entries and any bundled native dependencies before public distribution.', ...missing].join('\n') + '\n');
console.log(`Collected notices for ${deps.length} resolved packages; ${missing.length} entries need manual review. See src-tauri/licenses/generated/REVIEW-REQUIRED.txt.`);
console.log(`Source versions verified: ${version}.`);
