//! Narrow FFI to the public libopus 1.6 encoder API, not the original private RTC DLL.
//! API: https://www.opus-codec.org/docs/opus_api-1.6/group__opus__encoder.html
use std::{cell::Cell,ffi::{c_char,c_void},io::Read,marker::PhantomData,os::windows::{ffi::OsStrExt,fs::OpenOptionsExt},path::Path,ptr::NonNull};
use bytes::Bytes;
use crate::media_rtp::pcm20ms;
const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR:u32=0x100;
const LOAD_LIBRARY_SEARCH_DEFAULT_DIRS:u32=0x1000;
const FILE_SHARE_READ:u32=1;
const OPUS_APPLICATION_VOIP:i32=2048;
#[link(name="kernel32")]unsafe extern "system" {
    fn LoadLibraryExW(lpLibFileName:*const u16,hFile:*mut c_void,dwFlags:u32)->*mut c_void;
    fn GetProcAddress(hModule:*mut c_void,lpProcName:*const c_char)->*mut c_void;
    fn FreeLibrary(hLibModule:*mut c_void)->i32;
}
type Create=unsafe extern "C" fn(i32,i32,i32,*mut i32)->*mut c_void;
type Encode=unsafe extern "C" fn(*mut c_void,*const i16,i32,*mut u8,i32)->i32;
type Destroy=unsafe extern "C" fn(*mut c_void);
type NumSamples=unsafe extern "C" fn(*const u8,i32,i32)->i32;
type Version=unsafe extern "C" fn()->*const c_char;
struct Library(NonNull<c_void>);
impl Drop for Library{fn drop(&mut self){unsafe{FreeLibrary(self.0.as_ptr());}}}
impl Library{
    fn verified(path:&Path,expected_sha256:&str)->Result<Self,&'static str>{
        if !path.is_absolute()||expected_sha256.len()!=64||!expected_sha256.bytes().all(|x|x.is_ascii_hexdigit()&&!x.is_ascii_uppercase()){return Err("opus_library_scope")}
        let mut f=std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(path).map_err(|_|"opus_library_open")?;
        if f.metadata().map_err(|_|"opus_library_metadata")?.len()>8*1024*1024{return Err("opus_library_size")}
        let mut b=Vec::new();f.read_to_end(&mut b).map_err(|_|"opus_library_read")?;
        let digest=ring::digest::digest(&ring::digest::SHA256,&b);let got=digest.as_ref().iter().map(|x|format!("{x:02x}")).collect::<String>();if got!=expected_sha256{return Err("opus_library_hash")}
        let path=path.canonicalize().map_err(|_|"opus_library_path")?;let wide:Vec<u16>=path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let h=unsafe{LoadLibraryExW(wide.as_ptr(),std::ptr::null_mut(),LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR|LOAD_LIBRARY_SEARCH_DEFAULT_DIRS)};
        drop(f);NonNull::new(h).map(Self).ok_or("opus_library_load")
    }
    fn symbol<T:Copy>(&self,name:&[u8])->Result<T,&'static str>{
        assert_eq!(std::mem::size_of::<T>(),std::mem::size_of::<*mut c_void>());
        if name.last()!=Some(&0){return Err("opus_symbol_name")}
        let p=unsafe{GetProcAddress(self.0.as_ptr(),name.as_ptr().cast())};if p.is_null(){return Err("opus_export_missing")}
        // The sole call sites use exact fixed public ABI signatures above.
        Ok(unsafe{std::mem::transmute_copy(&p)})
    }
}
enum OpusBackend{
    Dll{state:NonNull<c_void>,encode:Encode,destroy:Destroy,num_samples:NumSamples,_library:Library},
    Builtin(Box<opus1::OpusEncoder>),
}
pub struct OpusEncoder{
    backend:OpusBackend,_exclusive:PhantomData<Cell<()>>,
}
// libopus encoder state and opus1::OpusEncoder are owned exclusively by this object
// and invoked only with &mut self. Moving ownership between worker threads is safe.
unsafe impl Send for OpusEncoder{}
impl OpusEncoder{
    pub fn open(path:&Path,sha256:&str)->Result<Self,&'static str>{
        let lib=Library::verified(path,sha256)?;let create:Create=lib.symbol(b"opus_encoder_create\0")?;let encode:Encode=lib.symbol(b"opus_encode\0")?;let destroy:Destroy=lib.symbol(b"opus_encoder_destroy\0")?;let num_samples:NumSamples=lib.symbol(b"opus_packet_get_nb_samples\0")?;let version:Version=lib.symbol(b"opus_get_version_string\0")?;
        let v=unsafe{version()};if v.is_null(){return Err("opus_version")}
        let txt=unsafe{std::ffi::CStr::from_ptr(v)}.to_str().map_err(|_|"opus_version")?;if !txt.starts_with("libopus 1."){return Err("opus_version")}
        let mut error=0;let state=unsafe{create(48000,1,OPUS_APPLICATION_VOIP,&mut error)};if error!=0{if !state.is_null(){unsafe{destroy(state)}}return Err("opus_create")}
        Ok(Self{backend:OpusBackend::Dll{state:NonNull::new(state).ok_or("opus_create")?,encode,destroy,num_samples,_library:lib},_exclusive:PhantomData})
    }
    pub fn builtin()->Result<Self,&'static str>{
        let enc=opus1::OpusEncoder::new(opus1::SampleRate::Hz48000,opus1::Channels::Mono,opus1::Application::Voip).map_err(|_|"opus_create")?;
        Ok(Self{backend:OpusBackend::Builtin(Box::new(enc)),_exclusive:PhantomData})
    }
    pub fn encode_20ms(&mut self,samples:&[i16])->Result<Bytes,&'static str>{
        if samples.len()!=960{return Err("opus_pcm20ms")}
        let mut out=[0u8;1275];
        match &mut self.backend{
            OpusBackend::Dll{state,encode,num_samples,..}=>{
                let n=unsafe{encode(state.as_ptr(),samples.as_ptr(),960,out.as_mut_ptr(),out.len() as i32)};
                if n<=0||n as usize>out.len(){return Err("opus_encode")}
                if unsafe{num_samples(out.as_ptr(),n,48000)}!=960{return Err("opus_duration")}
                Ok(Bytes::copy_from_slice(&out[..n as usize]))
            }
            OpusBackend::Builtin(enc)=>{
                let n=enc.encode_i16(samples,960,&mut out).map_err(|_|"opus_encode")?;
                if n==0||n>out.len(){return Err("opus_encode")}
                let nb=opus1::packet::nb_samples(&out[..n],opus1::SampleRate::Hz48000).map_err(|_|"opus_duration")?;
                if nb!=960{return Err("opus_duration")}
                Ok(Bytes::copy_from_slice(&out[..n]))
            }
        }
    }
    pub fn encode_batch(&mut self,pcm:&[i16])->Result<Vec<Bytes>,&'static str>{pcm20ms(pcm)?.map(|p|self.encode_20ms(p)).collect()}
}
impl Drop for OpusEncoder{
    fn drop(&mut self){
        if let OpusBackend::Dll{state,destroy,..}=&self.backend{
            unsafe{destroy(state.as_ptr());}
        }
    }
}
