/* Trạng thái của Đợt 2: Start, tìm kiếm, Control Center và Alt+Tab. Danh sách tên nằm ở D2.ten, chụp bằng tools/mockup-capture.mjs. */
(()=>{
const go2=(state,card=null,view=null,sw=false)=>go({state,card,view,sw,shape:'float'});
const go_=q=>{const i=sEl().querySelector('input');i.value=q;sGo('res')};
const START={nha:()=>{},tatca:()=>sGo('all','f'),app:()=>go_('vsc'),duan:()=>go_('api'),tinh:()=>go_('18% của 240'),gio:()=>go_('hẹn giờ 10'),khong:()=>go_('zzzz')};
const CC2={chinh:'main',wifi:'wifi',bt:'bt',am:'sound',man:'screen'};
const ten={start:Object.keys(START),cc:Object.keys(CC2),chuyen:['ban']};
window.D2={ten,mo:(nhom,t)=>{
  if(nhom=='start'){go2('music');go2('search');START[t]();return'#pill'}
  if(nhom=='cc'){go2('music');go2('music','quick',CC2[t]=='main'?null:CC2[t]);return'.pop'}
  go2('clock');go2('clock',null,null,true);return'.pop'}};
})();
