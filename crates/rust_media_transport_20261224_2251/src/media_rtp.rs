use bytes::Bytes;
use rtc::rtp::{Header, Packet, codec::h264::H264Payloader, packetizer::Payloader};
use std::time::Instant;
#[cfg(test)] use std::time::Duration;
pub const MAX_AU:usize=2*1024*1024;
pub const RTP_PAYLOAD:usize=1100; // leave room for RTP, extensions, SRTP / TURN encapsulation

fn annex_nalus(b:&[u8])->Result<Vec<&[u8]>,&'static str>{
    if b.is_empty(){return Ok(vec![])}
    let mut starts=Vec::new();let mut i=0;
    while i+2<b.len(){if b[i..].starts_with(&[0,0,0,1]){starts.push((i,4));i+=4;}else if b[i..].starts_with(&[0,0,1]){starts.push((i,3));i+=3;}else{i+=1;}}
    if starts.first().map(|a|a.0)!=Some(0){return Err("not_annex_b")}
    let mut out=Vec::new();
    for (j,(s,sc)) in starts.iter().copied().enumerate(){
        let end=starts.get(j+1).map(|a|a.0).unwrap_or(b.len());
        if s+sc>=end{return Err("empty_nal")}
        let n=&b[s+sc..end];if n[0]&0x80!=0{return Err("nal_forbidden_bit")}out.push(n);
    }
    Ok(out)
}
#[derive(Clone)]
pub struct VideoRtp {
    seq:u16,ssrc:u32,pt:u8,base:u32,origin:Option<Instant>,last:Option<Instant>,size:Option<(i32,i32)>,have_idr:bool,
}
impl VideoRtp {
    pub fn new(ssrc:u32,pt:u8,base:u32,seq:u16)->Self {Self{seq,ssrc,pt,base,origin:None,last:None,size:None,have_idr:false}}
    pub fn commit_trial(&mut self,mut trial:Self,attempted:usize,total:usize){
        if attempted==0{return}
        trial.seq=self.seq.wrapping_add(attempted as u16);
        if attempted<total{trial.reset_decoder();}
        *self=trial;
    }
    pub fn reset_decoder(&mut self){self.have_idr=false;}
    pub fn frame(&mut self,hdr:&[u8],body:&[u8],w:i32,h:i32,key:bool,at:Instant)->Result<Vec<Packet>,&'static str>{
        if !(1..=8192).contains(&w)||!(1..=8192).contains(&h)||hdr.len().checked_add(body.len()).is_none_or(|v|v>MAX_AU)||body.is_empty(){return Err("frame_bounds")}
        if self.last.is_some_and(|x|at<=x){return Err("nonfresh_capture_time")}
        let hd=annex_nalus(hdr)?;let bd=annex_nalus(body)?;
        if hd.iter().any(|x|!matches!(x[0]&31,7|8))||bd.is_empty()||bd.iter().any(|x|!matches!(x[0]&31,1|5)){return Err("unexpected_nal_type")}
        let idr=bd.iter().any(|x|x[0]&31==5);
        let sps=hd.iter().any(|x|x[0]&31==7);let pps=hd.iter().any(|x|x[0]&31==8);
        if key!=idr || (idr && (!sps||!pps)) || (!idr && !hd.is_empty()){return Err("keyframe_contract")}
        if !idr && (!self.have_idr||self.size!=Some((w,h))){return Err("waiting_fresh_idr")}
        let mut data=Vec::with_capacity(hdr.len()+body.len());data.extend_from_slice(hdr);data.extend_from_slice(body);
        let mut pay=H264Payloader::default().with_preserve_nalus(true);
        let payloads=pay.payload(RTP_PAYLOAD,&Bytes::from(data)).map_err(|_|"h264_packetizer")?;
        if payloads.is_empty()||payloads.iter().any(|p|p.is_empty()||p.len()>RTP_PAYLOAD){return Err("empty_or_oversize_packet")}
        let origin=self.origin.unwrap_or(at);
        let ts=self.base.wrapping_add((at.duration_since(origin).as_nanos().saturating_mul(90_000)/1_000_000_000) as u32);
        let count=payloads.len();let mut packets=Vec::with_capacity(count);
        for(i,p)in payloads.into_iter().enumerate(){
            packets.push(Packet{header:Header{version:2,marker:i+1==count,payload_type:self.pt,sequence_number:self.seq,timestamp:ts,ssrc:self.ssrc,..Default::default()},payload:p});
            self.seq=self.seq.wrapping_add(1);
        }
        self.origin=Some(origin);self.last=Some(at);self.size=Some((w,h));self.have_idr|=idr;
        Ok(packets)
    }
}
/// Maintain the exact existing caller boundary: 20ms 48-kHz mono PCM chunks.
pub fn pcm20ms(input:&[i16])->Result<impl Iterator<Item=&[i16]>,&'static str>{
    if !(960..=9600).contains(&input.len())||input.len()%960!=0{return Err("pcm_count")}
    Ok(input.chunks_exact(960))
}
/// One already encoded Opus packet corresponds to one 20-ms PCM input frame.
pub struct OpusRtp{seq:u16,ts:u32,ssrc:u32,pt:u8,talkspurt:bool}
impl OpusRtp{
    pub fn new(ssrc:u32,pt:u8,ts:u32,seq:u16)->Self{Self{ssrc,pt,ts,seq,talkspurt:true}}
    pub fn packet(&mut self,data:Bytes)->Result<Packet,&'static str>{
        if data.is_empty()||data.len()>1275{return Err("opus_payload")}
        let p=Packet{header:Header{version:2,marker:self.talkspurt,payload_type:self.pt,sequence_number:self.seq,timestamp:self.ts,ssrc:self.ssrc,..Default::default()},payload:data};
        self.talkspurt=false;self.seq=self.seq.wrapping_add(1);self.ts=self.ts.wrapping_add(960);Ok(p)
    }
    pub fn skip_20ms(&mut self,frames:u32){self.ts=self.ts.wrapping_add(960u32.wrapping_mul(frames));if frames>0{self.talkspurt=true;}}
}
// Only used to split the project's isolated synthetic H264 source into the existing
// capture caller's SPS/PPS/body interface. AUD boundaries are required.
pub fn split_test_aus(bytes:&[u8])->Result<Vec<(Vec<u8>,Vec<u8>,bool)>,&'static str>{
    let mut all=Vec::new();let mut hdr=Vec::new();let mut body=Vec::new();let mut key=false;
    for n in annex_nalus(bytes)?{
        match n[0]&31{
            9=>{if !body.is_empty(){all.push((std::mem::take(&mut hdr),std::mem::take(&mut body),key));key=false;}},
            7|8=>{hdr.extend([0,0,0,1]);hdr.extend(n);},
            5|1=>{key|=n[0]&31==5;body.extend([0,0,0,1]);body.extend(n);},
            _=>{}
        }
    }
    if !body.is_empty(){all.push((hdr,body,key));}
    if all.is_empty()||all.len()>64{return Err("synthetic_fixture_au_count")}Ok(all)
}
#[cfg(test)] mod tests {
    use super::*;
    fn h()->Vec<u8>{vec![0,0,0,1,0x67,1,2,3,0,0,1,0x68,4,5]}
    fn b(t:u8,n:usize)->Vec<u8>{let mut b=vec![0,0,1,t];b.extend(vec![0x55;n]);b}
    #[test] fn adaptive_media_unsent_trial_and_partial_prefix_sequence(){
 let mut x=VideoRtp::new(44,102,1000,65534);let t=Instant::now();
 let mut dropped=x.clone();let a=dropped.frame(&h(),&b(0x65,5000),320,240,true,t).unwrap();assert!(a.len()>4);assert_eq!(x.seq,65534);
 let mut partial=x.clone();let b1=partial.frame(&h(),&b(0x65,5000),320,240,true,t+Duration::from_millis(125)).unwrap();assert_eq!(b1[0].header.sequence_number,65534);
 x.commit_trial(partial,2,b1.len());assert_eq!(x.seq,0);assert!(!x.have_idr);
 assert!(x.frame(&[],&b(0x41,30),320,240,false,t+Duration::from_millis(250)).is_err());
 let mut next=x.clone();let c=next.frame(&h(),&b(0x65,5000),320,240,true,t+Duration::from_millis(375)).unwrap();assert_eq!(c[0].header.sequence_number,0);
 x.commit_trial(next,c.len(),c.len());assert_eq!(x.seq,c.len() as u16);assert!(x.have_idr);
 }
 #[test] fn idr_fragments_markers_and_clock(){let mut x=VideoRtp::new(44,102,1000,65534);let t=Instant::now();let p=x.frame(&h(),&b(0x65,5000),320,240,true,t).unwrap();assert!(p.len()>4);assert!(p.iter().all(|v|v.header.timestamp==1000&&v.payload.len()<=RTP_PAYLOAD));assert!(p.last().unwrap().header.marker&&p[..p.len()-1].iter().all(|v|!v.header.marker));assert_eq!(p[0].header.sequence_number,65534);assert_eq!(p[2].header.sequence_number,0);let q=x.frame(&[],&b(0x41,30),320,240,false,t+Duration::from_millis(125)).unwrap();assert_eq!(q[0].header.timestamp,12250);let r=x.frame(&[],&b(0x41,30),320,240,false,t+Duration::from_millis(375)).unwrap();assert_eq!(r[0].header.timestamp,34750);}
    #[test]fn pre_idr_and_reconfigure(){let t=Instant::now();let mut x=VideoRtp::new(4,102,0,1);assert_eq!(x.frame(&[],&b(0x41,3),320,240,false,t).unwrap_err(),"waiting_fresh_idr");x.frame(&h(),&b(0x65,3),320,240,true,t).unwrap();assert!(x.frame(&[],&b(0x41,3),640,480,false,t+Duration::from_millis(1)).is_err());x.reset_decoder();assert!(x.frame(&[],&b(0x41,3),320,240,false,t+Duration::from_millis(2)).is_err());}
    #[test]fn invalid_nals_and_old_time(){let mut x=VideoRtp::new(4,102,0,1);let t=Instant::now();assert!(x.frame(&h(),&b(0x65,3),320,240,false,t).is_err());assert!(x.frame(&[],&b(0x65,3),320,240,true,t).is_err());x.frame(&h(),&b(0x65,3),320,240,true,t).unwrap();assert!(x.frame(&[],&b(0x41,3),320,240,false,t).is_err());}
    #[test]fn audio_packet_clock_and_pcm_contract(){assert!(pcm20ms(&[0;480]).is_err());assert_eq!(pcm20ms(&[0;1920]).unwrap().count(),2);let mut a=OpusRtp::new(1,120,u32::MAX-959,1);let p=a.packet(Bytes::from_static(b"packet")).unwrap();assert_eq!(p.header.timestamp,u32::MAX-959);assert_eq!(a.packet(Bytes::from_static(b"packet")).unwrap().header.timestamp,0);a.skip_20ms(2);assert_eq!(a.packet(Bytes::from_static(b"packet")).unwrap().header.timestamp,2880);}
}
