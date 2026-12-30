// Kịch bản từng đoạn: canh [lúc, cảnh, nền], tro [lúc, đích, việc], phim [từ, tới, phím, các lần nhấn], nhin [x, y, rộng].
// Tên cảnh là tên file json do bài thử ghi ra. `a+b@x,y,z` đặt cửa sổ b lên trên a.
const series = (t, step, names) => names.map((n, i) => [+(t + i * step).toFixed(3), n]);
const numbered = (pre, a, b, k = 1, digits = 2) => Array.from({ length: Math.floor((b - a) / k) + 1 }, (_, i) => pre + String(a + i * k).padStart(digits, '0'));
const CENTER = [320, 0, 800], win = (n, r = 'f-rest') => `${r}+${n}@230,96,1`, settingsWin = (n, r = 'f-rest') => `${r}+${n}@270,100,1`;
export default {
  bar: {
    duration: 11.4, view: [560, 0, 880], scenes: [[0, 'f-rest'], [.9, 'f-preview'], [3, 'f-rest'], [3.6, 'f-appmenu'], [5.6, 'f-rest'], [6.3, 'f-tray'], [8.1, 'f-rest'], [8.7, 'f-quick'], [10.6, 'f-rest']],
    pointer: [[.1, [1050, 330]], [.85, 'f-rest:Visual Studio Code'], [1.9, 'f-preview:login'], [2.9, [1000, 420]], [3.5, 'f-rest:Visual Studio Code', 'click'], [4.6, 'f-appmenu:New window'], [5.5, [1100, 430], 'click'], [6.2, 'f-rest:Hidden icons', 'click'], [8, [1050, 420], 'click'], [8.6, 'f-rest:Start', 'click'], [9.6, [885, 190]], [10.5, [1050, 420], 'click', .5]],
  },
  pill: { duration: 14.5, height: 220, view: [420, 0, 600], scenes: series(0, 1.6, ['f-rest', 'f-notice', 'f-p-volume', 'f-p-headset', 'f-p-download', 'f-p-done', 'f-p-code', 'f-p-agent', 'f-focus-pill-6']) },
  pages: {
    duration: 13.6, height: 1000, view: [200, 0, 1040], scenes: [[0, 'f-home'], [1.4, 'f-timer'], [2.8, 'f-home'], [3.6, 'f-shelf'], [5, 'f-home'], [5.8, 'f-layouts'], [7.2, 'f-home'], [8, 'f-todos'], [9.4, 'f-home'], [10.2, 'f-code'], [12, 'f-home']],
    pointer: [[.1, [900, 640]], [1.3, 'f-home:Timer', 'click'], [2.7, 'f-timer:Back', 'click'], [3.5, 'f-home:File shelf', 'click'], [4.9, 'f-shelf:Back', 'click'], [5.7, 'f-home:Window layouts', 'click'], [7.1, 'f-layouts:Back', 'click'], [7.9, 'f-home:To-do', 'click'], [9.3, 'f-todos:Back', 'click'], [10.1, 'f-home:Coding time', 'click'], [11.9, 'f-code:Back', 'click'], [13, [900, 640], '', .3]],
  },
  notifications: {
    duration: 8.4, view: CENTER, scenes: [[0, 'f-rest'], [.6, 'f-notice'], [1.9, 'f-reply'], ...series(3, .07, numbered('f-reply-', 0, 26)), [6.1, 'f-rest'], [6.9, 'f-notices']],
    pointer: [[.2, [900, 380]], [1.8, 'f-notice:Pill'], [2.8, [650, 130], 'click'], [6, 'f-reply-26:Send', 'click'], [6.8, 'f-rest:Pill', '', 1]],
  },
  start: {
    duration: 12.6, view: [200, 0, 1040], scenes: [[0, 'f-rest'], [.6, 'f-start'], ...series(2, .12, numbered('f-find-', 0, 3)), [3.9, 'f-start'], ...series(4.3, .09, numbered('f-calc-', 0, 9)), [6.6, 'f-start'], ...series(7, .08, numbered('f-event-', 0, 15)), [9.8, 'f-start'], [10.5, 'f-all'], [12.2, 'f-rest']],
    keys: [[.3, 1.4, ['⊞ Win']]], pointer: [[9.8, [820, 420]], [10.4, 'f-start:All apps', 'click', .9]],
  },
  switcher: {
    duration: 7.6, view: [120, 0, 1200], scenes: [[0, 'f-rest'], ...series(.6, .6, ['f-switch-1', 'f-switch-2', 'f-switch-3', 'f-switch-4']), [3.2, 'f-switch-0'], ...series(4.2, .16, ['f-switch-t0', 'f-switch-t1', 'f-switch-t2', 'f-switch-t3']), [6.4, 'f-rest']],
    keys: [[.3, 3.6, ['Alt', 'Tab'], [.6, 1.2, 1.8, 2.4, 3.2]], [4, 6.2, ['e', 'd', 'g', 'e'], [4.7]]],
  },
  control: {
    duration: 13, view: [400, 0, 1040], scenes: [[0, 'f-rest'], [.8, 'f-control'], ...series(1.9, .06, numbered('f-vol-', 50, 80, 3)), [3.4, 'f-night'], [4.6, 'f-wifi'], [6.4, 'f-bluetooth'], [8.2, 'f-sound'], [10, 'f-display'], [11.8, 'f-rest']],
    pointer: [[.1, [900, 400]], [.7, 'f-rest:Status', 'click'], [1.85, 'f-control:Volume:.5', 'hold'], [2.6, 'f-control:Volume:.8', 'drag'], [3.3, 'f-vol-80:Quiet', 'click'], [4.5, 'f-night:Open Wi-Fi', 'click'], [5.6, [960, 420]], [11.7, [900, 560], 'click', .6]],
  },
  coding: {
    duration: 11.6, view: [0, 0, 1000], scenes: [[0, 'f-rest'], [.8, 'f-cardproject'], [2.8, 'f-github'], [4.9, 'f-cardquota'], [7.2, 'f-machine'], [9.2, 'f-rest'], [9.7, 'f-ports'], [11.3, 'f-rest']],
    pointer: [[.1, [500, 420]], [.7, 'f-rest:Git', 'click'], [2.7, 'f-rest:GitHub', 'click'], [4.8, 'f-rest:AI usage', 'click'], [7.1, 'f-rest:CPU', 'click'], [9.1, [560, 560], 'click'], [9.6, 'f-rest:Pill', '', 1]],
  },
  agents: {
    duration: 8, view: CENTER, scenes: [[0, 'f-rest'], [.8, 'f-p-agent'], [2.4, 'f-agents'], [4.6, 'f-rest'], [5.6, 'f-p-agent-done'], [7.4, 'f-rest']],
    pointer: [[.3, [900, 420]], [2.3, 'f-p-agent:Pill'], [3.4, 'f-agents:Add the'], [4.5, [940, 520], '', .6]],
  },
  chat: {
    duration: 8.6, view: [160, 0, 1120], scenes: [[0, 'f-rest'], [.6, 'f-chat'], ...series(1.3, .09, numbered('f-ask-', 1, 43, 3)), [3, 'f-chat-sent'], ...series(3.7, .22, numbered('f-answer-', 0, 9, 1, 1)), [8.3, 'f-rest']],
    keys: [[.3, 1.3, ['Alt', 'C']]],
  },
  terminal: { duration: 8.4, view: [200, 0, 1040], scenes: [[0, 'f-rest'], [.6, 'f-rest+term-00'], ...series(1.3, .07, numbered('f-rest+term-', 1, 20)), [2.9, 'f-rest+term-21'], ...series(4.1, .08, numbered('f-rest+term-', 22, 31)), [5.2, 'f-rest+term-32'], [5.7, 'f-rest+term-33'], [6.5, 'f-rest+term-34'], [6.6, 'f-rest+term-35'], [8, 'f-rest']], keys: [[.3, 1.3, ['⊞ Win', '`']]] },
  taskmgr: {
    duration: 13.4, view: [140, 60, 1160], scenes: [[0, win('tm-procs')], [2, win('tm-perf')], ...series(2.7, .7, numbered('tm-perf-', 0, 5, 1, 1).map(n => win(n))), [7.2, win('tm-history')], [9.3, win('tm-conn')], [11.3, win('tm-startup')]],
    pointer: [[.2, [900, 560]], [1.9, `${win('tm-procs')}:Performance`, 'click'], [3.4, [860, 520]], [7.1, `${win('tm-procs')}:History`, 'click'], [9.2, `${win('tm-procs')}:Connections`, 'click'], [11.2, `${win('tm-procs')}:Startup`, 'click'], [12.4, [860, 520], '', .5]],
  },
  clipboard: {
    duration: 11.2, view: [300, 0, 840], scenes: [[0, 'f-rest'], [.6, 'f-clips'], ...series(1.8, .16, numbered('f-clips-q', 0, 2, 1, 1)), [3.6, 'f-clips'], [4.4, 'f-clips-code'], [5.6, 'f-clips-image'], [6.8, 'f-clips'], [7.6, 'f-clips-look'], [8.9, 'f-clips-fix'], [10.9, 'f-rest']],
    keys: [[.3, 1.4, ['⊞ Win', 'V']]], pointer: [[3.6, [900, 560]], [4.3, 'f-clips:Code', 'click'], [5.5, 'f-clips-code:Images', 'click'], [6.7, 'f-clips-image:All', 'click'], [7.5, 'f-clips:Preview', 'click'], [8.8, 'f-clips-look:Format JSON', 'click'], [10.2, [760, 330], '', .5]],
  },
  screenshots: {
    duration: 9.4, scenes: [[0, 'f-rest+snap-base'], ...series(1, .07, numbered('f-rest+snap-drag-', 1, 10)), [2.3, 'f-rest+snap-mark-0'], [3.2, 'f-rest+snap-mark-1'], [4, 'f-rest+snap-mark-2'], [4.8, 'f-rest+snap-mark-3'], [5.6, 'f-rest+snap-mark-4'], [6.4, 'f-rest+snap-mark-5'], [8.4, 'f-p-snap']],
    keys: [[.3, 1.1, ['PrtSc']]], pointer: [[.4, [200, 300]], [.95, [56, 116], 'hold'], [1.7, [980, 560], 'drag', .2]],
  },
  files: {
    duration: 8.2, view: [200, 0, 1040], scenes: [[0, 'f-sort'], [2.2, 'f-sort-done'], [4, 'f-rest'], ...series(4.5, .28, numbered('f-dl-', 0, 8, 1, 1))],
    pointer: [[.4, [940, 420]], [2.1, 'f-sort:Move', 'click', .6]],
  },
  cleanup: {
    duration: 9, view: [140, 0, 1160], scenes: [...series(0, .3, numbered('f-sweep-', 0, 6, 1, 1)), [3.3, 'f-sweep-pick'], [4.9, 'f-sweep-sure'], [6.3, 'f-sweep-done'], [8.6, 'f-rest']],
    pointer: [[1.8, [1000, 560]], [3.2, 'f-sweep-6:Cargo', 'click'], [4.8, 'f-sweep-pick:Clean', 'click'], [6.2, 'f-sweep-pick:Clean', 'click', .5]],
  },
  focus: {
    duration: 9.4, view: CENTER, scenes: [[0, 'f-focus'], ...series(1.8, 1.2, numbered('f-focus-', 1, 4, 1, 1)), ...series(6.6, 1, numbered('f-focus-pill-', 5, 7, 1, 1))],
    pointer: [[.3, [900, 520]], [1.7, 'f-focus:25 min', 'click'], [2.8, [900, 520], '', .5]],
  },
  themes: { duration: 11.6, scenes: [[0, 'f-wall-cole', 'cole'], [1.5, 'f-wall-agapanthus', 'agapanthus'], [3, 'f-wall-bierstadt', 'bierstadt'], [4.5, 'f-wall-pourville', 'pourville'], [6, 'f-look-deep-tide', 'pourville'], [7.1, 'f-look-vampire', 'pourville'], [8.2, 'f-look-glacier', 'pourville'], [9.3, 'f-look-sage', 'pourville'], [10.4, 'f-look-obsidian', 'pourville']] },
  settings: {
    duration: 11.6, view: [160, 60, 1120], scenes: [[0, settingsWin('s-Hello')], [2, settingsWin('s-Pill')], [3.6, settingsWin('s-Bar')], [5.2, settingsWin('s-Look')], [6.6, settingsWin('s-Alerts')], ...series(8, .1, numbered('s-find-', 0, 7, 1, 1).map(n => settingsWin(n)))],
    pointer: [[.2, [820, 560]], [1.9, `${settingsWin('s-Hello')}:Edit the pill and notch`, 'click'], [3.5, `${settingsWin('s-Hello')}:Bar`, 'click'], [5.1, `${settingsWin('s-Hello')}:Theme and text`, 'click'], [6.5, `${settingsWin('s-Hello')}:Notifications`, 'click'], [7.7, [360, 190], 'click', .6]],
  },
};
