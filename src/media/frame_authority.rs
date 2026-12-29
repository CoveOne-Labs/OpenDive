//! Exact outgoing RTP frame receipt + local, read-only current target verification.
//! Local pixel storage is bounded, never sent by this module or written to disk.
use crate::input::pointer_guard::{WindowStamp,PointerPin};
use crate::{platform::native as w, ui, net::rtc::RtcPeer};
use serde::{Serialize,Deserialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::{Arc,Mutex,Condvar};
use std::sync::atomic::{AtomicBool,Ordering};
use std::sync::mpsc::{sync_channel,SyncSender};
use std::thread::{self,JoinHandle};
use std::time::{Duration,Instant};
use uuid::Uuid;

const MAX_RECORDS:usize=100; // bounded approximately 10s at 10fps, never a context-age gate
const MAX_BYTES:usize=256*1024*1024; // beyond this the oldest records keep their reference, not their pixels
const OBS_WAIT:Duration=Duration::from_millis(1350); // target verification acquisition, not history lifetime
#[cfg(target_os="windows")] #[repr(C)]
struct GuiThreadInfo{cb_size:u32,flags:u32,active:w::HWND,focus:w::HWND,capture:w::HWND,menu_owner:w::HWND,move_size:w::HWND,caret:w::HWND,caret_rect:w::RECT}
#[cfg(target_os="windows")] #[link(name="user32")] extern "system" {
 fn GetGUIThreadInfo(id:u32,info:*mut GuiThreadInfo)->w::BOOL;
 fn MonitorFromPoint(pt:w::POINT,flags:u32)->w::HANDLE;
 fn GetDpiForSystem()->u32;
}
#[derive(Clone,Debug,Eq,PartialEq,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Geometry {
 pub epoch:u64,pub scope_id:String,pub frame_width:i32,pub frame_height:i32,
 pub source_width:i32,pub source_height:i32,pub origin_x:i32,pub origin_y:i32,
}
impl Geometry {
 pub fn source(&self)->(i32,i32,i32,i32){(self.origin_x,self.origin_y,self.source_width,self.source_height)}
}
#[derive(Clone,Debug,Eq,PartialEq,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FrameRef{
 pub session_id:String,pub stream_epoch:u64,pub frame_seq:u64,pub rtp_timestamp:u32,
 pub capture_mono_ms:u64,pub push_mono_ms:u64,pub capture_ntp_ms:i64,pub geometry:Geometry,
}
#[derive(Clone,Debug,Eq,PartialEq)]
enum Source { Window(WindowStamp), Primary{monitor:usize,dpi:u32,wh:(i32,i32)} }
impl Source{
 fn identity_eq(&self,b:&Source)->bool{match(self,b){
  (Self::Window(a),Self::Window(b))=>a.identity_eq(b),
  (Self::Primary{monitor:a,..},Self::Primary{monitor:b,..})=>a==b,_=>false}}
 fn rect(&self)->(i32,i32,i32,i32){match self{Self::Window(a)=>(a.rect[0],a.rect[1],a.rect[2]-a.rect[0],a.rect[3]-a.rect[1]),Self::Primary{wh,..}=>(0,0,wh.0,wh.1)}}
}
#[derive(Clone,Debug,Eq,PartialEq)]
pub(crate) struct Scope { pub geometry:Geometry,source:Source }
impl Scope { pub(crate) fn dpi(&self)->u32{match &self.source{Source::Window(w)=>w.dpi,Source::Primary{dpi,..}=>*dpi}} }

#[derive(Clone,Debug,Eq,PartialEq)]
struct Region {rect:[i32;4],stamp:Option<WindowStamp>}
#[derive(Clone,Debug,Eq,PartialEq)]
pub(crate) struct CaptureView {pub scope:Scope,regions:Vec<Region>,foreground:Option<WindowStamp>,focus:Option<Option<WindowStamp>>}
impl CaptureView {
 fn root_at(&self,p:(i32,i32))->Option<Option<&WindowStamp>>{
  // Enumerated top-level Z-order; an unreadable occluder is not inferred to be background.
  for r in &self.regions {if p.0>=r.rect[0]&&p.0<r.rect[2]&&p.1>=r.rect[1]&&p.1<r.rect[3]{
   return r.stamp.as_ref().map(Some)
  }} Some(None)
 }
}
fn source_now(target:Option<usize>)->Option<Source>{
 if let Some(h)=target{return WindowStamp::sample(h as w::HWND).map(Source::Window)}
 #[cfg(target_os="macos")] {
  let(wh,dpi)=(w::primary_size(),w::primary_dpi());let monitor=unsafe{w::CGMainDisplayID()} as usize;
  (monitor!=0&&dpi>0&&wh.0>0&&wh.1>0).then_some(Source::Primary{monitor,dpi,wh})
 }
 #[cfg(target_os="windows")] unsafe{
  let monitor=MonitorFromPoint(w::POINT{x:0,y:0},1);let dpi=GetDpiForSystem();
  let wh=(w::GetSystemMetrics(w::SM_CXSCREEN),w::GetSystemMetrics(w::SM_CYSCREEN));
  (!monitor.is_null()&&dpi>0&&wh.0>0&&wh.1>0).then_some(Source::Primary{monitor:monitor as usize,dpi,wh})
 }
}
#[cfg(target_os="macos")] fn foreground()->Option<WindowStamp>{
 w::foreground_window().filter(|i|!ui::is_own_window(i)).and_then(|i|WindowStamp::from_info(&i))
}
#[cfg(target_os="windows")] fn foreground()->Option<WindowStamp>{
 unsafe {let h=w::GetForegroundWindow();let r=w::GetAncestor(h,w::GA_ROOT);let root=if r.is_null(){h}else{r};if ui::is_own_hwnd(root){return None}WindowStamp::sample(root)}
}
// Views are not windows on macOS, so focus inside a window cannot be told apart from the window itself.
#[cfg(target_os="macos")] fn focused_child(root:&WindowStamp)->Option<Option<WindowStamp>>{WindowStamp::sample(root.hwnd()).map(|_|None)}
#[cfg(target_os="windows")] fn focused_child(root:&WindowStamp)->Option<Option<WindowStamp>>{
 unsafe{
  let mut info:GuiThreadInfo=std::mem::zeroed();info.cb_size=std::mem::size_of::<GuiThreadInfo>() as u32;
  if GetGUIThreadInfo(root.tid,&mut info)==0{return None}
  if info.focus.is_null(){return Some(None)}
  let child=WindowStamp::sample(info.focus)?;
  let parent=w::GetAncestor(info.focus,w::GA_ROOT);
  if child.pid!=root.pid||parent as usize!=root.hwnd||!child.enabled(){return None}
  Some(Some(child))
 }
}
fn view_regions(scope:&Scope)->Option<(Vec<Region>,Option<WindowStamp>)>{
 if let Source::Window(ref a)=scope.source{return Some((vec![Region{rect:a.rect,stamp:Some(a.clone())}],Some(a.clone())))}
 #[cfg(target_os="macos")] {
  let g=&scope.geometry;let mut v=Vec::new();
  for i in w::on_screen_windows(){
   let r=i.rect;if ui::is_own_window(&i)||r.right<=g.origin_x||r.bottom<=g.origin_y||r.left>=g.origin_x+g.source_width||r.top>=g.origin_y+g.source_height{continue}
   if v.len()>=128{return None}
   v.push(Region{rect:[r.left,r.top,r.right,r.bottom],stamp:WindowStamp::from_info(&i)});
  }
  Some((v,foreground()))
 }
 #[cfg(target_os="windows")] {
 struct Ctx{g:Geometry,v:Vec<Region>,overflow:bool}
 unsafe extern "system" fn callback(h:w::HWND,p:w::LPARAM)->w::BOOL{
  let c=&mut *(p as *mut Ctx);
  if w::IsWindowVisible(h)==0||w::IsIconic(h)!=0||ui::is_own_hwnd(h){return 1}
  let mut r=w::RECT::default();if w::GetWindowRect(h,&mut r)==0{return 1}
  let g=&c.g;if r.right<=g.origin_x||r.bottom<=g.origin_y||r.left>=g.origin_x+g.source_width||r.top>=g.origin_y+g.source_height{return 1}
  if c.v.len()>=128{c.overflow=true;return 0}
  c.v.push(Region{rect:[r.left,r.top,r.right,r.bottom],stamp:WindowStamp::sample(h)});1
 }
 let mut ctx=Ctx{g:scope.geometry.clone(),v:Vec::new(),overflow:false};
 unsafe {w::EnumWindows(Some(callback),&mut ctx as *mut Ctx as w::LPARAM);}
 if ctx.overflow{return None} Some((ctx.v,foreground()))
 }
}
#[derive(Clone)]
struct LocalFrame {view:CaptureView,raw:Arc<Vec<u8>>,cursor:Option<(i32,i32)>,captured:Instant}
#[derive(Clone)]
pub(crate) struct Record {pub reference:FrameRef,local:LocalFrame,announced:bool}
// The terminal verifier may take longer than the raw-pixel ring. Keep a bounded metadata-only
// ledger of real announced frames, not image bytes and not action authority.
const TERMINAL_META_LIMIT:usize=2048;
#[derive(Clone)]struct TerminalStamp{reference:FrameRef,scope:Scope,foreground:Option<WindowStamp>}
#[derive(Default)]struct TerminalLedger(VecDeque<TerminalStamp>);
impl TerminalLedger{
 fn note_announced(&mut self,r:&Record){
  if !r.announced{return}
  if self.0.len()>=TERMINAL_META_LIMIT{self.0.pop_front();}
  self.0.push_back(TerminalStamp{reference:r.reference.clone(),scope:r.local.view.scope.clone(),foreground:r.local.view.foreground.clone()});
 }
 fn exact(&self,ref_:&FrameRef)->Option<TerminalStamp>{self.0.iter().find(|r|r.reference==*ref_).cloned()}
}
struct Shared{scope:Option<Scope>,next_epoch:u64,local:Option<LocalFrame>,records:VecDeque<Record>,terminal:TerminalLedger,bytes:usize,invalidated:bool,action_floor:Option<Instant>}
impl Shared{
 fn new()->Self{Self{scope:None,next_epoch:0,local:None,records:VecDeque::new(),terminal:TerminalLedger::default(),bytes:0,invalidated:false,action_floor:None}}
 fn push_record(&mut self,record:Record,max_bytes:usize)->bool{
  let need=record.local.raw.len();if need>max_bytes{return false}
  while self.records.len()>=MAX_RECORDS{if let Some(old)=self.records.pop_front(){self.bytes-=old.local.raw.len();}}
  for old in &mut self.records{
   if self.bytes+need<=max_bytes{break}
   self.bytes-=std::mem::take(&mut old.local.raw).len();
  }
  self.bytes+=need;self.records.push_back(record);true
 }
}
pub(crate) struct FrameAuthority{
 sid:String,target:Option<usize>,initial:Source,fw:i32,fh:i32,origin:Instant,
 state:Mutex<Shared>,cv:Condvar,stop:AtomicBool,pending:Mutex<Option<FrameRef>>,pending_cv:Condvar,coalesced:std::sync::atomic::AtomicU64,thread:Mutex<Option<JoinHandle<()>>>,
}
impl FrameAuthority{
 pub fn new(rtc:Arc<RtcPeer>,sid:String,target:Option<usize>,fw:i32,fh:i32)->Option<Arc<Self>>{
  let initial=source_now(target)?;
  let a=Arc::new(Self{sid,target,initial,fw,fh,origin:Instant::now(),
   state:Mutex::new(Shared::new()),
   cv:Condvar::new(),stop:AtomicBool::new(false),pending:Mutex::new(None),pending_cv:Condvar::new(),coalesced:std::sync::atomic::AtomicU64::new(0),thread:Mutex::new(None)});
  let weak=Arc::downgrade(&a);
  let handle=thread::spawn(move||loop{
   let Some(owner)=weak.upgrade()else{break};if owner.stop.load(Ordering::Acquire){break}
   let r={let Ok(p)=owner.pending.lock()else{break};let Ok((mut p,_))=owner.pending_cv.wait_timeout_while(p,Duration::from_millis(50),|p|p.is_none()&&!owner.stop.load(Ordering::Acquire))else{break};p.take()};
   match r{
    Some(r)=>{if owner.stop.load(Ordering::Acquire){break}
      let mut v=serde_json::to_value(&r).unwrap();v["type"]=Value::String("computer.frame.pushed".into());
      // Mark only a successful actual send, never a queued request. No capture thread waits on DC.
      let sent=rtc.send_json(&v.to_string());
      if sent{if let Ok(mut st)=owner.state.lock(){
          let announced=st.records.iter_mut().find(|x|x.reference==r).map(|found|{found.announced=true;found.clone()});
          if let Some(found)=announced{st.terminal.note_announced(&found);}
      }owner.cv.notify_all();}
    },
    None=>{},
   }
  });
  *a.thread.lock().ok()?=Some(handle);Some(a)
 }
 pub fn stop(&self){self.stop.store(true,Ordering::Release);self.cv.notify_all();self.pending_cv.notify_all();if let Ok(mut h)=self.thread.lock(){if let Some(h)=h.take(){let _=h.join();}}if let Ok(mut st)=self.state.lock(){st.records.clear();st.terminal.0.clear();st.local=None;st.bytes=0;}}
 pub fn scope(&self)->Option<Scope>{
  let source=source_now(self.target);let mut st=self.state.lock().ok()?;
  if st.invalidated{return None}
  let Some(source)=source else{st.scope=None;self.cv.notify_all();return None};
  // Explicit target cannot silently change process or HWND after destruction.
  if self.target.is_some()&&!self.initial.identity_eq(&source){st.invalidated=true;st.scope=None;self.cv.notify_all();return None}
  if let Some(prior)=&st.scope {if prior.source==source{return Some(prior.clone())}}
  let scope_id=st.scope.as_ref().filter(|s|s.source.identity_eq(&source)).map(|s|s.geometry.scope_id.clone()).unwrap_or_else(||Uuid::new_v4().simple().to_string());
  st.next_epoch=st.next_epoch.checked_add(1)?;
  let(x,y,sw,sh)=source.rect();
  let scope=Scope{source,geometry:Geometry{epoch:st.next_epoch,scope_id,frame_width:self.fw,frame_height:self.fh,source_width:sw,source_height:sh,origin_x:x,origin_y:y}};
  st.scope=Some(scope.clone());self.cv.notify_all();Some(scope)
 }
 pub fn capture_view(&self)->Option<CaptureView>{
  let scope=self.scope()?;let(regions,foreground)=view_regions(&scope)?;
  let focus=if self.target.is_none(){foreground.as_ref().and_then(focused_child)}else{None};
  Some(CaptureView{scope,regions,foreground,focus})
 }
 pub fn record_local(&self,view:CaptureView,raw:Arc<Vec<u8>>,cursor:Option<(i32,i32)>,captured:Instant){
  if let Ok(mut st)=self.state.lock(){st.local=Some(LocalFrame{view,raw,cursor,captured});}
  self.cv.notify_all();
 }
 pub fn record_pushed(&self,view:CaptureView,raw:Arc<Vec<u8>>,cursor:Option<(i32,i32)>,seq:u64,rtp:u32,cap:Instant,push:Instant,wall:i64)->Option<FrameRef>{
  if seq==0||push<cap||self.stop.load(Ordering::Acquire){return None}
  let r=FrameRef{session_id:self.sid.clone(),stream_epoch:1,frame_seq:seq,rtp_timestamp:rtp,
   capture_mono_ms:cap.saturating_duration_since(self.origin).as_millis() as u64,push_mono_ms:push.saturating_duration_since(self.origin).as_millis() as u64,
   capture_ntp_ms:wall,geometry:view.scope.geometry.clone()};
  if !self.state.lock().ok()?.push_record(Record{reference:r.clone(),local:LocalFrame{view,raw,cursor,captured:cap},announced:false},MAX_BYTES){return None}
  // Only the newest unsent observation is pending. Replaced frames remain local-only
  // (never announced) and therefore cannot confer action/ROI/terminal authority.
  {let mut p=self.pending.lock().ok()?;if p.replace(r.clone()).is_some(){self.coalesced.fetch_add(1,Ordering::Relaxed);}}
  self.pending_cv.notify_one();Some(r)
 }
 pub fn coalesced_count(&self)->u64{self.coalesced.load(Ordering::Relaxed)}
 pub fn lookup(&self,v:&Value)->Option<Record>{
  let r:FrameRef=serde_json::from_value(v.clone()).ok()?;
  if r.session_id!=self.sid||r.stream_epoch!=1{return None}
  let st=self.state.lock().ok()?;
  st.records.iter().find(|x|x.announced&&x.reference==r&&st.action_floor.is_none_or(|floor|x.local.captured>=floor)).cloned()
 }
 // Terminal success is read-only: exact past real receipt + current same capture scope.
 // No raw history/ROI/pixel lifetime or new physical action authorization is created.
 pub fn terminal_ref_valid(&self,v:&Value)->bool{
  let Ok(r)=serde_json::from_value::<FrameRef>(v.clone())else{return false};
  if r.session_id!=self.sid||r.stream_epoch!=1{return false}
  let a={let Ok(st)=self.state.lock()else{return false};st.terminal.exact(&r)};
  let Some(a)=a else{return false};
  if !self.scope().is_some_and(|s|s==a.scope){return false}
  match &a.scope.source{
   Source::Window(s)=>WindowStamp::sample(s.hwnd()).as_ref()==Some(s),
   Source::Primary{..}=>a.foreground.as_ref().is_some_and(|f|foreground().as_ref()==Some(f)),
  }
 }
 pub fn lookup_seq(&self,seq:u64,cancel:impl Fn()->bool)->Option<FrameRef>{
  let deadline=Instant::now()+Duration::from_millis(300);let mut st=self.state.lock().ok()?;
  loop{
   if cancel()||self.stop.load(Ordering::Acquire){return None}
   if let Some(r)=st.records.iter().find(|x|x.announced&&x.reference.frame_seq==seq){return Some(r.reference.clone())}
   let left=deadline.saturating_duration_since(Instant::now());if left.is_zero(){return None}
   st=self.cv.wait_timeout(st,left.min(Duration::from_millis(25))).ok()?.0;
  }
 }
  pub fn lookup_post_inspect_seq(&self,seq:u64,floor:Instant,expected:&Scope,deadline:Instant,cancel:impl Fn()->bool)->Option<FrameRef>{
  let mut st=self.state.lock().ok()?;
  loop{
   if cancel()||self.stop.load(Ordering::Acquire)||st.scope.as_ref()!=Some(expected){return None}
   if let Some(r)=st.records.iter().find(|r|r.reference.frame_seq==seq&&post_inspect_record_matches(r,floor,expected)&&st.action_floor.is_none_or(|a|r.local.captured>=a)){
    let f=r.reference.clone();drop(st);
    return (!cancel()&&self.scope().as_ref()==Some(expected)).then_some(f)
   }
   // Never wait permanently for a coalesced observation that has already been
   // superseded by an actual newer announcement; caller may try the newer push.
   if st.records.iter().any(|r|r.reference.frame_seq>seq&&post_inspect_record_matches(r,floor,expected)){return None}
   let left=deadline.saturating_duration_since(Instant::now());if left.is_zero(){return None}
   st=self.cv.wait_timeout(st,left.min(Duration::from_millis(20))).ok()?.0;
  }
 }
 pub fn geometry_current(&self,r:&Record)->bool{self.scope().is_some_and(|s|s==r.local.view.scope)}
 pub fn target_stamp(&self,r:&Record)->Option<WindowStamp>{if let Source::Window(a)=&r.local.view.scope.source{Some(a.clone())}else{None}}
 fn fresh_local(&self,r:&Record,cancel:impl Fn()->bool)->Option<LocalFrame>{
  let started=Instant::now();let deadline=started+OBS_WAIT;let mut st=self.state.lock().ok()?;
  loop{
   if cancel()||self.stop.load(Ordering::Acquire)||st.scope.as_ref()!=Some(&r.local.view.scope){return None}
   if let Some(f)=&st.local{if f.captured>=started&&f.view.scope==r.local.view.scope{return Some(f.clone())}}
   let left=deadline.saturating_duration_since(Instant::now());if left.is_zero(){return None}
   st=self.cv.wait_timeout(st,left.min(Duration::from_millis(25))).ok()?.0;
  }
 }
 pub fn verify_target(&self,r:&Record,p:&PointerPin,cancel:impl Fn()->bool)->bool{
  if !self.geometry_current(r)||r.local.view.root_at(p.screen)!=Some(p.root.as_ref()){crate::core::logx::warn("TARGET","reference window or geometry changed");return false}
  let Some(f)=self.fresh_local(r,&cancel)else{crate::core::logx::warn("TARGET","fresh local capture missing or interrupted");return false};
  if f.view.root_at(p.screen)!=Some(p.root.as_ref())||!self.geometry_current(r)||cancel(){crate::core::logx::warn("TARGET","new window or geometry changed");return false}
  // Animation and hover change pixels even while the same window owns the point.
  if !r.local.raw.is_empty()&&!patch_equal(&r.local,&f,p.frame){crate::core::logx::info("TARGET","animated region; same target window")}
  true
 }
 pub fn invalidate_action_references(&self){if let Ok(mut st)=self.state.lock(){st.action_floor=Some(Instant::now());}}
 pub fn visible_windows(&self,r:&Record)->Vec<WindowStamp>{
  if !self.geometry_current(r){return Vec::new()}
  r.local.view.regions.iter().filter_map(|x|x.stamp.as_ref()).filter(|a|WindowStamp::sample(a.hwnd()).as_ref()==Some(*a)&&a.enabled()).cloned().collect()
 }
 pub fn verify_visible_window(&self,r:&Record,h:w::HWND)->Option<WindowStamp>{
  if !self.geometry_current(r){return None}
  let stamp=WindowStamp::sample(h)?;
  if !stamp.enabled()||!r.local.view.regions.iter().any(|x|x.stamp.as_ref()==Some(&stamp)){return None}
  Some(stamp)
 }
 pub fn verify_window_reference(&self,r:&Record,h:w::HWND,pt:Option<(i32,i32)>)->bool{
  let Some(stamp)=self.verify_visible_window(r,h)else{return false};
  if self.target.is_some(){return self.target==Some(stamp.hwnd)}
  if let Some(point)=pt{return r.local.view.root_at(point)==Some(Some(&stamp))}
  r.local.view.foreground.as_ref()==Some(&stamp)
 }
 // Scoped to the clicked editor. Never update the observation ledger.
 pub fn clicked_editor_frame(&self,r:&Record)->Option<Record>{
  if !matches!(r.local.view.scope.source,Source::Primary{..}) || !self.geometry_current(r){return None}
  let root=r.local.view.foreground.as_ref()?;
  if foreground().as_ref()!=Some(root){return None}
  let mut current=r.clone();
  current.local.view.focus=Some(focused_child(root)?);
  self.verify_foreground(&current).then_some(current)
 }
 pub fn verify_foreground(&self,r:&Record)->bool{
  if !self.geometry_current(r){return false}
  match &r.local.view.scope.source{
   Source::Window(s)=>WindowStamp::sample(s.hwnd()).is_some_and(|a|a==*s&&a.enabled()),
   Source::Primary{..}=>r.local.view.foreground.as_ref().is_some_and(|old|foreground().as_ref()==Some(old)&&r.local.view.focus.is_some()&&focused_child(old)==r.local.view.focus),
  }
 }
}
fn patch_equal(a:&LocalFrame,b:&LocalFrame,point:(i32,i32))->bool{
 let g=&a.view.scope.geometry;let(w,h)=(g.frame_width,g.frame_height);
 if w<1||h<1||point.0<0||point.1<0||point.0>=w||point.1>=h||a.view.scope!=b.view.scope{return false}
 let stride=(w as usize*3).div_ceil(4)*4;
 if a.raw.len()!=stride*h as usize||b.raw.len()!=a.raw.len(){return false}
 let(mut n,mut sum,mut changed)=(0u64,0u64,0u64);
 // Ignore only the synthetic cursor arrow's covered rectangle, never the true tip pixel.
 let mask=|c:Option<(i32,i32)>,x,y|c.is_some_and(|(cx,cy)|x>cx&&x<=cx+10&&y>cy&&y<=cy+10);
 for y in (point.1-14).max(0)..=(point.1+14).min(h-1){for x in (point.0-14).max(0)..=(point.0+14).min(w-1){
  if mask(a.cursor,x,y)||mask(b.cursor,x,y){continue}
  let i=y as usize*stride+x as usize*3;
  let ds=[a.raw[i].abs_diff(b.raw[i]),a.raw[i+1].abs_diff(b.raw[i+1]),a.raw[i+2].abs_diff(b.raw[i+2])];
  n+=1;sum+=ds.iter().map(|v|*v as u64).sum::<u64>();changed+=u64::from(ds.iter().any(|d|*d>18));
 }}
 // Fixed general local appearance guard. This is not semantic identity/independent effect.
 n>=100&&sum<=n*3*5&&changed*100<=n*8
}
fn post_inspect_record_matches(r:&Record,floor:Instant,expected:&Scope)->bool{
 r.announced&&r.local.captured>=floor&&r.local.view.scope==*expected&&r.reference.geometry==expected.geometry
}
#[cfg(test)]
mod tests{
 use super::*;
 fn local(raw:Vec<u8>,cursor:Option<(i32,i32)>)->LocalFrame{
  LocalFrame{raw:Arc::new(raw),cursor,captured:Instant::now(),view:CaptureView{scope:Scope{geometry:Geometry{epoch:1,scope_id:"s".into(),frame_width:64,frame_height:64,source_width:128,source_height:128,origin_x:0,origin_y:0},source:Source::Primary{monitor:1,dpi:96,wh:(128,128)}},regions:vec![],foreground:None,focus:None}}
 }
 #[test]fn post_inspect_requires_actual_announced_new_current_scope(){
 let floor=Instant::now();let x=local(vec![0;64*64*3],None);let scope=x.view.scope.clone();
 let r=FrameRef{session_id:"s".into(),stream_epoch:1,frame_seq:9,rtp_timestamp:44,capture_mono_ms:10,push_mono_ms:20,capture_ntp_ms:10,geometry:scope.geometry.clone()};
 let mut rec=Record{reference:r,local:x,announced:false};assert!(!post_inspect_record_matches(&rec,floor,&scope));
 rec.announced=true;assert!(post_inspect_record_matches(&rec,floor,&scope));
 assert!(!post_inspect_record_matches(&rec,rec.local.captured+Duration::from_millis(1),&scope));
 let mut wrong=scope.clone();wrong.geometry.epoch+=1;assert!(!post_inspect_record_matches(&rec,floor,&wrong));
 }
 #[test]fn terminal_metadata_is_only_announced_exact_and_survives_raw_record_lifetime(){
  let mut l=TerminalLedger::default();let x=local(vec![0;64*64*3],None);
  let r=FrameRef{session_id:"s".into(),stream_epoch:1,frame_seq:9,rtp_timestamp:44,capture_mono_ms:1,push_mono_ms:2,capture_ntp_ms:10,geometry:x.view.scope.geometry.clone()};
  let mut rec=Record{reference:r.clone(),local:x,announced:false};
  l.note_announced(&rec);assert!(l.exact(&r).is_none());
  rec.announced=true;l.note_announced(&rec);drop(rec);assert!(l.exact(&r).is_some());
  let mut wrong=r.clone();wrong.rtp_timestamp+=1;assert!(l.exact(&wrong).is_none());
  wrong=r.clone();wrong.geometry.epoch+=1;assert!(l.exact(&wrong).is_none());
  wrong=r.clone();wrong.session_id="else".into();assert!(l.exact(&wrong).is_none());
 }
 #[test]fn byte_budget_drops_old_pixels_but_keeps_their_references(){
  let mut st=Shared::new();
  let rec=|seq:u64|{let x=local(vec![0;1000],None);Record{reference:FrameRef{session_id:"s".into(),stream_epoch:1,frame_seq:seq,rtp_timestamp:1,capture_mono_ms:1,push_mono_ms:2,capture_ntp_ms:3,geometry:x.view.scope.geometry.clone()},local:x,announced:true}};
  for seq in 0..MAX_RECORDS as u64+5{assert!(st.push_record(rec(seq),3500));assert!(st.bytes<=3500);}
  assert_eq!(st.records.len(),MAX_RECORDS);assert_eq!(st.records[0].reference.frame_seq,5);
  assert_eq!(st.records.iter().filter(|r|!r.local.raw.is_empty()).count(),3);
  assert_eq!(st.bytes,st.records.iter().map(|r|r.local.raw.len()).sum::<usize>());
  assert!(!st.push_record(rec(999),999));
 }
 #[test]fn exact_target_patch_not_global_difference(){
  let a=local(vec![50;64*64*3],None);let mut b=vec![50;64*64*3];b[..64*3*8].fill(255);
  assert!(patch_equal(&a,&local(b.clone(),None),(30,30)));
  for y in 22..38{for x in 22..38{b[(y*64+x)*3..(y*64+x)*3+3].fill(240)}}
  assert!(!patch_equal(&a,&local(b,None),(30,30)));
 }
 #[test]fn cursor_overlay_mask_and_geometry_epoch(){
  let a=local(vec![50;64*64*3],None);let mut b=vec![50;64*64*3];
  for y in 31..41{for x in 31..41{b[(y*64+x)*3..(y*64+x)*3+3].fill(250)}}
  assert!(patch_equal(&a,&local(b.clone(),Some((30,30))),(30,30)));
  assert!(!patch_equal(&a,&local(b,None),(30,30)));
  let mut q=a.clone();q.view.scope.geometry.epoch=2;assert!(!patch_equal(&a,&q,(30,30)));
 }
 #[test]fn exact_ref_schema_rejects_added_or_missing_fields(){
  let r=FrameRef{session_id:"s".into(),stream_epoch:1,frame_seq:2,rtp_timestamp:17,capture_mono_ms:20,push_mono_ms:22,capture_ntp_ms:300,geometry:local(vec![0;64*64*3],None).view.scope.geometry};
  let mut v=serde_json::to_value(&r).unwrap();assert_eq!(serde_json::from_value::<FrameRef>(v.clone()).unwrap(),r);
  v["extra"]=Value::Bool(true);assert!(serde_json::from_value::<FrameRef>(v.clone()).is_err());v.as_object_mut().unwrap().remove("extra");v.as_object_mut().unwrap().remove("rtp_timestamp");assert!(serde_json::from_value::<FrameRef>(v).is_err());
 }
}
