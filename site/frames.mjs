// Packs real Pilune frames for the desktop you can try on the website, and one still per animation for reduced motion.
//   node site/frames.mjs <folder with the frames from `cargo test -p pilune --test scenes -- --ignored readme`>
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = resolve(fileURLToPath(import.meta.url), '../..'), dir = process.argv[2], out = join(root, 'site/demo'), stills = join(root, 'site/stills');
if (!dir) throw new Error('Missing the frames folder');
const each = (name, from, to, step = 1, digits = 2) => Object.fromEntries(Array.from({ length: Math.floor((to - from) / step) + 1 }, (_, i) => String(from + i * step).padStart(digits, '0')).map(n => [name + n, `f-${name}-${n}`]));
const SCENES = {
  rest: 'f-rest', notice: 'f-notice', volume: 'f-p-volume', headset: 'f-p-headset', download: 'f-p-download', agent: 'f-p-agent', focus: 'f-focus-pill-6',
  home: 'f-home', start: 'f-start', control: 'f-control', clips: 'f-clips', fix: 'f-clips-fix', night: 'f-night',
  project: 'f-cardproject', github: 'f-github', quota: 'f-cardquota', machine: 'f-machine',
  ...each('reply', 0, 26, 2), ...each('calc', 0, 9), ...each('vol', 50, 80, 6), clips0: 'f-clips-q0', clips1: 'f-clips-q1', clips2: 'f-clips-q2',
  tasks: 'f-rest+tm-procs@230,96', perf: 'f-rest+tm-perf-0@230,96', history: 'f-rest+tm-history@230,96',
  agapanthus: 'f-wall-agapanthus', bierstadt: 'f-wall-bierstadt', pourville: 'f-wall-pourville', tide: 'f-look-deep-tide', vampire: 'f-look-vampire', glacier: 'f-look-glacier', sage: 'f-look-sage',
};
const HITS = ['Start', 'Pill', 'Status', 'Git', 'GitHub', 'AI usage', 'CPU'];
rmSync(out, { recursive: true, force: true }); mkdirSync(out, { recursive: true }); mkdirSync(stills, { recursive: true });
const files = new Map(), scenes = {}, hits = {};
for (const [name, spec] of Object.entries(SCENES)) scenes[name] = spec.split('+').flatMap(part => {
  const [file, at] = part.split('@'), [dx, dy] = (at || '0,0').split(',').map(Number);
  return JSON.parse(readFileSync(join(dir, `${file}.json`), 'utf8')).map(f => {
    for (const [label, ...box] of f.hits) if (HITS.includes(label) && f.rect[3] < 60) (hits[name] ??= {})[label] = box.map(Math.round);
    const png = readFileSync(join(dir, f.file)), hash = createHash('sha1').update(png).digest('hex').slice(0, 10); files.set(hash, png);
    const [x, y, w, h] = f.rect.map(v => Math.round(v * 10) / 10), floating = part !== spec && part !== 'f-rest';
    return { i: floating ? 'window' : f.id.slice(0, 6), f: hash, r: [x + dx, y + dy, w, h], q: file.startsWith('tm-') ? 12 : f.radius, ...(floating ? { z: 1 } : {}) };
  });
});
writeFileSync(join(out, 'scenes.json'), JSON.stringify({ scenes, hits }));

const browser = [process.env.ProgramFiles, process.env['ProgramFiles(x86)'], process.env.LOCALAPPDATA].filter(Boolean)
  .flatMap(d => [join(d, 'Google/Chrome/Application/chrome.exe'), join(d, 'Microsoft/Edge/Application/msedge.exe')]).find(existsSync);
const profile = mkdtempSync(join(tmpdir(), 'pilune-site-')), page = join(profile, 'page.html');
writeFileSync(page, '<!doctype html>');
const p = spawn(browser, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--no-first-run', pathToFileURL(page).href], { stdio: ['ignore', 'ignore', 'pipe'] });
const port = await new Promise(ok => { let s = ''; p.stderr.on('data', d => { const m = (s += d).match(/ws:\/\/[^:]+:(\d+)/); if (m) ok(m[1]); }); });
const target = (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find(t => t.type === 'page');
const ws = new WebSocket(target.webSocketDebuggerUrl); await new Promise(ok => ws.onopen = ok);
let count = 0; const pending = new Map();
ws.onmessage = e => { const m = JSON.parse(e.data); pending.get(m.id)?.(m.result); pending.delete(m.id); };
const js = expression => new Promise(ok => { pending.set(++count, ok); ws.send(JSON.stringify({ id: count, method: 'Runtime.evaluate', params: { expression, awaitPromise: true, returnByValue: true } })); })
  .then(r => { if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description); return Buffer.from(r.result.value, 'base64'); });
await js(`window.pack=async(b64,type,scale,quality)=>{const data=Uint8Array.from(atob(b64),c=>c.charCodeAt(0));const d=new ImageDecoder({data,type});await d.tracks.ready;const{image}=await d.decode({frameIndex:Math.floor(d.tracks.selectedTrack.frameCount*.4)});
const c=new OffscreenCanvas(Math.max(1,Math.round(image.displayWidth*scale)),Math.max(1,Math.round(image.displayHeight*scale)));const g=c.getContext('2d');g.imageSmoothingQuality='high';g.drawImage(image,0,0,c.width,c.height);
const b=new Uint8Array(await(await c.convertToBlob({type:'image/webp',quality})).arrayBuffer());let s='';for(let i=0;i<b.length;i+=8192)s+=String.fromCharCode(...b.subarray(i,i+8192));return btoa(s)};''`);
let size = 0;
// The frames are drawn at 2.5x; twice the layout size is enough here.
for (const [hash, png] of files) { const b = await js(`pack('${png.toString('base64')}','image/png',.8,.86)`); size += b.length; writeFileSync(join(out, `${hash}.webp`), b); }
for (const f of readdirSync(join(root, 'docs/media')).filter(f => f.endsWith('.webp'))) {
  const src = readFileSync(join(root, 'docs/media', f)); if (src.toString('latin1', 12, 16) !== 'VP8X' || !(src[20] & 2)) continue;
  writeFileSync(join(stills, f), await js(`pack('${src.toString('base64')}','image/webp',1,.8)`));
}
ws.close(); p.kill(); await new Promise(r => setTimeout(r, 400)); rmSync(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
console.log(`${files.size} frames, ${Math.round(size / 1024)} KB`);
