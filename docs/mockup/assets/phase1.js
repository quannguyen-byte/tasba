/* Những trạng thái của Đợt 1: bỏ các cụm và ô thuộc đợt sau, thêm các trang con của bảng chính.
   Mở bằng index.html?d1=<tên>, ví dụ ?d1=viec. Danh sách tên nằm ở D1.ten. */
(()=>{
const G='<style>.bar .isl[data-card=walls],.bar .isl[data-card=weather],.bar .isl[data-card=repo],.bar .isl[data-card=github]{display:none!important}'
+'.pg{padding-bottom:18px}.pg .bk{height:62px;margin:0 0 2px}.pg .bk>.r{margin-left:auto;font-size:14px;font-weight:500;color:var(--g)}.pg h4{margin:16px 0 7px;font-size:13px;font-weight:600;color:var(--g)}.pg .li{padding:8px 0}'
+'.vong{position:relative;width:148px;height:148px;margin:6px auto 16px}.vong svg{display:block}.vong div{position:absolute;inset:0;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:2px}.vong b{font-size:27px;font-weight:700;letter-spacing:-.01em}.vong span{font-size:13px;color:var(--g)}'
+'.ba{display:grid;grid-template-columns:repeat(3,1fr);gap:10px}.ba button{height:69px;border-radius:17px;background:var(--tile);text-align:center;font-size:13px;font-weight:600;color:var(--g)}.ba b{display:block;font-size:20px;font-weight:650;color:#fff}'
+'.nhap{display:flex;align-items:center;gap:10px;height:44px;border-radius:14px;background:var(--tile);padding:0 14px;margin-top:10px;font-size:14px;color:var(--g)}.nhap .m{font-size:16px}'
+'.vc{display:flex;align-items:center;gap:12px;height:44px;border-radius:14px;padding:0 8px 0 12px;font-size:14px;font-weight:600}.vc:hover,.vc.re{background:var(--tile)}.vc i.o{width:20px;height:20px;border-radius:50%;box-shadow:inset 0 0 0 2px rgba(255,255,255,.45);display:grid;place-items:center;flex:none}.vc.xong{color:var(--g);font-weight:500;text-decoration:line-through}.vc.xong i.o{background:var(--ac);box-shadow:none;color:#000}.vc.xong i.o .m{font-size:13px}.vc .x{margin-left:auto;width:28px;height:28px;display:grid;place-items:center;color:var(--g)}.vc .x .m{font-size:14px}'
+'.xt{display:flex;padding:5px 6px 6px}.xc{width:234px;box-sizing:border-box;padding:5px 7px 7px;display:grid;gap:5px}.xd{display:flex;align-items:center;gap:8px;height:28px;padding-left:3px;font-size:13px;font-weight:600}.xd .el{flex:1}.xd .x{width:28px;height:28px;display:grid;place-items:center;color:var(--g)}.xd .x .m{font-size:12px}.xh{height:136px;border-radius:12px;background:#111;display:grid;place-items:center}'
+'.mnu.own.app{width:272px;line-height:1.25}.mnu.own .mh{display:flex;align-items:center;gap:10px;height:34px;padding:0 10px}.mnu.own .mh .c{width:20px;height:20px;font-size:20px;flex:none}.mnu.own button.mw{height:32px;font-size:13.5px;font-weight:500}.mnu.own button.mw.on{font-weight:600}.mnu.own button.mw .m{width:15px;height:15px;font-size:15px}.mnu.own button.mw.on .m{color:#fff}.mnu.own button.bad,.mnu.own button.bad .m{color:var(--bad)}'
+'</style>';
document.head.insertAdjacentHTML('beforeend',G);
const bk=(t,r='')=>`<div class="bk"><button aria-label="Quay lại">${f('chevron-left')}</button><b>${t}</b>${r?`<span class="r">${r}</span>`:''}</div>`;
const pg=h=>`<div class="home pg">${h}</div>`;
const vong=(p,a,b)=>`<div class="vong"><svg width="148" height="148"><circle cx="74" cy="74" r="68" fill="none" stroke="rgba(255,255,255,.14)" stroke-width="9"/><circle cx="74" cy="74" r="68" fill="none" stroke="var(--ac)" stroke-width="9" stroke-linecap="round" pathLength="100" stroke-dasharray="${p} 100" transform="rotate(-90 74 74)"/></svg><div><b>${a}</b><span>${b}</span></div></div>`;
const viec=(t,x,re)=>`<div class="vc ${x?'xong':''} ${re?'re':''}"><i class="o">${x?f('checkmark'):''}</i><span class="el">${t}</span>${re?`<span class="x">${f('dismiss')}</span>`:''}</div>`;
const nhac=V.home().match(/<div class="now">.*?<\/button><\/div><\/div>/s)[0];
const dau='<header><div><h2>Chào buổi chiều, Hào</h2><p>Thứ 5, 24 tháng 12</p></div><span class="clock">14:05</span></header>';
const nha=(co,gio)=>`<div class="home">${dau}${co?nhac:''}<div class="grid">
${tile('bot','Agent','1 chờ duyệt',`${logo('codex')}<span class="el">Thêm trang đăng nhập</span><span class="r g">du-an-web</span>`,'w2')}
${tile('data-usage','Hạn mức AI','Claude, 5 giờ',`${logo('claude')}<span class="el">Đã dùng 62%</span><span class="r g">làm mới lúc 15:15</span>`,'w2')}
${gio?tile('timer','Hẹn giờ','Dừng','0:48','w2'):tile('timer','Hẹn giờ','','Đặt một hẹn giờ','no')+tile('weather-moon','Tập trung','','Bắt đầu một phiên','no')}
${tile('checkmark-circle','Việc cần làm','2 việc','<span class="el">Nộp báo cáo đồ án</span>')}${tile('alert','Thông báo','3 mới','<span class="el">Minh: Tối nay 7 giờ nhé</span>')}</div></div>`;
const P={
  nha:()=>nha(1), nhaimlang:()=>nha(0), nhagio:()=>nha(1,1),
  agent:()=>pg(`${bk('Agent','từ T3 Code')}<div class="li" style="padding-top:0"><span class="lg xl">${logo('codex')}</span><div><b class="el" style="display:block;font-size:16px">Thêm trang đăng nhập</b><p>du-an-web, chờ bạn duyệt một lệnh</p></div></div>
    <div class="act" style="margin:8px 0"><button class="go1">Mở trong T3 Code</button></div>
    <h4>Đang chạy</h4>${li(`<span class="lg claude">${logo('claude',1)}</span>`,'Sửa lỗi phiên hết hạn','api-server','4 phút')}<h4>Vừa xong</h4>${li(`<span class="lg">${logo('antigravity')}</span>`,'Viết test cho giỏ hàng','du-an-web','12 phút trước')}`),
  dat:()=>pg(`${bk('Hẹn giờ')}<div class="ba">${[5,10,25].map(n=>`<button><b>${n}</b>phút</button>`).join('')}</div><div class="nhap">${f('timer')}Số phút khác</div>`),
  dem:()=>pg(`${bk('Hẹn giờ')}${vong(80,'8:02','xong lúc 14:13')}<div class="act"><button>Dừng</button></div>`),
  tap:()=>pg(`${bk('Tập trung')}<div class="ba">${[25,45,60].map(n=>`<button><b>${n}</b>phút</button>`).join('')}</div><div class="nhap">${f('weather-moon')}Số phút khác</div><p class="ft">Trong phiên, pill chỉ báo mã đăng nhập, hết giờ và agent chờ duyệt</p>`),
  viec:()=>pg(`${bk('Việc cần làm','2 việc')}${viec('Nộp báo cáo đồ án',0,1)}${viec('Trả sách thư viện')}${viec('Gia hạn tên miền',1)}<div class="nhap">${f('add')}Thêm việc</div>`),
  bao:()=>pg(`${bk('Thông báo','<span style="display:flex;align-items:center;gap:10px">3 mới<button class="sm">Đã đọc tất cả</button></span>')}${[['i-app-discord','Minh','Tối nay 7 giờ nhé, mình đặt bàn rồi','2 phút'],['i-app-edge','Thư viện trường','Sách mượn đến hạn vào thứ 7','38 phút'],['t-docker','Docker Desktop','Đã cập nhật xong','1 giờ']].map(a=>`<div class="li"><span class="lg dk xl" style="position:relative"><i class="c ${a[0]}"></i><i style="position:absolute;right:0;top:0;width:8px;height:8px;border-radius:4px;background:var(--ac)"></i></span><div><b class="el" style="display:block">${a[1]}</b><p class="el">${a[2]}</p></div><span class="r">${a[3]}</span><button aria-label="Đóng thông báo" style="width:28px;height:28px;margin-left:-7px;display:grid;place-items:center;flex:none;font-size:11px;color:var(--g)">${f('dismiss')}</button></div>`).join('')}<div style="display:flex;justify-content:center;gap:8px;padding-top:10px"><button class="sm">Chọn</button><button class="sm">Xoá tất cả</button></div>`),
};
const S={
  hetgio:()=>`<div class="s" style="color:var(--warn)">${f('timer')}<span style="color:#fff">Hết giờ hẹn</span><button class="go">Tắt</button></div>`,
  xong:()=>`<div class="s">${logo('antigravity')}<span>Neon đã xong</span><span class="g">Viết test cho giỏ hàng</span></div>`,
  loi:()=>`<div class="s">${logo('claude')}<span>Claude bị lỗi</span><span class="g">Sửa lỗi phiên hết hạn</span><i class="dot bad"></i></div>`,
  cauhinh:()=>`<div class="s">${f('error-circle')}<span>File cấu hình sai</span><span class="g">dòng 12, đang dùng bản cũ</span></div>`,
  hoi:()=>`<div class="s">${logo('claude')}<span>Claude hỏi bạn</span><span class="g">Sửa lỗi phiên hết hạn</span><button class="go">Mở</button></div>`,
};
const the=(html,x)=>{const e=document.createElement('div');e.className='sf pop';e.id='d1the';e.style.cssText=`left:${x}px;top:52px;--rad:22px`;e.innerHTML=html;lay.append(e)};
const mn=(L,x)=>{const e=document.createElement('div');e.className='mnu own';e.id='d1the';e.style.cssText=`left:${x}px;top:52px`;e.innerHTML=L.map(a=>a?`<button>${f(a[1])}${a[0]}</button>`:'<hr>').join('');lay.append(e)};
const C1={
  cuaso:()=>the(`<div class="xt">${[['login.tsx, du-an-web',1],['session.ts, api-server',0]].map(a=>`<div class="xc"><div class="xd"><i class="c i-app-vscode" style="width:16px;height:16px"></i><span class="el" style="color:${a[1]?'#fff':'var(--g)'}">${a[0]}</span><span class="x">${f('dismiss')}</span></div><div class="xh"><i class="c i-app-vscode" style="width:58px;height:58px"></i></div></div>`).join('')}</div>`,1100),
  menuapp:()=>{const e=document.createElement('div');e.className='mnu own app';e.id='d1the';e.style.cssText='left:1100px;top:52px';
    e.innerHTML=`<div class="mh">${logo('app-vscode')}<span class="el">Visual Studio Code</span></div><hr>`
      +`<button class="mw on">${f('window')}<span class="el">login.tsx, du-an-web</span></button>`
      +`<button class="mw">${f('window')}<span class="el">session.ts, api-server</span></button><hr>`
      +[['Cửa sổ mới','add'],['Bỏ ghim khỏi thanh','pin-off'],['Ẩn khỏi thanh','eye'],['Đổi icon','image'],0,['Đóng tất cả cửa sổ','dismiss'],['Buộc tắt','error-circle','bad']]
        .map(a=>a?`<button${a[2]?` class="${a[2]}"`:''}>${f(a[1])}${a[0]}</button>`:'<hr>').join('');
    lay.append(e)},
  menupill:()=>mn([['Chỉnh Pill và Notch','options'],['Cài đặt Pilune','settings'],['Hiện taskbar Windows','desktop'],['Chạy cùng Windows','checkmark'],0,['Thoát Pilune','power']],860),
};
/* Nhóm: thanh (chụp dải 60 px), pill, bang, the */
const ten={thanh:['clock','music'],pill:['clock','music','agent','code','vol','done','timer','msg',...Object.keys(S)],bang:Object.keys(P),the:['ai','pc/cpu','pc/gpu','pc/ram','pc/clean','tray',...Object.keys(C1)]};
window.D1={ten,nhac,mo:(nhom,t,dang='float')=>{lay.querySelectorAll('#d1the').forEach(e=>e.remove());
  if(nhom=='bang'){V.home=P[t];go({state:'music',card:null,shape:dang});go({state:'home'});return'#pill'}
  if(C1[t]){go({state:'music',card:null,shape:dang});C1[t]();return'#d1the'}
  if(nhom=='the'){const[c,v]=t.split('/');go({state:'music',card:null,shape:dang});go({card:c,view:v||null});return'.pop'}
  if(S[t]){V[t]=S[t];RAD[t]=17}go({state:t,card:null,shape:dang});return nhom=='thanh'?'.bar':'#pill'}};
const q=new URLSearchParams(location.search).get('d1');if(q){const n=Object.keys(ten).find(k=>ten[k].includes(q));if(n)D1.mo(n,q)}
})();
