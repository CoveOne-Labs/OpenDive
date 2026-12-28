//! Optional bounded native-pixel observation on the existing shared capture only.
//! No input dispatch, new capture source, filesystem output, or action authority.
use crate::media::{capture::encode_bgr24_png_uncompressed,frame_authority::{FrameAuthority,FrameRef,Geometry}};
use crate::{net::{rtc::RtcPeer,lora::base64_encode}};
use serde::{Serialize,Deserialize};use serde_json::{json,Value};
use std::{sync::{Arc,Mutex,mpsc::{sync_channel,SyncSender},atomic::{AtomicBool,Ordering}},thread::{self,JoinHandle},time::{Duration,Instant}};
const SPACE:&str="source_physical_px_v1";
const MAX_SIDE:i32=128;const MAX_PNG:usize=65536;const CHUNK:usize=6144;const MAX_TURN:u32=2;const MAX_SESSION:u32=12;
#[cfg(target_os="windows")] #[link(name="user32")] extern "system" {
 fn GetThreadDpiAwarenessContext()->*mut std::ffi::c_void;
 fn GetAwarenessFromDpiAwarenessContext(context:*mut std::ffi::c_void)->i32;
}
// Everything above `platform::macos` is in physical pixels, whatever the display scale.
#[cfg(target_os="macos")] pub(crate) fn physical_pixels_aware()->bool{true}
#[cfg(target_os="windows")] pub(crate) fn physical_pixels_aware()->bool{unsafe{let c=GetThreadDpiAwarenessContext();!c.is_null()&&GetAwarenessFromDpiAwarenessContext(c)==2}}
#[derive(Clone,Copy,Debug,Eq,PartialEq,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Region{pub x:i32,pub y:i32,pub width:i32,pub height:i32}
impl Region{
 pub fn valid(&self,g:&Geometry)->bool{
  g.source_width>0&&g.source_height>0&&g.frame_width>0&&g.frame_height>0&&self.x>=0&&self.y>=0&&(1..=MAX_SIDE).contains(&self.width)&&(1..=MAX_SIDE).contains(&self.height)&&
  self.x.checked_add(self.width).is_some_and(|x|x<=g.source_width)&&self.y.checked_add(self.height).is_some_and(|y|y<=g.source_height)&&self.screen_rect(g).is_some()
 }
 pub fn screen_rect(&self,g:&Geometry)->Option<Region>{
  let x=g.origin_x.checked_add(self.x)?;let y=g.origin_y.checked_add(self.y)?;
  x.checked_add(self.width)?;y.checked_add(self.height)?;
  Some(Self{x,y,width:self.width,height:self.height})
 }
}
#[derive(Clone,Debug,Eq,PartialEq,Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request{
 #[serde(rename="type")]kind:String,session_id:String,turn_epoch:u64,request_id:String,
 pub observation_ref:FrameRef,pub region:Region,coordinate_space:String,
}
impl Request{
 fn valid_id(&self)->bool{self.request_id.len()==32&&self.request_id.bytes().all(|b|b.is_ascii_digit()||matches!(b,b'a'..=b'f'))}
 fn validate(&self,sid:&str,turn:u64,blocked:u64)->Result<(),&'static str>{
  if self.kind!="computer.roi.request"||self.session_id!=sid||!self.valid_id()||self.coordinate_space!=SPACE||self.turn_epoch==0||self.turn_epoch!=turn||self.turn_epoch<=blocked{return Err("roi_invalid_scope_or_epoch")}
  if self.observation_ref.session_id!=sid||self.observation_ref.stream_epoch!=1||self.observation_ref.frame_seq==0||!self.region.valid(&self.observation_ref.geometry){return Err("roi_invalid_region_or_reference")}
  Ok(())
 }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]enum Phase{Pending,Capturing,Sending}
struct State{turn:u64,blocked:u64,turn_count:u32,session_count:u32,used:Vec<String>,active:Option<(Request,Phase)>,accepted:Option<Instant>}
impl State{
 fn new()->Self{Self{turn:0,blocked:0,turn_count:0,session_count:0,used:Vec::new(),active:None,accepted:None}}
 fn set_turn(&mut self,turn:u64){if turn>self.turn{self.turn=turn;self.turn_count=0;if self.active.as_ref().is_some_and(|(q,_)|q.turn_epoch<turn){self.active=None}}}
 fn cancel(&mut self,turn:u64){self.blocked=self.blocked.max(turn);if self.active.as_ref().is_some_and(|(q,_)|q.turn_epoch<=self.blocked){self.active=None}}
 fn admit(&mut self,q:Request,sid:&str)->Result<(),&'static str>{
  q.validate(sid,self.turn,self.blocked)?;
  if self.used.contains(&q.request_id){return Err("roi_duplicate_request")}
  if self.active.is_some(){return Err("roi_busy")}
  if self.turn_count>=MAX_TURN||self.session_count>=MAX_SESSION{return Err("roi_budget_exhausted")}
  self.turn_count+=1;self.session_count+=1;self.used.push(q.request_id.clone());self.active=Some((q,Phase::Pending));self.accepted=Some(Instant::now());Ok(())
 }
 fn matches(&self,q:&Request,phase:Phase)->bool{self.turn==q.turn_epoch&&q.turn_epoch>self.blocked&&self.active.as_ref().is_some_and(|(a,p)|a==q&&*p==phase)}
}
enum Work{Image{q:Request,frame:FrameRef,source_capture_seq:u64,dpi:u32,raw:Vec<u8>},Reject{q:Request,code:&'static str}}
pub(crate) struct RoiAuthority{
 sid:String,frame:Arc<FrameAuthority>,state:Mutex<State>,send:SyncSender<Work>,stop:AtomicBool,worker:Mutex<Option<JoinHandle<()>>>,
}
impl RoiAuthority{
 pub fn new(rtc:Arc<RtcPeer>,frame:Arc<FrameAuthority>,sid:String)->Arc<Self>{
  let(tx,rx)=sync_channel::<Work>(2);
  let a=Arc::new(Self{sid,frame,state:Mutex::new(State::new()),send:tx,stop:AtomicBool::new(false),worker:Mutex::new(None)});
  let weak=Arc::downgrade(&a);let h=thread::spawn(move||loop{
   let Some(a)=weak.upgrade()else{break};if a.stop.load(Ordering::Acquire){break}
   match rx.recv_timeout(Duration::from_millis(50)){
    Ok(Work::Reject{q,code})=>{if !a.stop.load(Ordering::Acquire){let _=rtc.send_json(&json!({"type":"computer.roi.rejected","session_id":a.sid,"turn_epoch":q.turn_epoch,"request_id":q.request_id,"code":code}).to_string());}},
    Ok(Work::Image{q,frame,source_capture_seq,dpi,raw})=>a.send_image(&rtc,q,frame,source_capture_seq,dpi,raw),
    Err(std::sync::mpsc::RecvTimeoutError::Timeout)=>{},Err(_)=>break
   }
  });
  *a.worker.lock().unwrap()=Some(h);a
 }
 pub fn set_turn(&self,turn:u64){if let Ok(mut s)=self.state.lock(){s.set_turn(turn)}}
 pub fn cancel_through(&self,turn:u64){if let Ok(mut s)=self.state.lock(){s.cancel(turn)}}
 fn reject(&self,q:Request,code:&'static str){if q.session_id==self.sid&&q.valid_id(){let _=self.send.try_send(Work::Reject{q,code});}}
 pub fn request(&self,v:&Value){
  let Ok(q)=serde_json::from_value::<Request>(v.clone())else{return};
  let validation=self.state.lock().map_err(|_|"roi_state_unavailable").and_then(|s|q.validate(&self.sid,s.turn,s.blocked));
  if let Err(code)=validation{self.reject(q,code);return}
  let r=serde_json::to_value(&q.observation_ref).ok().and_then(|v|self.frame.lookup(&v));
  if !r.as_ref().is_some_and(|r|self.frame.geometry_current(r)){self.reject(q,"roi_reference_unavailable");return}
  let result=self.state.lock().map_err(|_|"roi_state_unavailable").and_then(|mut s|s.admit(q.clone(),&self.sid));
  if let Err(code)=result{self.reject(q,code)}
 }
 pub fn cancel_current_request(&self){
  if let Ok(mut s)=self.state.lock(){if let Some((q,_))=s.active.take(){drop(s);self.reject(q,"roi_cancelled");}}
 }
 pub fn expire_pending(&self){
  if let Ok(mut s)=self.state.lock(){
   if s.accepted.is_some_and(|t|t.elapsed()>Duration::from_secs(2))&&s.active.as_ref().is_some_and(|(_,phase)|*phase==Phase::Pending){
    if let Some((q,_))=s.active.take(){drop(s);self.reject(q,"roi_capture_wait_timeout");}
   }
  }
 }
 pub fn take_for_capture(&self,g:&Geometry)->Option<Request>{
  let mut s=self.state.lock().ok()?;
  let Some((q,Phase::Pending))=s.active.clone()else{return None};
  if q.observation_ref.geometry!=*g||!q.region.valid(g)||!physical_pixels_aware(){
   s.active=None;drop(s);self.reject(q,"roi_geometry_or_dpi_changed");return None
  }
  s.active=Some((q.clone(),Phase::Capturing));Some(q)
 }
 pub fn capture_failed(&self,q:Request,code:&'static str){
  if let Ok(mut s)=self.state.lock(){if s.matches(&q,Phase::Capturing){s.active=None;drop(s);self.reject(q,code);}}
 }
 pub fn complete(&self,q:Request,frame:FrameRef,source_capture_seq:u64,dpi:u32,raw:Vec<u8>){
  let expected=(q.region.width as usize*3).div_ceil(4)*4*q.region.height as usize;
  if source_capture_seq==0||dpi==0||raw.len()!=expected||frame.geometry!=q.observation_ref.geometry||frame.frame_seq<=q.observation_ref.frame_seq||frame.session_id!=self.sid{
   self.capture_failed(q,"roi_native_capture_unavailable");return
  }
  if let Ok(mut s)=self.state.lock(){if !s.matches(&q,Phase::Capturing){return}s.active=Some((q.clone(),Phase::Sending));}
  if self.send.try_send(Work::Image{q:q.clone(),frame,source_capture_seq,dpi,raw}).is_err(){self.finish(q,"roi_response_queue_full");}
 }
 fn active(&self,q:&Request)->bool{!self.stop.load(Ordering::Acquire)&&self.state.lock().is_ok_and(|s|s.matches(q,Phase::Sending))}
 fn finish(&self,q:Request,code:&'static str){
  if let Ok(mut s)=self.state.lock(){if s.matches(&q,Phase::Sending){s.active=None;drop(s);if !code.is_empty(){self.reject(q,code)}}}
 }
 fn send_image(&self,rtc:&RtcPeer,q:Request,f:FrameRef,source_capture_seq:u64,dpi:u32,raw:Vec<u8>){
  if !self.active(&q){return}
  // Never claim a crop's ordinary RTP reference until the exact frame metadata really left the client.
  let started=Instant::now();let deadline=started+Duration::from_secs(1);
  let mut exact=false;
  while self.active(&q)&&Instant::now()<deadline{
   if self.frame.lookup_seq(f.frame_seq,||!self.active(&q)).as_ref()==Some(&f){exact=true;break}
  }
  if !exact{self.finish(q,"roi_push_reference_unavailable");return}
  let current=self.frame.lookup(&serde_json::to_value(&f).unwrap());
  let Some(current)=current.filter(|r|self.frame.geometry_current(r))else{self.finish(q,"roi_capture_scope_changed");return};
  let Some(rect)=q.region.screen_rect(&f.geometry)else{self.finish(q,"roi_invalid_region_or_reference");return};
  let png=encode_bgr24_png_uncompressed(&raw,q.region.width as usize,q.region.height as usize);
  if png.is_empty()||png.len()>MAX_PNG{self.finish(q,"roi_png_bound");return}
  let hash=ring::digest::digest(&ring::digest::SHA256,&png).as_ref().iter().map(|b|format!("{b:02x}")).collect::<String>();
  let count=png.len().div_ceil(CHUNK);
  let begin=json!({"type":"computer.roi.begin","session_id":self.sid,"turn_epoch":q.turn_epoch,"request_id":q.request_id,
   "observation_ref":f,"region":q.region,"coordinate_space":SPACE,"encoding":"png","total_bytes":png.len(),"chunk_count":count,"sha256":hash,
   "source_capture_seq":source_capture_seq,"source_dpi":dpi,"source_screen_rect":rect});
  let send=|v:Value|started.elapsed()<Duration::from_secs(5)&&self.active(&q)&&self.frame.geometry_current(&current)&&rtc.send_json(&v.to_string());
  if !send(begin){self.finish(q,"roi_delivery_failed");return}
  for(i,b)in png.chunks(CHUNK).enumerate(){
   let msg=json!({"type":"computer.roi.chunk","session_id":self.sid,"turn_epoch":q.turn_epoch,"request_id":q.request_id,"index":i,"data_b64":base64_encode(b)});
   if !send(msg){self.finish(q,"roi_delivery_failed");return}
   thread::yield_now();
  }
  if !send(json!({"type":"computer.roi.end","session_id":self.sid,"turn_epoch":q.turn_epoch,"request_id":q.request_id,"sha256":hash})){self.finish(q,"roi_delivery_failed");return}
  self.finish(q,"");
 }
 pub fn stop(&self){self.stop.store(true,Ordering::Release);if let Ok(mut s)=self.state.lock(){s.active=None;}if let Ok(mut h)=self.worker.lock(){if let Some(h)=h.take(){let _=h.join();}}}
}
#[cfg(test)]mod tests{
 use super::*;
 fn geom()->Geometry{Geometry{epoch:1,scope_id:"scope".into(),frame_width:1280,frame_height:720,source_width:1919,source_height:1079,origin_x:-1919,origin_y:311}}
 fn req(i:u32,turn:u64)->Request{Request{kind:"computer.roi.request".into(),session_id:"s".into(),turn_epoch:turn,request_id:format!("{i:032x}"),observation_ref:FrameRef{session_id:"s".into(),stream_epoch:1,frame_seq:2,rtp_timestamp:8,capture_mono_ms:12,push_mono_ms:15,capture_ntp_ms:19,geometry:geom()},region:Region{x:1791,y:951,width:128,height:128},coordinate_space:SPACE.into()}}
 #[test]fn physical_negative_origin_edge_and_non_integer_scale(){
  let g=geom();let r=req(1,1).region;assert!(r.valid(&g));assert_eq!(r.screen_rect(&g),Some(Region{x:-128,y:1262,width:128,height:128}));
  let mut bad=r;bad.x+=1;assert!(!bad.valid(&g));bad=r;bad.width=129;assert!(!bad.valid(&g));bad=r;bad.x=-1;assert!(!bad.valid(&g));
  // Model geometry may represent a physical raster of the same logical 1280x720
  // window at varied DPI. The protocol is source-physical; no second DPI division.
  for dpi in [96,120,144,192]{
   let mut g=geom();g.source_width=1280*dpi/96;g.source_height=720*dpi/96;
   let region=Region{x:g.source_width-128,y:g.source_height-64,width:128,height:64};
   assert!(region.valid(&g));let a=region.screen_rect(&g).unwrap();
   assert_eq!(a.x+a.width,g.origin_x+g.source_width);
   assert_eq!(a.y+a.height,g.origin_y+g.source_height);
   // Crop-local center maps to the precise physical pixel, and its frame rational coordinate
   // is scaled by actual raster widths/heights, not by logical or DPI units again.
   let sx=region.x+64;let sy=region.y+32;
   let fx=sx as f64*g.frame_width as f64/g.source_width as f64;
   let fy=sy as f64*g.frame_height as f64/g.source_height as f64;
   assert!((fx*g.source_width as f64/g.frame_width as f64-sx as f64).abs()<1e-9);
   assert!((fy*g.source_height as f64/g.frame_height as f64-sy as f64).abs()<1e-9);
   assert_eq!((a.x+64,a.y+32),(g.origin_x+sx,g.origin_y+sy));
  }
 }
 #[test]fn admit_limits_duplicate_cancel_and_new_epoch(){
  let mut s=State::new();s.set_turn(1);let q=req(1,1);assert!(s.admit(q.clone(),"s").is_ok());
  assert_eq!(s.admit(req(2,1),"s"),Err("roi_busy"));s.active=None;
  assert_eq!(s.admit(q,"s"),Err("roi_duplicate_request"));assert!(s.admit(req(2,1),"s").is_ok());
  s.active=None;assert_eq!(s.admit(req(3,1),"s"),Err("roi_budget_exhausted"));s.cancel(1);
  assert_eq!(s.admit(req(4,1),"s"),Err("roi_invalid_scope_or_epoch"));s.set_turn(2);assert!(s.admit(req(4,2),"s").is_ok());
  s.cancel(2);assert!(s.active.is_none());
 }
 #[test]fn session_budget_and_max_png_chunk_bound(){
  let mut s=State::new();for t in 1..=6{s.set_turn(t);for n in 0..2{assert!(s.admit(req((t*2+n) as u32,t),"s").is_ok());s.active=None;}}
  s.set_turn(7);assert_eq!(s.admit(req(20,7),"s"),Err("roi_budget_exhausted"));
  let png=encode_bgr24_png_uncompressed(&vec![127;128*128*3],128,128);
  assert!(png.len()<MAX_PNG);assert!(png.chunks(CHUNK).all(|b|base64_encode(b).len()<=8192));assert!(png.len().div_ceil(CHUNK)<=11);
 }
}
