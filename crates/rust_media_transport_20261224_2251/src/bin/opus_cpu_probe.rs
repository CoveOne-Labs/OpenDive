use opendive_rust_media_transport::opus::OpusEncoder;
use std::{path::Path,time::Instant};
use serde_json::json;
const SHA:&str="c2bd8d81f45bd5e3c5a21a9271c4ffdb70e22ff08e2d9bc5028b98575392f871";
fn encode(path:&Path,b:&[u8])->Result<serde_json::Value,&'static str>{
    if b.len()!=192000{return Err("fixture_length")}
    let x:Vec<i16>=b.chunks_exact(2).map(|z|i16::from_le_bytes([z[0],z[1]])).collect();
    let mut enc=OpusEncoder::open(path,SHA)?;let start=Instant::now();let mut sizes=Vec::new();
    for chunk in x.chunks_exact(960){let packet=enc.encode_20ms(chunk)?;sizes.push(packet.len())}
    if enc.encode_20ms(&x[..480]).is_ok(){return Err("invalid_pcm_accepted")}
    Ok(json!({"frames":sizes.len(),"samples":x.len(),"nonzero_samples":x.iter().filter(|&&v|v!=0).count(),"opus_bytes":sizes.iter().sum::<usize>(),"max_packet":sizes.iter().max(),"min_packet":sizes.iter().min(),"encode_ms":start.elapsed().as_secs_f64()*1000.0,"exact_960_per_packet":true}))
}
fn main(){
    let a:Vec<_>=std::env::args_os().collect();if a.len()!=3||a[1]!="--approved-existing-pcm"{println!("{{\"passed\":false}}");return}
    let p=Path::new(&a[2]);let speech=encode(p,include_bytes!("../../authorized_existing_pcm48.s16le"));let silence=encode(p,include_bytes!("../../authorized_silence_pcm48.s16le"));let wrong=OpusEncoder::open(p,&"0".repeat(64)).err()==Some("opus_library_hash");
    match(speech,silence){(Ok(a),Ok(b))=>println!("{}",json!({"schema":"opendive_rust_actual_opus_cpu_v1","passed":a["frames"]==100&&b["frames"]==100&&b["nonzero_samples"]==0&&wrong,"speech_existing":a,"silence_existing":b,"hash_mismatch_rejected":wrong,"no_audio_generated":true})),(a,b)=>println!("{}",json!({"passed":false,"speech_error":a.err(),"silence_error":b.err()}))}
}
