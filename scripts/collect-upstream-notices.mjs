// Explicit maintainer action only. Not used by the installed application or CI.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const output = path.join(root, 'src-tauri', 'licenses', 'upstream');
const targets = [
  ['alloc-stdlib','0.3.0','dropbox/rust-alloc-no-stdlib', [['LICENSE', ['LICENSE'], /Redistribution and use in source and binary forms/i]]],
  ['selectors','0.38.0','servo/stylo', [['LICENSE-MPL-2.0', ['LICENSE','LICENSE.txt','LICENSE-MPL','LICENSE-MPL-2.0','COPYING'], /Mozilla Public License[\s\S]*2\.0/i]]],
  ['tauri-plugin','2.7.4','tauri-apps/tauri', [['LICENSE-MIT',['LICENSE-MIT'],/Permission is hereby granted/i]]],
  ...[['webview2-com','0.39.1'],['webview2-com-macros','0.8.1'],['webview2-com-sys','0.39.1']].map(([n,v])=>[n,v,'wravery/webview2-rs',[['LICENSE',['LICENSE'],/Permission is hereby granted/i]]])
];
const meta = JSON.parse(execFileSync('cargo', ['metadata','--locked','--offline','--format-version','1','--manifest-path',path.join(root,'src-tauri','Cargo.toml'),'--filter-platform','x86_64-pc-windows-msvc'], {cwd:root,encoding:'utf8',maxBuffer:64*1024*1024}));
const hash = b => createHash('sha256').update(b).digest('hex');
async function get(url, pattern) {
  const res = await fetch(url,{signal:AbortSignal.timeout(45000),redirect:'error'});
  if (res.status === 404) return null;
  if (!res.ok) throw new Error(`${url}: HTTP ${res.status}`);
  const bytes = Buffer.from(await res.arrayBuffer());
  const text = bytes.toString('utf8');
  if (bytes.length < 500 || bytes.length > 100000 || !pattern.test(text) || /<html[\s>]/i.test(text)) return null;
  return bytes;
}
for (const [name,version,repo,requirements] of targets) {
  const p = meta.packages.find(p=>p.name===name && p.version===version && p.source?.startsWith('registry+'));
  if (!p) throw new Error(`Missing locked package ${name} ${version}`);
  if (p.repository?.replace(/\.git$/,'').replace(/\/$/,'') !== `https://github.com/${repo}`) throw new Error(`Unexpected repository for ${name}: ${p.repository}`);
  const base = path.dirname(p.manifest_path);
  const vcs = JSON.parse(fs.readFileSync(path.join(base,'.cargo_vcs_info.json'),'utf8'));
  const sha = vcs.git?.sha1;
  if (!/^[0-9a-f]{40}$/i.test(sha ?? '') || vcs.git?.dirty) throw new Error(`No clean upstream commit for ${name} ${version}`);
  const prefix = `https://raw.githubusercontent.com/${repo}/${sha}/`;
  const dir = path.join(output,`${name}-${version}`);
  const files = [];
  for (const [filename,candidates,pattern] of requirements) {
    let bytes, source;
    for (const candidate of candidates) {
      const url = prefix + candidate;
      bytes = await get(url,pattern);
      if (bytes) { source = url; break; }
    }
    // MPL 2.0 is a standard license. Use its pinned SPDX text if the repository
    // does not contain a full license at the root. Source location remains exact.
    if (!bytes && name==='selectors') {
      source = 'https://raw.githubusercontent.com/spdx/license-list-data/v3.26.0/text/MPL-2.0.txt';
      bytes = await get(source,pattern);
    }
    if (!bytes) throw new Error(`No verified ${filename} at ${repo} commit ${sha}`);
    files.push({filename,source,sha256:hash(bytes),bytes});
  }
  fs.mkdirSync(dir,{recursive:true});
  for (const f of files) fs.writeFileSync(path.join(dir,f.filename),f.bytes);
  const provenance = {name,version,repository:p.repository,commit:sha,files:files.map(({bytes,...f})=>f)};
  fs.writeFileSync(path.join(dir,'PROVENANCE.json'),JSON.stringify(provenance,null,2)+'\n');
  console.log(`Collected ${name} ${version} from ${sha}`);
}
console.log('Collected all six sets. Review the original notices and commit src-tauri/licenses/upstream/.');
