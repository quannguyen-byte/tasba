/* Trạng thái của Đợt 3: GitHub, Git, cổng dev và Docker, server, kho tạm, thời gian code, hình nền, gắn agent.
   Danh sách tên nằm ở D3.ten, chụp bằng tools/mockup-capture.mjs. Khung trang dùng lại kiểu của phase1.js. */
(()=>{
document.head.insertAdjacentHTML('beforeend','<style>.d3 .bar .isl[data-card=walls],.d3 .bar .isl[data-card=repo],.d3 .bar .isl[data-card=github]{display:flex!important}'
+'.cot{display:grid;grid-template-columns:repeat(7,1fr);gap:8px;height:104px;margin:14px 0 4px}.cot div{display:flex;flex-direction:column;justify-content:flex-end;align-items:center;gap:6px;font-size:12px;color:var(--g)}.cot i{display:block;width:100%;border-radius:6px;background:rgba(255,255,255,.16)}.cot .nay{color:#fff}.cot .nay i{background:var(--ac)}'
+'.kt{display:flex;align-items:center;gap:12px;height:48px;border-radius:14px;padding:0 8px 0 10px;font-size:14px;font-weight:600}.kt.re{background:var(--tile)}.kt .o{width:32px;height:32px;border-radius:9px;background:rgba(255,255,255,.12);display:grid;place-items:center;flex:none;background-size:cover}.kt .o .m{font-size:17px}.kt .r{margin-left:auto;font-size:13px;font-weight:500;color:var(--g);flex:none}.kt .x{margin-left:auto;width:28px;height:28px;display:grid;place-items:center;color:var(--g);flex:none}.kt .x .m{font-size:14px}'
+'.pg .bk>button.r{width:auto;background:none;padding:0 4px}.so{font-size:27px;font-weight:700;letter-spacing:-.01em}.so+p{font-size:13px;color:var(--g)}'
+'.li .do{display:flex;align-items:flex-end;gap:2px;height:22px;flex:none}.li .do i{width:3px;border-radius:1.5px;background:var(--acl)}.li .do i.h{background:var(--bad)}.li .ms{width:62px;max-width:none;text-align:right;color:#fff;font-weight:600}'
+'.card .sgm.nh{margin-bottom:12px}</style>');
const bk=(t,r='')=>`<div class="bk"><button aria-label="Quay lại">${f('chevron-left')}</button><b>${t}</b>${r}</div>`,ph=t=>`<span class="r">${t}</span>`;
const pg=h=>`<div class="home pg">${h}</div>`;
const nhac=V.music&&D1.nhac,dau='<header><div><h2>Chào buổi chiều, Hào</h2><p>Thứ 5, 24 tháng 12</p></div><span class="clock">14:05</span></header>';
const cong=(l,n,t,s,mo)=>`<div class="li"><span class="lg dk">${logo(l)}</span><div><b>${n}</b><p class="el">${t}, ${s}</p></div>${mo?'<button class="sm">Mở</button>':''}<button class="sm sq1" aria-label="Tắt cổng ${n}">${f('dismiss')}</button></div>`;
const hop=(t,s,chay)=>`<div class="li"><span class="lg dk">${logo('docker')}</span><div><b class="el" style="display:block">${t}</b><p class="el">${s}</p></div><button class="sm">${chay?'Dừng':'Chạy'}</button></div>`;
const kho=(ic,t,r,re)=>`<div class="kt ${re?'re':''}"><span class="o" ${ic[0]=='#'?`style="background:${ic}"`:ic[0]=='@'?`style="background-image:url(${B(ic.slice(1))})"`:''}>${/^[#@]/.test(ic)?'':f(ic)}</span><span class="el">${t}</span>${re?`<span class="x">${f('dismiss')}</span>`:`<span class="r">${r}</span>`}</div>`;
const may=(t,s,ms,ds,hong)=>`<div class="li"><i class="dot ${hong?'bad':'ok'}"></i><div><b class="el" style="display:block">${t}</b><p class="el">${s}</p></div><span class="do">${ds.map(v=>`<i class="${v?'':'h'}" style="height:${v||22}px"></i>`).join('')}</span><span class="r ms">${ms}</span></div>`;
const app=(ic,t,v,w)=>`<div class="row"><i class="c ${ic}"></i><span class="el">${t}</span><b class="r">${v}</b><span class="track"><i style="width:${w}%"></i></span></div>`;
const gan=(l,m,t,s,on)=>`<div class="li"><span class="lg ${m?'claude':''}">${logo(l,m)}</span><div><b class="el" style="display:block">${t}</b><p class="el">${s}</p></div>${swt(on,t)}</div>`;
const P={
  nha:()=>`<div class="home">${dau}${nhac}<div class="grid">
${tile('bot','Agent','1 chờ duyệt',`${logo('codex')}<span class="el">Thêm trang đăng nhập</span><span class="r g">du-an-web</span>`,'w2')}
${tile('branch','Dự án','3 file','<span class="el">du-an-web</span>')}${tile('data-usage','Hạn mức AI','5 giờ',`${logo('claude')}<span class="el">Đã dùng 62%</span>`)}
${tile('timer','Hẹn giờ','','Đặt một hẹn giờ','no')}${tile('weather-moon','Tập trung','','Bắt đầu một phiên','no')}
${tile('checkmark-circle','Việc cần làm','2 việc','<span class="el">Nộp báo cáo đồ án</span>')}${tile('alert','Thông báo','3 mới','<span class="el">Minh: Tối nay 7 giờ nhé</span>')}
${tile('plug-connected','Cổng dev','4 cổng','<span class="el">5173, 8000</span>')}${tile('clipboard','Kho tạm','6 mục','<span class="el">npm run dev</span>')}
${tile('code','Thời gian code','','<span class="el">3 giờ 42 phút</span>')}${tile('server','Server','1 lỗi','<span class="el">api-server</span>')}</div></div>`,
  cong:()=>pg(`${bk('Cổng dev',ph('4 cổng'))}${cong('vite','5173','Vite','du-an-web',1)}${cong('fastapi','8000','FastAPI','api-server',1)}${cong('postgres','5432','Postgres','Docker')}${cong('redis','6379','Redis','Docker')}
    <h4>Docker</h4>${hop('api-server-db','postgres:17, chạy 2 giờ, cổng 5432',1)}${hop('api-server-cache','redis:8, chạy 2 giờ, cổng 6379',1)}${hop('mailpit','axllent/mailpit, đã dừng')}`),
  may:()=>pg(`${bk('Server',ph('1 lỗi'))}${may('api-server','api.du-an.dev','3 phút',[9,10,8,11,9,10,12,9,8,10,9,11,9,0,0,0],1)}${may('Trang chính','du-an.dev','142 ms',[7,8,7,9,8,7,7,8,12,8,7,8,7,9,8,8])}${may('Tài liệu','docs.du-an.dev','88 ms',[5,5,6,5,5,7,5,5,6,5,5,5,8,5,5,5])}<p class="ft">Hỏi mỗi phút một lần. Thêm địa chỉ trong file cấu hình</p>`),
  kho:()=>pg(`${bk('Kho tạm','<button class="r">Xoá hết</button>')}${kho('window-console','npm run dev','',1)}${kho('globe','github.com/tokio-rs/tokio/pull/7012','4 phút')}${kho('#dd9f7e','#dd9f7e','11 phút')}${kho('@bierstadt-small','Ảnh 1920 × 1080','16 phút')}${kho('document','Cảm ơn bạn, mình đã nhận được bản sửa và sẽ xem trong hôm nay','32 phút')}${kho('folder','login.tsx và 2 file khác','1 giờ')}<p class="ft">Chỉ giữ trong RAM, mất khi thoát Pilune</p>`),
  code:()=>pg(`${bk('Thời gian code',ph('tuần này 13 giờ'))}<div class="so">3 giờ 42 phút</div><p>hôm nay, nhiều hơn hôm qua 25 phút</p><div class="cot">${[['T6',42],['T7',18],['CN',6],['T2',71],['T3',54],['T4',66],['T5',74]].map((a,i)=>`<div class="${i==6?'nay':''}"><i style="height:${a[1]}px"></i>${a[0]}</div>`).join('')}</div>
    <h4>Hôm nay</h4>${app('i-app-vscode','Visual Studio Code','2 giờ 10 phút',100)}${app('i-app-terminal','Terminal','58 phút',45)}${app('i-app-t3','T3 Code','34 phút',26)}`),
  gan:()=>pg(`${bk('Agent')}<p style="color:var(--g);margin:0 2px 8px">Bật công cụ nào thì Pilune báo khi công cụ đó xong việc hoặc chờ bạn duyệt.</p>${gan('claude',1,'Claude Code','Đã gắn',true)}${gan('codex',0,'Codex','Chưa gắn',false)}${gan('antigravity',0,'Antigravity','Chưa gắn',false)}<p class="ft">Pilune thêm một dòng vào cấu hình của công cụ và giữ bản sao cũ. Tắt là gỡ sạch</p>`),
};
const nen=(on,ds,chan)=>`<h3>Hình nền</h3><div class="sgm nh">${['Tranh','Phong cảnh','Tối giản','Của tôi'].map(t=>`<button aria-pressed="${t==on}">${t}</button>`).join('')}</div><div class="ws">${ds.map(([w,t,s,x])=>`<button aria-pressed="${!!x}"><i style="background-image:url(${B(w+'-small')})"></i><b class="el">${t}</b><p class="el">${s}</p></button>`).join('')}</div><div class="act"><button class="go1">Đổi ngẫu nhiên</button><button>Trả ảnh cũ</button></div><p class="ft">${chan}</p>`;
const aiCu=CARD.ai;
const C={
  repo:CARD.repo,github:CARD.github,
  walls:()=>nen('Tranh',WALLS.map((w,i)=>[w.k,w.t,`${w.a}, ${w.y}`,i==0]),'Tranh CC0 của Bảo tàng Nghệ thuật Cleveland'),
  'ai-token':()=>aiCu().replace('<p class="ft">','<h4>Token Claude hôm nay</h4><div class="kv"><span>Đã dùng</span><b>4,2 triệu</b></div><div class="kv"><span>Đọc từ bộ đệm</span><b>61,8 triệu</b></div><p class="ft">'),
};
const S={
  ci:V.ci,
  server:()=>`<div class="s">${f('server')}<span>api-server không trả lời</span><span class="g">api.du-an.dev</span><i class="dot bad"></i></div>`,
};
const ten={thanh3:['music'],pill3:Object.keys(S),bang3:Object.keys(P),the3:Object.keys(C)};
window.D3={ten,mo:(nhom,t)=>{desk.classList.add('d3');
  if(nhom=='bang3'){V.home=P[t];go({state:'music',card:null,shape:'float'});go({state:'home'});return'#pill'}
  if(nhom=='the3'){const c=t.split('-')[0];CARD[c]=C[t];go({state:'music',card:null,shape:'float'});go({card:c,view:null});return'.pop'}
  if(nhom=='pill3'){V[t]=S[t];RAD[t]=17;go({state:t,card:null,shape:'float'});return'#pill'}
  go({state:t,card:null,shape:'float'});return'.bar'}};
})();
