//! Pure coordinate conversion plus strict, read-only Win32 pointer target identity.
//! No input or automatic recovery is dispatched here.
use crate::{platform::win32 as w,ui};
use std::ffi::c_void;
#[repr(C)] #[derive(Default)] struct FileTime {low:u32,high:u32}
#[link(name="kernel32")] extern "system" {
 fn GetProcessTimes(process:w::HANDLE,creation:*mut FileTime,exit:*mut FileTime,kernel:*mut FileTime,user:*mut FileTime)->w::BOOL;
}
#[link(name="user32")] extern "system" {
 fn IsWindow(hwnd:w::HWND)->w::BOOL;
 fn IsWindowEnabled(hwnd:w::HWND)->w::BOOL;
 fn GetClientRect(hwnd:w::HWND,rect:*mut w::RECT)->w::BOOL;
 fn GetDpiForWindow(hwnd:w::HWND)->u32;
}
#[derive(Clone,Debug,PartialEq,Eq)]
pub(crate) struct WindowStamp {
 pub hwnd:usize,pub pid:u32,pub tid:u32,pub creation:u64,pub rect:[i32;4],pub dpi:u32,pub class:Vec<u16>,
}
impl WindowStamp {
 pub fn sample(hwnd:w::HWND)->Option<Self>{Self::sample_identity(hwnd,true)}
 // Separate app-open authority only. Never use hidden/minimized stamps for coordinate input.
 pub fn sample_any_visibility(hwnd:w::HWND)->Option<Self>{Self::sample_identity(hwnd,false)}
 fn sample_identity(hwnd:w::HWND,visible:bool)->Option<Self>{
  unsafe{
   if hwnd.is_null()||IsWindow(hwnd)==0||(visible&&(w::IsWindowVisible(hwnd)==0||w::IsIconic(hwnd)!=0)){return None}
   let mut pid=0;let tid=w::GetWindowThreadProcessId(hwnd,&mut pid);if pid==0||tid==0{return None}
   let hp=w::OpenProcess(w::PROCESS_QUERY_LIMITED_INFORMATION,0,pid);if hp.is_null(){return None}
   let(mut c,mut e,mut k,mut u)=(FileTime::default(),FileTime::default(),FileTime::default(),FileTime::default());
   let ok=GetProcessTimes(hp,&mut c,&mut e,&mut k,&mut u);let closed=w::CloseHandle(hp);
   if ok==0||closed==0{return None}
   let mut r=w::RECT::default();if w::GetWindowRect(hwnd,&mut r)==0||r.right<=r.left||r.bottom<=r.top{return None}
   let mut name=[0u16;256];let n=w::GetClassNameW(hwnd,name.as_mut_ptr(),name.len() as i32);
   let dpi=GetDpiForWindow(hwnd);if n<=0||dpi==0{return None}
   // Re-read PID/TID to reject destruction/reassociation while sampling.
   let mut pid2=0;if w::GetWindowThreadProcessId(hwnd,&mut pid2)!=tid||pid!=pid2{return None}
   Some(Self{hwnd:hwnd as usize,pid,tid,creation:(c.high as u64)<<32|c.low as u64,rect:[r.left,r.top,r.right,r.bottom],dpi,class:name[..n as usize].to_vec()})
  }
 }
 pub fn identity_eq(&self,b:&Self)->bool{
  self.hwnd==b.hwnd&&self.pid==b.pid&&self.tid==b.tid&&self.creation==b.creation&&self.class==b.class
 }
 pub fn hwnd(&self)->w::HWND{self.hwnd as w::HWND}
 pub fn enabled(&self)->bool{unsafe{IsWindowEnabled(self.hwnd())!=0}}
 pub fn size(&self)->(i32,i32){(self.rect[2]-self.rect[0],self.rect[3]-self.rect[1])}
}
pub(super) fn map_point(frame:(i32,i32),frame_size:(i32,i32),origin:(i32,i32),size:(i32,i32))->Option<(i32,i32)>{
 let (x,y)=frame;let(fw,fh)=frame_size;let(sw,sh)=size;
 if fw<=0||fh<=0||sw<=0||sh<=0||x<0||x>=fw||y<0||y>=fh{return None}
 Some((origin.0+((x as f64/fw as f64*sw as f64).round() as i32).clamp(0,sw-1),
       origin.1+((y as f64/fh as f64*sh as f64).round() as i32).clamp(0,sh-1)))
}
fn client_point(hwnd:w::HWND,screen:(i32,i32),require_inside:bool)->Option<(i32,i32)>{
 unsafe{
  let mut pt=w::POINT{x:screen.0,y:screen.1};
  if ScreenToClient_checked(hwnd,&mut pt)==false{return None}
  if require_inside{
   let mut c=w::RECT::default();if GetClientRect(hwnd,&mut c)==0||pt.x<c.left||pt.x>=c.right||pt.y<c.top||pt.y>=c.bottom{return None}
  }
  if !(-32768..=32767).contains(&pt.x)||!(-32768..=32767).contains(&pt.y){return None}
  Some((pt.x,pt.y))
 }
}
#[allow(non_snake_case)] unsafe fn ScreenToClient_checked(hwnd:w::HWND,p:*mut w::POINT)->bool{w::ScreenToClient(hwnd,p)!=0}
#[derive(Clone,Debug,PartialEq,Eq)]
pub(crate) struct PointerPin {
 pub frame:(i32,i32),pub screen:(i32,i32),pub local:(i32,i32),
 pub root:Option<WindowStamp>,pub child:Option<WindowStamp>,pub targeted:bool,
}
pub(super) fn screen_for(frame:(i32,i32),frame_size:(i32,i32),origin:(i32,i32),size:(i32,i32),initial:Option<&WindowStamp>)->Option<(i32,i32)>{
 if let Some(init)=initial{
  let cur=WindowStamp::sample(init.hwnd())?;
  if !init.identity_eq(&cur)||cur.size()!=size||cur.dpi!=init.dpi{return None}
  return map_point(frame,frame_size,(cur.rect[0],cur.rect[1]),size)
 }
 // This client currently captures the primary display; any live geometry change invalidates the sampled viewport.
 let actual=unsafe{(w::GetSystemMetrics(w::SM_CXSCREEN),w::GetSystemMetrics(w::SM_CYSCREEN))};
 if origin!=(0,0)||actual!=size{return None}
 map_point(frame,frame_size,origin,size)
}
pub(super) fn pin(frame:(i32,i32),frame_size:(i32,i32),origin:(i32,i32),size:(i32,i32),initial:Option<&WindowStamp>,targeted:bool,dry:bool,for_commit:bool)->Option<PointerPin>{
 if dry{
  let screen=map_point(frame,frame_size,origin,size)?;
  return Some(PointerPin{frame,screen,local:frame,root:None,child:None,targeted})
 }
 if targeted&&initial.is_none(){return None}
 let screen=screen_for(frame,frame_size,origin,size,initial)?;
 unsafe{
  if targeted{
   let init=initial?;let root=WindowStamp::sample(init.hwnd())?;
   if !init.identity_eq(&root)||root.size()!=size||root.dpi!=init.dpi{return None}
   // The explicit target window is captured window-relative, never resolve unrelated global windows.
   struct Ctx{p:(i32,i32),best_area:i64,best:Option<usize>}
   unsafe extern "system" fn child_cb(h:w::HWND,param:w::LPARAM)->w::BOOL{
    let c=&mut *(param as *mut Ctx);let mut r=w::RECT::default();
    if w::IsWindowVisible(h)!=0&&w::GetWindowRect(h,&mut r)!=0&&c.p.0>=r.left&&c.p.0<r.right&&c.p.1>=r.top&&c.p.1<r.bottom{
     let area=(r.right-r.left) as i64*(r.bottom-r.top) as i64;
     if area>0&&area<c.best_area{c.best_area=area;c.best=Some(h as usize)}
    }1
   }
   let mut c=Ctx{p:screen,best_area:i64::MAX,best:None};
   w::EnumChildWindows(root.hwnd(),Some(child_cb),&mut c as *mut Ctx as w::LPARAM);
   let h=c.best.unwrap_or(root.hwnd) as w::HWND;
   let child=WindowStamp::sample(h)?;
   if child.pid!=root.pid|| (for_commit&&(!child.enabled()||!root.enabled())){return None}
   let local=client_point(h,screen,true)?;
   Some(PointerPin{frame,screen,local,root:Some(root),child:Some(child),targeted:true})
  }else{
   // A free pointer move may cross blank areas; irreversible pointer events require an actual current target.
   let h=w::WindowFromPoint(w::POINT{x:screen.0,y:screen.1});
   if h.is_null(){return if for_commit{None}else{Some(PointerPin{frame,screen,local:screen,root:None,child:None,targeted:false})}}
   let r=w::GetAncestor(h,w::GA_ROOT);let root=WindowStamp::sample(if r.is_null(){h}else{r});
   let child=WindowStamp::sample(h);
   if for_commit{
    let a=root.as_ref()?;let b=child.as_ref()?;
    if ui::is_own_hwnd(a.hwnd())||ui::is_own_hwnd(b.hwnd())||!a.enabled()||!b.enabled(){return None}
   }
   Some(PointerPin{frame,screen,local:screen,root,child,targeted:false})
  }
 }
}
pub(super) fn pinned_release_point(pin:&PointerPin,screen:(i32,i32))->Option<(w::HWND,(i32,i32))>{
 let prior=pin.child.as_ref()?;let current=WindowStamp::sample(prior.hwnd())?;
 if !prior.identity_eq(&current){return None}
 Some((prior.hwnd(),client_point(prior.hwnd(),screen,false)?))
}
#[cfg(test)]
mod tests{
 use super::*;
 #[test]fn coherent_crop_and_negative_origin(){assert_eq!(map_point((640,360),(1280,720),(300,200),(800,450)),Some((700,425)));assert_eq!(map_point((640,360),(1280,720),(-1280,0),(1280,720)),Some((-640,360)));assert_eq!(map_point((640,360),(1280,720),(0,0),(1920,1080)),Some((960,540)));}
 #[test]fn reject_outside(){assert!(map_point((1280,20),(1280,720),(0,0),(1920,1080)).is_none());assert!(map_point((2,-1),(1280,720),(0,0),(1920,1080)).is_none());}
}