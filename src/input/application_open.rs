//! Typed, turn-bound explicit-user application opening policy.
//! No shell interpolation, free-form command, arbitrary path or auto-retry.
#[cfg(target_os="windows")] use crate::input::pointer_guard::WindowStamp;
#[cfg(target_os="windows")] use crate::{platform::win32 as w,ui};
use serde_json::Value;
#[cfg(target_os="windows")] use std::{path::{Path,PathBuf},ffi::OsStr,os::windows::{ffi::OsStrExt,fs::OpenOptionsExt},fs::OpenOptions};
#[cfg(target_os="macos")] mod macos;
#[cfg(target_os="macos")] pub(crate) use macos::{focus_existing,installed_path,spawn_exact};
#[derive(Clone,Copy,Debug,Eq,PartialEq)]pub(crate) enum App{Chrome,#[cfg(target_os="macos")] Safari,Edge,WeChat,QQ,Antigravity,Codex,Terminal,PowerShell,Cmd,Explorer,Settings,Notepad,Calculator,Paint}
impl App{
 pub fn from_alias(s:&str)->Option<Self>{Some(match s.trim().to_lowercase().as_str(){
  #[cfg(target_os="macos")] "browser"|"浏览器"=>macos::default_browser(),
  #[cfg(target_os="macos")] "safari"|"safari浏览器"=>Self::Safari,
  #[cfg(target_os="macos")] "finder"|"访达"=>Self::Explorer,
  #[cfg(target_os="macos")] "system settings"|"system preferences"|"系统偏好设置"=>Self::Settings,
  #[cfg(target_os="macos")] "textedit"|"文本编辑"=>Self::Notepad,
  "chrome"|"google chrome"|"谷歌浏览器"|"谷歌"=>Self::Chrome,
  #[cfg(target_os="windows")] "browser"|"浏览器"=>Self::Chrome,
  "edge"|"microsoft edge"|"edge浏览器"=>Self::Edge,
  "wechat"|"weixin"|"微信"=>Self::WeChat,"qq"=>Self::QQ,
  "antigravity"|"反重力"=>Self::Antigravity,"codex"=>Self::Codex,
  "terminal"|"windows terminal"|"wt"|"终端"|"windows终端"=>Self::Terminal,
  "powershell"|"windows powershell"=>Self::PowerShell,"cmd"|"命令提示符"=>Self::Cmd,
  "explorer"|"file explorer"|"资源管理器"|"文件管理器"=>Self::Explorer,
  "settings"|"ms-settings"|"设置"|"系统设置"=>Self::Settings,
  "notepad"|"记事本"=>Self::Notepad,"calc"|"calculator"|"计算器"=>Self::Calculator,"paint"|"mspaint"|"画图"=>Self::Paint,_=>return None
 })}
 #[cfg(target_os="windows")] pub fn exes(self)->&'static [&'static str]{match self{
  Self::Chrome=>&["chrome.exe"],Self::Edge=>&["msedge.exe"],Self::WeChat=>&["weixin.exe","wechat.exe"],
  Self::QQ=>&["qq.exe"],Self::Antigravity=>&["antigravity.exe"],Self::Codex=>&["codex.exe"],
  Self::Terminal=>&["windowsterminal.exe","wt.exe"],Self::PowerShell=>&["powershell.exe","pwsh.exe"],Self::Cmd=>&["cmd.exe"],
  Self::Explorer=>&["explorer.exe"],Self::Settings=>&["systemsettings.exe"],Self::Notepad=>&["notepad.exe"],Self::Calculator=>&["calculatorapp.exe","calc.exe"],Self::Paint=>&["mspaint.exe","paint.exe"]
 }}
 #[cfg(target_os="windows")] pub fn matches_exe(self,name:&str)->bool{self.exes().iter().any(|e|name.eq_ignore_ascii_case(e))}
 #[cfg(target_os="windows")] pub fn top_window(self,h:w::HWND,name:&str)->bool{
  self.matches_exe(name) && self.valid_main_window(h)
 }
 #[cfg(target_os="windows")] pub(super) fn valid_main_window(self,h:w::HWND)->bool{
  if ui::is_own_hwnd(h){return false}
  let mut cls=[0u16;256];let mut title=[0u16;512];
  unsafe{
   let n=w::GetClassNameW(h,cls.as_mut_ptr(),cls.len() as i32);
   if n<=0{return false}
   let c=String::from_utf16_lossy(&cls[..n as usize]).to_lowercase();
   let ex=w::GetWindowLongPtrW(h,w::GWL_EXSTYLE) as u32;
   if ex&(w::WS_EX_TOOLWINDOW|w::WS_EX_NOACTIVATE)!=0||matches!(c.as_str(),"progman"|"workerw"|"shell_traywnd"|"shell_secondarytraywnd"){return false}
   if self==Self::Explorer{return matches!(c.as_str(),"cabinetwclass"|"explorewclass")}
   w::GetWindowTextW(h,title.as_mut_ptr(),title.len() as i32)>0
  }
 }
}
pub(crate) fn authority(v:Option<&Value>,turn:u64,target:&str)->Option<App>{
 let o=v?.as_object()?;if turn==0||o.len()!=3||o.get("turn_epoch")?.as_u64()!=Some(turn)||o.get("target")?.as_str()!=Some(target)||o.get("mode")?.as_str()!=Some("explicit_user_open"){return None}
 App::from_alias(target)
}
#[cfg(target_os="windows")] #[link(name="advapi32")]extern "system"{fn RegGetValueW(hkey:isize,sub:*const u16,value:*const u16,flags:u32,kind:*mut u32,data:*mut u8,size:*mut u32)->i32;}
#[cfg(target_os="windows")] #[link(name="kernel32")]extern "system"{fn GetWindowsDirectoryW(buf:*mut u16,size:u32)->u32;fn GetSystemDirectoryW(buf:*mut u16,size:u32)->u32;}
#[cfg(target_os="windows")] #[link(name="user32")]extern "system"{fn ShowWindowAsync(h:w::HWND,cmd:i32)->w::BOOL;}
#[cfg(target_os="windows")] fn wide(s:&OsStr)->Vec<u16>{s.encode_wide().chain(Some(0)).collect()}
#[cfg(target_os="windows")] fn local_absolute(p:&Path)->bool{
 let s=p.to_string_lossy();
 let q=s.strip_prefix(r"\\?\").unwrap_or(&s);
 let b=q.as_bytes();b.len()>3&&b[0].is_ascii_alphabetic()&&b[1]==b':'&&(b[2]==b'\\'||b[2]==b'/')&&!q.contains(['\0','"','<','>','|'])&&!q[2..].contains(':')
}
#[cfg(target_os="windows")] pub(crate) fn exact_path(app:App,path:&Path)->Option<PathBuf>{
 if !local_absolute(path){return None}
 let p=path.canonicalize().ok()?;if !local_absolute(&p)||!p.is_file()||!app.matches_exe(p.file_name()?.to_str()?){return None}
 Some(p)
}
#[cfg(target_os="windows")] fn get_registry_path(root:isize,exe:&str)->Option<PathBuf>{
 let sub=wide(OsStr::new(&format!(r"Software\Microsoft\Windows\CurrentVersion\App Paths\{exe}")));
 let mut buf=vec![0u16;32768];let mut size=(buf.len()*2) as u32;let mut kind=0;
 // App Paths default value, only REG_SZ; never interpret command arguments or expand arbitrary variables.
 if unsafe{RegGetValueW(root,sub.as_ptr(),std::ptr::null(),2,&mut kind,buf.as_mut_ptr().cast(),&mut size)}!=0||kind!=1||size<2||size as usize>buf.len()*2{return None}
 let n=(size/2) as usize;let end=buf[..n].iter().position(|x|*x==0)?;
 if buf[end..n].iter().any(|x|*x!=0){return None}
 let v=String::from_utf16(&buf[..end]).ok()?;let s=v.trim();let s=s.strip_prefix('"').and_then(|s|s.strip_suffix('"')).unwrap_or(s);Some(PathBuf::from(s))
}
#[cfg(target_os="windows")] fn system_dir(system:bool)->Option<PathBuf>{
 let mut buf=[0u16;32768];let n=unsafe{if system{GetSystemDirectoryW(buf.as_mut_ptr(),buf.len() as u32)}else{GetWindowsDirectoryW(buf.as_mut_ptr(),buf.len() as u32)}} as usize;
 if n==0||n>=buf.len(){return None}Some(PathBuf::from(String::from_utf16(&buf[..n]).ok()?))
}
#[cfg(target_os="windows")] pub(crate) fn installed_path(app:App)->Result<PathBuf,&'static str>{
 let mut candidates=Vec::<PathBuf>::new();
 let preferred=match app {
  App::Explorer=>system_dir(false).map(|p|p.join("explorer.exe")),
  App::Cmd=>system_dir(true).map(|p|p.join("cmd.exe")),
  App::PowerShell=>system_dir(true).map(|p|p.join("WindowsPowerShell").join("v1.0").join("powershell.exe")),
  App::Notepad=>system_dir(true).map(|p|p.join("notepad.exe")),
  App::Calculator=>system_dir(true).map(|p|p.join("calc.exe")),
  App::Paint=>system_dir(true).map(|p|p.join("mspaint.exe")),
  App::Settings=>system_dir(false).map(|p|p.join("ImmersiveControlPanel").join("SystemSettings.exe")),
  _=>None};
 if let Some(p)=preferred.and_then(|p|exact_path(app,&p)){return Ok(p)}
 // Predefined HKCU/HKLM App Paths only, fixed canonical executable names.
 for &exe in app.exes(){
  for root in [0x80000001u32 as i32 as isize,0x80000002u32 as i32 as isize]{
   if let Some(p)=get_registry_path(root,exe).and_then(|p|exact_path(app,&p)){
    if !candidates.iter().any(|a|a.to_string_lossy().eq_ignore_ascii_case(&p.to_string_lossy())){candidates.push(p)}
   }
  }
 }
 match candidates.len(){1=>Ok(candidates.remove(0)),0=>Err("application_path_unavailable"),_=>Err("application_target_ambiguous")}
}
#[cfg(target_os="windows")] pub(crate) fn focus_existing(stamp:&WindowStamp,app:App)->bool{
 let h=stamp.hwnd();let Some(current)=WindowStamp::sample_any_visibility(h)else{return false};
 if current!=*stamp||!current.enabled(){return false}
 if !super::executor::app_matches_stamp(app,&current){return false}
 // One native request only, never fall back to clicking or blindly restarting an application.
 unsafe{if w::IsIconic(h)!=0||w::IsWindowVisible(h)==0{ShowWindowAsync(h,w::SW_RESTORE)!=0}else{w::SetForegroundWindow(h)!=0}}
}
#[cfg(target_os="windows")] pub(crate) fn spawn_exact(app:App,path:&Path)->bool{
 let Some(canon)=exact_path(app,path)else{return false};
 // Hold a read handle disallowing concurrent writes/deletes during the explicit app launch.
 let Ok(_pin)=OpenOptions::new().read(true).share_mode(1).open(&canon)else{return false};
 if exact_path(app,path).as_ref()!=Some(&canon){return false}
 // Direct resolved executable; no cmd, ShellExecute, arguments, or replays.
 std::process::Command::new(canon).spawn().is_ok()
}
#[cfg(test)]mod tests{
 use super::*;use serde_json::json;
 #[test]fn exact_user_turn_target_and_mode(){
  let a=json!({"turn_epoch":4,"target":"微信","mode":"explicit_user_open"});
  assert_eq!(authority(Some(&a),4,"微信"),Some(App::WeChat));
  assert!(authority(Some(&a),3,"微信").is_none());assert!(authority(Some(&a),4,"QQ").is_none());
  let mut bad=a.clone();bad["extra"]=json!(true);assert!(authority(Some(&bad),4,"微信").is_none());
 }
 #[test]fn known_names_no_command_injection(){
  for s in ["cmd /c calc","chrome & calc","C:\\app.exe","https://example.test","打开微信","wechat.exe"]{assert!(App::from_alias(s).is_none())}
  #[cfg(target_os="windows")]{
  assert!(App::from_alias("Chrome").unwrap().matches_exe("CHROME.EXE"));
  assert!(!App::WeChat.matches_exe("WechatHelper.exe"));
  }
  assert_eq!(App::from_alias("paint"),Some(App::Paint));
 }
 #[cfg(target_os="windows")] #[test]fn local_absolute_no_unc_ads_or_args(){
  assert!(local_absolute(Path::new(r"C:\Program Files\app.exe")));
  assert!(!local_absolute(Path::new(r"\\server\share\app.exe")));
  assert!(!local_absolute(Path::new(r"C:\app.exe:stream")));
  assert!(!local_absolute(Path::new(r#"C:\app.exe" /c"#)));
  assert!(!local_absolute(Path::new(r"app.exe")));
 }
}
