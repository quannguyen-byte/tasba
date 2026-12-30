const $ = (s, e = document) => e.querySelector(s), $$ = (s, e = document) => [...e.querySelectorAll(s)], up = document.body.dataset.up, still = matchMedia('(prefers-reduced-motion: reduce)');
document.documentElement.classList.add('js');

$$('.code button').forEach(b => b.onclick = async () => { await navigator.clipboard.writeText($('code', b.parentElement).textContent); const t = b.textContent; b.textContent = b.dataset.done; setTimeout(() => b.textContent = t, 1600); });
const film = $('.film');
if (film) { const v = $('video', film); $('.watch').onclick = () => { film.showModal(); v.play().catch(() => {}); }; film.onclose = () => v.pause(); film.onclick = e => { if (e.target === film) film.close(); }; }

const story = $('.story');
if (story) {
  const { scenes, hits } = await (await fetch(`${up}demo/scenes.json`)).json(), screen = $('.screen'), desk = $('.desk'), hitBox = $('.hits'), walls = $('.walls'), says = $$('.say'), looks = $('.looks');
  const run = (name, a, b, k = 1) => Array.from({ length: Math.floor((b - a) / k) + 1 }, (_, i) => name + String(a + i * k).padStart(2, '0'));
  const IDLE = ['rest', 'notice', 'volume', 'download', 'headset', 'focus', 'agent'], OPENS = { Pill: 'home', Start: 'start', Status: 'control', Git: 'project', GitHub: 'github', 'AI usage': 'quota', CPU: 'machine' };
  const LOOKS = { home: 'cole', agapanthus: 'agapanthus', bierstadt: 'bierstadt', pourville: 'pourville', tide: 'pourville', vampire: 'pourville', sage: 'pourville' };
  const DOTS = { home: ['Cole', '#dd9f7e'], agapanthus: ['Monet', '#b9a6e3'], bierstadt: ['Bierstadt', '#c9b98d'], pourville: ['Pourville', '#8fc4d6'], tide: ['Deep Tide', '#2fd0bd'], vampire: ['Vampire', '#f0506e'], sage: ['Sage', '#a9c49a'] };
  const BEATS = [IDLE, ['notice', ...run('reply', 0, 26, 2)], ['start', ...run('calc', 0, 9)], ['control', ...run('vol', 50, 80, 6), 'night'], ['clips', 'clips0', 'clips1', 'clips2', 'clips', 'fix'], ['tasks', 'perf', 'history'], ['project', 'github', 'quota', 'agent'], Object.keys(LOOKS)];
  const layers = new Map(), buttons = {}, wallOf = { cole: $('.wall') }; let beat = -1, now = '', idle = 0, opened = '', chosen = '', timer;

  const wall = name => {
    if (!wallOf[name]) { const d = document.createElement('i'); d.className = 'wall'; d.style.backgroundImage = `url(${up}${name}.webp)`; walls.append(d); wallOf[name] = d; d.offsetWidth; }
    for (const n in wallOf) wallOf[n].classList.toggle('on', n === name);
  };
  const main = list => list.reduce((a, b) => b.r[3] > a.r[3] ? b : a);
  const pillOf = list => list.find(f => f.r[1] === 10 && f.r[0] < 720 && f.r[0] + f.r[2] > 720) || list[0];
  // Fits the bar, or the open panel, into the part of the window that the words leave free.
  const camera = () => {
    const W = screen.clientWidth, H = screen.clientHeight, small = W < 820, names = beat ? BEATS[beat] : [opened || now];
    let x0 = 1e4, x1 = 0, bottom = 0;
    for (const n of names) { const p = main(scenes[n]).r[3] > 60 ? main(scenes[n]) : pillOf(scenes[n]), [x, y, w, h] = p.r; x0 = Math.min(x0, x); x1 = Math.max(x1, x + w); bottom = Math.max(bottom, y + h); }
    let k, at = .5, cx = (x0 + x1) / 2; const left = beat === 6;
    if (!beat && !small) { k = Math.min(W / 1440, (H - 88) / (opened ? bottom : 1)); cx = 720; }
    else if (small) k = Math.min((W - 20) / (x1 - x0), H * (beat ? .54 : opened ? .86 : 1) / bottom, beat || opened ? 1.25 : 1);
    else { k = Math.min(W * .5 / (x1 - x0), (H - 88) / bottom, W / 1440 * 1.7); at = left ? .31 : .7; }
    const move = `translate(${W * at - cx * k}px,0) scale(${k})`; desk.style.transform = hitBox.style.transform = move; screen.classList.toggle('flip', left && !small);
  };
  const show = name => {
    if (name === now) return; now = name; const list = scenes[name], keep = new Set(list.map(f => f.i));
    for (const [id, el] of layers) if (!keep.has(id)) { layers.delete(id); el.classList.add('out'); setTimeout(() => el.remove(), 260); }
    list.forEach((f, n) => {
      let el = layers.get(f.i); const fresh = !el, [x, y, w, h] = f.r;
      if (fresh) { el = document.createElement('div'); el.className = 'layer in'; layers.set(f.i, el); desk.append(el); }
      Object.assign(el.style, { left: `${x}px`, top: `${y}px`, width: `${w}px`, height: `${h}px`, borderRadius: `${f.q}px`, zIndex: (f.z || 0) * 20 + n + 1 }); el.classList.toggle('big', h > 60 && f.q > 0);
      if (el.file !== f.f) {
        el.file = f.f; const img = new Image(w, h); img.alt = ''; img.style.marginLeft = `${-w / 2}px`; img.src = `${up}demo/${f.f}.webp`;
        img.decode().catch(() => {}).then(() => { if (el.file !== f.f) return; const old = [...el.children]; el.append(img); requestAnimationFrame(() => requestAnimationFrame(() => img.classList.add('on'))); setTimeout(() => old.forEach(o => o.remove()), 240); });
      }
      if (fresh) requestAnimationFrame(() => requestAnimationFrame(() => el.classList.remove('in')));
    });
    for (const k in buttons) { const box = hits[name]?.[k], b = buttons[k]; b.hidden = !box; if (box) Object.assign(b.style, { left: `${box[0]}px`, top: `${box[1]}px`, width: `${box[2]}px`, height: `${box[3]}px` }); }
    if (!beat) camera();
  };
  const load = i => (BEATS[i] || []).forEach(n => { for (const f of scenes[n]) new Image().src = `${up}demo/${f.f}.webp`; });
  const cycle = () => { clearInterval(timer); if (!beat && !opened && !still.matches) timer = setInterval(() => { if (!document.hidden) show(IDLE[idle = (idle + 1) % IDLE.length]); }, 2400); };
  const open = name => { opened = opened === name ? '' : name; screen.classList.toggle('busy', !!opened); show(opened || IDLE[idle = 0]); for (const k in buttons) buttons[k].setAttribute('aria-expanded', OPENS[k] === opened); camera(); cycle(); };
  const look = name => { show(name); wall(LOOKS[name]); $$('button', looks).forEach(b => b.setAttribute('aria-pressed', b.dataset.look === name)); };

  const labels = JSON.parse(hitBox.dataset.labels);
  for (const k in OPENS) { const b = document.createElement('button'); b.setAttribute('aria-label', labels[k]); b.setAttribute('aria-expanded', false); b.onclick = () => open(OPENS[k]); hitBox.append(b); buttons[k] = b; }
  for (const [id, [title, dot]] of Object.entries(DOTS)) { const b = document.createElement('button'); b.dataset.look = id; b.textContent = title; b.style.setProperty('--dot', dot); b.onclick = () => { chosen = id; look(id); }; looks.append(b); }
  screen.addEventListener('click', e => { if (opened && !e.target.closest('button,a')) open(opened); });
  addEventListener('keydown', e => { if (e.key === 'Escape' && opened) open(opened); });

  const scroll = () => {
    const H = screen.clientHeight, y = Math.max(0, -story.getBoundingClientRect().top), p = y / (H * 1.15), i = Math.min(BEATS.length - 1, Math.floor(p + .45)), t = Math.min(1, Math.max(0, p + .45 - i));
    if (i !== beat) {
      beat = i; opened = ''; chosen = ''; screen.classList.remove('busy'); screen.dataset.beat = i; says.forEach((s, n) => { s.classList.toggle('on', n === i); s.inert = n !== i; });
      if (i === 0) show(IDLE[idle = 0]); if (i < BEATS.length - 1) wall('cole'); load(i + 1); camera(); cycle();
    }
    if (i) { const list = BEATS[i], n = Math.min(list.length - 1, Math.floor(Math.max(0, (t - .22) / .62) * list.length)); if (i < BEATS.length - 1) show(list[n]); else if (!chosen) look(list[n]); }
  };
  let asked; addEventListener('scroll', () => { if (!asked) asked = requestAnimationFrame(() => { asked = 0; scroll(); }); }, { passive: true });
  new ResizeObserver(() => { camera(); scroll(); }).observe(screen); scroll();
}
