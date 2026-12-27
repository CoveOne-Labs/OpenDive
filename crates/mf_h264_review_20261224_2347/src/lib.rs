//! In-process Windows inbox synchronous H264 encoder. Uses public Microsoft interfaces, no child process.
use std::{mem::ManuallyDrop, slice, ptr::null_mut};
use windows::{core::{Interface, GUID}, Win32::{Foundation::VARIANT_TRUE,Media::MediaFoundation::*,System::{Com::*,Variant::*}}};
type R<T> = Result<T,String>;
trait Stage<T>{fn at(self,stage:&str)->R<T>;}
impl<T> Stage<T> for windows::core::Result<T>{fn at(self,stage:&str)->R<T>{self.map_err(|e|format!("{stage}:{:08x}",e.code().0 as u32))}}
struct Runtime;
impl Runtime {
    fn new()->R<Self>{unsafe{CoInitializeEx(None,COINIT_MULTITHREADED).ok().at("com_init")?;if let Err(e)=MFStartup(MF_VERSION,MFSTARTUP_FULL).at("mf_start"){CoUninitialize();return Err(e)};Ok(Self)}}
}
impl Drop for Runtime{fn drop(&mut self){unsafe{let _=MFShutdown();CoUninitialize()}}}
fn pair(a:u32,b:u32)->u64{((a as u64)<<32)|b as u64}
fn ui4(v:u32)->VARIANT {let mut x=VARIANT::default();unsafe{let a=&mut x.Anonymous.Anonymous;a.vt=VT_UI4;a.Anonymous.ulVal=v;}x}
fn vbool()->VARIANT {let mut x=VARIANT::default();unsafe{let a=&mut x.Anonymous.Anonymous;a.vt=VT_BOOL;a.Anonymous.boolVal=VARIANT_TRUE;}x}
pub fn bgr_nv12(bgr:&[u8],w:usize,h:usize,dst:&mut[u8])->R<()> {
    let n=w.checked_mul(h).ok_or("frame_extent")?;
    if w<2||h<2||w%2!=0||h%2!=0||bgr.len()!=n*3||dst.len()!=n*3/2{return Err("frame_shape".into())}
    let ch=|p:usize|{let b=bgr[p*3] as i32;let g=bgr[p*3+1] as i32;let r=bgr[p*3+2] as i32;(r,g,b)};
    let clamp=|x:i32|x.clamp(0,255) as u8;
    for y in (0..h).step_by(2){for x in (0..w).step_by(2){
        let i=y*w+x;let mut rr=0;let mut gg=0;let mut bb=0;
        for p in [i,i+1,i+w,i+w+1]{let(r,g,b)=ch(p);rr+=r;gg+=g;bb+=b;dst[p]=clamp(((66*r+129*g+25*b+128)>>8)+16);}
        let r=(rr+2)/4;let g=(gg+2)/4;let b=(bb+2)/4;let uv=n+(y/2)*w+x;
        dst[uv]=clamp(((-38*r-74*g+112*b+128)>>8)+128);
        dst[uv+1]=clamp(((112*r-94*g-18*b+128)>>8)+128);
    }} Ok(())
}
fn nal_types(b:&[u8])->Vec<u8>{let mut a=vec![];let mut i=0;while i+3<b.len(){let n=if b[i..].starts_with(&[0,0,0,1]){4}else if b[i..].starts_with(&[0,0,1]){3}else{0};if n>0&&i+n<b.len(){a.push(b[i+n]&31);i+=n+1}else{i+=1}}a}
pub struct Frame{pub annexb:Vec<u8>,pub pts:i64,pub key:bool}
pub struct Encoder{mft:IMFTransform,codec:ICodecAPI, info:MFT_OUTPUT_STREAM_INFO, w:usize,h:usize,fps:u32,frame:i64, header:Vec<u8>, nv12:Vec<u8>, _runtime:Runtime}
impl Encoder {
    pub fn default_bitrate(w:usize,h:usize,fps:u32)->u32{((w.saturating_mul(h).saturating_mul(fps as usize).saturating_mul(20)/100).clamp(800_000,4_000_000)) as u32}
    pub fn new(w:usize,h:usize,fps:u32)->R<Self>{Self::new_with_bitrate(w,h,fps,Self::default_bitrate(w,h,fps))}
    pub fn new_with_bitrate(w:usize,h:usize,fps:u32,bitrate:u32)->R<Self>{
        if !(200_000..=4_000_000).contains(&bitrate){return Err("encoder_bitrate_bound".into())}
        if w<16||h<16||w>1920||h>1080||w%2!=0||h%2!=0||!(1..=30).contains(&fps){return Err("encoder_shape".into())}
        let runtime=Runtime::new()?;
        unsafe{
            let m:IMFTransform=CoCreateInstance(&CMSH264EncoderMFT,None,CLSCTX_INPROC_SERVER).at("h264_mft")?;
            let codec:ICodecAPI=m.cast().at("codec_interface")?;
            codec.SetValue(&CODECAPI_AVLowLatencyMode,&vbool()).at("codec_low_latency")?;
            codec.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount,&ui4(0)).at("codec_no_bframes")?;
            codec.SetValue(&CODECAPI_AVEncMPVGOPSize,&ui4((fps*2).clamp(4,30))).at("codec_gop")?;
            let media=|sub:&GUID|->R<IMFMediaType>{
                let t=MFCreateMediaType().at("media_type")?;
                t.SetGUID(&MF_MT_MAJOR_TYPE,&MFMediaType_Video).at("media_major")?;
                t.SetGUID(&MF_MT_SUBTYPE,sub).at("media_subtype")?;
                t.SetUINT64(&MF_MT_FRAME_SIZE,pair(w as u32,h as u32)).at("media_size")?;
                t.SetUINT64(&MF_MT_FRAME_RATE,pair(fps,1)).at("media_fps")?;
                t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO,pair(1,1)).at("media_aspect")?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE,MFVideoInterlace_Progressive.0 as u32).at("media_progressive")?;
                Ok(t)
            };
            let output=media(&MFVideoFormat_H264)?;
            output.SetUINT32(&MF_MT_AVG_BITRATE,bitrate).at("media_bitrate")?;
            output.SetUINT32(&MF_MT_MPEG2_PROFILE,eAVEncH264VProfile_Base.0 as u32).at("media_profile")?;
            m.SetOutputType(0,&output,0).at("set_output")?;
            let input=media(&MFVideoFormat_NV12)?;
            input.SetUINT32(&MF_MT_DEFAULT_STRIDE,w as u32).at("input_stride")?;
            m.SetInputType(0,&input,0).at("set_input")?;
            let info=m.GetOutputStreamInfo(0).at("output_info")?;
            let t=m.GetOutputCurrentType(0).at("actual_output_type")?;
            let n=t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER).at("sequence_header_size")?;
            if n==0||n>65536{return Err("sequence_header_bounds".into())}
            let mut header=vec![0;n as usize];t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER,&mut header,None).at("sequence_header")?;
            let types=nal_types(&header);if !types.contains(&7)||!types.contains(&8){return Err("sequence_header_nals".into())}
            m.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,0).at("begin_stream")?;
            m.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM,0).at("start_stream")?;
            Ok(Self{mft:m,codec,info,w,h,fps,frame:0,header,nv12:vec![0;w*h*3/2],_runtime:runtime})
        }
    }
    pub fn encode(&mut self,bgr:&[u8],force:bool)->R<Frame>{
        bgr_nv12(bgr,self.w,self.h,&mut self.nv12)?;
        unsafe{
            if force{self.codec.SetValue(&CODECAPI_AVEncVideoForceKeyFrame,&ui4(1)).at("force_keyframe")?;}
            let s=MFCreateSample().at("sample")?;
            let b=MFCreateMemoryBuffer(self.nv12.len() as u32).at("input_buffer")?;
            let mut p=null_mut();let mut max=0;b.Lock(&mut p,Some(&mut max),None).at("input_lock")?;
            if p.is_null()||max < self.nv12.len() as u32{let _=b.Unlock();return Err("input_capacity".into())}
            std::ptr::copy_nonoverlapping(self.nv12.as_ptr(),p,self.nv12.len());b.Unlock().at("input_unlock")?;
            b.SetCurrentLength(self.nv12.len() as u32).at("input_len")?;s.AddBuffer(&b).at("input_add")?;
            let ts=self.frame*10_000_000/self.fps as i64;
            let next=(self.frame+1)*10_000_000/self.fps as i64;s.SetSampleTime(ts).at("input_pts")?;s.SetSampleDuration(next-ts).at("input_duration")?;
            self.mft.ProcessInput(0,&s,0).at("process_input")?;self.frame+=1;
            let provided=(self.info.dwFlags & ((MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0|MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32))!=0;
            let out=if provided {None} else {
              let n=self.info.cbSize.max(1_048_576);if n>8_388_608{return Err("output_capacity".into())}
              let os=MFCreateSample().at("output_sample")?;let ob=MFCreateMemoryBuffer(n).at("output_buffer")?;os.AddBuffer(&ob).at("output_add")?;Some(os)
            };
            let mut arr=[MFT_OUTPUT_DATA_BUFFER{dwStreamID:0,pSample:ManuallyDrop::new(out),dwStatus:0,pEvents:ManuallyDrop::new(None)}];let mut st=0;
            let res=self.mft.ProcessOutput(0,&mut arr,&mut st);
            let os=ManuallyDrop::take(&mut arr[0].pSample);let _events=ManuallyDrop::take(&mut arr[0].pEvents);
            res.at("output")?;let os=os.ok_or("missing_output_sample")?;let pts=os.GetSampleTime().at("output_pts")?;
            if pts!=ts{return Err("output_pts_mismatch".into())}
            let ob=os.ConvertToContiguousBuffer().at("output_contiguous")?;
            let mut pp=null_mut();let mut cur=0;ob.Lock(&mut pp,None,Some(&mut cur)).at("output_lock")?;
            if pp.is_null()||cur==0||cur>8_388_608 {let _=ob.Unlock();return Err("output_bounds".into())}
            let mut v=slice::from_raw_parts(pp,cur as usize).to_vec();ob.Unlock().at("output_unlock")?;
            let types=nal_types(&v);let key=types.contains(&5);
            if types.is_empty()||(!key&&!types.contains(&1)){return Err("missing_vcl".into())}
            if force&&!key{return Err("forced_idr_missing".into())}
            if key&&(!types.contains(&7)||!types.contains(&8)){let mut a=self.header.clone();a.extend_from_slice(&v);v=a}
            Ok(Frame{annexb:v,pts,key})
        }
    }
}
impl Drop for Encoder{fn drop(&mut self){unsafe{let _=self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM,0);let _=self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING,0);}}}
#[cfg(test)] mod test{use super::*;#[test] fn black_white(){let mut out=[0;6];bgr_nv12(&[0;12],2,2,&mut out).unwrap();assert_eq!(out,[16,16,16,16,128,128]);bgr_nv12(&[255;12],2,2,&mut out).unwrap();assert_eq!(out,[235,235,235,235,128,128]);}}
