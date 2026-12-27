use opendive_mf_h264_review::Encoder;
use std::{io::Write,time::Instant};
fn main()->Result<(),String>{
 let out=std::env::args().nth(1).ok_or("need_output")?;let mut f=std::fs::OpenOptions::new().write(true).create_new(true).open(out).map_err(|_|"output_open")?;
 let w=1280;let h=720;let mut enc=Encoder::new(w,h,8)?;let mut ms=0.0;let mut idrs=Vec::new();let mut b=vec![0;w*h*3];
 for i in 0..16{for y in 0..h{for x in 0..w{let k=(y*w+x)*3;b[k]=((x+i*11)%256) as u8;b[k+1]=((y+i*9)%256) as u8;b[k+2]=if x>=i*40&&x<i*40+160&&y>=100&&y<300{235}else{40};}}
 let t=Instant::now();let v=enc.encode(&b,i==0||i==6)?;ms+=t.elapsed().as_secs_f64()*1000.0;if v.key{idrs.push(i)};f.write_all(&v.annexb).map_err(|_|"output_write")?;}
 f.sync_all().map_err(|_|"output_sync")?;println!("frames=16 idrs={:?} encode_total_ms={:.3}",idrs,ms);Ok(())
}
