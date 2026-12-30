// Ghép ảnh cho README từ khung do bộ vẽ của Pilune xuất ra. Cần Node 22 trở lên và Chrome hoặc Edge.
//   PILUNE_SCENES=<thư mục> cargo test -p pilune --test scenes -- --ignored readme
//   node tools/readme-stills.mjs <thư mục> [tên ảnh...]      ghi vào docs/media/
//   node tools/readme-stills.mjs <thư mục> --cover          tách khung của bìa động, chạy giữa hai lượt cargo test
//   node tools/readme-stills.mjs <thư mục> --sheet=w-          một tờ xem nhanh mọi khung có tên bắt đầu bằng w-
import { spawn } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const [dir, ...picked] = process.argv.slice(2);
if (!dir) throw new Error('Thiếu thư mục chứa khung');
const url = f => pathToFileURL(resolve(f)).href;
const art = t => url(join(root, `docs/mockup/assets/${t}.webp`));

// Một cảnh là nhiều khung, giữ đúng vị trí tương đối như trên màn hình.
const scene = name => JSON.parse(readFileSync(join(dir, `${name}.json`), 'utf8'));
const frame = (f, x, y) => `<img class="k" src="${url(join(dir, f.file))}" ${f.rect[3] < 60 ? ' data-bar' : ''} style="left:${f.rect[0] - x}px;top:${f.rect[1] - y}px;width:${f.rect[2]}px;height:${f.rect[3]}px;border-radius:${f.radius}px">`;
const tile = (name, wide) => {
  const fs = scene(name), x = Math.min(...fs.map(f => f.rect[0])), y = Math.min(...fs.map(f => f.rect[1]));
  const w = Math.max(...fs.map(f => f.rect[0] + f.rect[2])) - x, h = Math.max(...fs.map(f => f.rect[1] + f.rect[3])) - y, z = wide ? wide / w : 1;
  return { h: h * z, html: `<div class="tile" style="width:${w * z}px;height:${h * z}px"><div style="zoom:${z};position:relative">${fs.map(f => frame(f, x, y)).join('')}</div></div>` };
};
// Xếp gạch: thẻ cao vào trước, thẻ sau vào cột đang ngắn nhất, để đáy các cột gần bằng nhau.
const columns = (name, count, wide, gap) => {
  const c = Array.from({ length: count }, () => ({ h: 0, html: '' }));
  for (const o of name.map(t => tile(t, wide)).sort((a, b) => b.h - a.h)) { const k = c.reduce((a, b) => b.h < a.h - 1 ? b : a); k.h += o.h + gap; k.html += o.html; }
  return `<div class="columns" style="gap:${gap}px">${c.map(x => `<div style="gap:${gap}px">${x.html}</div>`).join('')}</div>`;
};
const screen = (name, backdrop = 'cole') => `<div class="screen" style="background-image:url(${art(backdrop)})">${[name].flat().flatMap(scene).map(f => frame(f, 0, 0)).join('')}</div>`;

export const listFrames = pre => readdirSync(dir).filter(f => f.startsWith(pre) && f.endsWith('.json')).map(f => f.slice(0, -5));
const IMAGES = await import('./readme-stills-layout.mjs').then(m => m.default({ tile, columns, screen, listFrames, art, scene }));

const browser = [process.env.ProgramFiles, process.env['ProgramFiles(x86)'], process.env.LOCALAPPDATA].filter(Boolean)
  .flatMap(d => [join(d, 'Google/Chrome/Application/chrome.exe'), join(d, 'Microsoft/Edge/Application/msedge.exe')]).find(existsSync);
if (!browser) throw new Error('Không thấy Chrome hoặc Edge');
const profile = mkdtempSync(join(tmpdir(), 'pilune-readme-'));
const p = spawn(browser, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--hide-scrollbars', '--force-color-profile=srgb', '--allow-file-access-from-files', '--no-first-run', 'about:blank'], { stdio: ['ignore', 'ignore', 'pipe'] });
const wsUrl = await new Promise((ok, fail) => { let s = ''; p.stderr.on('data', d => { s += d; const m = s.match(/ws:\/\/\S+/); if (m) ok(m[0]); }); p.on('exit', () => fail(new Error(s))); });
const ws = new WebSocket(wsUrl); await new Promise(ok => ws.onopen = ok);
let count = 0; const pending = new Map();
ws.onmessage = e => { const m = JSON.parse(e.data), c = pending.get(m.id); if (c) { pending.delete(m.id); m.error ? c[1](new Error(m.error.message)) : c[0](m.result); } };
const call = (method, params = {}, sessionId) => new Promise((ok, fail) => { pending.set(++count, [ok, fail]); ws.send(JSON.stringify({ id: count, method, params, sessionId })); });

const CSS = `*{box-sizing:border-box;margin:0}body{width:max-content;font:500 20px "Segoe UI Variable Display","Segoe UI",sans-serif;color:#fff}
.k{position:absolute;display:block;box-shadow:0 10px 28px #0006,0 0 0 .5px #ffffff1f}.k[data-bar]{box-shadow:none;filter:drop-shadow(0 3px 7px #0007)}.tile{flex:none}
.columns{display:flex;align-items:flex-start}.columns>div{display:flex;flex-direction:column}
.screen{position:relative;width:1440px;height:900px;overflow:hidden;background-size:cover;background-position:center}
.backdrop{padding:40px;background:#17130f}`;
const shoot = async (name, html, ratio, out, quality = 86) => {
  const file = join(profile, `${name}.html`);
  writeFileSync(file, `<!doctype html><meta charset="utf-8"><style>${CSS}</style>${html}`);
  const { targetId } = await call('Target.createTarget', { url: 'about:blank' });
  const { sessionId } = await call('Target.attachToTarget', { targetId, flatten: true });
  const g = (m, q) => call(m, q, sessionId), js = async expr => (await g('Runtime.evaluate', { expression: expr, awaitPromise: true, returnByValue: true })).result.value;
  await g('Page.enable');
  await g('Page.navigate', { url: url(file) });
  const [w, h] = await js(`new Promise(ok=>{const t=()=>document.readyState=='complete'&&document.body?.firstElementChild?Promise.all([...document.images].map(i=>i.decode())).then(()=>{const r=document.body.firstElementChild.getBoundingClientRect();ok([Math.ceil(r.width),Math.ceil(r.height)])}):setTimeout(t,30);t()})`);
  await g('Emulation.setDeviceMetricsOverride', { width: w, height: h, deviceScaleFactor: ratio, mobile: false });
  const { data } = await g('Page.captureScreenshot', { format: out.endsWith('.png') ? 'png' : 'webp', quality, clip: { x: 0, y: 0, width: w, height: h, scale: 1 }, captureBeyondViewport: true });
  writeFileSync(out, Buffer.from(data, 'base64'));
  if (quality === 86) console.log(name, `${Math.round(w * ratio)}x${Math.round(h * ratio)}`, `${Math.round(data.length * .75 / 1024)} KB`);
  await call('Target.closeTarget', { targetId });
};
const FPS = 15;
if (picked.includes('--cover')) {
  // Chrome giải mã video, mỗi khung lưu thành một ảnh để bài thử dùng làm bìa.
  mkdirSync(join(dir, 'cover'), { recursive: true });
  const file = join(profile, 'cover.html');
  writeFileSync(file, `<!doctype html><video muted src="${url(join(dir, 'cover.mp4'))}"></video>`);
  const { targetId } = await call('Target.createTarget', { url: url(file) });
  const { sessionId } = await call('Target.attachToTarget', { targetId, flatten: true });
  const js = async expr => { const r = await call('Runtime.evaluate', { expression: expr, awaitPromise: true, returnByValue: true }, sessionId); if (r.exceptionDetails) throw new Error(JSON.stringify(r.exceptionDetails)); return r.result.value; };
  const [seconds, w, h] = await js(`(async()=>{while(!(document.querySelector('video')?.readyState>1))await new Promise(r=>setTimeout(r,30));const v=document.querySelector('video');return [v.duration,v.videoWidth,v.videoHeight]})()`);
  const frameCount = Math.floor(seconds * FPS);
  for (let i = 0; i < frameCount; i++) {
    const dataUrl = await js(`(async()=>{const v=document.querySelector('video');await new Promise(r=>{v.onseeked=r;v.currentTime=${i / FPS + .001}});const c=document.createElement('canvas');c.width=v.videoWidth;c.height=v.videoHeight;c.getContext('2d').drawImage(v,0,0);return c.toDataURL('image/jpeg',.92)})()`);
    writeFileSync(join(dir, 'cover', `${String(i).padStart(3, '0')}.jpg`), Buffer.from(dataUrl.split(',')[1], 'base64'));
  }
  console.log(`bìa động ${w}x${h}, ${seconds.toFixed(1)} giây, ${frameCount} khung`);
  await call('Browser.close').catch(() => {});
  process.exit();
}
// Ghép nhiều ảnh WebP tĩnh thành một ảnh động, theo cấu trúc RIFF của WebP.
const muxAnimation = (images, w, h) => {
  const u24 = n => Buffer.from([n & 255, n >> 8 & 255, n >> 16 & 255]);
  const chunk = (name, d) => { const head = Buffer.alloc(8); head.write(name); head.writeUInt32LE(d.length, 4); return Buffer.concat([head, d, Buffer.alloc(d.length & 1)]); };
  const payload = b => { for (let i = 12; i < b.length;) { const name = b.toString('latin1', i, i + 4), n = b.readUInt32LE(i + 4); if (name === 'VP8 ' || name === 'VP8L') return chunk(name, b.subarray(i + 8, i + 8 + n)); i += 8 + n + (n & 1); } throw new Error('Không thấy hình trong WebP'); };
  const body = Buffer.concat([Buffer.from('WEBP'), chunk('VP8X', Buffer.concat([Buffer.from([2, 0, 0, 0]), u24(w - 1), u24(h - 1)])), chunk('ANIM', Buffer.alloc(6)),
    ...images.map((b, i) => chunk('ANMF', Buffer.concat([u24(0), u24(0), u24(w - 1), u24(h - 1), u24(Math.round((i + 1) * 1000 / FPS) - Math.round(i * 1000 / FPS)), Buffer.from([2]), payload(b)])))]);
  const head = Buffer.alloc(8); head.write('RIFF'); head.writeUInt32LE(body.length, 4);
  return Buffer.concat([head, body]);
};
const contact = picked.find(a => a.startsWith('--sheet='))?.slice(8);
const jobs = contact ? [[`sheet-${contact}`, `<div class="backdrop">${columns(listFrames(contact), contact == 'd-' || contact == 's-' ? 4 : 6, contact == 'd-' || contact == 's-' ? 700 : 400, 16)}</div>`, .6, join(dir, `../sheet-${contact}.png`)]]
  : Object.entries(IMAGES).filter(([t]) => !picked.length || picked.includes(t)).map(([t, [html, ratio]]) => [t, html, ratio, join(root, `docs/media/${t}.webp`)]);
const animated = jobs.filter(v => Array.isArray(v[1]));
await Promise.all(jobs.filter(v => !animated.includes(v)).map(v => shoot(...v)));
for (const [name, page, ratio, out] of animated) {
  const files = page.map((_, i) => join(profile, `${name}-${i}.webp`));
  for (let i = 0; i < page.length; i += 6) await Promise.all(page.slice(i, i + 6).map((html, k) => shoot(`${name}-${i + k}`, html, ratio, files[i + k], 72)));
  const images = files.map(f => readFileSync(f));
  writeFileSync(out, muxAnimation(images, 960, 600));
  console.log(name, `${images.length} khung`, `${Math.round(readFileSync(out).length / 1024)} KB`);
}
await call('Browser.close').catch(() => {});
await new Promise(ok => p.exitCode === null ? p.on('exit', ok) : ok());
rmSync(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
