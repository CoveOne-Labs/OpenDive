// Adapted in structure from webrtc-rs 0.21.5 examples/rtcp-processing (MIT/Apache-2.0).
// Preserve other interceptors' processing; expose only PLI/FIR to the application.
use rtc::interceptor::{Attribute,Interceptor,Packet,StreamInfo,TaggedPacket};
use rtc::rtcp::payload_feedbacks::{full_intra_request::FullIntraRequest,picture_loss_indication::PictureLossIndication};
use rtc::sansio::Protocol;
use rtc::shared::error::Error;
use std::{collections::VecDeque,time::Instant};
#[derive(Default)]
pub struct KeyframeFeedback { read:VecDeque<TaggedPacket>, write:VecDeque<TaggedPacket> }
impl Protocol<TaggedPacket,TaggedPacket,()> for KeyframeFeedback {
    type Rout=TaggedPacket;type Wout=TaggedPacket;type Eout=();type Error=Error;type Time=Instant;
    fn handle_read(&mut self, mut msg:TaggedPacket)->Result<(),Self::Error>{
        if let Packet::Rtcp(p)=&msg.message.packet{
            let requests:Vec<_>=p.iter().filter(|p|p.as_any().is::<PictureLossIndication>()||p.as_any().is::<FullIntraRequest>()).cloned().collect();
            if requests.is_empty(){return Ok(())}
            msg.message.packet=Packet::Rtcp(requests);msg.message.add(Attribute::DeliverToApplication);
        }
        self.read.push_back(msg);Ok(())
    }
    fn poll_read(&mut self)->Option<Self::Rout>{self.read.pop_front()}
    fn handle_write(&mut self,msg:TaggedPacket)->Result<(),Self::Error>{self.write.push_back(msg);Ok(())}
    fn poll_write(&mut self)->Option<Self::Wout>{self.write.pop_front()}
}
impl Interceptor for KeyframeFeedback{
    fn bind_local_stream(&mut self,_:&StreamInfo){} fn unbind_local_stream(&mut self,_:&StreamInfo){}
    fn bind_remote_stream(&mut self,_:&StreamInfo){} fn unbind_remote_stream(&mut self,_:&StreamInfo){}
}
