const $=(s,r=document)=>r.querySelector(s),B=window.ASSET||(n=>`assets/${n}.webp`),W=Object.fromEntries(WALLS.map(w=>[w.k,w]));
const f=n=>`<i class="m f-${n}"></i>`,k=n=>`<i class="c k-${n}"></i>`,logo=(n,m)=>`<i class="${m?'m':'c'} i-${n}"></i>`;
const paint=(el,key)=>{const w=W[key];for(const v of['ac','t1','t2'])el.style.setProperty('--'+v,w[v]);el.style.setProperty('--cover',`url(${B('cover')})`)};

/* ---- số liệu mẫu ---- */
const ring=(a,b,s=18)=>{const c=s/2,o=(r,v,col,w)=>`<circle cx="${c}" cy="${c}" r="${r}" fill="none" stroke="rgba(255,255,255,.18)" stroke-width="${w}"/><circle cx="${c}" cy="${c}" r="${r}" fill="none" stroke="${col}" stroke-width="${w}" stroke-linecap="round" pathLength="100" stroke-dasharray="${v} 100" transform="rotate(-90 ${c} ${c})"/>`;
  return s<30?`<svg width="${s}" height="${s}">${o(7.6,a,'var(--acl)',2.4)}${o(3.9,b,'#fff',2)}</svg>`:`<svg width="${s}" height="${s}">${o(33.5,a,'var(--ac)',8)}${o(22.8,b,'var(--acl)',8)}<text x="${c}" y="${c+1}" text-anchor="middle" fill="#fff" font-size="16" font-weight="700">${100-a}</text><text x="${c}" y="${c+11.5}" text-anchor="middle" fill="rgba(255,255,255,.62)" font-size="10" font-weight="600">còn</text></svg>`};
/* Số đóng góp mỗi ngày trong 26 tuần, mỗi tuần bắt đầu từ thứ hai, hôm nay là thứ năm. */
const HM=(()=>{let s=7;return Array.from({length:182},(_,i)=>{s=(s*1103515245+12345)%2147483648;const v=s/2147483648*(i%7>4?.45:1);return i>177?(i==178?13:0):v<.24?0:Math.min(16,Math.round(v*(.35+.65*i/182)*16))})})();
const I={
  pc:()=>`<span class="pt" data-pt="cpu">${k('cpu')}18%</span>`,
  ai:()=>[['claude',23],['codex',8]].map(([n,v])=>`<span class="pt"><span class="rl"><svg width="22" height="22" viewBox="0 0 22 22"><circle cx="11" cy="11" r="9.6" fill="none" stroke="rgba(255,255,255,.18)" stroke-width="2"/><circle cx="11" cy="11" r="9.6" fill="none" stroke="var(--acl)" stroke-width="2" stroke-linecap="round" pathLength="100" stroke-dasharray="${v} 100" transform="rotate(-90 11 11)"/></svg>${logo(n)}</span>${v}%</span>`).join(''),
  tray:()=>I.quick(),
  weather:()=>`${k('cloud')}28°`,
  quick:()=>`<span class="trb" role="button" tabindex="0" data-tray aria-label="Biểu tượng ẩn">${f('chevron-down')}</span><span class="pins">${pins()}</span><span class="prv" title="Discord đang dùng micro">${f('mic')}</span><span class="net">${f('wifi-1')}</span><span class="spk">${f('speaker-2')}</span><span class="bn">84</span><span class="bat"><i style="width:84%"></i></span><span class="dt g">T5 24/12</span><span>14:05</span>`,
  apps:()=>['windows11','app-terminal:on','app-vscode:on cur','app-edge:on','app-t3:on','app-ytm:on'].map(a=>{const[n,c='']=a.split(':');return`<span role="button" class="${c}" data-app="${n}">${logo(n)}</span>`}).join(''),
  walls:()=>`<i class="wt"></i>`,
  github:()=>`${logo('github',1)}13 hôm nay<span class="sq">${HM.slice(172,179).map(v=>`<i style="opacity:${.25+v/16*.75}"></i>`).join('')}</span>`,
  repo:()=>`${k('branch')}main <span class="g">3 file</span>`,
  agents:()=>`${k('bot-sparkle')}2 agent <span class="g">1 chờ duyệt</span>`,
  ports:()=>`${k('plug')}:5173 <span class="g">4 cổng</span>`,
};
const isl=(n,c='')=>`<button class="isl ${n=='apps'?'apps':n=='walls'?'thumb':''} ${c}" data-card="${n}" aria-label="${T[n]||'Ứng dụng'}">${I[n]()}</button>`;
/* Khay: icon do app gửi tới. menu là menu của chính app, Pilune chỉ báo cho app biết vừa được bấm. */
const TRAY=[['unikey','t-v','UniKey: tiếng Việt',1],['claude','t-claude','Claude'],['rusty','t-rusty','RustyFiles'],['docker','t-docker','Docker: 2 container đang chạy'],['ollama','t-ollama','Ollama'],['nvidia','t-nvidia','NVIDIA'],['temp','t-temp','LibreHardwareMonitor'],['amd','t-amd','AMD Software'],['fx','t-fx','FxSound: đang bật'],['discord','i-app-discord','Discord: 2 tin nhắn mới'],['spotify','i-app-spotify','Spotify'],['ytm','i-app-ytm','ytm-rs: Jeux de vagues'],['steam','t-steam','Steam'],['usb','t-usb','Tháo thiết bị an toàn']].map(([id,ic,tip,pin])=>({id,ic,tip,pin:!!pin}));
const tcell=t=>`<span class="tc" role="button" tabindex="0" data-tr="${t.id}" aria-label="${t.tip}"><i class="${t.ic[0]=='f'?'m':'c'} ${t.ic}"></i></span>`;
const pins=()=>TRAY.filter(t=>t.pin).map(tcell).join('');
const T={tray:'Khay hệ thống',pc:'Máy tính',ai:'Hạn mức AI',quick:'Control Center',walls:'Hình nền',weather:'Thời tiết',github:'GitHub',repo:'Git',agents:'Agent',ports:'Cổng dev'};

const lim=(cls,name,tag,a,b,ra,rb,warn,day,rhy,rw)=>`<div class="who"><span class="lg ${cls}">${cls=='claude'?logo('claude',1):logo(cls)}</span>${name}<span class="tag">${tag}</span></div>
<div class="lim">${ring(a,b,76)}<dl><div><i class="dot" style="color:var(--ac)"></i>Tuần ${a}%<dd>${ra}</dd></div><div><i class="dot" style="color:var(--acl)"></i>5 giờ ${b}%<dd class="${warn?'warn':''}">${rb}</dd></div><div class="g"><i class="dot" style="color:rgba(255,255,255,.22)"></i>Còn ${100-a}%<dd>${day}</dd></div></dl></div><p class="rhy el ${rw?'warn':'g'}">${rhy}</p>`;
const li=(ic,t,s,r)=>`<div class="li">${ic}<div><b class="el" style="display:block">${t}</b><p class="el">${s}</p></div>${r?`<span class="r">${r}</span>`:''}</div>`;
const heat=()=>HM.map(v=>`<i style="--h:${v/16*100}"></i>`).join('');
const CARD={
  tray:()=>`<div class="trg">${TRAY.filter(t=>!t.pin).map(tcell).join('')}</div><p class="ft">Kéo lên thanh để luôn hiện</p>`,
  ai:()=>`<h3>Hạn mức AI</h3>${lim('claude','Claude','Max',23,62,'làm mới 09:00 thứ 2','làm mới sau 1 giờ 10 phút',0,'đủ dùng tới thứ 2','còn khoảng 20% mỗi ngày tới lúc đó',0)}${lim('codex','Codex','Plus',8,31,'làm mới 21:40 thứ 4','làm mới sau 3 giờ 5 phút',0,'đủ dùng tới thứ 4','còn khoảng 15% mỗi ngày tới lúc đó',0)}
    <div class="who"><span class="lg">${logo('antigravity')}</span>Antigravity<span class="tag">Pro</span><span class="r g" style="font-size:14px;font-weight:500">Tuần 41%</span></div><p class="rhy one el warn">hết sau 3 ngày 10 giờ nếu giữ nhịp này</p><p class="ft">Claude Code, Codex và Antigravity báo lúc 14:02</p>`,
  github:()=>`<h3>GitHub</h3><div class="st"><div><b>1</b><span>chờ xem</span></div><div><b>2</b><span>PR mở</span></div><div><b>13</b><span>hôm nay</span></div></div><div class="heat">${heat()}</div>
    <h4>Chờ bạn xem</h4>${li('','Bo góc các ô trong bảng chính','du-an-web #41','12 phút')}<h4>PR của bạn</h4>${li('<i class="dot ok"></i>','Đọc hạn mức khi mở thẻ','pilune #12, CI đã qua','35 phút')}${li('<i class="dot bad"></i>','Đăng nhập bằng mã một lần','api-server #88, 2 test lỗi','1 giờ')}<div class="act auto"><button>Mở GitHub</button></div>`,
  agents:()=>`<h3>Agent trong T3 Code</h3><div class="li" style="padding-top:0"><span class="lg xl">${logo('codex')}</span><div><b class="el" style="display:block;font-size:16px">Thêm trang đăng nhập</b><p>du-an-web, chờ bạn duyệt một lệnh</p></div></div>
    <div class="act" style="margin:8px 0"><button class="go1">Mở trong T3 Code</button></div>
    <h4>Đang chạy</h4>${li(`<span class="lg claude">${logo('claude',1)}</span>`,'Sửa lỗi phiên hết hạn','api-server','4 phút')}<h4>Vừa xong</h4>${li(`<span class="lg">${logo('antigravity')}</span>`,'Viết test cho giỏ hàng','du-an-web, thêm 182 dòng, bớt 40','12 phút trước')}`,
  ports:()=>`<h3>Cổng dev</h3>${[['vite','5173','Vite','du-an-web',1],['fastapi','8000','FastAPI','api-server',1],['postgres','5432','Postgres','Docker'],['redis','6379','Redis','Docker']].map(a=>`<div class="li"><span class="lg dk">${logo(a[0])}</span><div><b>${a[1]}</b><p>${a[2]}, ${a[3]}</p></div>${a[4]?'<button class="sm">Mở</button>':''}<button class="sm sq1" data-ask="port" aria-label="Tắt cổng ${a[1]}">${f('dismiss')}</button></div>`).join('')}`,
  repo:()=>`<h3>Git</h3><div class="li" style="padding-top:0"><span class="lg xl dk">${k('branch')}</span><div><b style="font-size:16px">du-an-web</b><p>main, 3 file chưa commit, 2 commit chưa đẩy</p></div></div>
    ${[['src/pages/login.tsx','+64','−8'],['src/api/session.ts','+21','−13'],['package.json','+1','−0']].map(a=>`<div class="row"><span class="el">${a[0]}</span><span class="r ok">${a[1]}</span><span class="bad" style="width:26px;text-align:right">${a[2]}</span></div>`).join('')}
    <h4>Dự án khác</h4>${li('','api-server','feat/login, sạch','2 giờ')}${li('','pilune','main, sạch','hôm qua')}<div class="act"><button class="go1">Mở bằng VS Code</button><button>Mở Terminal</button></div>`,
  walls:()=>`<h3>Hình nền</h3><div class="ws">${WALLS.map(w=>`<button data-wall="${w.k}"><i style="background-image:url(${B(w.k+'-small')})"></i><b class="el">${w.t}</b><p class="el">${w.a}, ${w.y}</p></button>`).join('')}</div><p class="ft">Tranh CC0 của Bảo tàng Nghệ thuật Cleveland</p>`,
  quick:v=>CC[v||'main'](),
};

/* ---- Control Center ---- */
const more=(v,t)=>`<button class="mo" data-go="${v}">${t}${f('chevron-right')}</button>`;
const back=(v,t,x='')=>`<div class="bk"><button data-go="${v}" aria-label="Quay lại">${f('chevron-left')}</button><b>${t}</b>${x}</div>`;
const swt=(on,l)=>`<button class="swt" data-tg aria-pressed="${on}" aria-label="${l}"><i></i></button>`;
const sld=(ic,v,l,c='')=>`<span class="sl ${c}" style="--v:${v}">${ic?f(ic):''}<input type="range" value="${v}" aria-label="${l}"></span>`;
const rnd=(ic,on,l)=>`<button class="rn" data-tg aria-pressed="${on}" aria-label="${l}">${f(ic)}</button>`;
const net=(ic,on,t,sub,go)=>`<div class="nt">${rnd(ic,on,t)}<button ${go?`data-go="${go}"`:'tabindex="-1"'}><b class="el">${t}</b><p class="el">${sub}</p></button>${go?f('chevron-right'):''}</div>`;
const batt=(ic,v,l)=>`<span class="bt" title="${l}"><svg width="40" height="40"><circle cx="20" cy="20" r="17.5" fill="none" stroke="rgba(255,255,255,.16)" stroke-width="3.5"/><circle cx="20" cy="20" r="17.5" fill="none" stroke="${v<20?'var(--warn)':'var(--ac)'}" stroke-width="3.5" stroke-linecap="round" pathLength="100" stroke-dasharray="${v} 100" transform="rotate(-90 20 20)"/></svg>${f(ic)}<b>${v}</b></span>`;
const CC={
  main:()=>`<div class="ccg">
    <div class="md nets">${net('wifi-1',true,'Wi-Fi','Nhà 5G','wifi')}${net('bluetooth',true,'Bluetooth','2 thiết bị','bt')}${net('airplane',false,'Máy bay','Đang tắt')}</div>
    <div class="md awake">${rnd('drink-coffee',true,'Giữ máy thức')}<span><b>Giữ máy thức</b><p>Tới khi agent xong</p></span></div>
    <div class="two"><div class="md sqr">${rnd('alert-off',false,'Không làm phiền')}Yên lặng</div><div class="md sqr">${rnd('weather-moon',true,'Ánh sáng đêm')}Ánh đêm</div></div>
    <div class="md w2"><div class="hd">Màn hình${more('screen','Mở rộng')}</div><div class="ln">${sld('weather-sunny',72,'Độ sáng màn chính')}<span class="nm">Màn chính</span></div><div class="ln">${sld('weather-sunny',48,'Độ sáng màn phụ')}<span class="nm">Màn phụ</span></div></div>
    <div class="md w2"><div class="hd">Âm thanh${more('sound','Loa USB')}</div><div class="ln">${sld(spk(st.vol),st.vol,'Âm lượng')}${rnd('mic',true,'Micro')}</div></div>
    <div class="md"><div class="hd">Nguồn điện<span class="r" data-mode>Cân bằng</span></div><div class="sgm tall" data-anim>${[['leaf-one','Tiết kiệm'],['scales','Cân bằng'],['rocket','Hiệu suất']].map((a,i)=>`<button data-pick="${a[1]}" aria-pressed="${i==1}" aria-label="${a[1]}">${f(a[0])}</button>`).join('')}</div></div>
    <div class="md"><div class="hd">Pin<span class="r">3 giờ 40 phút</span></div><div class="bts">${batt('laptop',84,'Laptop')}${batt('headphones',70,'Tai nghe')}${batt('mouse',16,'Chuột')}</div></div>
    <div class="six w2">${[['screenshot','Chụp'],['clipboard','Kho tạm'],['settings','Cài đặt'],['lock-closed','Khóa'],['sleep','Ngủ'],['power','Tắt máy']].map(a=>`<button ${a[0]=='power'?'data-ask="off"':''}>${f(a[0])}${a[1]}</button>`).join('')}</div></div>`,
  wifi:()=>`${back('main','Wi-Fi',swt(true,'Bật Wi-Fi'))}<div class="md"><div class="li" style="padding-top:0"><span class="rn on">${f('wifi-1')}</span><div><b>Nhà 5G</b><p>Đã kết nối, có mật khẩu</p></div><button class="sm">Ngắt</button></div>
    <div class="kv"><span>Mật khẩu</span><b>••••••••</b><button class="sm sq1" aria-label="Hiện mật khẩu">${f('eye')}</button><button class="sm sq1" aria-label="Chép mật khẩu">${f('copy')}</button></div><div class="kv"><span>Địa chỉ IP</span><b>192.168.1.23</b><button class="sm sq1" aria-label="Chép địa chỉ IP">${f('copy')}</button></div><div class="kv"><span>Tải xuống</span><b>12,4 MB/s</b></div><div class="kv"><span>Tải lên</span><b>0,8 MB/s</b></div><div class="kv"><span>Thông tin chi tiết</span><span class="g" style="display:flex;font-size:14px">${f('chevron-down')}</span></div></div>
    <h4>Mạng khác</h4>${[['wifi-1','Nhà 2.4G',1],['wifi-2','Điện thoại',1],['wifi-3','Cafe Góc Phố',0]].map(a=>`<button class="op">${f(a[0])}<span>${a[1]}</span>${a[2]?`<span class="r g">${f('lock-closed')}</span>`:''}</button>`).join('')}`,
  bt:()=>`${back('main','Bluetooth',swt(true,'Bật Bluetooth'))}<h4 style="margin-top:0">Đang kết nối</h4>${[['headphones','Tai nghe',70],['mouse','Chuột',16]].map(a=>`<div class="li"><span class="rn on">${f(a[0])}</span><div><b>${a[1]}</b><p class="${a[2]<20?'warn':''}">Pin ${a[2]}%${a[2]<20?', sắp hết':''}</p></div><button class="sm">Ngắt</button></div>`).join('')}
    <h4>Đã ghép đôi</h4><div class="li"><span class="rn">${f('phone')}</span><div><b>Điện thoại</b><p>Chưa kết nối</p></div><button class="sm">Kết nối</button></div><div class="act"><button>Thêm thiết bị</button></div>`,
  sound:()=>`${back('main','Âm thanh')}<div class="ln" style="margin-bottom:12px">${sld(spk(st.vol),st.vol,'Âm lượng')}<span class="nm n1">${st.vol}</span></div>
    <h4>Phát ra</h4><div class="ops">${[['speaker-2','Loa USB',1],['headphones','Tai nghe',0],['laptop','Loa laptop',0],['desktop','Màn chính',0]].map(a=>`<button class="op" data-one aria-pressed="${!!a[2]}">${f(a[0])}<span>${a[1]}</span>${f('checkmark')}</button>`).join('')}</div>
    <h4>Từng ứng dụng</h4>${[['app-ytm','ytm-rs',80],['app-edge','Microsoft Edge',45],['app-discord','Discord',60],['app-t3','T3 Code',30]].map(a=>`<div class="mx">${logo(a[0])}<span class="el">${a[1]}</span>${sld('',a[2],'Âm lượng '+a[1],'thin')}<b class="n1">${a[2]}</b></div>`).join('')}
    <h4>Micro</h4><div class="mx">${rnd('mic',true,'Bật micro')}<span class="el">Micro USB</span>${sld('',75,'Độ nhạy micro','thin')}<b class="n1">75</b></div>`,
  screen:()=>`${back('main','Màn hình')}<div class="four">${[['laptop','Chỉ laptop'],['copy','Nhân đôi'],['desktop-arrow-right','Mở rộng'],['desktop','Chỉ màn rời']].map((a,i)=>`<button data-one aria-pressed="${i==2}">${f(a[0])}${a[1]}</button>`).join('')}</div>
    ${[['Màn chính','1920 × 1080',180,[60,120,180],72],['Màn phụ','1920 × 1080',60,[60],48]].map(m=>`<div class="md" style="margin-top:10px"><div class="hd"><b style="color:#fff;font-size:14px">${m[0]}</b><span class="r">${m[1]}</span></div><div class="ln">${sld('weather-sunny',m[4],'Độ sáng '+m[0])}</div>${m[3].length>1?`<div class="sgm" style="margin-top:10px">${m[3].map(h=>`<button data-pick aria-pressed="${h==m[2]}">${h} Hz</button>`).join('')}</div>`:''}</div>`).join('')}
    <div class="kv" style="margin-top:12px"><span>Nền tối cho ứng dụng</span>${swt(true,'Nền tối')}</div>`,
};

/* ---- Máy tính: CPU, GPU, RAM ---- */
const H={
  cpu:[14,17,13,20,24,19,15,12,16,22,27,21,18,14,11,15,19,23,20,17,13,16,21,38,46,41,29,22,19,18],
  gpu:[5,6,4,5,7,6,5,4,5,6,5,7,6,5,4,5,6,5,4,5,6,7,5,6,5,4,5,6,8,7],
  ram:[60,60,60,61,61,60,60,61,61,61,60,60,61,61,61,62,61,61,60,61,61,61,62,61,61,61,62,62,62,62],
};
const line=(a,w,h,top=100)=>a.map((v,i)=>`${i?'L':'M'}${(i*w/(a.length-1)).toFixed(1)} ${(h-1.5-Math.min(1,v/top)*(h-3)).toFixed(1)}`).join('');
const mini=(a,top)=>`<svg viewBox="0 0 67 20" width="100%" height="20" preserveAspectRatio="none"><path d="${line(a,67,20,top)}" fill="none" stroke="var(--ac)" stroke-width="2" stroke-linejoin="round" stroke-linecap="round" vector-effect="non-scaling-stroke"/></svg>`;
const plot=(a,l)=>`<div class="plot" role="img" aria-label="${l}"><svg viewBox="0 0 350 76" width="100%" height="76" preserveAspectRatio="none"><path d="M0 19H350M0 38H350M0 57H350" stroke="rgba(255,255,255,.07)" vector-effect="non-scaling-stroke"/><path d="${line(a,350,76)}L350 76L0 76Z" fill="color-mix(in srgb,var(--ac) 20%,transparent)"/><path d="${line(a,350,76)}" fill="none" stroke="var(--ac)" stroke-width="2" stroke-linejoin="round" vector-effect="non-scaling-stroke"/></svg></div><div class="ax"><span>60 giây trước</span><span>bây giờ</span></div>`;
const ram={p:61,use:9.4,cache:3.9,free:1.9,note:'Lần dọn lúc 13:20 lấy lại 1,2 GB, sau 60 giây còn 0,7 GB'},vi=v=>String(v.toFixed(1)).replace('.',',');
const peak=a=>Math.max(...a,14)*1.1;
const tabs=on=>`<h3>Máy tính</h3><div class="tb">${[['cpu','CPU','18%',on=='cpu'?'49°':'',peak(H.cpu)],['gpu','GPU','7%',on=='gpu'?'47°':'',peak(H.gpu)],['ram','RAM',`<i data-r="p">${ram.p}</i>%`,`<i data-r="use">${vi(ram.use)}</i> GB`,100]].map(a=>`<button data-go="${a[0]}" aria-pressed="${on==a[0]}"><span>${a[1]}<em>${a[3]}</em></span><b>${a[2]}</b>${mini(H[a[0]],a[4])}</button>`).join('')}<button type="button" aria-pressed="false"><span class="pr-t">Tiến trình</span><i class="m f-apps-list pr-i"></i><span class="pr-s">Xem</span></button></div>`;
const pr=(l,u)=>l.map(a=>`<div class="row">${logo(a[0])}<span class="el">${a[1]}</span><b class="r">${a[2]}${u}</b><span class="track"><i style="width:${a[3]}%"></i></span></div>`).join('');
const gpu=(n,s,v,t,mem,mp)=>`<div class="md gp"><div class="hd"><b style="color:#fff;font-size:14px">${n}</b><span class="r">${t}</span></div><p>${s}</p><div class="gl"><span>Xử lý</span><span class="track"><i style="width:${v}%"></i></span><b>${v}%</b></div><div class="gl"><span>Bộ nhớ</span><span class="track"><i style="width:${mp}%"></i></span><b>${mem}</b></div></div>`;
const zone=[['Bộ nhớ của app chạy nền','Đẩy phần ít dùng ra ngoài','3,1 GB',1],['Bộ đệm file của Windows','Nạp lại khi cần','640 MB',1],['File đang chờ ghi','Ghi xuống ổ đĩa ngay','',1],['Danh sách chờ, phần ít dùng','Windows cũng sẽ tự bỏ','1,7 GB',1],['Bộ đệm registry','','',1],['Gộp các trang trùng nhau','','',1],['Toàn bộ danh sách chờ','Có thể khựng khi mở lại app','7,6 GB',0,1],['Danh sách đã sửa','Có thể khựng vì phải ghi đĩa','110 MB',0,1]];
const PC={
  cpu:()=>`${plot(H.cpu,'CPU trong 60 giây qua, hiện 18%, cao nhất 46%')}<h4>16 luồng, 2,5 GHz</h4><div class="cr">${[34,12,28,9,22,6,18,41,15,8,26,11,7,19,5,13].map(v=>`<i style="--c:${v}%"></i>`).join('')}</div><h4>Dùng nhiều nhất</h4>${pr([['rust','cargo build',9.2,100],['app-t3','T3 Code',3.1,34],['app-edge','Microsoft Edge',1.8,20],['app-vscode','Visual Studio Code',1.2,13]].map(a=>[a[0],a[1],String(a[2]).replace('.',','),a[3]]),'%').replace('class="c i-rust"','class="m i-rust"')}`,
  gpu:()=>`<div style="display:grid;gap:10px;margin-top:10px">${gpu('GeForce RTX 3060','Màn chính, 180 Hz',7,'47°','1,9 / 6 GB',31.67)}${gpu('Radeon 680M','Màn phụ, 60 Hz',2,'46°','0,5 / 0,5 GB',92)}</div><h4>Dùng nhiều nhất</h4>${pr([['app-edge','Microsoft Edge','4',100],['app-t3','T3 Code','2',50],['app-discord','Discord','1',25]],'%')}`,
  ram:()=>`<div class="seg"><i data-w="use" style="flex:${ram.use} 1 0;background:var(--ac)"></i><i data-w="cache" style="flex:${ram.cache} 1 0;background:color-mix(in srgb,var(--ac) 40%,#000)"></i><i data-w="free" style="flex:${ram.free} 1 0;background:rgba(255,255,255,.2)"></i></div>
    <div class="key"><span><i style="background:var(--ac)"></i>Đang dùng <b data-r="use">${vi(ram.use)}</b></span><span><i style="background:color-mix(in srgb,var(--ac) 40%,#000)"></i>Để sẵn <b data-r="cache">${vi(ram.cache)}</b></span><span><i style="background:rgba(255,255,255,.2)"></i>Trống <b><i data-r="free">${vi(ram.free)}</i> GB</b></span></div>
    <h4>Dùng nhiều nhất</h4>${pr([['app-edge','Microsoft Edge','1,9 GB',100],['app-vscode','Visual Studio Code','1,4 GB',74],['app-t3','T3 Code','860 MB',44],['app-discord','Discord','410 MB',21]],'')}
    <div class="cl"><button class="go1" data-clean><span class="lbc">${f('broom')}Dọn RAM</span></button><button data-go="clean">Chọn vùng dọn${f('chevron-right')}</button></div><p class="ft"><span data-note>${ram.note}</span></p>`,
  clean:()=>`${back('ram','Dọn RAM')}${zone.map(z=>`<button class="zn" data-tg aria-pressed="${!!z[3]}"><i class="ck">${f('checkmark')}</i><span><b>${z[0]}</b>${z[1]?`<p class="${z[4]?'warn':''}">${z[1]}</p>`:''}</span><span class="r g">${z[2]}</span></button>`).join('')}
    <div class="kv au"><span><b>Tự dọn khi RAM vượt 90%</b><p>Bỏ qua hai vùng có thể khựng</p></span>${swt(false,'Tự dọn')}</div><div class="act"><button class="go1" data-clean>Dọn ngay</button></div><p class="ft">Trừ vùng đầu tiên, các vùng khác cần quyền quản trị</p>`,
};
const TAB=['cpu','gpu','ram'];
const body=v=>`<div class="bd">${PC[v]()}</div>`;
CARD.pc=(v='cpu')=>TAB.includes(v)?`${tabs(v)}<div class="bds">${body(v)}</div>`:PC[v]();
const root={quick:'main',pc:'cpu'};
const card=(n,v)=>`<div class="card ${n=='quick'?'cc':n=='tray'?'try':''}" data-c="${n}" data-v="${v||root[n]||''}">${CARD[n](v||undefined)}</div>`;
const RC=n=>n=='quick'?30:n=='sw'?28:22;
const nav=(c,to)=>{const n=c.dataset.c,from=c.dataset.v;if(from==to)return;
  if(TAB.includes(from)&&TAB.includes(to)){c.dataset.v=to;const tb=c.querySelector('.tb');pick(tb.querySelector(`[data-go=${to}]`),tb);swap(c.querySelector('.bds'),'.bd',body(to),TAB.indexOf(to)>TAB.indexOf(from)?'f':'b')}
  else swap(c.parentNode,'.card',card(n,to),to=='main'||from=='clean'?'b':'f')};
const clean=c=>{const b=c.querySelector('[data-clean]'),l=b.querySelector('.lbc');if(b.disabled)return;b.disabled=true;b.classList.add('busy');roll(l,`${f('broom')}Đang dọn`);
  later(()=>{b.classList.remove('busy');Object.assign(ram,{p:54,use:8.2,cache:5,free:2,note:'Vừa lấy lại 1,2 GB. Đo lại sau 60 giây'});
    for(const e of document.querySelectorAll('[data-r]'))count(e,ram[e.dataset.r],e.dataset.r=='p'?0:1);document.querySelectorAll('.seg [data-w]').forEach(e=>e.style.flex=`${ram[e.dataset.w]} 1 0`);document.querySelectorAll('.pt .meter i').forEach(e=>e.style.width=ram.p+'%');
    document.querySelectorAll('[data-note]').forEach(e=>roll(e,ram.note));roll(l,`${f('checkmark')}Đã dọn xong`);later(()=>{roll(l,`${f('broom')}Dọn RAM`,-1);b.disabled=false},1800)},1100)};

/* ---- viên thuốc ---- */
let run=0;
const tile=(ic,l,r,v,o='')=>`<button class="tile ${/w2/.test(o)?'w2':''}" data-do="${(o.match(/set|focus|stop/)||[''])[0]}"><span class="lb">${f(ic)}<span class="el">${l}</span>${r?`<span class="r">${r}</span>`:''}</span><span class="vl ${/no/.test(o)?'no':''}">${v}</span></button>`;
const spk=v=>v?v<40?'speaker-1':'speaker-2':'speaker-mute',mmss=t=>Math.floor(t/60)+':'+String(t%60).padStart(2,0);
const st={state:'clock',shape:'float',wall:'cole',card:null,view:null,sw:false,bg:'music',vol:50,label:'Nghỉ mắt',left:48,total:60};
const V={
  clock:()=>`<div class="s">Thứ 5, 24 tháng 12</div>`,
  music:()=>`<div class="s" style="width:288px"><i class="cov"></i><span class="el">Jeux de vagues</span><span class="eq r"><i></i><i></i><i></i><i></i></span></div>`,
  agent:()=>`<div class="s">${logo('codex')}<span>Codex chờ duyệt</span><span class="g">Thêm trang đăng nhập</span><button class="go">Mở</button></div>`,
  code:()=>`<div class="s" style="width:226px"><span class="bub">${f('key')}</span><b style="margin:auto;font-size:20px;font-weight:700;letter-spacing:.06em" class="otp">${[..."482 913"].map((c,i)=>`<span style="--i:${i}">${c==" "?"&nbsp;":c}</span>`).join("")}</b><svg width="18" height="18" style="margin-right:-3px"><circle cx="9" cy="9" r="7.5" fill="none" stroke="var(--info)" stroke-width="2.4" stroke-linecap="round" pathLength="100" stroke-dasharray="78 100" transform="rotate(-90 9 9)"/></svg></div>`,
  vol:()=>`<div class="s" style="width:226px">${f(spk(st.vol))}<span class="track" style="flex:1"><i style="width:${st.vol}%;background:#fff"></i></span><span class="num" style="width:24px;text-align:right">${st.vol}</span></div>`,
  done:()=>`<div class="s">${f('checkmark-circle')}${st.done||'Đã chép mã'}</div>`,
  timer:()=>`<div class="s" style="width:288px;color:var(--warn)">${f(st.label=='Tập trung'?'weather-moon':'timer')}<span class="el" style="color:#fff">${st.label}</span><span class="r num" data-left>${mmss(st.left)}</span></div><svg class="edge"><path d="M17 1.2H271a15.8 15.8 0 0 1 0 31.6H17a15.8 15.8 0 0 1 0-31.6Z" fill="none" stroke="var(--warn)" stroke-width="2.4" stroke-linecap="round" pathLength="100" stroke-dasharray="${st.left/st.total*100} 100"/></svg>`,
  ci:()=>`<div class="s">${logo('github',1)}<span>2 test lỗi</span><span class="g">api-server, nhánh feat/login</span><i class="dot bad"></i></div>`,
  event:()=>`<div class="s">${k('calendar')}Họp nhóm <span class="g">còn 30 phút</span><span class="g" style="font-weight:600;margin-left:6px">14:35</span></div>`,
  msg:()=>`<div class="s">${logo('app-discord')}Minh <span class="g">Tối nay 7 giờ nhé, mình đặt bàn rồi</span></div>`,
  drop:()=>`<div class="drop"><span>${f('stack')}</span><div><b style="font-size:16px">Thả 2 file vào kho tạm</b><p class="g">Kéo ra lại lúc nào cũng được</p></div></div>`,
  home:()=>`<div class="home"><header><div><h2>Chào buổi chiều, Hào</h2><p>Thứ 5, 24 tháng 12 · Họp nhóm lúc 14:35</p></div><span class="clock">14:05</span></header>
    <div class="now"><i class="cov"></i><div class="t"><b class="el">Jeux de vagues</b><p class="el">Claude Debussy</p><div class="seek">2:31<i></i>6:58</div></div><div class="ctl"><button aria-label="Bài trước">${f('rewind')}</button><button aria-label="Tạm dừng">${f('pause')}</button><button aria-label="Bài sau">${f('fast-forward')}</button></div></div>
    <div class="grid">
    ${tile('bot','Agent','1 chờ duyệt',`${logo('codex')}<span class="el">Thêm trang đăng nhập</span><span class="r g">du-an-web</span>`,'w2')}
    ${tile('branch','Dự án','3 file chưa commit',`<span class="el">du-an-web</span><span class="r g">main</span>`,'w2')}
    ${run?tile(st.label=='Tập trung'?'weather-moon':'timer',st.label,'Dừng',`<span data-tile>${mmss(st.left)}</span>`,'w2 stop'):tile('timer','Hẹn giờ','','Đặt một hẹn giờ','no set')+tile('weather-moon','Tập trung','','Bắt đầu một phiên','no focus')}
    ${tile('checkmark-circle','Việc cần làm','2 việc','<span class="el">Nộp báo cáo đồ án</span>')}${tile('alert','Thông báo','3 mới','<span class="el">Minh: Tối nay 7 giờ nhé</span>')}
    <div class="day"><span class="lb">${k('calendar')}Hôm nay<span class="r" style="display:flex">${f('arrow-maximize')}</span></span>
    <div class="wk">${[['T2',21,1],['T3',22,1],['T4',23,0],['T5',24,3],['T6',25,2],['T7',26,1],['CN',27,0]].map(d=>`<span class="${d[1]==24?'to':''}">${d[0]}<b>${d[1]}</b><u>${'<i></i>'.repeat(d[2])}</u></span>`).join('')}</div>
    <div class="ev">14:35<b>Họp nhóm</b></div><div class="ev">17:00<b>Nộp báo cáo đồ án</b></div><div class="ev">19:00<b>Ăn tối với Minh</b></div><div class="ev no">Thêm vào hôm nay, ví dụ: Nha sĩ 15:00</div></div></div></div>`,
  search:()=>startV(),
};
const RAD={vol:17,done:17,clock:17,music:17,agent:17,code:17,timer:17,ci:17,event:17,msg:17,drop:24,home:30,search:30};
const desk=$('#desk');
desk.innerHTML=`<div class="bar"><div class="cor trai">${isl('walls')}${isl('weather')}</div><div class="side l">${isl('repo')}${isl('pc')}${isl('ai')}</div><div class="pw"><div class="pill" id="pill" role="button" tabindex="0" aria-label="Viên thuốc"><div class="art"></div></div></div><div class="side r">${isl('apps')}${isl('github')}</div><div class="cor phai">${isl('quick')}</div></div><div id="lay"></div>`;
const pill=$('#pill'),lay=$('#lay');
/* Thiếu chỗ thì cụm kém quan trọng nhất ẩn trước, tính theo độ rộng pill sắp có. Cụm góc phải không bao giờ ẩn. */
const room=w=>{desk.toggleAttribute('data-idle',pill.dataset.s=='clock');const free=(desk.clientWidth-w)/2-14,all=[...desk.querySelectorAll('.bar .isl')],was=all.map(e=>e.classList.contains('gone')||e.classList.contains('off'));all.forEach(e=>{clearTimeout(e._h);e.classList.remove('gone','off')});
  for(const o of[['ai','pc','repo','weather','walls'],['quick','apps','github']]){let sum=14;for(const n of o){const e=desk.querySelector(`.bar .isl[data-card=${n}]`),d=e.offsetWidth+6,hide=n!='quick'&&sum+d>free;if(!hide)sum+=d;
    if(hide){e.classList.add('off');if(was[all.indexOf(e)])e.classList.add('gone');else e._h=later(()=>e.classList.add('gone'),130)}else if(was[all.indexOf(e)])play(e,'back',300)}}};
const size=v=>{const w=v.offsetWidth,g=v.offsetHeight;pill.classList.toggle('shrink',w*g<pill.offsetWidth*pill.offsetHeight);pill.style.width=w+'px';pill.style.height=g+'px';room(w)};
const radius=()=>{const r=RAD[pill.dataset.s];pill.style.setProperty('--rad',(st.shape=='notch'&&r==17?13:r)+'px')};
function show(s){pill.querySelectorAll('.v.out').forEach(e=>e.remove());const old=pill.querySelector('.v');if(old){old.classList.add('out');later(()=>old.remove(),200)}
  const v=document.createElement('div');v.className='v';v.innerHTML=V[s]();pill.append(v);pill.dataset.s=s;pill.classList.toggle('big',s=='home'||s=='search');
  if(s=='search')sv='home';size(v);arm(v);radius();if(s=='search')v.querySelector('input').focus({preventScroll:true});
}
const tick=()=>{if(--st.left<=0){clearInterval(run);run=0;st.bg='music';if(st.state=='timer')go({state:'music'});return}const t=mmss(st.left),e=pill.querySelector('.v:not(.out) [data-left]'),p=pill.querySelector('.v:not(.out) .edge path'),k=pill.querySelector('[data-tile]');if(e)digits(e,t);if(p)p.style.strokeDasharray=`${st.left/st.total*100} 100`;if(k)k.textContent=t};
const start=(label,s,tot=s)=>{clearInterval(run);Object.assign(st,{label,left:s,total:tot,bg:'timer'});run=setInterval(tick,1000)};

/* Thẻ mở ra từ chính cụm vừa bấm. Đang mở thẻ này mà bấm cụm khác thì khung trượt sang, không đóng rồi mở lại. */
let pop=null;const top0=()=>st.shape=='notch'?0:10;
const from=key=>{if(key=='tray'){const b=desk.querySelector('.phai .isl'),t=b.querySelector('.trb');return{l:b.parentNode.offsetLeft+t.offsetLeft,w:t.offsetWidth}}const b=key=='sw'?null:desk.querySelector(`.isl[data-card=${key}]`);return b&&b.offsetWidth?{l:b.offsetLeft+(b.closest('.cor')?.offsetLeft||0),w:b.offsetWidth}:{l:(desk.clientWidth-pill.offsetWidth)/2,w:pill.offsetWidth}};
const put=(e,g,now)=>{if(now)e.style.transition='none';for(const[a,p]of[['l','left'],['t','top'],['w','width'],['h','height']])if(a in g)e.style[p]=g[a]===''?'':g[a]+'px';if(g.r)e.style.setProperty('--rad',g.r+'px');if(now){void e.offsetWidth;e.style.transition=''}};
const goal=(key,w)=>{const o=from(key);return{l:Math.max(14,Math.min(desk.clientWidth-w-14,o.l+o.w/2-w/2)),t:top0()+42,w,r:RC(key)}};
const switcher=()=>`<div class="card swc"><div class="wins">${WIN.slice(0,desk.clientWidth<1400?4:5).map((w,i)=>`<div class="win ${i==1?'on':''}"><div class="shot">${w[2]}</div><div class="cap">${logo(w[0])}<div><b class="el">${w[1]}</b><p class="el">${w[3]}</p></div></div></div>`).join('')}</div><div class="hint">${f('search')}Gõ để tìm cửa sổ<span class="kbd r">Tab</span>tiếp<span class="kbd">1–9</span>nhảy tới<span class="kbd">Del</span>đóng</div></div>`;
function overlay(){const key=st.sw?'sw':st.card,id=key+'/'+(st.view||'');desk.querySelectorAll('.isl').forEach(b=>b.setAttribute('aria-expanded',b.dataset.card==st.card));desk.querySelector('.trb').setAttribute('aria-expanded',st.card=='tray');tip(0);menu(0);
  if(pop&&(!key||(pop.key=='sw')!=(key=='sw'))){const e=pop.el,o=from(pop.key);pop=null;put(e,{h:e.offsetHeight},1);e.classList.add('shut');put(e,{l:o.l,t:top0(),w:o.w,h:34,r:17});later(()=>e.remove(),330)}
  if(!key)return;
  if(!pop){const e=document.createElement('div');e.className='sf pop';e.innerHTML=key=='sw'?switcher():card(key,st.view);lay.append(e);const c=e.firstChild,w=c.offsetWidth,o=from(key),H=c.offsetHeight;c.classList.add('in');arm(c);
    put(e,{l:o.l,t:top0(),w:o.w,h:34,r:17},1);put(e,{...goal(key,w),h:H});pop={el:e,key,id};later(()=>{if(!e.matches('.shut')){c.classList.remove('in');if(!e._t)e.style.height=''}},720)}
  else if(pop.id!=id){const c=[...pop.el.querySelectorAll(':scope>.card')].pop(),g=goal(key,c.offsetWidth);
    if(pop.key==key)nav(c,st.view||root[key]);else{swap(pop.el,'.card',card(key,st.view),g.l>parseFloat(pop.el.style.left)?'f':'b')}
    put(pop.el,g);Object.assign(pop,{key,id})}
  lay.querySelectorAll('[data-wall]').forEach(q=>q.setAttribute('aria-pressed',q.dataset.wall==st.wall))}
const C=(t)=>`<s>${t}</s>`,WIN=[
  ['app-vscode','login.tsx, du-an-web',`<pre><em>// Đăng nhập bằng mã một lần</em>
${C('import')} { useState } ${C('from')} <q>"react"</q>;
${C('import')} { z } ${C('from')} <q>"zod"</q>;
${C('import')} { sendCode, verify } ${C('from')} <q>"../api/session"</q>;

${C('const')} Email = z.string().email(<q>"Email chưa đúng"</q>);

${C('export function')} Login() {
  ${C('const')} [email, setEmail] = useState(<q>""</q>);
  ${C('const')} [step, setStep] = useState(<q>"email"</q>);

  ${C('async function')} submit(e) {
    e.preventDefault();
    ${C('const')} ok = Email.safeParse(email);
    ${C('if')} (!ok.success) ${C('return')} setError(ok.error);
    ${C('await')} sendCode(email);
    setStep(<q>"code"</q>);
  }</pre>`,'Visual Studio Code'],
  ['app-t3','Thêm trang đăng nhập',`<pre style="font-family:Hanken;font-size:6.2px;padding:12px 60px;white-space:pre-wrap;color:#ddd">Thêm trang đăng nhập bằng mã một lần cho du-an-web.

<em style="color:#999">Đã đọc 6 file, sửa 3 file</em>

Trang đăng nhập đã có hai bước: nhập email rồi nhập mã. Phần kiểm tra email dùng zod nên cần cài thêm một gói.

<q>npm install zod</q>

Đang chờ bạn cho phép chạy lệnh này.</pre>`,'T3 Code'],
  ['app-terminal','npm run dev',`<pre>PS E:\\du-an-web> npm run dev

  <s>VITE</s> v7.2.4  ready in 312 ms

  ➜  Local:   <s>http://localhost:5173/</s>
  ➜  Network: use --host to expose

<em>14:01:22</em> [vite] hmr update /src/pages/login.tsx
<em>14:01:40</em> [vite] hmr update /src/pages/login.tsx
<em>14:03:05</em> [vite] hmr update /src/api/session.ts</pre>`,'Terminal'],
  ['app-edge','Cleveland Museum of Art',`<div style="position:absolute;inset:0;background:url(${B('pourville-small')}) center/cover"></div>`,'Microsoft Edge'],
  ['app-ytm','Jeux de vagues',`<div class="ctr">${logo('app-ytm')}</div>`,'ytm-rs, thu nhỏ']];

/* ---- dựng trang ---- */
const NAMES={clock:'Rảnh',music:'Nhạc',agent:'Agent chờ duyệt',code:'Mã đăng nhập',timer:'Hẹn giờ',ci:'CI lỗi',home:'Bảng chính',search:'Start',sw:'Alt+Tab'};
$('#tools').innerHTML=`<div>${Object.entries({float:'Nổi',notch:'Notch'}).map(([v,n])=>`<button data-shape-to="${v}">${n}</button>`).join('')}</div><div>${Object.entries(NAMES).map(([v,n])=>`<button data-to="${v}">${n}</button>`).join('')}</div><div>${['quick','tray','pc','agents','ports'].map(n=>`<button data-open="${n}">${T[n]}</button>`).join('')}</div>`;
let shown;
const wait=on=>{pill.toggleAttribute('data-wait',!!on);desk.querySelector('[data-app=app-t3]').classList.toggle('att',!!on)};
const all=()=>{paint($('#stage'),st.wall);if(shown!=st.wall){const e=document.createElement('div');e.className='bg';e.style.backgroundImage=`url(${B(st.wall)})`;const o=[...desk.querySelectorAll('.bg')];desk.prepend(e);if(o.length){o.forEach(x=>x.before(e));o.at(-1).after(e);e.classList.add('fade');later(()=>o.forEach(x=>x.remove()),650)}shown=st.wall}
  desk.querySelector('.wt').style.backgroundImage=`url(${B(st.wall+'-small')})`;desk.dataset.shape=st.shape;
  document.querySelectorAll('[data-shape-to]').forEach(b=>b.setAttribute('aria-pressed',b.dataset.shapeTo==st.shape));document.querySelectorAll('[data-to]').forEach(b=>b.setAttribute('aria-pressed',st.sw?b.dataset.to=='sw':b.dataset.to==st.state));document.querySelectorAll('[data-open]').forEach(b=>b.setAttribute('aria-pressed',b.dataset.open==st.card))};
let bgT;const NEWS=/agent|code|ci|vol|done/;
const go=o=>{const s0=st.state,h0=st.shape;Object.assign(st,o);if(/^(clock|music|timer)$/.test(st.state))st.bg=st.state;if(st.state=='timer'&&!run)start('Nghỉ mắt',48,60);
  clearTimeout(bgT);if(!RM&&st.state!=s0){const ms={agent:10000,vol:1300,done:1300}[st.state];if(ms)bgT=setTimeout(()=>{if(st.state=='agent')wait(1);go({state:st.bg})},ms)}
  all();if(!st.card)st.view=null;if(st.state!=s0||!pill.dataset.s)show(st.state);if(st.shape!=h0)radius();overlay()};
let last=0;const fit=()=>{const c=$('#stage').clientWidth;if(!c||c==last)return;last=c;const w=Math.min(1920,Math.max(1270,c)),h=Math.max(864,Math.round(w*9/16));desk.style.width=w+'px';desk.style.height=h+'px';desk.style.zoom=c/w;desk.dataset.w=w<1450?'s':w<1720?'m':'l';const n=c<600?1:c<860?2:Math.floor((c+12)/436);document.documentElement.style.setProperty('--bz',c<860?Math.min(1,((c-12*(n-1))/n-24)/380):1);const wl=$('#wall'),bs=[...wl.querySelectorAll('.board')].sort((a,b)=>a.dataset.n-b.dataset.n);wl.innerHTML='<div></div>'.repeat(n);for(const b of bs){[...wl.children].reduce((a,x)=>x.offsetHeight<a.offsetHeight?x:a).append(b)}
  room(pill.offsetWidth);if(pop){put(pop.el,goal(pop.key,pop.el.firstChild.offsetWidth),1)}else overlay()};
document.addEventListener('click',e=>{const t=e.target,q=s=>t.closest(s);let b;if(Date.now()-eaten<60)return;if(startClick(q,e))return;
  if(b=q('.card [data-go]')){const c=q('.card');if(pop&&pop.el.contains(c)){st.view=b.dataset.go;pop.id=pop.key+'/'+st.view}return nav(c,b.dataset.go)}
  if(b=q('[data-clean]')){let c=q('.card');if(c.dataset.v=='clean'){const s=c.parentNode;if(pop&&pop.el==s){st.view='ram';pop.id='pc/ram'}nav(c,'ram');c=[...s.children].at(-1);return later(()=>clean(c),320)}return clean(c)}
  if(b=q('[data-tg]')){const on=b.getAttribute('aria-pressed')!='true';b.setAttribute('aria-pressed',on);play(b.querySelector('.m'),'bop');const m=b.querySelector('.f-mic,.f-mic-off');if(m)m.className='m bop f-'+(on?'mic':'mic-off');
    const p=b.closest('.nt,.awake')?.querySelector('p');if(p){p.dataset.on??=p.textContent=='Đang tắt'?'Đã tắt mọi sóng':p.textContent;roll(p,on?p.dataset.on:'Đang tắt',on?1:-1)}
    if(on&&b.getAttribute('aria-label')=='Máy bay')b.closest('.nets').querySelectorAll('.rn[aria-pressed=true]').forEach(x=>x!=b&&x.click());
    {const L=b.getAttribute('aria-label'),e=desk.querySelector('.net .m');if(pop?.el.contains(b)&&/^(Wi-Fi|Bật Wi-Fi|Máy bay)$/.test(L)){e.className='m f-'+(L=='Máy bay'&&on?'airplane':on&&L!='Máy bay'?'wifi-1':'wifi-off');play(e,'bop')}}
    return}
  if(b=q('[data-one],[data-pick]')){const box=b.parentNode,all=[...box.querySelectorAll('[aria-pressed]')],d=all.indexOf(b)-all.findIndex(o=>o.getAttribute('aria-pressed')=='true');if(!d)return;pick(b,box);if('anim'in box.dataset)play(b.querySelector('.m'),'act1');const m=b.closest('.md')?.querySelector('[data-mode]');if(m&&b.dataset.pick)roll(m,b.dataset.pick,d>0?1:-1);return}
  if(b=q('.win')){b.parentNode.querySelector('.on').classList.remove('on');b.classList.add('on');return ind(b.parentNode)}
  if(b=q('[data-ask]')){if(b.matches('.ask')){clearTimeout(b._t);b.classList.remove('ask');b.innerHTML=b._h;return b.dataset.ask=='port'?b.closest('.li').animate({opacity:[1,0],height:[b.closest('.li').offsetHeight+'px','0px'],padding:['7px 0','0']},{duration:220,easing:'ease-in'}).onfinish=e=>b.closest('.li')?.remove():0}b._h=b.innerHTML;b.classList.add('ask');b.innerHTML=b.dataset.ask=='port'?f('checkmark'):f('power')+(/\?$/.test(b.dataset.ask)?b.dataset.ask:'Bấm lại');b._t=setTimeout(()=>{if(b.matches('.ask')){b.classList.remove('ask');b.innerHTML=b._h}},3000);return}
  if(b=q('[data-shape-to]'))return go({shape:b.dataset.shapeTo});
  if(b=q('[data-to]'))return b.dataset.to=='sw'?go({sw:!st.sw,card:null,state:'clock'}):go({state:b.dataset.to,sw:false,card:null});
  if(b=q('[data-open]'))return go({view:null,card:st.card==b.dataset.open?null:b.dataset.open,sw:false,state:st.state=='home'?st.bg:st.state});
  if(b=q('[data-wall]'))return go({wall:b.dataset.wall});
  if(!q('#desk'))return;
  if(b=q('[data-m]')){const id=b.dataset.id,m=b.dataset.m;menu(0);if(m=='vi'||m=='en'){if((tray(id).ic=='t-v')!=(m=='vi'))trayClick(id)}else if(m=='open')trayClick(id);else if(m=='quit'){TRAY.splice(TRAY.indexOf(tray(id)),1);drawTray()}return}
  if(menuEl&&!q('.mnu'))return menu(0);
  if((b=q('#desk [data-tr]')))return trayClick(b.dataset.tr);
  if(b=q('#desk [data-tray]'))return go({card:st.card=='tray'?null:'tray',view:null,sw:false,state:/home|search/.test(st.state)?st.bg:st.state});
  if(b=q('[data-app]')){if(b.dataset.app=='windows11')return go({state:st.state=='search'?st.bg:'search',card:null,sw:false});desk.querySelector('.apps .cur')?.classList.remove('cur');b.classList.add('on','cur');if(b.dataset.app=='app-t3')wait(0);return}
  if(b=q('[data-do]:not([data-do=""])')){const w=b.dataset.do;if(w=='set'){b.dataset.do='';b.querySelector('.vl').outerHTML='<span class="chips">'+[5,10,25].map(m=>`<button data-min="${m}">${m} phút</button>`).join('')+'</span>';b.outerHTML=b.outerHTML.replace(/^<button/,'<div').replace(/<\/button>$/,'</div>');return}
    if(w=='focus'){start('Tập trung',1500);return go({state:'timer'})}clearInterval(run);run=0;st.bg='music';return show('home')}
  if(b=q('[data-min]')){start('Hẹn giờ',b.dataset.min*60);return go({state:'timer'})}
  if(b=q('.isl[data-card]')){const c=b.dataset.card;return c=='apps'?0:CARD[c]?go({card:st.card==c&&(!q('.pt')||st.view==q('.pt').dataset.pt)?null:c,view:q('.pt')?.dataset.pt,sw:false,state:/home|search/.test(st.state)?st.bg:st.state}):0}
  if(q('#pill')){hov=0;clearTimeout(ht);if(st.state=='code'){st.done='Đã chép mã';return go({state:'done'})}if(st.state=='agent'||st.state=='ci'){wait(0);return go({state:st.bg})}return /home|search/.test(st.state)?0:go({state:'home',card:null,sw:false})}
  if(!q('.pop'))go({state:/home|search/.test(st.state)?st.bg:st.state,card:null,sw:false})});
document.addEventListener('input',e=>{const s=e.target.closest('.sl');if(!s)return;const v=+e.target.value;s.style.setProperty('--v',v);const n=s.parentNode.querySelector('.n1');if(n)n.textContent=v;
  const m=s.querySelector('[class*=f-speaker]'),c=spk(v);if(e.target.getAttribute('aria-label')=='Âm lượng'&&pop?.el.contains(s))st.vol=v;if(m&&!m.classList.contains('f-'+c)){m.className='m f-'+c;play(m,'bop');if(pop?.el.contains(m)){const e=desk.querySelector('.spk .m');e.className=m.className;play(e,'bop')}}});
/* Kéo thanh thì bám sát tay, bấm nhảy thì trượt tới bằng lò xo. Thanh chọn cũng kéo qua lại được. */
document.addEventListener('pointermove',e=>{if(!e.buttons)return;const s=e.target.closest?.('.sl');if(s)s.classList.add('drag');const g=e.target.closest?.('.sgm [data-pick]');if(g&&g.getAttribute('aria-pressed')!='true')g.click()});
/* ---- khay hệ thống ---- */
const tray=id=>TRAY.find(t=>t.id==id);
const drawTray=()=>{desk.querySelector('.pins').innerHTML=pins();const g=lay.querySelector('.pop:not(.shut) .trg');if(g){const n=TRAY.filter(t=>!t.pin);g.innerHTML=n.map(tcell).join('');g.classList.toggle('none',!n.length)}room(parseFloat(pill.style.width));if(pop?.key=='tray')put(pop.el,goal('tray',pop.el.firstChild.offsetWidth))};
const setTray=(id,o)=>{Object.assign(tray(id),o);document.querySelectorAll(`#desk [data-tr=${id}]`).forEach(e=>{e.outerHTML=tcell(tray(id))});document.querySelectorAll(`#desk [data-tr=${id}] i`).forEach(i=>play(i,'bop'))};
const openApp=(logoName)=>{const a=desk.querySelector('.apps');a.querySelector('.cur')?.classList.remove('cur');let e=a.querySelector(`[data-app=${logoName}]`);if(!e){a.insertAdjacentHTML('beforeend',`<span role="button" class="on" data-app="${logoName}">${logo(logoName)}</span>`);e=a.lastElementChild;play(e.firstChild,'bop');room(parseFloat(pill.style.width))}e.classList.add('on','cur')};
const trayClick=id=>{const t=tray(id);if(id=='unikey')return setTray(id,t.ic=='t-v'?{ic:'t-e',tip:'UniKey: tiếng Anh'}:{ic:'t-v',tip:'UniKey: tiếng Việt'});
  document.querySelectorAll(`#desk [data-tr=${id}] i`).forEach(i=>play(i,'bop'));if(/^i-app/.test(t.ic))openApp(t.ic.slice(2));if(id!='usb')go({card:null})};
let tipT,tipOn=0;
const tip=e=>{clearTimeout(tipT);lay.querySelector('.tip')?.remove();if(!e||menuEl)return;const show=()=>{tipOn=Date.now();const d=document.createElement('div');d.className='tip';d.textContent=e.getAttribute('aria-label');lay.append(d);const z=desk.getBoundingClientRect(),k=z.width/desk.clientWidth,q=e.getBoundingClientRect(),x=(q.left+q.width/2-z.left)/k;d.style.left=Math.max(10,Math.min(desk.clientWidth-d.offsetWidth-10,x-d.offsetWidth/2))+'px';d.style.top=(q.bottom-z.top)/k+6+'px'};Date.now()-tipOn<600?show():tipT=setTimeout(show,380)};
/* Menu này mô phỏng menu của chính app, nên mang kiểu của Windows chứ không phải của Pilune. */
let menuEl=null;
const menu=(id,x,y)=>{menuEl?.remove();menuEl=null;if(!id)return;tip(0);const t=tray(id),L={unikey:[['vi','Tiếng Việt',t.ic=='t-v'],['en','Tiếng Anh',t.ic=='t-e'],0,['','Bảng điều khiển'],['quit','Kết thúc']],usb:[['','Tháo USB SanDisk']]}[id]||[['open','Mở '+t.tip.split(':')[0]],['','Cài đặt'],0,['quit','Thoát']];
  menuEl=document.createElement('div');menuEl.className='mnu';menuEl.innerHTML=L.map(a=>a?`<button data-m="${a[0]}" data-id="${id}">${a[2]?f('checkmark'):'<i></i>'}${a[1]}</button>`:'<hr>').join('');lay.append(menuEl);menuEl.style.left=Math.max(8,Math.min(desk.clientWidth-menuEl.offsetWidth-8,x))+'px';menuEl.style.top=y+'px'};
const at=e=>{const z=desk.getBoundingClientRect(),k=z.width/desk.clientWidth;return[(e.clientX-z.left)/k,(e.clientY-z.top)/k]};
desk.addEventListener('contextmenu',e=>{const c=e.target.closest('[data-tr]');if(c||e.target.closest('.phai,.pop'))e.preventDefault();if(c)menu(c.dataset.tr,...at(e))});
desk.addEventListener('pointerover',e=>{const c=e.target.closest('[data-tr]');if(!c||!c.contains(e.relatedTarget))tip(drag?.on?0:c)});
/* Kéo: lên thanh thì ghim, ra khỏi thanh thì bỏ ghim, thả lên icon khác thì đổi thứ tự. */
let drag=null,eaten=0;
desk.addEventListener('pointerdown',e=>{const c=e.target.closest('[data-tr]');if(c&&e.button==0)drag={id:c.dataset.tr,x:e.clientX,y:e.clientY,pin:!!c.closest('.pins')}});
document.addEventListener('pointermove',e=>{if(!drag)return;if(!drag.on){if(Math.hypot(e.clientX-drag.x,e.clientY-drag.y)<6)return;tip(0);menu(0);const g=document.createElement('div');g.className='gho';g.innerHTML=tcell(tray(drag.id));lay.append(g);drag.on=g;desk.querySelectorAll(`[data-tr=${drag.id}]`).forEach(x=>x!=g.firstChild&&x.classList.add('lift'))}
  const[x,y]=at(e);drag.on.style.translate=`${x-20}px ${y-20}px`;desk.querySelector('.phai .isl').classList.toggle('drop',!drag.pin&&y<52&&x>desk.clientWidth*.6)});
document.addEventListener('pointerup',e=>{const d=drag;drag=null;if(!d?.on)return;eaten=Date.now();const[x,y]=at(e);d.on.remove();desk.querySelector('.phai .isl').classList.remove('drop');const t=tray(d.id),bar=y<52&&x>desk.clientWidth*.6,over=document.elementFromPoint(e.clientX,e.clientY)?.closest('[data-tr]')?.dataset.tr;t.pin=bar;if(over&&over!=d.id&&tray(over).pin==t.pin){const a=TRAY.indexOf(t),b=TRAY.indexOf(tray(over));TRAY.splice(a,1);TRAY.splice(b,0,t)}drawTray();desk.querySelectorAll(`[data-tr=${d.id}] i`).forEach(i=>play(i,'bop'))});

/* Rê chuột vào pill 250 ms thì mở, rời 500 ms thì đóng. Bấm thì giữ mở. Tin báo thì không mở, để còn kịp bấm. */
let hov=0,ht;
pill.addEventListener('pointerenter',()=>{clearTimeout(ht);if(!NEWS.test(st.state)&&!pill.matches('.big')&&!st.card&&!st.sw)ht=setTimeout(()=>{hov=1;go({state:'home'})},250)});
pill.addEventListener('pointerleave',()=>{clearTimeout(ht);if(hov)ht=setTimeout(()=>{if(hov&&st.state=='home'){hov=0;go({state:st.bg})}},500)});
/* Cuộn trên cụm góc phải để chỉnh âm lượng, như taskbar Windows 11. */
desk.querySelector('.phai .isl').addEventListener('wheel',e=>{e.preventDefault();st.vol=Math.max(0,Math.min(100,st.vol-Math.sign(e.deltaY)*2));const i=desk.querySelector('#lay [aria-label="Âm lượng"]'),b=desk.querySelector('.spk .m');b.className='m f-'+spk(st.vol);
  if(i){i.value=st.vol;return i.dispatchEvent(new Event('input',{bubbles:true}))}if(st.state=='vol'){const v=pill.querySelector('.v:not(.out)');v.querySelector('.track i').style.width=st.vol+'%';v.querySelector('.num').textContent=st.vol;v.querySelector('.m').className=b.className;clearTimeout(bgT);bgT=setTimeout(()=>go({state:st.bg}),1300)}else if(!pill.matches('.big'))go({state:'vol'})},{passive:false});
document.addEventListener('pointerup',()=>document.querySelectorAll('.sl.drag').forEach(s=>s.classList.remove('drag')));
document.addEventListener('keydown',e=>{if(startKey(e))return;const foc=document.activeElement?.closest?.('#desk [data-tr],#desk [data-tray]');if(e.key=='Escape'&&menuEl)return menu(0);if(st.card=='tray'&&/^Arrow/.test(e.key)){const c=[...lay.querySelectorAll('.trg .tc')],i=c.indexOf(foc);e.preventDefault();return c[Math.max(0,Math.min(c.length-1,i<0?0:i+{ArrowRight:1,ArrowLeft:-1,ArrowDown:5,ArrowUp:-5}[e.key]))]?.focus()}if(foc&&(e.key=='Enter'||e.key==' ')){e.preventDefault();return foc.click()}if(foc?.dataset.tr&&(e.key=='ContextMenu'||e.key=='F10'&&e.shiftKey)){e.preventDefault();const z=foc.getBoundingClientRect();return menu(foc.dataset.tr,...at({clientX:z.left,clientY:z.bottom}))}const L=$('#desk .wins'),k={ArrowRight:1,ArrowDown:1,Tab:1,ArrowLeft:-1,ArrowUp:-1}[e.key];if(L&&k){e.preventDefault();const a=[...L.children].filter(x=>!x.matches('.ind')),i=a.findIndex(x=>x.matches('.on'));return a[(i+k+a.length)%a.length].click()}
  if(e.key=='Escape')go({state:/home|search/.test(st.state)?st.bg:st.state,card:null,sw:false});if((e.key=='Enter'||e.key==' ')&&e.target==pill){e.preventDefault();go({state:'home'})}});
paint($('#strip'),'cole');$('#strip').style.backgroundImage=`url(${B('cole')})`;
$('#strip').innerHTML=['clock','music','agent','code','timer','ci','event','msg','drop'].map(s=>`<div class="pill" data-pv="${s}" style="--rad:${RAD[s]}px"><div style="position:relative">${V[s]()}</div></div>`).join('');
$('#wall').innerHTML=[['quick','pourville'],['tray','bierstadt'],['quick','agapanthus','sound'],['quick','cole','wifi'],['quick','bierstadt','screen'],['pc','gogh','cpu'],['pc','pissarro','gpu'],['pc','cole','ram'],['pc','pourville','clean'],['agents','cole'],['ai','pourville'],['github','pissarro'],['repo','bierstadt'],['ports','agapanthus'],['walls','cole']].map(([n,w,v],i)=>`<div class="board pl" data-n="${i}" data-bg="${w}">${isl(n).replace('data-card','data-x')}<div class="sf" style="--rad:${RC(n)}px">${card(n,v)}</div></div>`).join('');
document.querySelectorAll('[data-bg]').forEach(b=>{paint(b,b.dataset.bg);b.style.backgroundImage=`url(${B(b.dataset.bg)})`;b.style.zoom='var(--bz)';const t=b.querySelector('.wt');if(t)t.style.backgroundImage=`url(${B(b.dataset.bg+'-small')})`});
paint($('#logos'),'bierstadt');$('#logos').style.backgroundImage=`url(${B('bierstadt')})`;
$('#logos').innerHTML=[['openai','ChatGPT',1],['codex','Codex'],['claude','Claude'],['claudecode','Claude Code'],['gemini','Gemini'],['antigravity','Antigravity'],['copilot','Copilot',1],['cursor','Cursor',1],['opencode','OpenCode',1],['grok','Grok',1],['deepseek','DeepSeek'],['ollama','Ollama',1],['kiro','Kiro'],['github','GitHub',1],['git','Git'],['docker','Docker'],['postgres','Postgres'],['redis','Redis'],['vite','Vite'],['node','Node.js'],['python','Python'],['rust','Rust',1],['fastapi','FastAPI'],['powershell','PowerShell'],['app-t3','T3 Code'],['app-vscode','VS Code'],['app-edge','Edge'],['app-terminal','Terminal'],['app-ytm','ytm-rs'],['app-spotify','Spotify'],['app-discord','Discord']].map(a=>`<span class="isl">${logo(a[0],a[2])}${a[1]}</span>`).join('');
fit();go(window.START||(location.hash?JSON.parse(decodeURIComponent(location.hash.slice(1))):{state:"home"}));document.fonts?.ready.then(()=>{size(pill.querySelector('.v:not(.out)'));last=0;fit();arm(document)});new ResizeObserver(fit).observe($('#stage'));
