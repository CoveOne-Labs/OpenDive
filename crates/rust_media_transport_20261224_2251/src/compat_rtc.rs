//! Isolated production-facing Rust transport, retaining the original RtcPeer caller contract.
//! A session owns one peer; separate bounded media workers never block the control actor.
use crate::{media_rtp::{VideoRtp,OpusRtp,pcm20ms},opus::OpusEncoder,keyframe_feedback::KeyframeFeedback};
use std::{sync::{Arc,Mutex,atomic::{AtomicBool,AtomicU64,Ordering},mpsc as sync_mpsc},time::{Duration,Instant},thread};
#[cfg(windows)]use std::path::PathBuf;
use rtc::{interceptor::{Registry,Slot},media_stream::MediaStreamTrack,peer_connection::configuration::{media_engine::{MIME_TYPE_OPUS,MIME_TYPE_H264,MediaEngine},interceptor_registry::register_default_interceptors},rtp_transceiver::rtp_sender::{RTCRtpCodec,RTCRtpCodecParameters,RTCRtpEncodingParameters,RTCRtpCodingParameters,RtpCodecKind,RTCPFeedback},rtcp::payload_feedbacks::{picture_loss_indication::PictureLossIndication,full_intra_request::FullIntraRequest},rtcp::receiver_report::ReceiverReport};
use webrtc::{data_channel::{DataChannel,DataChannelEvent,RTCDataChannelInit},media_stream::track_local::{TrackLocal,TrackLocalEvent,static_rtp::TrackLocalStaticRTP},peer_connection::{PeerConnection,PeerConnectionBuilder,PeerConnectionEventHandler,RTCConfigurationBuilder,RTCIceGatheringState,RTCPeerConnectionState,RTCSessionDescription,RTCIceServer,RTCIceTransportPolicy,RTCStatsReportEntry,StatsSelector},runtime::default_runtime};
use tokio::{sync::{mpsc,watch},time::timeout};
type Result<T>=std::result::Result<T,String>;
fn err(s:&str)->String{s.to_owned()}
#[derive(Clone,Copy,Debug,Default)]pub struct RtcStats{pub bytes_sent:u64,pub frames_sent:u64,pub rtt_ms:f64,pub packets_sent:u64}
// Privacy-safe, cumulative, 20ms audio transport counters. A local RTP write success does
// not imply receiver decode. Separate counters never change queue/codec/transport behavior.
#[derive(Clone,Copy,Debug,Default,serde::Serialize)]
pub struct AudioTransportStats{pub pcm_attempted_frames:u64,pub invalid_pcm_calls:u64,pub not_ready_frames:u64,pub queued_frames:u64,pub queue_full_frames:u64,pub queue_closed_frames:u64,pub dequeued_frames:u64,pub stale_frames:u64,pub worker_invalid_pcm_calls:u64,pub clock_gap_frames:u64,pub stopped_pending_frames:u64,pub encode_ok_frames:u64,pub encode_failure_frames:u64,pub packet_ok_frames:u64,pub packet_failure_frames:u64,pub rtp_api_ok_packets:u64,pub rtp_api_error_packets:u64,pub rtp_api_timeout_packets:u64,pub rtp_api_payload_bytes:u64}
#[derive(Default)]
struct AudioCounters{pcm_attempted_frames:AtomicU64,invalid_pcm_calls:AtomicU64,not_ready_frames:AtomicU64,queued_frames:AtomicU64,queue_full_frames:AtomicU64,queue_closed_frames:AtomicU64,dequeued_frames:AtomicU64,stale_frames:AtomicU64,worker_invalid_pcm_calls:AtomicU64,clock_gap_frames:AtomicU64,stopped_pending_frames:AtomicU64,encode_ok_frames:AtomicU64,encode_failure_frames:AtomicU64,packet_ok_frames:AtomicU64,packet_failure_frames:AtomicU64,rtp_api_ok_packets:AtomicU64,rtp_api_error_packets:AtomicU64,rtp_api_timeout_packets:AtomicU64,rtp_api_payload_bytes:AtomicU64}
impl AudioCounters{
 fn snapshot(&self)->AudioTransportStats{AudioTransportStats{pcm_attempted_frames:self.pcm_attempted_frames.load(Ordering::Relaxed),invalid_pcm_calls:self.invalid_pcm_calls.load(Ordering::Relaxed),not_ready_frames:self.not_ready_frames.load(Ordering::Relaxed),queued_frames:self.queued_frames.load(Ordering::Relaxed),queue_full_frames:self.queue_full_frames.load(Ordering::Relaxed),queue_closed_frames:self.queue_closed_frames.load(Ordering::Relaxed),dequeued_frames:self.dequeued_frames.load(Ordering::Relaxed),stale_frames:self.stale_frames.load(Ordering::Relaxed),worker_invalid_pcm_calls:self.worker_invalid_pcm_calls.load(Ordering::Relaxed),clock_gap_frames:self.clock_gap_frames.load(Ordering::Relaxed),stopped_pending_frames:self.stopped_pending_frames.load(Ordering::Relaxed),encode_ok_frames:self.encode_ok_frames.load(Ordering::Relaxed),encode_failure_frames:self.encode_failure_frames.load(Ordering::Relaxed),packet_ok_frames:self.packet_ok_frames.load(Ordering::Relaxed),packet_failure_frames:self.packet_failure_frames.load(Ordering::Relaxed),rtp_api_ok_packets:self.rtp_api_ok_packets.load(Ordering::Relaxed),rtp_api_error_packets:self.rtp_api_error_packets.load(Ordering::Relaxed),rtp_api_timeout_packets:self.rtp_api_timeout_packets.load(Ordering::Relaxed),rtp_api_payload_bytes:self.rtp_api_payload_bytes.load(Ordering::Relaxed)}}
 fn note_write(&self,outcome:AudioWriteOutcome,bytes:usize){
  match outcome{
   AudioWriteOutcome::Ok=>{self.rtp_api_ok_packets.fetch_add(1,Ordering::Relaxed);self.rtp_api_payload_bytes.fetch_add(bytes as u64,Ordering::Relaxed);}
   AudioWriteOutcome::Error=>{self.rtp_api_error_packets.fetch_add(1,Ordering::Relaxed);}
   AudioWriteOutcome::Timeout=>{self.rtp_api_timeout_packets.fetch_add(1,Ordering::Relaxed);}
  }
 }
}
#[derive(Clone,Copy)]
enum AudioWriteOutcome{Ok,Error,Timeout}
#[derive(Clone,Copy,Debug,Default,serde::Serialize)]
pub struct ControlTransportStats{pub critical_enqueued:u64,pub observation_enqueued:u64,pub queue_rejected:u64,pub critical_admitted:u64,pub observation_admitted:u64,pub observation_pressure_drop:u64,pub expired:u64,pub send_error:u64,pub send_unknown_timeout:u64,pub caller_timeout:u64,pub inbound_messages:u64,pub inbound_invalid:u64,pub outstanding_peak_bytes:u64}
#[derive(Default)]
struct ControlCounters{critical_enqueued:AtomicU64,observation_enqueued:AtomicU64,queue_rejected:AtomicU64,critical_admitted:AtomicU64,observation_admitted:AtomicU64,observation_pressure_drop:AtomicU64,expired:AtomicU64,send_error:AtomicU64,send_unknown_timeout:AtomicU64,caller_timeout:AtomicU64,inbound_messages:AtomicU64,inbound_invalid:AtomicU64,outstanding_peak_bytes:AtomicU64}
impl ControlCounters{fn snapshot(&self)->ControlTransportStats{ControlTransportStats{critical_enqueued:self.critical_enqueued.load(Ordering::Relaxed),observation_enqueued:self.observation_enqueued.load(Ordering::Relaxed),queue_rejected:self.queue_rejected.load(Ordering::Relaxed),critical_admitted:self.critical_admitted.load(Ordering::Relaxed),observation_admitted:self.observation_admitted.load(Ordering::Relaxed),observation_pressure_drop:self.observation_pressure_drop.load(Ordering::Relaxed),expired:self.expired.load(Ordering::Relaxed),send_error:self.send_error.load(Ordering::Relaxed),send_unknown_timeout:self.send_unknown_timeout.load(Ordering::Relaxed),caller_timeout:self.caller_timeout.load(Ordering::Relaxed),inbound_messages:self.inbound_messages.load(Ordering::Relaxed),inbound_invalid:self.inbound_invalid.load(Ordering::Relaxed),outstanding_peak_bytes:self.outstanding_peak_bytes.load(Ordering::Relaxed)}}}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum DataPriority{Critical,Observation}
const OBS_OUTSTANDING_BYTES:usize=32*1024;
const DC_OUTSTANDING_BYTES:usize=262144;
fn data_priority(text:&str)->DataPriority{
 let kind=serde_json::from_str::<serde_json::Value>(text).ok().and_then(|v|v["type"].as_str().map(str::to_owned));
 match kind.as_deref(){Some("computer.frame.pushed"|"computer.context"|"computer.roi.begin"|"computer.roi.chunk"|"computer.roi.end")=>DataPriority::Observation,_=>DataPriority::Critical}
}
fn data_admission(priority:DataPriority,outstanding:usize,len:usize)->bool{
 let limit=if priority==DataPriority::Observation{OBS_OUTSTANDING_BYTES}else{DC_OUTSTANDING_BYTES};
 outstanding.checked_add(len).is_some_and(|n|n<=limit)
}
// Conservative application-side video budget. Only genuine ReceiverReport blocks
// scoped to our actual SSRC, selected ICE RTT and real SCTP pressure influence it.
// Missing/stale reports do not count as healthy samples. These are transport
// congestion signals, never action/frame age permissions.
const RATE_PCT:[u64;4]=[100,70,45,28];
const VIDEO_AU_BUDGET:Duration=Duration::from_millis(600);
const VIDEO_KEYFRAME_BUDGET:Duration=Duration::from_millis(1500);
#[derive(Default)]
struct RatePolicy{level:usize,good:u8,rr_generation:u64,last_recovery_generation:u64,audio:Option<(u8,Instant)>,video:Option<(u8,Instant)>}
impl RatePolicy{
 fn report(&mut self,audio:bool,loss:u8,at:Instant){self.rr_generation=self.rr_generation.saturating_add(1);if audio{self.audio=Some((loss,at));}else{self.video=Some((loss,at));}}
 fn tick(&mut self,now:Instant,rtt:Option<f64>,backlog:Option<usize>)->u64{
  let fresh=|r:Option<(u8,Instant)>|r.filter(|x|now.saturating_duration_since(x.1)<=Duration::from_secs(8)).map(|x|x.0);
  let a=fresh(self.audio);let v=fresh(self.video);let loss=a.into_iter().chain(v).max();
  let pressure=backlog.is_some_and(|x|x>=16*1024);
  let very_bad=loss.is_some_and(|l|l>=64)||(pressure&&rtt.is_some_and(|ms|ms>=1400.));
  let bad=loss.is_some_and(|l|l>=21)||(pressure&&rtt.is_some_and(|ms|ms>=700.));
  if very_bad{self.level=(self.level+2).min(3);self.good=0;}
  else if bad{self.level=(self.level+1).min(3);self.good=0;}
  else if a.is_some_and(|l|l<=5)&&v.is_some_and(|l|l<=5)&&rtt.is_some_and(|ms|ms<600.)&&backlog.is_some_and(|n|n<4096)&&self.rr_generation!=self.last_recovery_generation{
   self.last_recovery_generation=self.rr_generation;self.good=self.good.saturating_add(1);
   if self.good>=3{self.level=self.level.saturating_sub(1);self.good=0;}
  }else if loss.is_none()||pressure{self.good=0;}
  RATE_PCT[self.level]
 }
}
#[derive(Clone,Copy,Debug,Default,serde::Serialize)]
pub struct VideoTransportStats{pub rate_percent:u64,pub codec_bps:u64,pub audio_rr_count:u64,pub video_rr_count:u64,pub audio_fraction_lost_256:u64,pub video_fraction_lost_256:u64,pub complete_frames:u64,pub unsent_au_drops:u64,pub partial_or_uncertain_frames:u64,pub attempted_packets:u64,pub rtp_api_ok_packets:u64}
#[derive(Default)]
struct VideoCounters{audio_rr_count:AtomicU64,video_rr_count:AtomicU64,audio_fraction_lost_256:AtomicU64,video_fraction_lost_256:AtomicU64,complete_frames:AtomicU64,unsent_au_drops:AtomicU64,partial_or_uncertain_frames:AtomicU64,attempted_packets:AtomicU64,rtp_api_ok_packets:AtomicU64}
fn frame_wire_time(bytes:usize,bps:u64)->Duration{Duration::from_secs_f64(bytes as f64*8./bps.max(1) as f64)}
fn video_pace_bps(codec_bps:u64)->u64{codec_bps.max(250000).saturating_mul(135).saturating_div(100).max(600000)}
/// Send rate of one access unit. A stream cut for congestion (`rate_percent` below 100) keeps the gentle pace.
fn video_burst_bps(codec_bps:u64,rate_percent:u64)->u64{let pace=video_pace_bps(codec_bps);if rate_percent==100{pace.saturating_mul(2).min(5_400_000)}else{pace}}
#[cfg(test)]#[test]fn a_full_rate_au_leaves_well_within_the_frame_period(){
 for (codec,fps) in [(1_474_560u64,8u64),(2_695_680,10)]{
  let au=(codec/8/fps) as usize;let wire=au+au.div_ceil(crate::media_rtp::RTP_PAYLOAD)*80;
  assert!(frame_wire_time(wire,video_burst_bps(codec,100))<Duration::from_millis(600/fps));
 }
 assert_eq!(video_burst_bps(4_000_000,100),5_400_000);
 assert!(frame_wire_time(300_000,video_burst_bps(2_695_680,100))<VIDEO_AU_BUDGET);
}
#[cfg(test)]#[test]fn only_an_uncongested_stream_bursts(){
 for codec in [800_000u64,1_474_560,1_900_000]{
  assert_eq!(video_burst_bps(codec,100),video_pace_bps(codec)*2);
  for pct in RATE_PCT.into_iter().filter(|p|*p<100){assert_eq!(video_burst_bps(codec,pct),video_pace_bps(codec));}
 }
}
#[cfg(test)]#[test]fn adaptive_media_real_feedback_policy_and_budget(){
 let mut p=RatePolicy::default();let now=Instant::now();assert_eq!(p.tick(now,Some(1800.),Some(0)),100);
 p.report(true,118,now);p.report(false,146,now);assert_eq!(p.tick(now,Some(1800.),Some(0)),45);
 assert_eq!(p.tick(now,Some(1800.),Some(0)),28);
 assert_eq!(p.tick(now+Duration::from_secs(10),Some(200.),Some(0)),28);
 for i in 0..3{let t=now+Duration::from_secs(11+i);p.report(true,0,t);p.report(false,0,t);p.tick(t,Some(200.),Some(0));}
 assert_eq!(p.tick(now+Duration::from_secs(14),Some(200.),Some(0)),45);
 assert!(frame_wire_time(60_000,video_pace_bps(400_000))>VIDEO_AU_BUDGET);assert!(frame_wire_time(86_000,video_pace_bps(412_876))>VIDEO_AU_BUDGET&&frame_wire_time(86_000,video_pace_bps(412_876))<VIDEO_KEYFRAME_BUDGET);
}

#[derive(Debug)]pub enum RtcEvent{DataMessage(String),DataChannelClosed}
pub struct RtcShared{
    pub gather_done:AtomicBool,pub dc_open:AtomicBool,pub pc_connected:AtomicBool,pub closed:AtomicBool,pub stats:Mutex<RtcStats>,
    tx:Mutex<Option<mpsc::UnboundedSender<RtcEvent>>>,offer:Mutex<Option<String>>,failure:Mutex<Option<String>>,
    keyframe:AtomicBool,reset_video:AtomicBool,audio_ready:AtomicBool,peer_close_proven:AtomicBool,audio_observation:AudioCounters,control_observation:ControlCounters,rate_policy:Mutex<RatePolicy>,rate_percent:AtomicU64,codec_bps:AtomicU64,video_observation:VideoCounters,
}
impl RtcShared{
    pub fn new(tx:mpsc::UnboundedSender<RtcEvent>)->Self{Self{gather_done:AtomicBool::new(false),dc_open:AtomicBool::new(false),pc_connected:AtomicBool::new(false),closed:AtomicBool::new(false),stats:Mutex::new(RtcStats::default()),tx:Mutex::new(Some(tx)),offer:Mutex::new(None),failure:Mutex::new(None),keyframe:AtomicBool::new(false),reset_video:AtomicBool::new(false),audio_ready:AtomicBool::new(false),peer_close_proven:AtomicBool::new(false),audio_observation:AudioCounters::default(),control_observation:ControlCounters::default(),rate_policy:Mutex::new(RatePolicy::default()),rate_percent:AtomicU64::new(100),codec_bps:AtomicU64::new(1474560),video_observation:VideoCounters::default()}}
    pub fn emit(&self,e:RtcEvent){if let Ok(tx)=self.tx.lock(){if let Some(t)=tx.as_ref(){let _=t.send(e);}}}
    pub fn close_notifications(&self){if let Ok(mut t)=self.tx.lock(){t.take();}}
    fn finish(&self,why:Option<String>){if let Some(e)=why{if let Ok(mut f)=self.failure.lock(){*f=Some(e);}}self.pc_connected.store(false,Ordering::Release);self.dc_open.store(false,Ordering::Release);self.audio_ready.store(false,Ordering::Release);if !self.closed.swap(true,Ordering::AcqRel){self.emit(RtcEvent::DataChannelClosed);}}
    fn note_rr(&self,audio:bool,ssrc:u32,pkts:&[Box<dyn rtc::rtcp::packet::Packet>]){
  for pkt in pkts{if let Some(rr)=pkt.as_any().downcast_ref::<ReceiverReport>(){for r in &rr.reports{if r.ssrc!=ssrc{continue}if let Ok(mut p)=self.rate_policy.lock(){p.report(audio,r.fraction_lost,Instant::now());}
   if audio{self.video_observation.audio_rr_count.fetch_add(1,Ordering::Relaxed);self.video_observation.audio_fraction_lost_256.store(r.fraction_lost as u64,Ordering::Relaxed);}else{self.video_observation.video_rr_count.fetch_add(1,Ordering::Relaxed);self.video_observation.video_fraction_lost_256.store(r.fraction_lost as u64,Ordering::Relaxed);}
  }}}
 }
 fn update_rate(&self,rtt:Option<f64>,outstanding:Option<usize>){if let Ok(mut p)=self.rate_policy.lock(){self.rate_percent.store(p.tick(Instant::now(),rtt,outstanding),Ordering::Release);}}
 fn require_idr(&self){self.keyframe.store(true,Ordering::Release);self.reset_video.store(true,Ordering::Release);}
    pub fn failure(&self)->Option<String>{self.failure.lock().ok().and_then(|x|x.clone())}
}
#[derive(Clone)]pub struct TurnLease{pub url:String,pub username:String,pub credential:String}
impl TurnLease{
    fn valid(&self)->bool{["3478","80","443"].iter().any(|p|self.url==format!("turn:turn.cloudflare.com:{p}")||["udp","tcp"].iter().any(|t|self.url==format!("turn:turn.cloudflare.com:{p}?transport={t}")))&&!self.username.is_empty()&&!self.credential.is_empty()&&self.username.len()<=512&&self.credential.len()<=512}
}
// A present lease means relay-only, enforced on both descriptions and on the nominated pair.
// None is direct ICE for endpoints that do not issue leases.
pub struct RustRtcConfig{pub turn:Option<TurnLease>,#[cfg(windows)]pub opus_dll:Option<PathBuf>,#[cfg(windows)]pub opus_sha256:Option<String>}
impl RustRtcConfig{
    fn valid(&self)->bool{
        #[cfg(windows)]
        match (&self.opus_dll,&self.opus_sha256){
            (Some(dll),Some(sha)) if !dll.is_absolute()||sha.len()!=64=>return false,
            (Some(_),None)|(None,Some(_))=>return false,
            _=>{}
        }
        self.turn.as_ref().is_none_or(TurnLease::valid)
    }
    #[cfg(windows)]fn opus(&self)->Result<OpusEncoder>{
        match (&self.opus_dll,&self.opus_sha256){
            (Some(dll),Some(sha))=>OpusEncoder::open(dll,sha).map_err(err),
            _=>OpusEncoder::builtin().map_err(err),
        }
    }
    #[cfg(target_os="macos")]fn opus(&self)->Result<OpusEncoder>{OpusEncoder::system().map_err(err)}
}
#[derive(Debug,Clone,Copy)]pub struct VideoReceipt{pub rtp_timestamp:u32,pub packets:usize,pub completed_at:Instant}
pub struct VideoPending{rx:sync_mpsc::Receiver<Result<VideoReceipt>>,deadline:Instant}
impl VideoPending{
 pub fn receipt_deadline(&self)->Instant{self.deadline}
 pub fn try_result(&self)->Option<Result<VideoReceipt>>{match self.rx.try_recv(){Ok(x)=>Some(x),Err(sync_mpsc::TryRecvError::Disconnected)=>Some(Err(err("video sender ended"))),Err(sync_mpsc::TryRecvError::Empty) if Instant::now()>=self.deadline=>Some(Err(err("video send receipt timeout"))),Err(_)=>None}}
}
type Reply<T>=sync_mpsc::SyncSender<Result<T>>;
enum Ctrl{Answer(String,Reply<()>),Stats}
struct DataJob{text:String,deadline:Instant,reply:Reply<()>,priority:DataPriority}
struct V{hdr:Vec<u8>,body:Vec<u8>,w:i32,h:i32,key:bool,capture_at:Instant,deadline:Instant,reply:Reply<VideoReceipt>}
struct A{pcm:Vec<i16>,first_frame:u64}
pub struct CompatRtcPeer{
    shared:Arc<RtcShared>,ctrl:mpsc::Sender<Ctrl>,critical:mpsc::Sender<DataJob>,observation:mpsc::Sender<DataJob>,video:mpsc::Sender<V>,audio:mpsc::Sender<A>,stop:watch::Sender<bool>,worker:Mutex<Option<thread::JoinHandle<()>>>,done:Mutex<sync_mpsc::Receiver<()>>,audio_sequence:AtomicU64,size:Mutex<Option<(i32,i32)>>,relay_only:bool,
}
impl CompatRtcPeer{
    pub fn new(cfg:RustRtcConfig)->Result<(Self,mpsc::UnboundedReceiver<RtcEvent>)>{
        let relay_only=cfg.turn.is_some();if !cfg.valid(){return Err(err("invalid native RTC configuration"))}
        let(et,er)=mpsc::unbounded_channel();let shared=Arc::new(RtcShared::new(et));let(ct,cr)=mpsc::channel(8);let(kt,kr)=mpsc::channel(16);let(ot,or_)=mpsc::channel(2);let(vt,vr)=mpsc::channel(2);let(at,ar)=mpsc::channel(5);let(st,sr)=watch::channel(false);let(dt,dr)=sync_mpsc::sync_channel(1);
        let own=shared.clone();let worker=thread::Builder::new().name("OpenDiveRustRTC".into()).spawn(move||{
            match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build(){
                Ok(rt)=>{let result=rt.block_on(actor(cfg,own.clone(),cr,kr,or_,vr,ar,sr));own.finish(result.err());},Err(_)=>own.finish(Some(err("RTC runtime build")))
            }let _=dt.send(());
        }).map_err(|_|err("RTC worker spawn"))?;
        Ok((Self{shared,ctrl:ct,critical:kt,observation:ot,video:vt,audio:at,stop:st,worker:Mutex::new(Some(worker)),done:Mutex::new(dr),audio_sequence:AtomicU64::new(0),size:Mutex::new(None),relay_only},er))
    }
    pub fn shared(&self)->&Arc<RtcShared>{&self.shared}
    /// No partial SDP is returned. The caller polls gather_done/closed before reading.
    pub fn offer_sdp(&self)->Result<String>{if !self.shared.gather_done.load(Ordering::Acquire){return Err(self.shared.failure().unwrap_or_else(||err("ICE still gathering")))}self.shared.offer.lock().map_err(|_|err("offer lock"))?.clone().ok_or_else(||err("offer unavailable"))}
    fn reply<T>(&self,cmd:impl FnOnce(Reply<T>)->Ctrl,wait:Duration)->Result<T>{let(t,r)=sync_mpsc::sync_channel(1);self.ctrl.try_send(cmd(t)).map_err(|_|err("RTC control queue full/closed"))?;r.recv_timeout(wait).map_err(|_|err("RTC control timeout"))?}
    pub fn set_answer_sdp(&self,sdp:&str)->Result<()>{if sdp.len()>65536||(self.relay_only&&!relay_sdp(sdp)){return Err(err("remote answer is not relay-only"))}self.reply(|t|Ctrl::Answer(sdp.to_owned(),t),Duration::from_secs(4))}
    pub fn configure_video(&self,w:i32,h:i32)->bool{if !(1..=8192).contains(&w)||!(1..=8192).contains(&h){return false}if let Ok(mut s)=self.size.lock(){if s.is_some_and(|x|x!=(w,h)){self.shared.require_idr()}*s=Some((w,h));true}else{false}}
    pub fn submit_video(&self,hdr:&[u8],body:&[u8],w:i32,h:i32,key:bool,capture_at:Instant)->Result<VideoPending>{
        if !self.shared.pc_connected.load(Ordering::Acquire)||!self.shared.dc_open.load(Ordering::Acquire)||self.shared.closed.load(Ordering::Acquire){return Err(err("RTC not connected"))}
        if self.size.lock().ok().and_then(|s|*s)!=Some((w,h)){return Err(err("video size not configured"))}
        if hdr.len().checked_add(body.len()).is_none_or(|v|v>crate::media_rtp::MAX_AU){return Err(err("video frame too large"))}
        let budget=if key{VIDEO_KEYFRAME_BUDGET}else{VIDEO_AU_BUDGET};let(t,r)=sync_mpsc::sync_channel(1);if self.video.try_send(V{hdr:hdr.to_vec(),body:body.to_vec(),w,h,key,capture_at,deadline:Instant::now()+budget,reply:t}).is_err(){self.shared.require_idr();return Err(err("bounded video queue full"))}
        Ok(VideoPending{rx:r,deadline:Instant::now()+budget+Duration::from_millis(100)})
    }
    pub fn push_video_checked(&self,hdr:&[u8],body:&[u8],w:i32,h:i32,key:bool,capture_at:Instant)->Result<VideoReceipt>{
      let p=self.submit_video(hdr,body,w,h,key,capture_at)?;
      match p.rx.recv_timeout(p.deadline.saturating_duration_since(Instant::now())){Ok(r)=>r,Err(_)=>{self.shared.require_idr();Err(err("video send receipt timeout"))}}
    }
    pub fn inspect_timing_bounds(&self)->(Duration,Duration,Duration){(VIDEO_AU_BUDGET+Duration::from_millis(100),VIDEO_KEYFRAME_BUDGET+Duration::from_millis(100),Duration::from_millis(600))}
    pub fn video_rate_percent(&self)->u64{self.shared.rate_percent.load(Ordering::Acquire)}
    pub fn set_video_codec_rate(&self,bps:u64){if (200000..=4000000).contains(&bps){self.shared.codec_bps.store(bps,Ordering::Release);}}
    pub fn video_transport_stats(&self)->VideoTransportStats{let v=&self.shared.video_observation;VideoTransportStats{rate_percent:self.video_rate_percent(),codec_bps:self.shared.codec_bps.load(Ordering::Acquire),audio_rr_count:v.audio_rr_count.load(Ordering::Relaxed),video_rr_count:v.video_rr_count.load(Ordering::Relaxed),audio_fraction_lost_256:v.audio_fraction_lost_256.load(Ordering::Relaxed),video_fraction_lost_256:v.video_fraction_lost_256.load(Ordering::Relaxed),complete_frames:v.complete_frames.load(Ordering::Relaxed),unsent_au_drops:v.unsent_au_drops.load(Ordering::Relaxed),partial_or_uncertain_frames:v.partial_or_uncertain_frames.load(Ordering::Relaxed),attempted_packets:v.attempted_packets.load(Ordering::Relaxed),rtp_api_ok_packets:v.rtp_api_ok_packets.load(Ordering::Relaxed)}}

    pub fn take_keyframe_request(&self)->bool{self.shared.keyframe.swap(false,Ordering::AcqRel)}
    pub fn audio_ready(&self)->bool{self.shared.audio_ready.load(Ordering::Acquire)&&self.shared.pc_connected.load(Ordering::Acquire)&&self.shared.dc_open.load(Ordering::Acquire)}
    pub fn push_audio_pcm16_48k_mono(&self,pcm:&[i16])->bool{
        let m=&self.shared.audio_observation;
        if pcm20ms(pcm).is_err(){m.invalid_pcm_calls.fetch_add(1,Ordering::Relaxed);return false}
        let frames=(pcm.len()/960) as u64;m.pcm_attempted_frames.fetch_add(frames,Ordering::Relaxed);
        let seq=self.audio_sequence.fetch_add(frames,Ordering::AcqRel);
        if !self.audio_ready(){m.not_ready_frames.fetch_add(frames,Ordering::Relaxed);return false}
        match self.audio.try_send(A{pcm:pcm.to_vec(),first_frame:seq}){
            Ok(())=>{m.queued_frames.fetch_add(frames,Ordering::Relaxed);true},
            Err(mpsc::error::TrySendError::Full(_))=>{m.queue_full_frames.fetch_add(frames,Ordering::Relaxed);false},
            Err(mpsc::error::TrySendError::Closed(_))=>{m.queue_closed_frames.fetch_add(frames,Ordering::Relaxed);false},
        }
    }
    pub fn audio_transport_stats(&self)->AudioTransportStats{self.shared.audio_observation.snapshot()}
    pub fn send_json(&self,text:&str)->bool{
  if text.is_empty()||text.len()>196608||!self.shared.dc_open.load(Ordering::Acquire){return false}
  let priority=data_priority(text);let m=&self.shared.control_observation;
  let (t,r)=sync_mpsc::sync_channel(1);let j=DataJob{text:text.to_owned(),deadline:Instant::now()+Duration::from_millis(500),reply:t,priority};
  let queue=if priority==DataPriority::Critical{&self.critical}else{&self.observation};
  if queue.try_send(j).is_err(){m.queue_rejected.fetch_add(1,Ordering::Relaxed);return false}
  if priority==DataPriority::Critical{m.critical_enqueued.fetch_add(1,Ordering::Relaxed);}else{m.observation_enqueued.fetch_add(1,Ordering::Relaxed);}
  match r.recv_timeout(Duration::from_millis(600)){Ok(x)=>x.is_ok(),Err(_)=>{m.caller_timeout.fetch_add(1,Ordering::Relaxed);false}}
 }
 pub fn control_transport_stats(&self)->ControlTransportStats{self.shared.control_observation.snapshot()}
    pub fn request_stats(&self){let _=self.ctrl.try_send(Ctrl::Stats);}
    pub fn stats(&self)->RtcStats{self.shared.stats.lock().map(|s|*s).unwrap_or_default()}
    // A fresh admission is only allowed after actual pc.close() success and joined worker.
    // The normal Drop lifecycle remains as before; mere closed AtomicBool is not this proof.
    pub fn close_for_retry(&self)->bool{
        let _=self.stop.send(true);
        let deadline=Instant::now()+Duration::from_secs(4);
        let Ok(mut worker)=self.worker.lock()else{return false};
        let Some(w)=worker.as_ref()else{return false};
        while !w.is_finished()&&Instant::now()<deadline{thread::sleep(Duration::from_millis(5));}
        if !w.is_finished(){return false}
        let joined=worker.take().is_some_and(|w|w.join().is_ok());
        joined&&self.shared.peer_close_proven.load(Ordering::Acquire)&&self.shared.closed.load(Ordering::Acquire)&&!self.shared.pc_connected.load(Ordering::Acquire)&&!self.shared.dc_open.load(Ordering::Acquire)
    }
    pub fn close(&self){if self.worker.lock().ok().is_some_and(|w|w.is_none()){return}let _=self.stop.send(true);if let Ok(r)=self.done.lock(){let _=r.recv_timeout(Duration::from_secs(4));}if let Ok(mut w)=self.worker.lock(){if w.as_ref().is_some_and(|w|w.is_finished()){let _=w.take().unwrap().join();}}}
}
impl Drop for CompatRtcPeer{fn drop(&mut self){self.close();self.shared.close_notifications();}}
#[derive(Clone)]struct Handler{gather:mpsc::Sender<()>,shared:Arc<RtcShared>}
#[async_trait::async_trait]impl PeerConnectionEventHandler for Handler{
    async fn on_ice_gathering_state_change(&self,s:RTCIceGatheringState){if s==RTCIceGatheringState::Complete{let _=self.gather.try_send(());}}
    async fn on_connection_state_change(&self,s:RTCPeerConnectionState){self.shared.pc_connected.store(s==RTCPeerConnectionState::Connected,Ordering::Release);if matches!(s,RTCPeerConnectionState::Failed|RTCPeerConnectionState::Closed){self.shared.finish(Some(err("RTC connection ended")));}}
}
fn relay_sdp(s:&str)->bool{let mut relay=0;for line in s.lines(){if line.starts_with("a=candidate:"){let a:Vec<_>=line.split_whitespace().collect();if a.len()<8||a[7]!="relay"{return false}relay+=1}}relay>0&&s.contains("a=end-of-candidates")}
fn vcodec()->RTCRtpCodecParameters{RTCRtpCodecParameters{rtp_codec:RTCRtpCodec{mime_type:MIME_TYPE_H264.to_owned(),clock_rate:90000,channels:0,sdp_fmtp_line:"level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f".to_owned(),rtcp_feedback:vec![RTCPFeedback{typ:"nack".into(),parameter:"pli".into()}]},payload_type:102,..Default::default()}}
fn acodec()->RTCRtpCodecParameters{RTCRtpCodecParameters{rtp_codec:RTCRtpCodec{mime_type:MIME_TYPE_OPUS.to_owned(),clock_rate:48000,channels:2,sdp_fmtp_line:"minptime=10;useinbandfec=1;stereo=0;sprop-stereo=0".to_owned(),rtcp_feedback:vec![]},payload_type:111,..Default::default()}}
fn track(kind:RtpCodecKind,ssrc:u32,codec:RTCRtpCodecParameters)->Arc<TrackLocalStaticRTP>{let k=format!("{kind}");Arc::new(TrackLocalStaticRTP::new(MediaStreamTrack::new("opendive".to_owned(),format!("opendive-{k}"),format!("opendive-{k}"),kind,vec![RTCRtpEncodingParameters{rtp_coding_parameters:RTCRtpCodingParameters{ssrc:Some(ssrc),..Default::default()},codec:codec.rtp_codec,..Default::default()}])))}
// Bound late wakeups without accumulating one scheduler tick for every RTP packet.
#[cfg(windows)]
#[link(name="winmm")]
unsafe extern "system" {fn timeBeginPeriod(ms:u32)->u32;fn timeEndPeriod(ms:u32)->u32;}
#[cfg(windows)]
struct VideoClock(bool);
#[cfg(windows)]
impl Drop for VideoClock{fn drop(&mut self){if self.0{unsafe{timeEndPeriod(1);}}}}
async fn video_worker(tr:Arc<TrackLocalStaticRTP>,shared:Arc<RtcShared>,mut rx:mpsc::Receiver<V>,ssrc:u32,pt:u8,mut stop:watch::Receiver<bool>){
 #[cfg(windows)]
 let _timer=VideoClock(unsafe{timeBeginPeriod(1)==0});
 let mut rtp=VideoRtp::new(ssrc,pt,rand::random(),rand::random());loop{
  tokio::select!{biased;_=stop.changed()=>break,j=rx.recv()=>{let Some(j)=j else{break};if shared.reset_video.swap(false,Ordering::AcqRel){rtp.reset_decoder();}
   let m=&shared.video_observation;let mut trial=rtp.clone();let mut attempted=0usize;let mut total=0usize;
   let r=async{
    if Instant::now()>=j.deadline || *stop.borrow(){return Err(err("expired video job"))}
    let packets=trial.frame(&j.hdr,&j.body,j.w,j.h,j.key,j.capture_at).map_err(err)?;let n=packets.len();total=n;let t=packets[0].header.timestamp;let bytes:usize=packets.iter().map(|p|p.payload.len()).sum();
    // Actual AU payload plus conservative per-packet wire overhead. Decide
    // admission BEFORE committing any real RTP sequence or decoder state.
    let wire=bytes.saturating_add(n.saturating_mul(80));let codec=shared.codec_bps.load(Ordering::Acquire);
    // Without congestion, burst every AU so it leaves within the frame period without increasing average encoded bitrate.
    let bps=video_burst_bps(codec,shared.rate_percent.load(Ordering::Acquire));
    if frame_wire_time(wire,bps)>j.deadline.saturating_duration_since(Instant::now()).saturating_sub(Duration::from_millis(15)){return Err(err("full video AU exceeds current send budget"))}
    let mut next=tokio::time::Instant::now();
    for p in packets{
      if next>tokio::time::Instant::now(){tokio::time::sleep_until(next).await;}
      let left=j.deadline.saturating_duration_since(Instant::now());if left.is_zero()||*stop.borrow(){return Err(err("expired paced video AU"))}
      let gap=frame_wire_time(p.payload.len()+80,bps);
      attempted+=1;m.attempted_packets.fetch_add(1,Ordering::Relaxed);
      match timeout(left,tr.write_rtp(p)).await{Ok(Ok(()))=>{m.rtp_api_ok_packets.fetch_add(1,Ordering::Relaxed);},_=>return Err(err("paced RTP write failed or unknown"))}
      // Allow at most one immediate packet after a late wake. Never repay a long stall as a burst.
      next=(next+gap).max(tokio::time::Instant::now());
    }
    if let Ok(mut s)=shared.stats.lock(){s.frames_sent+=1;s.packets_sent+=n as u64;s.bytes_sent+=bytes as u64;}
    Ok(VideoReceipt{rtp_timestamp:t,packets:n,completed_at:Instant::now()})
   }.await;
   if attempted>0{rtp.commit_trial(trial,attempted,total);}
   if r.is_err(){if attempted==0{m.unsent_au_drops.fetch_add(1,Ordering::Relaxed);}else{m.partial_or_uncertain_frames.fetch_add(1,Ordering::Relaxed);}rtp.reset_decoder();shared.require_idr();}else{m.complete_frames.fetch_add(1,Ordering::Relaxed);}
   let _=j.reply.send(r);
  }}
 }
}
async fn audio_worker(tr:Arc<TrackLocalStaticRTP>,shared:Arc<RtcShared>,mut rx:mpsc::Receiver<A>,ssrc:u32,pt:u8,mut enc:OpusEncoder,mut stop:watch::Receiver<bool>){
 let m=&shared.audio_observation;let mut clock=OpusRtp::new(ssrc,pt,rand::random(),rand::random());let mut expected=0u64;loop{
  tokio::select!{biased;_=stop.changed()=>break,j=rx.recv()=>{let Some(j)=j else{break};
   let frame_count=(j.pcm.len()/960) as u64;m.dequeued_frames.fetch_add(frame_count,Ordering::Relaxed);
   if j.first_frame<expected{m.stale_frames.fetch_add(frame_count,Ordering::Relaxed);continue}
   if j.first_frame>expected{let skipped=(j.first_frame-expected).min(u32::MAX as u64);m.clock_gap_frames.fetch_add(skipped,Ordering::Relaxed);clock.skip_20ms(skipped as u32);}
   expected=j.first_frame+frame_count;
   let Ok(chunks)=pcm20ms(&j.pcm)else{m.worker_invalid_pcm_calls.fetch_add(1,Ordering::Relaxed);continue};
   for (idx,p) in chunks.enumerate(){
    if *stop.borrow(){m.stopped_pending_frames.fetch_add(frame_count.saturating_sub(idx as u64),Ordering::Relaxed);break}
    let b=match enc.encode_20ms(p){Ok(b)=>{m.encode_ok_frames.fetch_add(1,Ordering::Relaxed);b},Err(_)=>{m.encode_failure_frames.fetch_add(1,Ordering::Relaxed);clock.skip_20ms(1);continue}};
    let n=b.len();
    let p=match clock.packet(b){Ok(p)=>{m.packet_ok_frames.fetch_add(1,Ordering::Relaxed);p},Err(_)=>{m.packet_failure_frames.fetch_add(1,Ordering::Relaxed);clock.skip_20ms(1);continue}};
    let outcome=match timeout(Duration::from_millis(250),tr.write_rtp(p)).await{
     Ok(Ok(()))=>AudioWriteOutcome::Ok,Ok(Err(_))=>AudioWriteOutcome::Error,Err(_)=>AudioWriteOutcome::Timeout};
    m.note_write(outcome,n);
    if matches!(outcome,AudioWriteOutcome::Ok){if let Ok(mut s)=shared.stats.lock(){s.packets_sent+=1;s.bytes_sent+=n as u64;}}
   }
  }}
 }
}
#[cfg(test)]
mod audio_observability_tests{
 use super::*;
 #[test]fn audio_observability_real_write_classification_independent_of_queue_acceptance(){
  let a=AudioCounters::default();
  a.pcm_attempted_frames.fetch_add(6,Ordering::Relaxed);a.queued_frames.fetch_add(5,Ordering::Relaxed);a.queue_full_frames.fetch_add(1,Ordering::Relaxed);
  a.dequeued_frames.fetch_add(5,Ordering::Relaxed);a.encode_ok_frames.fetch_add(4,Ordering::Relaxed);a.encode_failure_frames.fetch_add(1,Ordering::Relaxed);
  a.packet_ok_frames.fetch_add(3,Ordering::Relaxed);a.packet_failure_frames.fetch_add(1,Ordering::Relaxed);
  a.note_write(AudioWriteOutcome::Ok,44);a.note_write(AudioWriteOutcome::Error,45);a.note_write(AudioWriteOutcome::Timeout,46);
  let x=a.snapshot();assert_eq!((x.pcm_attempted_frames,x.queued_frames,x.queue_full_frames,x.dequeued_frames),(6,5,1,5));
  assert_eq!((x.encode_ok_frames,x.encode_failure_frames,x.packet_ok_frames,x.packet_failure_frames),(4,1,3,1));
  assert_eq!((x.rtp_api_ok_packets,x.rtp_api_error_packets,x.rtp_api_timeout_packets,x.rtp_api_payload_bytes),(1,1,1,44));
 }
 #[tokio::test]
 async fn audio_observability_actual_codec_worker_without_peer_or_microphone(){
  #[cfg(target_os="macos")]
  let enc=OpusEncoder::system().expect("system Opus encoder");
  #[cfg(windows)]
  let dll=PathBuf::from(std::env::var_os("OPENDIVE_TEST_OPUS_DLL").expect("pinned synthetic test DLL path"));
  #[cfg(windows)]
  let enc=OpusEncoder::open(&dll,"c2bd8d81f45bd5e3c5a21a9271c4ffdb70e22ff08e2d9bc5028b98575392f871").expect("verified actual Opus encoder");
  let (evt,_events)=mpsc::unbounded_channel();let shared=Arc::new(RtcShared::new(evt));
  let (tx,rx)=mpsc::channel(2);let(stop,stop_rx)=watch::channel(false);
  let tr=track(RtpCodecKind::Audio,123,acodec()); // deliberately no peer, socket or microphone.
  let task=tokio::spawn(audio_worker(tr,shared.clone(),rx,123,111,enc,stop_rx));
  let pcm:Vec<i16>=(0..960).map(|i|((i*61)%1000-500) as i16).collect();
  tx.send(A{pcm,first_frame:0}).await.map_err(|_|"closed").unwrap();
  timeout(Duration::from_secs(2),async{
   loop{let s=shared.audio_observation.snapshot();if s.rtp_api_ok_packets+s.rtp_api_error_packets+s.rtp_api_timeout_packets>0{break}tokio::time::sleep(Duration::from_millis(5)).await;}
  }).await.unwrap();
  let _=stop.send(true);task.await.unwrap();
  let s=shared.audio_observation.snapshot();
  assert_eq!((s.dequeued_frames,s.encode_ok_frames,s.encode_failure_frames,s.packet_ok_frames,s.packet_failure_frames),(1,1,0,1,0));
  assert_eq!(s.rtp_api_ok_packets+s.rtp_api_error_packets+s.rtp_api_timeout_packets,1);
  // A local API outcome on an unattached track is not a remote RTP receipt.
  println!("local_no_peer_audio_worker {:?}",s);
 }
 #[test]fn audio_observability_actual_pcm_and_opus_packet_no_network(){
  let c=AudioCounters::default();let mut clock=OpusRtp::new(1,111,1,1);let valid=pcm20ms(&[0;960]).unwrap().count();
  assert_eq!(valid,1);assert!(pcm20ms(&[0;480]).is_err());
  let p=clock.packet(bytes::Bytes::from_static(b"public_synthetic_payload"));assert!(p.is_ok());assert!(clock.packet(bytes::Bytes::new()).is_err());
  c.packet_ok_frames.fetch_add(1,Ordering::Relaxed);c.packet_failure_frames.fetch_add(1,Ordering::Relaxed);
  let s=c.snapshot();assert_eq!(s.rtp_api_ok_packets,0);assert_eq!(s.packet_ok_frames,1);assert_eq!(s.packet_failure_frames,1);
 }
}

// Exactly one SCTP writer. Receive poll is independent: observing outstanding capacity or
// a driver wake can never block the task that drains incoming commands.
async fn data_writer(dc:Arc<dyn DataChannel>,shared:Arc<RtcShared>,mut critical:mpsc::Receiver<DataJob>,mut observation:mpsc::Receiver<DataJob>,mut stop:watch::Receiver<bool>){
 let m=&shared.control_observation;
 loop{
  let j=tokio::select!{biased;_=stop.changed()=>break,j=critical.recv()=>j,j=observation.recv()=>j};
  let Some(j)=j else{break};
  if *stop.borrow()||!shared.dc_open.load(Ordering::Acquire)||Instant::now()>=j.deadline{m.expired.fetch_add(1,Ordering::Relaxed);let _=j.reply.send(Err(err("expired control admission")));continue}
  // Real SCTP outstanding includes all queued bytes, including pre-packetization.
  let outstanding=match timeout(Duration::from_millis(80),dc.outstanding_bytes()).await{Ok(Ok(x))=>x,_=>{m.send_error.fetch_add(1,Ordering::Relaxed);let _=j.reply.send(Err(err("SCTP outstanding unavailable")));continue}};
  m.outstanding_peak_bytes.fetch_max(outstanding as u64,Ordering::Relaxed);
  // Optional observations cannot consume the reserved critical room. Refuse unsent
  // observations rather than serialize old frame metadata or ROI ahead of a result.
  if !data_admission(j.priority,outstanding,j.text.len()){
   if j.priority==DataPriority::Observation{m.observation_pressure_drop.fetch_add(1,Ordering::Relaxed);}else{m.send_error.fetch_add(1,Ordering::Relaxed);}
   let _=j.reply.send(Err(err("SCTP admission pressure")));continue
  }
  if Instant::now()>=j.deadline||*stop.borrow(){m.expired.fetch_add(1,Ordering::Relaxed);let _=j.reply.send(Err(err("expired control admission")));continue}
  let wait=Duration::from_millis(120).min(j.deadline.saturating_duration_since(Instant::now()));
  // Never repeat a send with uncertain outcome. Successful API admission is not a
  // remote ACK; separate application receipts are necessary.
  let result=match timeout(wait,dc.try_send_text(&j.text)).await{
   Ok(Ok(()))=>{if j.priority==DataPriority::Critical{m.critical_admitted.fetch_add(1,Ordering::Relaxed);}else{m.observation_admitted.fetch_add(1,Ordering::Relaxed);}Ok(())},
   Ok(Err(_))=>{m.send_error.fetch_add(1,Ordering::Relaxed);Err(err("SCTP send failed"))},
   Err(_)=>{m.send_unknown_timeout.fetch_add(1,Ordering::Relaxed);Err(err("SCTP send completion unknown"))}
  };
  let _=j.reply.send(result);
 }
}
#[cfg(test)]#[test]fn control_priority_reserves_room_and_never_relaxes_application_limits(){
 assert_eq!(data_priority(r#"{"type":"computer.frame.pushed"}"#),DataPriority::Observation);
 assert_eq!(data_priority(r#"{"type":"computer.roi.chunk"}"#),DataPriority::Observation);
 assert_eq!(data_priority(r#"{"type":"computer.batch.received"}"#),DataPriority::Critical);
 assert_eq!(data_priority(r#"{"type":"computer.command.results"}"#),DataPriority::Critical);
 assert_eq!(data_priority(r#"{"type":"input.text.append"}"#),DataPriority::Critical);
 assert!(!data_admission(DataPriority::Observation,32000,1024));
 assert!(data_admission(DataPriority::Critical,32000,1024));
 assert!(!data_admission(DataPriority::Critical,262140,5));
 assert!(!data_admission(DataPriority::Critical,usize::MAX,1));
}
async fn actor(cfg:RustRtcConfig,shared:Arc<RtcShared>,ctrl:mpsc::Receiver<Ctrl>,critical:mpsc::Receiver<DataJob>,observation:mpsc::Receiver<DataJob>,video:mpsc::Receiver<V>,audio:mpsc::Receiver<A>,mut stop:watch::Receiver<bool>)->Result<()>{
 let enc=cfg.opus()?;let relay_only=cfg.turn.is_some();let mut engine=MediaEngine::default();
 engine.register_codec(vcodec(),RtpCodecKind::Video).map_err(|_|err("H264 register"))?;engine.register_codec(acodec(),RtpCodecKind::Audio).map_err(|_|err("Opus register"))?;
 let registry=register_default_interceptors(Registry::new(),&mut engine).map_err(|_|err("RTC interceptors"))?.with(Slot::from(14_000),KeyframeFeedback::default());
 let(g,rx)=mpsc::channel(1);let config=match cfg.turn{
  Some(turn)=>RTCConfigurationBuilder::new().with_ice_servers(vec![RTCIceServer{urls:vec![turn.url],username:turn.username,credential:turn.credential}]).with_ice_transport_policy(RTCIceTransportPolicy::Relay).build(),
  None=>RTCConfigurationBuilder::new().with_ice_transport_policy(RTCIceTransportPolicy::All).build(),
 };
 let runtime=default_runtime().ok_or_else(||err("RTC runtime unavailable"))?;
 let pc=PeerConnectionBuilder::new().with_configuration(config).with_handler(Arc::new(Handler{gather:g,shared:shared.clone()})).with_media_engine(engine).with_interceptor_registry(registry).with_runtime(runtime).with_udp_addrs(vec!["0.0.0.0:0"]).with_data_channel_send_buffer_limit(262144).build().await.map_err(|_|err("RTC peer build"))?;
 let r=run_actor(&pc,shared.clone(),ctrl,critical,observation,video,audio,enc,relay_only,rx,&mut stop).await;let close=timeout(Duration::from_secs(3),pc.close()).await;shared.peer_close_proven.store(matches!(close,Ok(Ok(()))),Ordering::Release);r
}
async fn run_actor(pc:&impl PeerConnection,shared:Arc<RtcShared>,mut ctrl:mpsc::Receiver<Ctrl>,critical:mpsc::Receiver<DataJob>,observation:mpsc::Receiver<DataJob>,video:mpsc::Receiver<V>,audio:mpsc::Receiver<A>,enc:OpusEncoder,relay_only:bool,mut gather:mpsc::Receiver<()>,stop:&mut watch::Receiver<bool>)->Result<()>{
 let vs=rand::random::<u32>().max(1);let mut as_=rand::random::<u32>().max(1);if as_==vs{as_=as_.wrapping_add(1).max(1);}
 let vt=track(RtpCodecKind::Video,vs,vcodec());let at=track(RtpCodecKind::Audio,as_,acodec());
 let v=pc.add_track(vt.clone() as Arc<dyn TrackLocal>).await.map_err(|_|err("H264 track"))?;let a=pc.add_track(at.clone() as Arc<dyn TrackLocal>).await.map_err(|_|err("Opus track"))?;
 let dc=pc.create_data_channel("events",Some(RTCDataChannelInit{negotiated:Some(0),ordered:true,..Default::default()})).await.map_err(|_|err("events channel"))?;
 let o=pc.create_offer(None).await.map_err(|_|err("create offer"))?;pc.set_local_description(o).await.map_err(|_|err("set local offer"))?;
 tokio::select!{_=stop.changed()=>return Ok(()),r=timeout(Duration::from_secs(18),gather.recv())=>{if !matches!(r,Ok(Some(()))){return Err(err("ICE gather timed out"))}}}
 let s=pc.local_description().await.ok_or_else(||err("offer unavailable"))?.sdp;if relay_only&&!relay_sdp(&s){return Err(err("no verified relay offer"))}
 if !relay_only&&!s.contains("a=candidate:"){return Err(err("no local ICE candidate"))}
 *shared.offer.lock().map_err(|_|err("offer lock"))?=Some(s);shared.gather_done.store(true,Ordering::Release);
 loop{tokio::select!{_=stop.changed()=>return Ok(()),c=ctrl.recv()=>match c{Some(Ctrl::Answer(s,reply))=>{
   let r=RTCSessionDescription::answer(s).map_err(|_|err("answer parse"));
   let r=match r{Ok(s)=>pc.set_remote_description(s).await.map_err(|_|err("set answer")),Err(e)=>Err(e)};let okay=r.is_ok();let _=reply.send(r);if !okay{return Err(err("answer rejected"))}break
  },Some(Ctrl::Stats)=>{},None=>return Ok(())
 }}}
 let vp=v.get_parameters().await.map_err(|_|err("video parameters"))?.rtp_parameters.codecs.into_iter().find(|c|c.rtp_codec.mime_type.eq_ignore_ascii_case(MIME_TYPE_H264)).ok_or_else(||err("H264 negotiation"))?.payload_type;
 let ap=a.get_parameters().await.map_err(|_|err("audio parameters"))?.rtp_parameters.codecs.into_iter().find(|c|c.rtp_codec.mime_type.eq_ignore_ascii_case(MIME_TYPE_OPUS)).ok_or_else(||err("Opus negotiation"))?.payload_type;
 let workers_stop=watch::channel(false);let dw=tokio::spawn(data_writer(dc.clone(),shared.clone(),critical,observation,workers_stop.1.clone()));let vw=tokio::spawn(video_worker(vt.clone(),shared.clone(),video,vs,vp,workers_stop.1.clone()));let aw=tokio::spawn(audio_worker(at.clone(),shared.clone(),audio,as_,ap,enc,workers_stop.1.clone()));
 let sw=shared.clone();let feed=tokio::spawn(async move{while let Some(ev)=vt.poll().await{if let TrackLocalEvent::OnRtcpPacket(p)=ev{sw.note_rr(false,vs,&p);if p.iter().any(|x|x.as_any().downcast_ref::<PictureLossIndication>().is_some_and(|p|p.media_ssrc==vs)||x.as_any().downcast_ref::<FullIntraRequest>().is_some_and(|p|p.fir.iter().any(|f|f.ssrc==vs))){sw.keyframe.store(true,Ordering::Release);}}}});
 let asw=shared.clone();let audio_feed=tokio::spawn(async move{while let Some(ev)=at.poll().await{if let TrackLocalEvent::OnRtcpPacket(p)=ev{asw.note_rr(true,as_,&p);}}});
 shared.audio_ready.store(true,Ordering::Release);
 loop{tokio::select!{biased;_=stop.changed()=>break,
  event=dc.poll()=>match event{Some(DataChannelEvent::OnOpen)=>{
    let valid=async{let r=pc.get_stats(Instant::now(),StatsSelector::None).await;let t=r.transport()?;let RTCStatsReportEntry::IceCandidatePair(p)=r.get(&t.selected_candidate_pair_id)? else{return None};if !p.nominated{return None}let sctp=pc.sctp().await?;let pair=sctp.transport().ice_transport().get_selected_candidate_pair().await.ok()??;if relay_only&&(format!("{:?}",pair.local().typ)!="Relay"||format!("{:?}",pair.remote().typ)!="Relay"){return None}Some(())}.await.is_some();
    if !valid{shared.finish(Some(err(if relay_only{"actual relay pair not nominated"}else{"no nominated ICE pair"})));break}shared.dc_open.store(true,Ordering::Release)
  },Some(DataChannelEvent::OnMessage(m))=>{if m.is_string&&m.data.len()<=262144{if let Ok(s)=String::from_utf8(m.data.to_vec()){shared.control_observation.inbound_messages.fetch_add(1,Ordering::Relaxed);shared.emit(RtcEvent::DataMessage(s));}else{shared.control_observation.inbound_invalid.fetch_add(1,Ordering::Relaxed);}}else{shared.control_observation.inbound_invalid.fetch_add(1,Ordering::Relaxed);}},Some(DataChannelEvent::OnClose)|None=>break,_=>{}},
  c=ctrl.recv()=>match c{Some(Ctrl::Stats)=>{let r=pc.get_stats(Instant::now(),StatsSelector::None).await;let mut measured=None;if let Some(t)=r.transport(){if let Some(RTCStatsReportEntry::IceCandidatePair(p))=r.get(&t.selected_candidate_pair_id){let ms=p.current_round_trip_time*1000.0;if p.nominated&&ms.is_finite()&&ms>0.0{measured=Some(ms);if let Ok(mut s)=shared.stats.lock(){s.rtt_ms=ms;}}}}let buffered=timeout(Duration::from_millis(50),dc.outstanding_bytes()).await.ok().and_then(|x|x.ok());shared.update_rate(measured,buffered);},Some(Ctrl::Answer(_,r))=>{let _=r.send(Err(err("answer already applied")));},None=>break}
 }}
 let _=workers_stop.0.send(true);let _=timeout(Duration::from_secs(1),dw).await;let _=timeout(Duration::from_secs(1),vw).await;let _=timeout(Duration::from_secs(1),aw).await;feed.abort();let _=feed.await;audio_feed.abort();let _=audio_feed.await;Ok(())
}

#[cfg(all(test,target_os="macos"))]
mod direct_mode_tests{
 use super::*;
 // The production peer only offers, so a bare webrtc answerer stands in for the remote service.
 #[derive(Clone)]struct Remote{gather:mpsc::Sender<()>}
 #[async_trait::async_trait]impl PeerConnectionEventHandler for Remote{
  async fn on_ice_gathering_state_change(&self,s:RTCIceGatheringState){if s==RTCIceGatheringState::Complete{let _=self.gather.try_send(());}}
 }
 #[tokio::test(flavor="multi_thread")]
 async fn direct_mode_connects_and_exchanges_events_over_host_candidates(){
  let started=Instant::now();
  let(peer,mut events)=CompatRtcPeer::new(RustRtcConfig{turn:None}).unwrap();
  while !peer.shared().gather_done.load(Ordering::Acquire){assert!(started.elapsed()<Duration::from_secs(5),"{:?}",peer.shared().failure());tokio::time::sleep(Duration::from_millis(5)).await;}
  println!("direct gather took {:?}",started.elapsed());
  let offer=peer.offer_sdp().unwrap();assert!(offer.contains("typ host"));
  let(g,mut gathered)=mpsc::channel(1);let mut engine=MediaEngine::default();
  engine.register_codec(vcodec(),RtpCodecKind::Video).unwrap();engine.register_codec(acodec(),RtpCodecKind::Audio).unwrap();
  let remote=PeerConnectionBuilder::new().with_configuration(RTCConfigurationBuilder::new().build()).with_handler(Arc::new(Remote{gather:g})).with_media_engine(engine).with_runtime(default_runtime().unwrap()).with_udp_addrs(vec!["0.0.0.0:0"]).build().await.unwrap();
  let dc=remote.create_data_channel("events",Some(RTCDataChannelInit{negotiated:Some(0),ordered:true,..Default::default()})).await.unwrap();
  remote.set_remote_description(RTCSessionDescription::offer(offer).unwrap()).await.unwrap();
  let answer=remote.create_answer(None).await.unwrap();remote.set_local_description(answer).await.unwrap();
  timeout(Duration::from_secs(5),gathered.recv()).await.unwrap();
  let answer=remote.local_description().await.unwrap().sdp;
  let peer=Arc::new(peer);let p=peer.clone();tokio::task::spawn_blocking(move||p.set_answer_sdp(&answer)).await.unwrap().unwrap();
  timeout(Duration::from_secs(10),async{while !peer.audio_ready(){tokio::time::sleep(Duration::from_millis(10)).await;}}).await.unwrap_or_else(|_|panic!("not connected: {:?}",peer.shared().failure()));
  let p=peer.clone();assert!(tokio::task::spawn_blocking(move||p.send_json(r#"{"type":"computer.command.results"}"#)).await.unwrap());
  let got=timeout(Duration::from_secs(5),async{loop{match dc.poll().await{Some(DataChannelEvent::OnMessage(m))=>break String::from_utf8(m.data.to_vec()).unwrap(),Some(_)=>{},None=>panic!("channel closed")}}}).await.unwrap();
  assert!(got.contains("computer.command.results"));
  dc.try_send_text(r#"{"type":"session.created"}"#).await.unwrap();
  let RtcEvent::DataMessage(m)=timeout(Duration::from_secs(5),events.recv()).await.unwrap().unwrap()else{panic!("closed")};assert!(m.contains("session.created"));
  assert!(peer.push_audio_pcm16_48k_mono(&[0;960]));
  let p=peer.clone();assert!(tokio::task::spawn_blocking(move||p.close_for_retry()).await.unwrap());let _=remote.close().await;
 }
 #[test]fn a_present_lease_is_still_validated(){
  let turn=TurnLease{url:"turn:example.com:3478".into(),username:"u".into(),credential:"c".into()};
  assert!(CompatRtcPeer::new(RustRtcConfig{turn:Some(turn)}).is_err());
 }
}
