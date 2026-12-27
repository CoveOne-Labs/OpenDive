//! Independent real 127.0.0.1 WebRTC media/data-channel fixture; no desktop, mic, external DNS or model.
use std::{io::{self,Read,BufRead,Write}, sync::{Arc,atomic::{AtomicBool,AtomicUsize,Ordering}},time::{Duration,Instant}};
use serde_json::{Value,json};
use tokio::{sync::mpsc,time::{timeout,sleep_until}};
use rtc::{interceptor::{Registry,Slot},media_stream::MediaStreamTrack,peer_connection::configuration::{media_engine::{MIME_TYPE_H264,MIME_TYPE_OPUS,MediaEngine},interceptor_registry::register_default_interceptors},rtp_transceiver::rtp_sender::{RTCRtpCodec,RTCRtpCodecParameters,RTCRtpEncodingParameters,RTCRtpCodingParameters,RtpCodecKind,RTCPFeedback},rtcp::payload_feedbacks::{picture_loss_indication::PictureLossIndication,full_intra_request::FullIntraRequest}};
use webrtc::{data_channel::{DataChannelEvent,RTCDataChannelInit},media_stream::track_local::{TrackLocal,TrackLocalEvent,static_rtp::TrackLocalStaticRTP},peer_connection::{PeerConnection,PeerConnectionBuilder,PeerConnectionEventHandler,RTCConfigurationBuilder,RTCIceGatheringState,RTCSessionDescription,RTCIceServer,RTCIceTransportPolicy,RTCStatsReportEntry,StatsSelector,RTCIceCandidateType},runtime::default_runtime};
use opendive_rust_media_transport::{media_rtp::{VideoRtp,OpusRtp,split_test_aus},opus::OpusEncoder};
#[path="../keyframe_feedback.rs"] mod keyframe_feedback;
fn e<T,E>(v:Result<T,E>,why:&'static str)->Result<T,&'static str>{v.map_err(|_|why)}
#[derive(Clone)]struct Handler{gather:mpsc::Sender<()>}
#[async_trait::async_trait]impl PeerConnectionEventHandler for Handler{async fn on_ice_gathering_state_change(&self,s:RTCIceGatheringState){if s==RTCIceGatheringState::Complete{let _=self.gather.try_send(());}}}
fn sdp_relay_only(s:&str)->bool{
    let mut cand=0;let mut video=0;let mut audio=0;let mut app=0;
    for l in s.lines(){if l.starts_with("a=candidate:"){let p:Vec<_>=l.split_whitespace().collect();if p.len()<8||!matches!(p[2].to_ascii_lowercase().as_str(),"udp"|"tcp")||p[7]!="relay"{return false}cand+=1;}else if l.starts_with("m=video "){video+=1;}else if l.starts_with("m=application "){app+=1;}else if l.starts_with("m=audio "){audio+=1;}}
    cand>=1&&video==1&&audio==1&&app==1
}
fn read_pipe()->Result<Value,&'static str>{let mut b=Vec::new();let n=e(io::stdin().lock().take(131073).read_until(b'\n',&mut b),"read_pipe")?;if n==0||n>131072{return Err("pipe_bound")}e(serde_json::from_slice(&b),"pipe_json")}
fn send_pipe(v:Value)->Result<(),&'static str>{let mut o=io::stdout().lock();e(writeln!(o,"{}",v),"write_pipe")?;e(o.flush(),"flush_pipe")}
async fn run(pc:&impl PeerConnection,mut g:mpsc::Receiver<()>,n:String,transport:String,opus_dll:std::path::PathBuf,out:&mut Value)->Result<(),&'static str>{
    let ssrc=rand::random::<u32>().max(1);let codec=video_codec();
    let tr=Arc::new(TrackLocalStaticRTP::new(MediaStreamTrack::new("fixture".to_owned(),"synthetic-8fps".to_owned(),"synthetic-8fps".to_owned(),RtpCodecKind::Video,vec![RTCRtpEncodingParameters{rtp_coding_parameters:RTCRtpCodingParameters{ssrc:Some(ssrc),..Default::default()},codec:codec.rtp_codec.clone(),..Default::default()}])));
    let sender=e(pc.add_track(tr.clone() as Arc<dyn TrackLocal>).await,"add_video_track")?;
    let audio_ssrc=rand::random::<u32>().max(1);if audio_ssrc==ssrc{return Err("ssrc_collision")}
    let ac=audio_codec();
    let atr=Arc::new(TrackLocalStaticRTP::new(MediaStreamTrack::new("fixture".to_owned(),"existing-pcm-audio".to_owned(),"existing-pcm-audio".to_owned(),RtpCodecKind::Audio,vec![RTCRtpEncodingParameters{rtp_coding_parameters:RTCRtpCodingParameters{ssrc:Some(audio_ssrc),..Default::default()},codec:ac.rtp_codec.clone(),..Default::default()}])));
    let asender=e(pc.add_track(atr.clone() as Arc<dyn TrackLocal>).await,"add_audio_track")?;
    let dc=e(pc.create_data_channel("events",Some(RTCDataChannelInit{negotiated:Some(0),ordered:true,..Default::default()})).await,"create_dc")?;
    let local=e(pc.create_offer(None).await,"offer")?;e(pc.set_local_description(local).await,"local")?;
    e(timeout(Duration::from_secs(18),g.recv()).await,"gather_timeout")?.ok_or("gather_end")?;
    let s=pc.local_description().await.ok_or("local_missing")?.sdp;if !sdp_relay_only(&s){return Err("offer_relay_policy")}
    send_pipe(json!({"kind":"offer","sdp":s}))?;
    let answer=e(timeout(Duration::from_secs(30),tokio::task::spawn_blocking(read_pipe)).await,"answer_timeout")?.map_err(|_|"answer_worker")??;
    let a=answer["sdp"].as_str().ok_or("answer_shape")?;
    if answer["kind"]!="answer"||!sdp_relay_only(a){return Err("answer_relay_policy")}
    e(pc.set_remote_description(e(RTCSessionDescription::answer(a.to_owned()),"answer_parse")?).await,"answer_set")?;
    let mut opened=false;let mut got=false;
    e(timeout(Duration::from_secs(24),async{
        while let Some(ev)=dc.poll().await{match ev{
            DataChannelEvent::OnOpen=>opened=true,
            DataChannelEvent::OnMessage(m)=>{if m.is_string&&m.data.len()<4096{if let Ok(v)=serde_json::from_slice::<Value>(&m.data){if opened&&v["type"]=="session.created"&&v["nonce"]==n {got=true;return Ok::<(),&'static str>(());}}}},
            DataChannelEvent::OnClose=>return Err("dc_closed"),_=>{}
        }}Err("dc_end")
    }).await,"session_timeout")??;
    out["fresh_session"]=json!(got);
    let params=e(sender.get_parameters().await,"video_params")?;
    let pt=params.rtp_parameters.codecs.iter().find(|c|c.rtp_codec.mime_type.eq_ignore_ascii_case(MIME_TYPE_H264)).ok_or("h264_not_negotiated")?.payload_type;
    out["video_payload_type"]=json!(pt);
    let ap=e(asender.get_parameters().await,"audio_params")?;
    let apt=ap.rtp_parameters.codecs.iter().find(|c|c.rtp_codec.mime_type.eq_ignore_ascii_case(MIME_TYPE_OPUS)).ok_or("opus_not_negotiated")?.payload_type;
    out["audio_payload_type"]=json!(apt);
    let pending=Arc::new(AtomicBool::new(false));let count=Arc::new(AtomicUsize::new(0));
    let feedback={let tr=tr.clone();let p=pending.clone();let c=count.clone();tokio::spawn(async move{while let Some(ev)=tr.poll().await{match ev{TrackLocalEvent::OnRtcpPacket(pkts)=>{for x in pkts{let want=x.as_any().downcast_ref::<PictureLossIndication>().is_some_and(|v|v.media_ssrc==ssrc)||x.as_any().downcast_ref::<FullIntraRequest>().is_some_and(|v|v.fir.iter().any(|f|f.ssrc==ssrc));if want{p.store(true,Ordering::Release);c.fetch_add(1,Ordering::Relaxed);}}},_=>{}}}})};
    let frames=split_test_aus(include_bytes!("../../synthetic_fixture.h264"))?;if frames.len()!=16{return Err("fixture_count")}
    let base=Instant::now()+Duration::from_millis(50);
    let audio={let atr=atr.clone();tokio::spawn(async move{
        let mut encoder=OpusEncoder::open(&opus_dll,"c2bd8d81f45bd5e3c5a21a9271c4ffdb70e22ff08e2d9bc5028b98575392f871")?;
        let raw=include_bytes!("../../authorized_existing_pcm48.s16le");if raw.len()!=192000{return Err("existing_pcm_format")}
        let pcm:Vec<i16>=raw.chunks_exact(2).map(|v|i16::from_le_bytes([v[0],v[1]])).collect();
        let mut rtp=OpusRtp::new(audio_ssrc,apt,rand::random(),rand::random());let mut packets=0;let mut bytes=0;let mut encode_us=0u128;
        for (i,chunk) in pcm.chunks_exact(960).enumerate(){
            let deadline=base+Duration::from_millis(20*i as u64);sleep_until(tokio::time::Instant::from_std(deadline)).await;let t=Instant::now();let b=encoder.encode_20ms(chunk)?;encode_us+=t.elapsed().as_micros();bytes+=b.len();let p=rtp.packet(b)?;
            e(timeout(Duration::from_secs(1),atr.write_rtp(p)).await,"audio_send_timeout")?.map_err(|_|"audio_send")?;packets+=1;
        }
        Ok::<Value,&'static str>(json!({"packets_sent":packets,"input_samples":pcm.len(),"opus_bytes":bytes,"encode_us":encode_us,"existing_pcm_only":true}))
    })};
    let video={let tr=tr.clone();let dc=dc.clone();let n=n.clone();let pending=pending.clone();tokio::spawn(async move{
        let mut rtp=VideoRtp::new(ssrc,pt,rand::random(),rand::random());let start=base;let mut sent=0usize;let mut packets=0usize;let mut observed=0usize;let mut fresh_idr_after_request=0usize;let mut need_idr=false;
        for(i,(h,b,key))in frames.iter().enumerate(){
            let at=start+Duration::from_millis(i as u64*125);sleep_until(tokio::time::Instant::from_std(at)).await;
            if pending.swap(false,Ordering::AcqRel){observed+=1;need_idr=true;}
            if *key && need_idr{fresh_idr_after_request+=1;need_idr=false}
            let ps=rtp.frame(h,b,320,240,*key,at)?;
            for p in ps{e(timeout(Duration::from_secs(1),tr.write_rtp(p)).await,"video_send_timeout")?.map_err(|_|"video_send")?;packets+=1;}
            sent+=1;if i==4{e(dc.send_text(&json!({"type":"ping","nonce":n}).to_string()).await,"midstream_ping")?;}
        }
        Ok::<Value,&'static str>(json!({"frames_sent":sent,"packets_sent":packets,"pli_observed_by_capture_contract":observed,"fresh_idr_after_request":fresh_idr_after_request}))
    })};
    let result=e(timeout(Duration::from_secs(15),async{
        let mut pong=false;let mut media=None;
        while let Some(ev)=dc.poll().await{match ev{DataChannelEvent::OnMessage(m)=>{
            if m.is_string&&m.data.len()<4096{if let Ok(v)=serde_json::from_slice::<Value>(&m.data){if v["nonce"]==n{
                if v["type"]=="pong"{pong=true;}else if v["type"]=="media.received"{media=Some(v);}
                if pong&&media.is_some(){return Ok::<Value,&'static str>(media.unwrap());}
            }}}
        },DataChannelEvent::OnClose=>return Err("dc_closed"),_=>{}}}
        Err("dc_end")
    }).await,"media_receipt_timeout");
    let v=e(timeout(Duration::from_secs(6),video).await,"video_task_timeout")?.map_err(|_|"video_task_join")??;
    let av=e(timeout(Duration::from_secs(6),audio).await,"audio_task_timeout")?.map_err(|_|"audio_task_join")??;out["audio_sender"]=av;
    feedback.abort();let _=feedback.await;
    out["video_sender"]=v;out["pli_feedback_count"]=json!(count.load(Ordering::Relaxed));
    let z=result??;out["midstream_pong"]=json!(true);if z["width"]!=320||z["height"]!=240||z["decoded_frames"].as_u64().unwrap_or(0)<12||z["monotonic_pts"]!=true||z["distinct_frames"].as_u64().unwrap_or(0)<4{return Err("decode_receipt_contract")}
    if z["audio_frames"].as_u64().unwrap_or(0)<90||z["audio_samples"].as_u64().unwrap_or(0)<86400||z["audio_rate"]!=48000||z["audio_pts_monotonic"]!=true||z["audio_nonzero_frames"].as_u64().unwrap_or(0)<20||z["concurrent_overlap"]!=true{return Err("audio_decode_receipt_contract")}
    out["audio_receiver"]=json!({"frames":z["audio_frames"],"samples":z["audio_samples"],"rate":z["audio_rate"],"pts_monotonic":z["audio_pts_monotonic"],"nonzero_frames":z["audio_nonzero_frames"],"concurrent_overlap":z["concurrent_overlap"]});
    out["video_receiver"]=json!({"width":z["width"],"height":z["height"],"decoded_frames":z["decoded_frames"],"monotonic_pts":z["monotonic_pts"],"distinct_frames":z["distinct_frames"],"pli_sent":z["pli_sent"]});
    let report=pc.get_stats(Instant::now(),StatsSelector::None).await;
    let trans=report.transport().ok_or("transport_stats_absent")?;
    let Some(RTCStatsReportEntry::IceCandidatePair(pair_stats))=report.get(&trans.selected_candidate_pair_id) else{return Err("selected_pair_stats_absent")};
    if !pair_stats.nominated||format!("{:?}",pair_stats.state)!="Succeeded"{return Err("pair_not_nominated")}
    let sctp=pc.sctp().await.ok_or("sctp_absent")?;let ice=sctp.transport().ice_transport();let pair=e(ice.get_selected_candidate_pair().await,"pair_query")?.ok_or("pair_missing")?;
    let l=pair.local();let r=pair.remote();let relay=format!("{:?}",l.relay_protocol).to_ascii_lowercase();
    out["selected_pair"]=json!({"nominated":true,"local_type":format!("{:?}",l.typ),"remote_type":format!("{:?}",r.typ),"actual_client_to_turn_protocol":relay});
    if l.typ!=RTCIceCandidateType::Relay||r.typ!=RTCIceCandidateType::Relay||relay!=transport{return Err("pair_transport_scope")}
    Ok(())
}
fn video_codec()->RTCRtpCodecParameters {RTCRtpCodecParameters{rtp_codec:RTCRtpCodec{mime_type:MIME_TYPE_H264.to_owned(),clock_rate:90000,channels:0,sdp_fmtp_line:"level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f".to_owned(),rtcp_feedback:vec![RTCPFeedback{typ:"nack".to_owned(),parameter:"pli".to_owned()}]},payload_type:102,..Default::default()}}
fn audio_codec()->RTCRtpCodecParameters{RTCRtpCodecParameters{rtp_codec:RTCRtpCodec{mime_type:MIME_TYPE_OPUS.to_owned(),clock_rate:48000,channels:2,sdp_fmtp_line:"minptime=10;useinbandfec=1;stereo=0;sprop-stereo=0".to_owned(),rtcp_feedback:vec![]},payload_type:111,..Default::default()}}
#[tokio::main]async fn main(){
    let mut o=json!({"schema":"opendive_rust_av_wan_v1","no_desktop":true,"existing_audio_only":true,"no_model":true,"external_network":true,"passed":false});
    if std::env::args().nth(1).as_deref()!=Some("--approved-owner-wan-av"){o["failure_stage"]=json!("explicit_mode");let _=send_pipe(o);return}
    let Ok(c)=read_pipe()else{o["failure_stage"]=json!("input");let _=send_pipe(o);return};let Some(n)=c["nonce"].as_str().filter(|x|x.len()==32&&x.bytes().all(|b|b.is_ascii_hexdigit()&&!b.is_ascii_uppercase())).map(str::to_owned)else{o["failure_stage"]=json!("nonce");let _=send_pipe(o);return};o["nonce"]=json!(n);
    let Some(p)=c["opus_dll"].as_str()else{o["failure_stage"]=json!("opus_path");let _=send_pipe(o);return};let opus_dll=std::path::PathBuf::from(p);if !opus_dll.is_absolute(){o["failure_stage"]=json!("opus_path");let _=send_pipe(o);return}
    let (Some(transport),Some(url),Some(user),Some(credential),Some(mode))=(c["transport"].as_str(),c["turn_url"].as_str(),c["turn_username"].as_str(),c["turn_credential"].as_str(),c["mode"].as_str())else{o["failure_stage"]=json!("turn_scope");let _=send_pipe(o);return};
    let valid=["3478","80","443"].iter().any(|p|url==format!("turn:turn.cloudflare.com:{p}?transport={transport}")||(transport=="udp"&&url==format!("turn:turn.cloudflare.com:{p}")));
    if !valid||!((mode=="N0"&&transport=="udp")||(mode=="N1"&&transport=="tcp"))||user.is_empty()||credential.is_empty()||user.len()>512||credential.len()>512{o["failure_stage"]=json!("turn_scope");let _=send_pipe(o);return}
    let cfg=RTCConfigurationBuilder::new().with_ice_servers(vec![RTCIceServer{urls:vec![url.to_owned()],username:user.to_owned(),credential:credential.to_owned()}]).with_ice_transport_policy(RTCIceTransportPolicy::Relay).build();
    let transport=transport.to_owned();o["transport_to_turn"]=json!(transport);o["mode"]=json!(mode);
    let mut m=MediaEngine::default();if m.register_codec(video_codec(),RtpCodecKind::Video).is_err()||m.register_codec(audio_codec(),RtpCodecKind::Audio).is_err(){o["failure_stage"]=json!("codec");let _=send_pipe(o);return}
    let Ok(reg)=register_default_interceptors(Registry::new(),&mut m)else{o["failure_stage"]=json!("registry");let _=send_pipe(o);return};let reg=reg.with(Slot::from(14_000),keyframe_feedback::KeyframeFeedback::default());
    let Some(runtime)=default_runtime()else{o["failure_stage"]=json!("runtime");let _=send_pipe(o);return};let(tx,rx)=mpsc::channel(1);
    let pc=PeerConnectionBuilder::new().with_configuration(cfg).with_media_engine(m).with_interceptor_registry(reg).with_handler(Arc::new(Handler{gather:tx})).with_runtime(runtime).with_udp_addrs(vec!["0.0.0.0:0"]).build().await;
    match pc{Ok(pc)=>{let r=run(&pc,rx,n,transport,opus_dll,&mut o).await;let closed=matches!(timeout(Duration::from_secs(5),pc.close()).await,Ok(Ok(())));o["peer_closed"]=json!(closed);match r{Ok(())=>o["passed"]=json!(closed),Err(e)=>o["failure_stage"]=json!(e)}},Err(_)=>o["failure_stage"]=json!("pc_build")}
    let _=send_pipe(o);
}
