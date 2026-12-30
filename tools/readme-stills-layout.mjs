// Bố cục từng ảnh trong docs/media: tên file → [html, số điểm ảnh trên một px].
export default ({ tile, columns, screen, listFrames, art, scene }) => {
  const WIDTH = 1200, HEIGHT = 750; // tỉ lệ chung để các ô trong README thẳng hàng
  // Một góc màn hình, phóng tối đa z lần nhưng luôn thấy trọn bảng đang mở.
  const corner = (name, z = 1.5, backdrop) => {
    const panels = [name].flat().flatMap(scene).filter(f => f.rect[3] > 60);
    z = Math.min(z, WIDTH / (Math.max(...panels.map(f => f.rect[2])) + 40), HEIGHT / (Math.max(...panels.map(f => f.rect[1] + f.rect[3])) + 18));
    const wide = WIDTH / z, middle = (Math.min(...panels.map(f => f.rect[0])) + Math.max(...panels.map(f => f.rect[0] + f.rect[2]))) / 2;
    const x = Math.max(0, Math.min(1440 - wide, middle - wide / 2));
    return [`<div style="width:${WIDTH}px;height:${HEIGHT}px;overflow:hidden;background:#111"><div style="zoom:${z};margin-left:${-x}px;width:1440px">${screen(name, backdrop)}</div></div>`, 1];
  };
  // Lời bài hát có bản quyền: chỉ để đọc được câu đang hát.
  const blurBand = (y, h, toward) => `<i style="position:absolute;left:272px;width:657px;top:${y}px;height:${h}px;backdrop-filter:blur(9px);mask-image:linear-gradient(to ${toward},#0000,#000 14px,#000 calc(100% - 30px),${toward === 'top' ? '#0000' : '#000'})"></i>`;
  const blurLyrics = ([html, ratio]) => [`<div style="position:relative;overflow:hidden;width:${WIDTH}px;height:${HEIGHT}px">${html}${blurBand(250, 152, 'top')}${blurBand(468, 282, 'bottom')}</div>`, ratio];
  const board = (name, count = 4) => [`<div class="backdrop">${columns(name, count, 380, 20)}</div>`, 1];
  const w = (...a) => a.map(t => `w-${t}`);
  const plugin = listFrames('p-');
  return {
    music: corner('d-home'),
    // Ảnh động: nền và thanh giữ nguyên, chỉ bảng lời đổi theo từng khung.
    lyrics: [listFrames('m-').map(t => blurLyrics(corner(['d-lyrics', t]))[0]), .8],
    planning: board(w('calendar', 'mail', 'subscriptions', 'todos', 'notes'), 3),
    'widgets-code': board(w('project', 'github', 'agent', 'dev_ports', 'server', 'coding_time', 'dev_tools', 'color_picker', 'quota')),
    'widgets-pc': board(w('machine', 'network', 'ping', 'disks', 'recycle_bin', 'battery', 'device_batteries', 'uptime', 'screen_time', 'quick_commands')),
    'widgets-time': board(w('calendar', 'subscriptions', 'world_clock', 'timer', 'stopwatch', 'countdown', 'breaks', 'progress', 'weather', 'air_quality', 'sun', 'moon')),
    'widgets-work': board(w('todos', 'teleprompter', 'notes', 'clipboard', 'shelf', 'screenshot', 'downloads', 'unit_converter', 'wallpaper', 'layouts', 'currency', 'news', 'mail', 'messages')),
    plugins: board(plugin, 6),
  };
};
