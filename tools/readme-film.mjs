// Dựng các đoạn phim ngắn cho README từ khung của bộ vẽ. Cần Node 22 trở lên và Chrome hoặc Edge.
//   PILUNE_SCENES=<thư mục> cargo test -p pilune --test scenes -- --ignored readme::pictures::film readme::pictures::tools
//   node tools/readme-film.mjs <thư mục> [tên đoạn...]       ghi docs/media/<tên>.webp
//   node tools/readme-film.mjs <thư mục> --sheet [tên đoạn...]  một tờ xem nhanh cho mỗi đoạn, ghi vào <thư mục>/preview/
import { spawn } from 'node:child_process';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { inflateSync } from 'node:zlib';
import FILMS from './readme-film-scenes.mjs';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const [dir, ...flags] = process.argv.slice(2), sheet = flags.includes('--sheet'), picked = flags.filter(c => c !== '--sheet');
if (!dir) throw new Error('Thiếu thư mục chứa khung');
const url = f => pathToFileURL(resolve(f)).href, art = t => url(join(root, `docs/mockup/assets/${t}.webp`));
const FPS = 20, WIDTH = 1200;

// Khung giống hệt nhau thì dùng chung một file, để thanh đứng yên không nhấp nháy khi đổi cảnh.
const sharedName = new Map(), first = new Map();
const share = f => { if (!sharedName.has(f)) { const h = createHash('sha1').update(readFileSync(join(dir, f))).digest('hex'); if (!first.has(h)) first.set(h, f); sharedName.set(f, first.get(h)); } return sharedName.get(f); };
const cache = new Map();
const scene = name => {
  if (!cache.has(name)) cache.set(name, name.split('+').flatMap(n => {
    const [t, x, y, z] = n.split('@').flatMap((p, i) => i ? p.split(',').map(Number) : [p]);
    return JSON.parse(readFileSync(join(dir, `${t}.json`), 'utf8')).map(f => {
      const k = z || 1, r = q => q && (x === undefined ? q : [x + q[0] * k, y + q[1] * k, q[2] * k, q[3] * k]);
      const o = { ...f, file: share(f.file), url: url(join(dir, f.file)), rect: r(f.rect), from: r(f.from), hits: f.hits.map(([l, ...q]) => [l, ...r(q)]), radii: (f.radii || Array(4).fill(f.radius)).map(v => v * k) };
      if (/^(tm|s|f-set)-/.test(t)) Object.assign(o, { floating: 1, z: 6, id: 'window', radii: Array(4).fill(12 * k) });
      if (/^term/.test(t)) Object.assign(o, { z: 0, from: [f.rect[0], -330, f.rect[2], f.rect[3]] });
      if (/^snap/.test(t)) Object.assign(o, { z: 9 });
      if (/^f-(switch|preview|below-preview)/.test(t) && f.rect[3] > 180) o.thumbs = 1;
      return o;
    });
  }));
  return cache.get(name);
};
// [lúc, cảnh, nền?] và [lúc, đích, việc?], đích là [x, y] hoặc 'cảnh:nhãn nút'.
const compose = p => {
  const scenes = p.scenes.map(([t, name, backdrop = 'cole']) => ({ t, backdrop: art(backdrop), frames: scene(name) }));
  const pointer = (p.pointer || []).map(([t, target, v = '', o]) => {
    let x, y; if (Array.isArray(target)) [x, y] = target; else {
      const m = target.split(":"), c = m[0], label = m[1], dx = m[2] ?? .5, h = scene(c).flatMap(f => f.hits).filter(h => h[0].trim().startsWith(label)).pop();
      if (!h) throw new Error(`Không thấy "${label}" trong ${c}`); [x, y] = [h[1] + h[3] * dx, h[2] + h[4] / 2];
    }
    return { t, x, y, click: v === 'click' || v === 'hold', hold: v === 'hold', drag: v === 'drag', o };
  });
  return { scenes, pointer, keys: p.keys, view: p.view || [0, 0, 1440], art: art('cole'), duration: p.duration, height: p.height || 750 };
};

const u24 = n => Buffer.from([n & 255, n >> 8 & 255, n >> 16 & 255]);
const chunk = (name, d) => { const b = Buffer.alloc(8); b.write(name); b.writeUInt32LE(d.length, 4); return Buffer.concat([b, d, Buffer.alloc(d.length & 1)]); };
const payload = b => { for (let i = 12; i < b.length;) { const name = b.toString('latin1', i, i + 4), n = b.readUInt32LE(i + 4); if (name === 'VP8 ' || name === 'VP8L') return chunk(name, b.subarray(i + 8, i + 8 + n)); i += 8 + n + (n & 1); } throw new Error('Không thấy hình trong WebP'); };
// Mỗi khung chỉ mang phần đổi so với khung trước, nên ảnh nhẹ mà vẫn nét.
const mux = (ks, w, h) => {
  const body = Buffer.concat([Buffer.from('WEBP'), chunk('VP8X', Buffer.concat([Buffer.from([2, 0, 0, 0]), u24(w - 1), u24(h - 1)])), chunk('ANIM', Buffer.alloc(6)),
    ...ks.map(k => chunk('ANMF', Buffer.concat([u24(k.x / 2), u24(k.y / 2), u24(k.w - 1), u24(k.h - 1), u24(k.ms), Buffer.from([2]), payload(k.image)])))]);
  const b = Buffer.alloc(8); b.write('RIFF'); b.writeUInt32LE(body.length, 4); return Buffer.concat([b, body]);
};
// Giải PNG 8 bit của Chrome thành điểm ảnh để so hai khung.
const png = b => {
  let i = 8, w, h, channels; const d = [];
  while (i < b.length) { const n = b.readUInt32BE(i), t = b.toString('latin1', i + 4, i + 8), p = b.subarray(i + 8, i + 8 + n); if (t === 'IHDR') { w = p.readUInt32BE(0); h = p.readUInt32BE(4); channels = p[9] === 6 ? 4 : 3; } if (t === 'IDAT') d.push(p); i += 12 + n; }
  const s = inflateSync(Buffer.concat(d)), stride = w * channels, o = Buffer.alloc(stride * h);
  for (let y = 0, q = 0; y < h; y++) {
    const filter = s[q++], r = y * stride, tr = r - stride;
    for (let x = 0; x < stride; x++, q++) {
      const a = x >= channels ? o[r + x - channels] : 0, u = y ? o[tr + x] : 0; let v = s[q];
      if (filter === 1) v += a; else if (filter === 2) v += u; else if (filter === 3) v += a + u >> 1; else if (filter === 4) { const c = x >= channels && y ? o[tr + x - channels] : 0, pa = Math.abs(u - c), pb = Math.abs(a - c), pc = Math.abs(a + u - 2 * c); v += pa <= pb && pa <= pc ? a : pb <= pc ? u : c; }
      o[r + x] = v;
    }
  }
  return { o, w, h, channels };
};
// Chrome vẽ lệch một hai mức màu giữa hai lần dù cảnh không đổi, nên lệch nhỏ thì bỏ qua.
const TOLERANCE = 4;
// `a` là hình đang hiện, được chép thêm phần vừa đổi, nên phần bỏ qua không cộng dồn.
const changed = (a, b) => {
  const { w, h, channels } = b, stride = w * channels; let x0 = stride, x1 = -1, y0 = -1, y1 = 0;
  for (let y = 0; y < h; y++) {
    const r = y * stride; if (!a.o.compare(b.o, r, r + stride, r, r + stride)) continue;
    let first = -1, last = -1; for (let x = 0; x < stride; x++) if (Math.abs(a.o[r + x] - b.o[r + x]) > TOLERANCE) { if (first < 0) first = x; last = x; }
    if (first >= 0) { x0 = Math.min(x0, first); x1 = Math.max(x1, last); if (y0 < 0) y0 = y; y1 = y; }
  }
  if (y0 < 0) return null;
  const x = Math.floor(x0 / channels / 2) * 2, y = Math.floor(y0 / 2) * 2, v = { x, y, w: Math.floor(x1 / channels) + 1 - x, h: y1 + 1 - y };
  for (let q = y; q <= y1; q++) b.o.copy(a.o, q * stride + x * channels, q * stride + x * channels, q * stride + (x + v.w) * channels);
  return v;
};

const browser = [process.env.ProgramFiles, process.env['ProgramFiles(x86)'], process.env.LOCALAPPDATA].filter(Boolean)
  .flatMap(d => [join(d, 'Google/Chrome/Application/chrome.exe'), join(d, 'Microsoft/Edge/Application/msedge.exe')]).find(existsSync);
if (!browser) throw new Error('Không thấy Chrome hoặc Edge');
const template = readFileSync(join(root, 'tools/readme-film.html'), 'utf8');
async function build(name) {
  const p = compose(FILMS[name]), profile = mkdtempSync(join(tmpdir(), 'pilune-film-')), page = join(profile, 'page.html');
  writeFileSync(page, template.replace('/*FILM*/null', () => JSON.stringify(p)));
  const c = spawn(browser, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--hide-scrollbars', '--force-color-profile=srgb', '--allow-file-access-from-files', '--no-first-run', 'about:blank'], { stdio: ['ignore', 'ignore', 'pipe'] });
  const out = await new Promise((ok, fail) => { let s = ''; c.stderr.on('data', d => { s += d; const m = s.match(/ws:\/\/\S+/); if (m) ok(m[0]); }); c.on('exit', () => fail(new Error(s))); });
  const ws = new WebSocket(out); await new Promise(ok => ws.onopen = ok); let count = 0; const pending = new Map();
  ws.onmessage = e => { const m = JSON.parse(e.data), q = pending.get(m.id); if (q) { pending.delete(m.id); m.error ? q[1](new Error(m.error.message)) : q[0](m.result); } };
  const call = (method, params = {}, sessionId) => new Promise((ok, fail) => { pending.set(++count, [ok, fail]); ws.send(JSON.stringify({ id: count, method, params, sessionId })); });
  const { targetId } = await call('Target.createTarget', { url: 'about:blank' }), { sessionId } = await call('Target.attachToTarget', { targetId, flatten: true }), g = (m, q) => call(m, q, sessionId);
  const js = async x => { const r = await g('Runtime.evaluate', { expression: x, awaitPromise: true, returnByValue: true }); if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description); return r.result.value; };
  const shoot = async (format, clip, quality) => Buffer.from((await g('Page.captureScreenshot', { format, quality, optimizeForSpeed: format === 'png', clip: { ...clip, scale: 1 } })).data, 'base64');
  try {
    await g('Emulation.setDeviceMetricsOverride', { width: WIDTH, height: p.height, deviceScaleFactor: 1, mobile: false });
    await g('Page.enable'); await g('Page.navigate', { url: url(page) });
    for (let i = 0; i < 300 && !await js('window.READY||window.ERR').catch(() => 0); i++) await new Promise(r => setTimeout(r, 100));
    const fail = await js('window.ERR'); if (fail) throw new Error(fail);
    const draw = t => js(`render(${t});new Promise(r=>requestAnimationFrame(()=>requestAnimationFrame(()=>r(1))))`), full = { x: 0, y: 0, width: WIDTH, height: p.height };
    if (sheet) {
      mkdirSync(join(dir, 'preview'), { recursive: true }); const n = 16;
      for (let i = 0; i < n; i++) { await draw(p.duration * (i + .5) / n); writeFileSync(join(dir, 'preview', `${name}-${String(i).padStart(2, '0')}.webp`), await shoot('webp', full, 70)); }
      return console.log(name, 'đã chụp để xem');
    }
    const ks = []; let shown;
    for (let i = 0, n = Math.round(p.duration * FPS); i < n; i++) {
      await draw(i / FPS); const current = png(await shoot('png', full)), v = shown ? changed(shown, current) : { x: 0, y: 0, w: WIDTH, h: p.height }; shown ??= current;
      if (!v) { ks.at(-1).ms += 1000 / FPS; continue; }
      ks.push({ ...v, ms: 1000 / FPS, image: await shoot('webp', { x: v.x, y: v.y, width: v.w, height: v.h }, 80) });
    }
    const f = mux(ks, WIDTH, p.height); writeFileSync(join(root, `docs/media/${name}.webp`), f);
    console.log(name, `${p.duration} giây, ${ks.length} khung, ${Math.round(f.length / 1024)} KB`);
  } finally { await call('Browser.close').catch(() => {}); await new Promise(ok => c.exitCode === null ? c.on('exit', ok) : ok()); try { rmSync(profile, { recursive: true, force: true, maxRetries: 20, retryDelay: 200 }); } catch { /* Chrome chưa nhả hồ sơ tạm, Windows tự dọn sau. */ } }
}
const jobs = Object.keys(FILMS).filter(t => !picked.length || picked.includes(t));
// Bốn trình duyệt chạy cùng lúc.
await Promise.all(Array.from({ length: 4 }, async () => { while (jobs.length) { const t = jobs.shift(); try { await build(t); } catch (e) { console.error(t, e.message); process.exitCode = 1; } } }));
