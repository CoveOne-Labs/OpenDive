//! macOS counterpart of `opus.rs`: the system AudioToolbox Opus encoder behind the same API.
//! No external library is loaded, so the pinned DLL path and digest are not applicable here.
use std::{cell::Cell,ffi::c_void,marker::PhantomData,path::Path,ptr::NonNull};
use bytes::Bytes;
use crate::media_rtp::pcm20ms;
const FORMAT_LINEAR_PCM:u32=u32::from_be_bytes(*b"lpcm");
const FORMAT_OPUS:u32=u32::from_be_bytes(*b"opus");
const FLAG_SIGNED_INTEGER:u32=1<<2;
const FLAG_PACKED:u32=1<<3;
const PROPERTY_BIT_RATE:u32=u32::from_be_bytes(*b"brat");
// Returned by our input callback once the 20ms chunk was handed over; not an encoder failure.
const NO_MORE_INPUT:i32=i32::from_be_bytes(*b"odnd");
const VOICE_BITRATE:u32=32_000;
const MAX_PACKET:usize=1275;
#[repr(C)]#[derive(Clone,Copy,Default)]
struct StreamDescription{sample_rate:f64,format:u32,flags:u32,bytes_per_packet:u32,frames_per_packet:u32,bytes_per_frame:u32,channels:u32,bits:u32,reserved:u32}
#[repr(C)]#[derive(Clone,Copy,Default)]
struct PacketDescription{start:i64,variable_frames:u32,bytes:u32}
#[repr(C)]struct AudioBuffer{channels:u32,bytes:u32,data:*mut c_void}
#[repr(C)]struct AudioBufferList{count:u32,buffer:AudioBuffer}
type InputProc=unsafe extern "C" fn(*mut c_void,*mut u32,*mut AudioBufferList,*mut *mut PacketDescription,*mut c_void)->i32;
#[link(name="AudioToolbox",kind="framework")]unsafe extern "C" {
    fn AudioConverterNew(source:*const StreamDescription,destination:*const StreamDescription,converter:*mut *mut c_void)->i32;
    fn AudioConverterDispose(converter:*mut c_void)->i32;
    fn AudioConverterSetProperty(converter:*mut c_void,property:u32,size:u32,data:*const c_void)->i32;
    fn AudioConverterFillComplexBuffer(converter:*mut c_void,input:InputProc,user:*mut c_void,packets:*mut u32,out:*mut AudioBufferList,descriptions:*mut PacketDescription)->i32;
}
fn pcm_format()->StreamDescription{StreamDescription{sample_rate:48000.,format:FORMAT_LINEAR_PCM,flags:FLAG_SIGNED_INTEGER|FLAG_PACKED,bytes_per_packet:2,frames_per_packet:1,bytes_per_frame:2,channels:1,bits:16,reserved:0}}
fn opus_format()->StreamDescription{StreamDescription{sample_rate:48000.,format:FORMAT_OPUS,frames_per_packet:960,channels:1,..Default::default()}}
struct Input{data:*const i16,frames:u32}
unsafe extern "C" fn feed(_:*mut c_void,packets:*mut u32,list:*mut AudioBufferList,_:*mut *mut PacketDescription,user:*mut c_void)->i32{
    unsafe{
        let input=&mut *user.cast::<Input>();
        if input.frames==0{*packets=0;(*list).buffer.bytes=0;return NO_MORE_INPUT}
        (*list).buffer=AudioBuffer{channels:1,bytes:input.frames*2,data:input.data.cast_mut().cast()};
        *packets=input.frames;input.frames=0;0
    }
}
/// Samples at 48 kHz described by an Opus packet header (RFC 6716 section 3.1), or 0 if malformed.
fn packet_samples(packet:&[u8])->u32{
    let Some(&toc)=packet.first()else{return 0};let config=toc>>3;
    let frame=match config{0..=11=>[480,960,1920,2880][(config&3) as usize],12..=15=>[480,960][(config&1) as usize],_=>[120,240,480,960][(config&3) as usize]};
    let count=match toc&3{0=>1,1|2=>2,_=>packet.get(1).map_or(0,|b|(b&0x3f) as u32)};
    frame*count
}
pub struct OpusEncoder{converter:NonNull<c_void>,_exclusive:PhantomData<Cell<()>>}
// The converter is owned by this object and only used through &mut self.
unsafe impl Send for OpusEncoder{}
impl OpusEncoder{
    pub fn open(_path:&Path,_sha256:&str)->Result<Self,&'static str>{Self::system()}
    pub fn system()->Result<Self,&'static str>{
        let mut converter=std::ptr::null_mut();
        if unsafe{AudioConverterNew(&pcm_format(),&opus_format(),&mut converter)}!=0{return Err("opus_create")}
        let encoder=Self{converter:NonNull::new(converter).ok_or("opus_create")?,_exclusive:PhantomData};
        if unsafe{AudioConverterSetProperty(converter,PROPERTY_BIT_RATE,4,(&VOICE_BITRATE as *const u32).cast())}!=0{return Err("opus_bitrate")}
        Ok(encoder)
    }
    pub fn encode_20ms(&mut self,samples:&[i16])->Result<Bytes,&'static str>{
        if samples.len()!=960{return Err("opus_pcm20ms")}
        let mut out=[0u8;MAX_PACKET];let mut input=Input{data:samples.as_ptr(),frames:960};
        let mut list=AudioBufferList{count:1,buffer:AudioBuffer{channels:1,bytes:out.len() as u32,data:out.as_mut_ptr().cast()}};
        let mut packets=1u32;let mut description=PacketDescription::default();
        let status=unsafe{AudioConverterFillComplexBuffer(self.converter.as_ptr(),feed,(&raw mut input).cast(),&mut packets,&mut list,&mut description)};
        if status!=0&&status!=NO_MORE_INPUT{return Err("opus_encode")}
        let start=usize::try_from(description.start).map_err(|_|"opus_encode")?;let n=description.bytes as usize;
        if packets!=1||n==0||start.checked_add(n).is_none_or(|end|end>out.len()){return Err("opus_encode")}
        let packet=&out[start..start+n];
        if packet_samples(packet)!=960{return Err("opus_duration")}
        Ok(Bytes::copy_from_slice(packet))
    }
    pub fn encode_batch(&mut self,pcm:&[i16])->Result<Vec<Bytes>,&'static str>{pcm20ms(pcm)?.map(|p|self.encode_20ms(p)).collect()}
}
impl Drop for OpusEncoder{fn drop(&mut self){unsafe{AudioConverterDispose(self.converter.as_ptr());}}}

#[cfg(test)]
mod tests{
    use super::*;
    struct Packet{data:*const u8,description:PacketDescription}
    unsafe extern "C" fn feed_packet(_:*mut c_void,packets:*mut u32,list:*mut AudioBufferList,descriptions:*mut *mut PacketDescription,user:*mut c_void)->i32{
        unsafe{
            let p=&mut *user.cast::<Packet>();if p.data.is_null(){*packets=0;return NO_MORE_INPUT}
            (*list).buffer=AudioBuffer{channels:1,bytes:p.description.bytes,data:p.data.cast_mut().cast()};
            if !descriptions.is_null(){*descriptions=&mut p.description;}
            p.data=std::ptr::null();*packets=1;0
        }
    }
    fn decode(packets:&[Bytes])->Vec<i16>{
        let mut converter=std::ptr::null_mut();assert_eq!(unsafe{AudioConverterNew(&opus_format(),&pcm_format(),&mut converter)},0);
        let mut pcm=Vec::new();
        for p in packets{
            let mut input=Packet{data:p.as_ptr(),description:PacketDescription{start:0,variable_frames:0,bytes:p.len() as u32}};
            let mut out=[0i16;960];let mut frames=960u32;
            let mut list=AudioBufferList{count:1,buffer:AudioBuffer{channels:1,bytes:1920,data:out.as_mut_ptr().cast()}};
            let status=unsafe{AudioConverterFillComplexBuffer(converter,feed_packet,(&raw mut input).cast(),&mut frames,&mut list,std::ptr::null_mut())};
            assert!(status==0||status==NO_MORE_INPUT,"decode status {status}");
            pcm.extend_from_slice(&out[..frames as usize]);
        }
        unsafe{AudioConverterDispose(converter);}pcm
    }
    fn strength(pcm:&[i16],hz:f64)->f64{
        let (mut s,mut c)=(0.,0.);for (i,&v) in pcm.iter().enumerate(){let t=i as f64*hz*std::f64::consts::TAU/48000.;s+=v as f64*t.sin();c+=v as f64*t.cos();}
        (s*s+c*c).sqrt()/pcm.len() as f64
    }
    #[test]fn system_encoder_yields_one_20ms_packet_per_chunk_and_decodes(){
        let mut e=OpusEncoder::system().expect("system Opus encoder");
        let pcm:Vec<i16>=(0..960*50).map(|i|((i as f64*440.*std::f64::consts::TAU/48000.).sin()*12000.) as i16).collect();
        let packets:Vec<Bytes>=pcm.chunks(9600).flat_map(|c|e.encode_batch(c).expect("one packet per 20ms chunk")).collect();
        assert_eq!(packets.len(),50);
        let decoded=decode(&packets);assert!(decoded.len()>960*45,"decoded {}",decoded.len());
        let tail=&decoded[decoded.len()/2..];let (tone,other)=(strength(tail,440.),strength(tail,1310.));
        assert!(tone>2000.&&tone>other*20.,"tone={tone} other={other}");
    }
    #[test]fn rejects_partial_chunks(){let mut e=OpusEncoder::system().unwrap();assert!(e.encode_20ms(&[0;480]).is_err());}
    #[test]fn packet_header_duration(){assert_eq!(packet_samples(&[1<<3]),960);assert_eq!(packet_samples(&[(1<<3)|1]),1920);assert_eq!(packet_samples(&[31<<3]),960);assert_eq!(packet_samples(&[]),0);}
}
