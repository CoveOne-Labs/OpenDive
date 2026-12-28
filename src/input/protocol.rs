//! Skydive `computer.commands` streaming protocol accumulator & NTP result builder.

use serde_json::{json, Value};
use std::collections::{HashMap,HashSet};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub const NTP_UNIX_OFFSET_MS: i64 = 2_208_988_800_000;

pub fn now_ntp_ms() -> i64 {
    let unix_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    unix_ms + NTP_UNIX_OFFSET_MS
}

#[derive(Clone, Debug)]
pub struct ReadyCommand {
    pub batch_seq:i64,
    pub turn_epoch:Option<u64>,
    pub command_id: String,
    pub input_video_capture_ntp_ms: Option<i64>,
    pub observation_ref:Option<Value>,
    pub command: Value,
}

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct PreviewUpdate {
    pub batch_seq: i64,
    pub command_id: String,
    pub op: String,
    pub command: Value,
}

#[derive(Debug)]
pub struct ExecOutcome {
    pub status: &'static str, // "succeeded" | "failed" | "skipped" | "interrupted"
    pub summary: String,
    pub finish: bool,
    pub ui_note: Option<String>,
    pub code: Option<&'static str>,
    pub output: Option<Value>,
}

impl ExecOutcome {
    pub fn ok(summary: String) -> Self {
        Self {
            status: "succeeded",
            summary,
            finish: false,
            ui_note: None,
            code: None,
            output: None,
        }
    }

    pub fn failed(summary: String, code: &'static str) -> Self {
        Self {
            status: "failed",
            summary,
            finish: false,
            ui_note: None,
            code: Some(code),
            output: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct CommandResult {
    pub command_id:String,
    pub turn_epoch:Option<u64>,
    pub status: &'static str,
    pub timestamp: Option<i64>,
    pub code: Option<&'static str>,
    pub output: Option<Value>,
}

// A terminal command is not a physical input. Its completion is nevertheless a two-way
// transaction: the exact command result must be delivered and confirmed for the live turn.
// This state machine never resends an action or a result.
pub(crate) const TERMINAL_CAP:&str="opendive_terminal_ack_v1";
#[derive(Clone,Debug,Eq,PartialEq)]
pub(crate) struct FinishKey{
    pub epoch:u64,pub queue_epoch:u64,pub id:String,pub reference:Value,
}
#[derive(Debug,PartialEq,Eq)]
pub(crate) enum FinishResolution{Completed(FinishKey),Unconfirmed(FinishKey),Superseded(FinishKey)}
struct PendingFinish{key:FinishKey,deadline:std::time::Instant,sent:Option<bool>,confirmed:bool}
#[derive(Default)]
pub(crate) struct FinishGate{pending:Option<PendingFinish>,retired_through:u64}
impl FinishGate{
    pub fn begin(&mut self,key:FinishKey,now:std::time::Instant)->bool{
        if key.epoch==0||key.epoch<=self.retired_through||self.pending.is_some()||key.id.is_empty()||!key.reference.is_object(){return false}
        self.pending=Some(PendingFinish{key,deadline:now+std::time::Duration::from_secs(5),sent:None,confirmed:false});true
    }
    pub fn supersede_through(&mut self,epoch:u64){
        self.retired_through=self.retired_through.max(epoch);
        if self.pending.as_ref().is_some_and(|p|p.key.epoch<=epoch){self.pending=None;}
    }
    pub fn mark_sent(&mut self,key:&FinishKey,ok:bool){
        if let Some(p)=self.pending.as_mut().filter(|p|&p.key==key&&p.sent.is_none()){p.sent=Some(ok)}
    }
    pub fn confirm(&mut self,event:&Value,session:&str)->bool{
        let Some(p)=self.pending.as_mut()else{return false};
        let k=&p.key;
        if p.sent==Some(false)||p.confirmed||event["type"]!="computer.task.finished"||event["session_id"].as_str()!=Some(session)||
          event["turn_epoch"].as_u64()!=Some(k.epoch)||event["command_id"].as_str()!=Some(k.id.as_str())||
          event["outcome"]!="finished"||event.get("observation_ref")!=Some(&k.reference)||
          !event["event_id"].as_str().is_some_and(|v|!v.is_empty()&&v.len()<=128){return false}
        p.confirmed=true;true
    }
    pub fn resolve(&mut self,now:std::time::Instant,turn:u64,queue_epoch:u64,cancelled_through:u64,stop:bool,ready_to_publish:bool)->Option<FinishResolution>{
        let p=self.pending.as_ref()?;
        let superseded=stop||p.key.epoch!=turn||p.key.queue_epoch!=queue_epoch||p.key.epoch<=cancelled_through;
        let unconfirmed=p.sent==Some(false)||now>=p.deadline;
        let complete=p.sent==Some(true)&&p.confirmed&&ready_to_publish;
        if !superseded&&!unconfirmed&&!complete{return None}
        let p=self.pending.take().unwrap();self.retired_through=self.retired_through.max(p.key.epoch);
        if superseded{Some(FinishResolution::Superseded(p.key))}
        else if unconfirmed{Some(FinishResolution::Unconfirmed(p.key))}
        else{Some(FinishResolution::Completed(p.key))}
    }
}
#[cfg(test)]
mod negotiated_terminal_tests{
    use super::*;
    fn key(epoch:u64,queue:u64)->FinishKey{FinishKey{epoch,queue_epoch:queue,id:format!("fin_{epoch}"),reference:json!({"session_id":"s","frame_seq":9})}}
    fn ack(k:&FinishKey)->Value{json!({"type":"computer.task.finished","session_id":"s","turn_epoch":k.epoch,"command_id":k.id,"outcome":"finished","observation_ref":k.reference,"event_id":"evt_ok"})}
    #[test]fn terminal_send_before_server_confirm(){
        let mut g=FinishGate::default();let n=std::time::Instant::now();let k=key(3,4);
        assert!(g.begin(k.clone(),n));g.mark_sent(&k,true);assert!(g.resolve(n,3,4,2,false,true).is_none());
        assert!(g.confirm(&ack(&k),"s"));assert_eq!(g.resolve(n,3,4,2,false,true),Some(FinishResolution::Completed(k.clone())));
        assert!(!g.confirm(&ack(&k),"s"));assert!(!g.begin(k,n));
    }
    #[test]fn terminal_server_confirm_before_send_returns_is_not_yet_complete(){
        let mut g=FinishGate::default();let n=std::time::Instant::now();let k=key(3,4);
        assert!(g.begin(k.clone(),n));assert!(g.confirm(&ack(&k),"s"));assert!(g.resolve(n,3,4,2,false,true).is_none());
        g.mark_sent(&k,true);assert!(g.resolve(n,3,4,2,false,false).is_none());
        assert_eq!(g.resolve(n,3,4,2,false,true),Some(FinishResolution::Completed(k)));
    }
    #[test]fn terminal_failed_write_never_becomes_complete_even_if_confirmation_raced(){
        let mut g=FinishGate::default();let n=std::time::Instant::now();let k=key(3,4);
        g.begin(k.clone(),n);g.confirm(&ack(&k),"s");g.mark_sent(&k,false);
        assert_eq!(g.resolve(n,3,4,2,false,true),Some(FinishResolution::Unconfirmed(k.clone())));assert!(!g.confirm(&ack(&k),"s"));
    }
    #[test]fn terminal_missing_confirmation_timeout_late_confirmation_and_new_turn(){
        let mut g=FinishGate::default();let n=std::time::Instant::now();let k=key(3,4);
        g.begin(k.clone(),n);g.mark_sent(&k,true);
        assert_eq!(g.resolve(n+std::time::Duration::from_secs(5),3,4,2,false,true),Some(FinishResolution::Unconfirmed(k.clone())));
        assert!(!g.confirm(&ack(&k),"s"));assert!(!g.begin(k.clone(),n));let newer=key(4,6);assert!(g.begin(newer.clone(),n));
        assert!(!g.confirm(&ack(&k),"s"));g.mark_sent(&newer,true);assert!(g.confirm(&ack(&newer),"s"));
        assert_eq!(g.resolve(n,4,6,3,false,true),Some(FinishResolution::Completed(newer)));
    }
    #[test]fn terminal_wrong_epoch_session_id_command_ref_outcome_each_rejected(){
        let mut g=FinishGate::default();let n=std::time::Instant::now();let k=key(3,4);g.begin(k.clone(),n);g.mark_sent(&k,true);
        for (field,v) in [("session_id",json!("different")),("turn_epoch",json!(2)),("command_id",json!("other")),("observation_ref",json!({"frame_seq":999})),("outcome",json!("incomplete")),("event_id",json!(""))]{
            let mut a=ack(&k);a[field]=v;assert!(!g.confirm(&a,"s"),"{field}");
        }
        assert!(g.resolve(n,3,4,2,false,true).is_none());
    }
    #[test]fn terminal_same_epoch_replacement_new_epoch_user_cancel_or_stop_wins(){
        let n=std::time::Instant::now();let k=key(3,4);
        for (t,q,c,s) in [(4,4,2,false),(3,5,2,false),(3,4,3,false),(3,4,2,true)]{
            let mut g=FinishGate::default();g.begin(k.clone(),n);g.mark_sent(&k,true);g.confirm(&ack(&k),"s");
            assert_eq!(g.resolve(n,t,q,c,s,true),Some(FinishResolution::Superseded(k.clone())));
        }
    }
    #[test]fn terminal_superseded_pending_does_not_block_new_legitimate_turn(){
        let n=std::time::Instant::now();let k=key(3,4);let newer=key(4,7);
        let mut g=FinishGate::default();assert!(g.begin(k.clone(),n));g.mark_sent(&k,true);
        g.supersede_through(3);assert!(!g.confirm(&ack(&k),"s"));assert!(!g.begin(k,n));assert!(g.begin(newer.clone(),n));
        g.mark_sent(&newer,true);assert!(g.confirm(&ack(&newer),"s"));
        assert_eq!(g.resolve(n,4,7,3,false,true),Some(FinishResolution::Completed(newer)));
    }
    #[test]fn terminal_ready_ref_must_match_inner_outer(){ 
        let mut a=CommandAccumulator::default();let r=json!({"session_id":"s","frame_seq":9});
        let batch=|id:&str,inner:Value|json!({"turn_epoch":3,"batch_seq":1,"updates":[{"op":"ready","command_id":id,"observation_ref":r,"input_video_capture_ntp_ms":10,"command":{"type":"computer.task.finish","observation_ref":inner}}]});
        let x=a.ingest_batch_protocol(&batch("good",r.clone()),true);assert_eq!(x.commands[0].observation_ref,Some(r.clone()));
        let y=a.ingest_batch_protocol(&batch("wrong",json!({"frame_seq":10})),true);assert!(y.commands[0].observation_ref.is_none());
        a.block_through(3);assert!(a.ingest_batch_protocol(&batch("old",r.clone()),true).commands.is_empty());
    }
}

pub const DELIVERY_CAP:&str="opendive_batch_delivery_ack_v1";
#[derive(Debug,Clone,PartialEq,Eq)]
pub struct BatchDeliveryKey{pub epoch:u64,pub seq:u64,pub event:String,pub ids:Vec<String>}
#[derive(Default)]
pub struct BatchDeliveryLedger{batches:HashSet<(u64,u64)>,events:HashSet<String>,ids:HashSet<String>}
impl BatchDeliveryLedger{
 // Empty replace/cancel retains the original protocol. Under the negotiated
 // capability every action-bearing batch is complete ready-only.
 pub fn reserve(&mut self,v:&Value,epoch:u64)->Result<Option<BatchDeliveryKey>,&'static str>{
  let us=v["updates"].as_array().ok_or("invalid_updates")?;
  if us.is_empty(){return Ok(None)}
  if us.len()>64||v["turn_epoch"].as_u64()!=Some(epoch)||epoch==0{return Err("invalid_epoch_or_count")}
  let seq=v["batch_seq"].as_u64().filter(|x|*x>0&&*x<=i64::MAX as u64).ok_or("invalid_batch_seq")?;
  let ev=v["event_id"].as_str().filter(|s|!s.is_empty()&&s.len()<=128).ok_or("invalid_event_id")?.to_owned();
  let mut ids=Vec::with_capacity(us.len());let mut unique=HashSet::new();
  for u in us{
   if u["op"]!="ready"||!u["command"].is_object()||u["command"]["type"].as_str().is_none_or(str::is_empty){return Err("nonready_or_invalid_command")}
   let id=u["command_id"].as_str().filter(|x|!x.is_empty()&&x.len()<=128).ok_or("invalid_command_id")?.to_owned();
   if !unique.insert(id.clone()){return Err("duplicate_command_id")}ids.push(id);
  }
  if self.batches.contains(&(epoch,seq))||self.events.contains(&ev)||ids.iter().any(|id|self.ids.contains(id)){return Err("duplicate_batch_or_command")}
  if self.batches.len()>=8192||self.events.len()>=8192||self.ids.len().saturating_add(ids.len())>8192{return Err("delivery_ledger_full")}
  // Reserve before local ACK admission. Even if its send outcome is uncertain,
  // this batch cannot be executed or accepted again.
  self.batches.insert((epoch,seq));self.events.insert(ev.clone());for id in &ids{self.ids.insert(id.clone());}
  Ok(Some(BatchDeliveryKey{epoch,seq,event:ev,ids}))
 }
}
impl BatchDeliveryKey{
 pub fn matches_ingested(&self,b:&IngestedBatch)->bool{
  b.previews.is_empty()&&b.commands.len()==self.ids.len()&&b.commands.iter().zip(&self.ids).all(|(c,id)|c.turn_epoch==Some(self.epoch)&&c.batch_seq>=0&&c.batch_seq as u64==self.seq&&c.command_id==*id)
 }
 pub fn receipt(&self,sid:&str,received:bool,rtt_ms:f64)->Value{
  let mut v=json!({"type":"computer.batch.received","session_id":sid,"turn_epoch":self.epoch,"batch_seq":self.seq,"event_id":self.event,"command_ids":self.ids,"status":if received{"received"}else{"rejected"}});
  if !received{v["reason_code"]=json!("ingest_mismatch");}
  if rtt_ms.is_finite()&&rtt_ms>0.0&&rtt_ms<=120000.0{v["rtt_ms"]=json!(rtt_ms);}
  v
 }
}
#[cfg(test)]#[test]fn control_priority_delivery_batch_dedup_and_receipt() {
 let b=|e:u64,s:u64,ev:&str,id:&str|json!({"type":"computer.commands","turn_epoch":e,"batch_seq":s,"event_id":ev,"updates":[{"op":"ready","command_id":id,"command":{"type":"computer.inspect"}}]});
 let mut d=BatchDeliveryLedger::default();let mut a=CommandAccumulator::default();
 let v=b(1,1,"e1","a");let k=d.reserve(&v,1).unwrap().unwrap();assert!(k.matches_ingested(&a.ingest_batch_protocol(&v,true)));
 assert_eq!(k.receipt("sid",true,1870.0)["status"],"received");assert_eq!(k.receipt("sid",true,1870.0)["command_ids"],json!(["a"]));
 assert!(d.reserve(&b(1,2,"e2","a"),1).is_err());assert!(d.reserve(&b(1,1,"e3","x"),1).is_err());assert!(d.reserve(&b(2,2,"e1","c"),2).is_err());
 assert!(d.reserve(&v,1).is_err());assert!(d.reserve(&b(2,2,"e2","b"),2).is_ok());
 assert!(d.reserve(&json!({"updates":[]}),2).unwrap().is_none());
 let mut bad=b(2,3,"e3","c");bad["updates"][0]["op"]=json!("begin");assert!(d.reserve(&bad,2).is_err());
 let mut bad=b(2,3,"e3","c");let dup=bad["updates"][0].clone();bad["updates"].as_array_mut().unwrap().push(dup);assert!(d.reserve(&bad,2).is_err());
}

#[derive(Clone, Debug, Default)]
pub struct IngestedBatch {
    pub replace_queued: bool,
    pub previews: Vec<PreviewUpdate>,
    pub commands: Vec<ReadyCommand>,
}

/// Reassembles streamed `computer.commands` updates (`begin` -> `delta` -> `ready` | `cancelled`),
/// aligned with official `Skydive.exe` (`preview` / `command_type` / string+array `delta` / `replace_queued`).
#[derive(Default)]
pub struct CommandAccumulator {
    drafts: HashMap<String, Value>,
    draft_ntp:HashMap<String,i64>,
    current_turn:Option<u64>,
    blocked_through:u64,
    consumed:HashSet<String>,
}

impl CommandAccumulator {
    pub fn block_through(&mut self,e:u64){
        self.blocked_through=self.blocked_through.max(e);
        if self.current_turn.is_some_and(|t|t<=e){self.drafts.clear();self.draft_ntp.clear();self.consumed.clear();}
    }
    pub fn ingest_batch(&mut self,msg:&Value)->IngestedBatch{self.ingest_batch_protocol(msg,false)}
    pub fn ingest_batch_protocol(&mut self,msg:&Value,epoch_protocol:bool)->IngestedBatch{
        let turn_epoch=if epoch_protocol{
            let Some(e)=msg.get("turn_epoch").and_then(Value::as_u64).filter(|e|*e>0)else{return IngestedBatch::default()};
            if e<=self.blocked_through||self.current_turn.is_some_and(|t|e<t){return IngestedBatch::default()}
            if self.current_turn!=Some(e){self.current_turn=Some(e);self.drafts.clear();self.draft_ntp.clear();self.consumed.clear();}
            Some(e)
        }else{None};
        let batch_seq = msg.get("batch_seq").and_then(|v| v.as_i64()).unwrap_or(0);
        let replace_queued = msg
            .get("replace_queued")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let mut previews = Vec::new();
        let mut out = Vec::new();
        let Some(updates) = msg.get("updates").and_then(|u| u.as_array()) else {
            return IngestedBatch {
                replace_queued,
                previews,
                commands: out,
            };
        };
        for u in updates {
            let op = u.get("op").and_then(|v| v.as_str()).unwrap_or("");
            let Some(cid) = u
                .get("command_id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
            else {
                continue;
            };
            let upd_ntp = u.get("input_video_capture_ntp_ms").and_then(|v| v.as_i64());
            if let Some(ntp) = upd_ntp {
                self.draft_ntp.insert(cid.clone(), ntp);
            }
            match op {
                "begin" => {
                    let init_val = if let Some(cmd) = u.get("command").or_else(|| u.get("preview"))
                    {
                        Some(cmd.clone())
                    } else {
                        u.get("command_type")
                            .and_then(|v| v.as_str())
                            .map(|ct| json!({ "type": ct }))
                    };
                    if let Some(val) = init_val {
                        self.drafts.insert(cid.clone(), val.clone());
                        previews.push(PreviewUpdate {
                            batch_seq,
                            command_id: cid,
                            op: "begin".to_string(),
                            command: val,
                        });
                    }
                }
                "delta" => {
                    if let Some(draft) = self.drafts.get_mut(&cid) {
                        if let (Some(field), Some(append_val)) = (
                            u.get("field").and_then(|v| v.as_str()),
                            u.get("append"),
                        ) {
                            if let Some(obj) = draft.as_object_mut() {
                                if let Some(append_s) = append_val.as_str() {
                                    let entry = obj
                                        .entry(field.to_string())
                                        .or_insert_with(|| Value::String(String::new()));
                                    if let Some(s) = entry.as_str() {
                                        let mut merged = s.to_string();
                                        merged.push_str(append_s);
                                        *entry = Value::String(merged);
                                    }
                                } else if let Some(append_arr) = append_val.as_array() {
                                    let entry = obj
                                        .entry(field.to_string())
                                        .or_insert_with(|| Value::Array(Vec::new()));
                                    if let Some(arr) = entry.as_array_mut() {
                                        arr.extend(append_arr.iter().cloned());
                                    }
                                }
                            }
                        }
                        previews.push(PreviewUpdate {
                            batch_seq,
                            command_id: cid,
                            op: "delta".to_string(),
                            command: draft.clone(),
                        });
                    }
                }
                "cancelled" | "cancel" => {
                    self.drafts.remove(&cid);
                    self.draft_ntp.remove(&cid);
                }
                "ready" => {
                    if epoch_protocol&&self.consumed.contains(&cid){continue}
                    let cmd_opt = u
                        .get("command")
                        .cloned()
                        .or_else(|| self.drafts.remove(&cid));
                    let cap_ntp = upd_ntp.or_else(|| self.draft_ntp.remove(&cid));
                    self.drafts.remove(&cid);
                    self.draft_ntp.remove(&cid);
                    if let Some(command) = cmd_opt {
                        // Bound memory. If exhausted, stop this turn rather than forget replay protection.
                        if epoch_protocol {
                            if self.consumed.len()>=8192{self.block_through(turn_epoch.unwrap());return IngestedBatch{replace_queued:true,..Default::default()}}
                            self.consumed.insert(cid.clone());
                        }
                        out.push(ReadyCommand {
                            batch_seq,turn_epoch,
                            command_id: cid,
                            input_video_capture_ntp_ms: cap_ntp,
                            observation_ref:u.get("observation_ref").filter(|x|command.get("observation_ref")==Some(*x)).cloned(),
                            command,
                        });
                    }
                }
                _ => {}
            }
        }
        IngestedBatch {
            replace_queued,
            previews,
            commands: out,
        }
    }

    #[allow(dead_code)]
    pub fn ingest(&mut self, msg: &Value) -> Vec<ReadyCommand> {
        self.ingest_batch(msg).commands
    }
}

/// Official Skydive validates results strictly: one unknown field and it drops the whole event with
/// "Expected a valid computer-profile event." Only `extended` sessions, where the server negotiated
/// an OpenDive protocol, get our own `output` fields (`commit_state`, fence data, ...) and codes.
pub fn build_command_results_json(results: &[CommandResult], extended: bool) -> String {
    let items: Vec<Value> = results
        .iter()
        .map(|r| {
            let mut obj = serde_json::Map::new();
            obj.insert("command_id".to_string(),json!(r.command_id));
            if let Some(e)=r.turn_epoch{obj.insert("turn_epoch".to_string(),json!(e));}
            obj.insert("status".to_string(), json!(r.status));
            // Verified against Skydive.exe (SkydiveAppSession.swift):
            // `timestamp` is emitted on succeeded results; `code` on failed; `output` when present
            // (e.g. confirm -> {"review": "elapsed"}, canvas.list -> {"canvases": []}).
            if r.status == "succeeded" {
                if let Some(ts) = r.timestamp {
                    obj.insert("timestamp".to_string(), json!(ts));
                }
            }
            if let Some(code) = r.code.filter(|_| extended || r.status == "failed") {
                obj.insert("code".to_string(), json!(code));
            }
            let output = if extended { r.output.clone() } else { official_output(r) };
            if let Some(output) = output {
                obj.insert("output".to_string(), output);
            }
            Value::Object(obj)
        })
        .collect();
    json!({
        "type": "computer.command.results",
        "event_id": format!("evt_{}", &Uuid::new_v4().simple().to_string()[..12]),
        "results": items,
    })
    .to_string()
}

/// The part of a result's output that official Skydive knows: a `confirm` review or a canvas list.
fn official_output(r: &CommandResult) -> Option<Value> {
    let output = r.output.as_ref().filter(|_| r.status == "succeeded")?;
    ["review", "canvases"].into_iter().find_map(|k| output.get(k).map(|v| json!({ k: v })))
}

pub fn build_input_nack_json(command_id:&str,code:&str,message:&str)->String{build_input_nack_for_turn(command_id,code,message,None)}
pub fn build_input_nack_for_turn(command_id:&str,code:&str,message:&str,turn_epoch:Option<u64>)->String{
    let mut v=json!({"type":"computer.input.nack","event_id":format!("evt_{}",&Uuid::new_v4().simple().to_string()[..12]),
        "command_id":command_id,"code":code,"message":message});
    if let Some(e)=turn_epoch{v["turn_epoch"]=json!(e);}
    v.to_string()
}
#[derive(Clone,Debug,PartialEq,Eq)]
pub enum TerminalNotice{
    Safety{event_id:String,blocked_id:String,epoch:u64,reason:String},
    Incomplete{event_id:String,epoch:u64,reason:String,uncertain_effect:bool},
}
impl TerminalNotice{
 pub fn epoch(&self)->u64{match self{Self::Safety{epoch,..}|Self::Incomplete{epoch,..}=>*epoch}}
 pub fn event_id(&self)->&str{match self{Self::Safety{event_id,..}|Self::Incomplete{event_id,..}=>event_id}}
  pub fn reason_code_safe(&self)->&'static str{
   let reason=match self{Self::Safety{reason,..}|Self::Incomplete{reason,..}=>reason.as_str()};
   match reason{
    "protected_scope"=>"protected_scope","consequential_intent"=>"consequential_intent","explicit_confirm_required"=>"explicit_confirm_required","regulated_user_only"=>"regulated_user_only","safety_rule"=>"safety_rule",
    "inspect_timeout"=>"inspect_timeout","post_frame_unavailable"=>"post_frame_unavailable","post_frame_unbound"=>"post_frame_unbound","unbound_inspect_receipt"=>"unbound_inspect_receipt","invalid_inspect_receipt"=>"invalid_inspect_receipt","goal_recheck_frame_unavailable"=>"goal_recheck_frame_unavailable","action_frame_unbound"=>"action_frame_unbound","target_detail_unverified"=>"target_detail_unverified",
    "cancelled_before_commit"=>"cancelled_before_commit","user_takeover"=>"user_takeover","finish_superseded"=>"finish_superseded","finish_scope_or_intent_changed"=>"finish_scope_or_intent_changed","geometry_changed_during_plan"=>"geometry_changed_during_plan","geometry_changed_during_goal_verification"=>"geometry_changed_during_goal_verification","geometry_changed_during_goal_recheck"=>"geometry_changed_during_goal_recheck",
    "action_receipt_timeout"=>"action_receipt_timeout","command_delivery_unconfirmed"=>"command_delivery_unconfirmed","command_delivery_unavailable"=>"command_delivery_unavailable","command_delivery_rejected"=>"command_delivery_rejected","command_local_dispatch_unknown"=>"command_local_dispatch_unknown","finish_ack_timeout"=>"finish_ack_timeout","finish_delivery_unconfirmed"=>"finish_delivery_unconfirmed","finish_receipt_failed"=>"finish_receipt_failed","finish_receipt_unproven"=>"finish_receipt_unproven","finish_confirmation_send_failed"=>"finish_confirmation_send_failed","finish_confirmation_transport_unavailable"=>"finish_confirmation_transport_unavailable","finish_disconnected_without_ack"=>"finish_disconnected_without_ack",
    "semantic_effect_unverified"=>"semantic_effect_unverified","goal_state_unresolved"=>"goal_state_unresolved","goal_not_independently_verified"=>"goal_not_independently_verified","finish_goal_or_current_state_unproven"=>"finish_goal_or_current_state_unproven","verified_goal_authority_lost"=>"verified_goal_authority_lost","user_intent_unverified"=>"user_intent_unverified","bounded_step_limit"=>"bounded_step_limit","model_runtime_error"=>"model_runtime_error","control_loop_exception"=>"control_loop_exception",
    "commit_uncertain"=>"commit_uncertain","unproven_action_commit"=>"unproven_action_commit","invalid_action_receipt"=>"invalid_action_receipt","contradictory_action_receipt"=>"contradictory_action_receipt","execution_failed"=>"execution_failed","confirmation_not_approved"=>"confirmation_not_approved","coordinate_outside_observation"=>"coordinate_outside_observation","no_valid_action_proposal"=>"no_valid_action_proposal",_=>"other"
   }
  }
  pub fn static_message(&self)->String{match self{
  Self::Safety{reason,..}=>match reason.as_str(){
   "protected_scope"=>"此操作因保护范围未执行；你仍可提出新的合法任务。",
   "consequential_intent"|"explicit_confirm_required"=>"此操作需要明确审核，当前未执行；可继续新的合法任务。",
   "regulated_user_only"=>"此操作必须由你本人完成；当前未执行。",
   _=>"安全审核未通过，当前操作未执行；可继续新的合法任务。",
  }.into(),
  Self::Incomplete{uncertain_effect,..}=>{
    let msg=match self.reason_code_safe(){
        "inspect_timeout"=>"操作后的新画面等待超时，尚未确认任务完成。",
        "post_frame_unavailable"|"post_frame_unbound"|"unbound_inspect_receipt"|"invalid_inspect_receipt"|"goal_recheck_frame_unavailable"|"action_frame_unbound"=>"新画面或画面绑定证据未能核验，尚未确认完成。",
        "target_detail_unverified"|"coordinate_outside_observation"|"no_valid_action_proposal"=>"目标位置或操作依据没有可靠确认，未继续执行。",
        "cancelled_before_commit"|"user_takeover"|"finish_superseded"|"finish_scope_or_intent_changed"|"geometry_changed_during_plan"|"geometry_changed_during_goal_verification"|"geometry_changed_during_goal_recheck"=>"任务已被打断、取消或窗口状态变化，旧操作已停止。",
        "action_receipt_timeout"|"command_delivery_unconfirmed"|"command_delivery_unavailable"|"command_delivery_rejected"|"command_local_dispatch_unknown"|"finish_ack_timeout"|"finish_delivery_unconfirmed"|"finish_receipt_failed"|"finish_receipt_unproven"|"finish_confirmation_send_failed"|"finish_confirmation_transport_unavailable"|"finish_disconnected_without_ack"=>"操作送达或完成回执未确认，不能判断已完成。",
        "semantic_effect_unverified"|"goal_state_unresolved"|"goal_not_independently_verified"|"finish_goal_or_current_state_unproven"|"verified_goal_authority_lost"=>"尚没有可靠证据证明目标结果已达成。",
        "commit_uncertain"|"unproven_action_commit"|"invalid_action_receipt"|"contradictory_action_receipt"=>"操作的实际效果未确认。",
        "confirmation_not_approved"=>"此操作未获得必要确认，当前未执行。",
        "user_intent_unverified"=>"任务意图尚未确认，未继续执行。",
        "bounded_step_limit"=>"任务达到本轮步数上限，尚未确认完成。",
        "execution_failed"|"model_runtime_error"|"control_loop_exception"=>"操作或推理出现错误，任务尚未确认完成。",
        _=>"任务尚未确认完成。"
    };
    format!("{}{}",msg,if *uncertain_effect{" 不会自动重复，请先确认当前状态。"}else{" 可继续提出新的合法任务。"})
   },
 }}
 pub fn notice_ack(&self)->Option<Value>{
  if let Self::Safety{event_id,blocked_id,epoch,..}=self{Some(json!({"type":"computer.safety.ack","event_id":event_id,"turn_epoch":epoch,"blocked_id":blocked_id,"status":"blocked_notice_received","not_executed":true}))}else{None}
 }
}
fn safe_wire_id(v:Option<&Value>)->Option<String>{let s=v?.as_str()?;if s.is_empty()||s.len()>128||!s.bytes().all(|x|x.is_ascii_alphanumeric()||x==b'_'||x==b'-'){return None}Some(s.to_owned())}
pub fn parse_terminal_notice(v:&Value)->Option<TerminalNotice>{
 let epoch=v["turn_epoch"].as_u64().filter(|e|*e>0)?;
 let event_id=safe_wire_id(v.get("event_id"))?;let reason=safe_wire_id(v.get("reason_code"))?;
 match v["type"].as_str()?{
  "computer.safety.finished" if v["outcome"]=="blocked"&&v["not_executed"]==true&&v["requires_user_action"]==true=>{
   if !matches!(reason.as_str(),"protected_scope"|"consequential_intent"|"regulated_user_only"|"safety_rule"|"explicit_confirm_required"){return None}
   Some(TerminalNotice::Safety{event_id,blocked_id:safe_wire_id(v.get("blocked_id"))?,epoch,reason})
  },
  "computer.task.incomplete" if v["not_finished"]==true=>Some(TerminalNotice::Incomplete{event_id,epoch,reason,uncertain_effect:v["uncertain_effect"].as_bool()?}),
  _=>None
 }
}

/// Resolve picture-pixel coordinate with official `Skydive.exe` relative-offset scaling:
/// - `absolute`: picture pixels (`0..frame_span`, e.g. `1280x720`).
/// - `relative`: physical desktop pixels (`0..screen_span`, e.g. `1920x1080`), scaled into frame space!
pub fn resolve_coord_scaled(
    v: Option<&Value>,
    current: i32,
    frame_span: i32,
    screen_span: i32,
) -> i32 {
    match v {
        Some(Value::Object(map)) => {
            if let Some(abs) = map.get("absolute").and_then(|x| x.as_f64()) {
                abs.round() as i32
            } else if let Some(rel) = map.get("relative").and_then(|x| x.as_f64()) {
                let scale = frame_span.max(1) as f64 / screen_span.max(1) as f64;
                current + (rel * scale).round() as i32
            } else {
                current
            }
        }
        Some(x) => x.as_f64().map(|f| f.round() as i32).unwrap_or(current),
        None => current,
    }
}

pub fn resolve_coord(v: Option<&Value>, current: i32) -> i32 {
    resolve_coord_scaled(v, current, 1, 1)
}

pub fn parse_point_scaled(
    v: &Value,
    cur_x: i32,
    cur_y: i32,
    frame_w: i32,
    frame_h: i32,
    screen_w: i32,
    screen_h: i32,
) -> Option<(i32, i32)> {
    if let Some(s) = v.as_str() {
        let mut it = s.split(',');
        let parse_axis = |tok: &str, cur: i32, f_span: i32, s_span: i32| -> Option<i32> {
            let t = tok.trim();
            if t.starts_with('+') || t.starts_with('-') {
                let rel = t.parse::<f64>().ok()?;
                let scale = f_span.max(1) as f64 / s_span.max(1) as f64;
                Some(cur + (rel * scale).round() as i32)
            } else {
                Some(t.parse::<f64>().ok()?.round() as i32)
            }
        };
        let x = parse_axis(it.next()?, cur_x, frame_w, screen_w)?;
        let y = parse_axis(it.next()?, cur_y, frame_h, screen_h)?;
        return Some((x.clamp(0, frame_w.max(1) - 1), y.clamp(0, frame_h.max(1) - 1)));
    }
    if let Some(arr) = v.as_array() {
        if arr.len() >= 2 {
            let x = resolve_coord_scaled(arr.first(), cur_x, frame_w, screen_w);
            let y = resolve_coord_scaled(arr.get(1), cur_y, frame_h, screen_h);
            return Some((x.clamp(0, frame_w.max(1) - 1), y.clamp(0, frame_h.max(1) - 1)));
        }
    }
    if let Some(obj) = v.as_object() {
        let x = resolve_coord_scaled(obj.get("x"), cur_x, frame_w, screen_w);
        let y = resolve_coord_scaled(obj.get("y"), cur_y, frame_h, screen_h);
        return Some((x.clamp(0, frame_w.max(1) - 1), y.clamp(0, frame_h.max(1) - 1)));
    }
    None
}

#[allow(dead_code)]
pub fn parse_point(v: &Value) -> Option<(i32, i32)> {
    if let Some(s) = v.as_str() {
        let mut it = s.split(',');
        let x = it.next()?.trim().parse::<f64>().ok()?.round() as i32;
        let y = it.next()?.trim().parse::<f64>().ok()?.round() as i32;
        return Some((x, y));
    }
    if let Some(obj) = v.as_object() {
        let x = resolve_coord(obj.get("x"), 0);
        let y = resolve_coord(obj.get("y"), 0);
        return Some((x, y));
    }
    None
}

pub fn read_i32_any(cmd: &Value, keys: &[&str]) -> Option<i32> {
    for k in keys {
        if let Some(n) = cmd.get(*k).and_then(|v| v.as_f64()) {
            return Some(n.round() as i32);
        }
    }
    None
}

pub fn read_f64_any(cmd: &Value, keys: &[&str]) -> Option<f64> {
    for k in keys {
        if let Some(n) = cmd.get(*k).and_then(|v| v.as_f64()) {
            if n.is_finite() {
                return Some(n);
            }
        }
    }
    None
}

pub fn extract_str_list(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|x| x.as_str().map(|s| s.to_string()))
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_command_accumulator_stream_and_array_delta() {
        let mut acc = CommandAccumulator::default();
        let begin = json!({
            "batch_seq": 7,
            "updates": [
                {"op": "begin", "command_id": "c1", "command": {"type": "computer.text", "text": "SKY-"}},
                {"op": "begin", "command_id": "c2", "command": {"type": "computer.click"}},
                {"op": "begin", "command_id": "c3", "preview": {"type": "computer.ink", "tool": "pen", "points": ["100,200"]}}
            ]
        });
        let b_res = acc.ingest_batch(&begin);
        assert!(b_res.commands.is_empty());
        assert_eq!(b_res.previews.len(), 3);

        let delta = json!({
            "batch_seq": 7,
            "updates": [
                {"op": "delta", "command_id": "c1", "field": "text", "append": "3628"},
                {"op": "delta", "command_id": "c3", "field": "points", "append": ["454,514"]},
                {"op": "cancelled", "command_id": "c2"}
            ]
        });
        let d_res = acc.ingest_batch(&delta);
        assert!(d_res.commands.is_empty());
        assert_eq!(d_res.previews.len(), 2);

        let ready = json!({
            "batch_seq": 7,
            "updates": [
                {"op": "ready", "command_id": "c1", "input_video_capture_ntp_ms": 4006673277000i64},
                {"op": "ready", "command_id": "c2"},
                {"op": "ready", "command_id": "c3"}
            ]
        });
        let out = acc.ingest(&ready);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].command_id, "c1");
        assert_eq!(out[0].command["text"], "SKY-3628");
        assert_eq!(out[0].input_video_capture_ntp_ms, Some(4006673277000i64));
        assert_eq!(out[1].command["points"], json!(["100,200", "454,514"]));
    }

    #[test]
    fn test_results_and_nack_json_shape() {
        let s = build_command_results_json(&[
            CommandResult {turn_epoch:None,
                command_id: "cmd_1".to_string(),
                status: "succeeded",
                timestamp: Some(4006638604968),
                code: None,
                output: None,
            },
            CommandResult {turn_epoch:None,
                command_id: "cmd_confirm".to_string(),
                status: "succeeded",
                timestamp: Some(4006638605100),
                code: None,
                output: Some(json!({ "review": "elapsed" })),
            },
            CommandResult {turn_epoch:None,
                command_id: "cmd_fail".to_string(),
                status: "failed",
                timestamp: Some(4006638605200),
                code: Some("execution_failed"),
                output: None,
            },
            CommandResult {turn_epoch:None,
                command_id: "cmd_skip".to_string(),
                status: "skipped",
                timestamp: None,
                code: None,
                output: None,
            },
        ], false);
        let v: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["type"], "computer.command.results");
        assert_eq!(v["results"][0]["status"], "succeeded");
        assert_eq!(v["results"][1]["output"]["review"], "elapsed");
        assert_eq!(v["results"][2]["status"], "failed");
        assert!(v["results"][2].get("timestamp").is_none());
        assert_eq!(v["results"][3]["status"], "skipped");

        let nack: Value =
            serde_json::from_str(&build_input_nack_json("cmd_uipi", "uipi_blocked", "Elevated window"))
                .unwrap();
        assert_eq!(nack["type"], "computer.input.nack");
        assert_eq!(nack["command_id"], "cmd_uipi");
    }

    #[test]
    fn test_official_results_omit_private_fields() {
        let result = |status, code, output| CommandResult {
            turn_epoch: None,
            command_id: "cmd_1".to_string(),
            status,
            timestamp: (status == "succeeded").then_some(4006638604968),
            code,
            output: Some(output),
        };
        let results = [
            result("succeeded", None, json!({ "commit_state": "committed" })),
            result("interrupted", Some("commit_uncertain"), json!({ "reason": "hotkey_incomplete_or_rejected", "not_executed": false })),
            result("failed", Some("execution_failed"), json!({ "motion_outcome": "Failed" })),
            result("succeeded", None, json!({ "fence_seq": 2, "timed_out": false })),
            result("succeeded", None, json!({ "review": "elapsed", "commit_state": "committed" })),
            result("succeeded", None, json!({ "canvases": [] })),
        ];
        let wire = |extended| -> Value {
            serde_json::from_str(&build_command_results_json(&results, extended)).unwrap()
        };
        assert_eq!(
            wire(false)["results"],
            json!([
                { "command_id": "cmd_1", "status": "succeeded", "timestamp": 4006638604968i64 },
                { "command_id": "cmd_1", "status": "interrupted" },
                { "command_id": "cmd_1", "status": "failed", "code": "execution_failed" },
                { "command_id": "cmd_1", "status": "succeeded", "timestamp": 4006638604968i64 },
                { "command_id": "cmd_1", "status": "succeeded", "timestamp": 4006638604968i64, "output": { "review": "elapsed" } },
                { "command_id": "cmd_1", "status": "succeeded", "timestamp": 4006638604968i64, "output": { "canvases": [] } },
            ])
        );

        let extended = wire(true);
        for (sent, r) in extended["results"].as_array().unwrap().iter().zip(&results) {
            assert_eq!(sent.get("output"), r.output.as_ref());
            assert_eq!(sent.get("code").and_then(Value::as_str), r.code);
        }
    }

    #[test]
    fn test_official_skydive_preview_begin_and_physical_relative_scale() {
        let mut acc = CommandAccumulator::default();
        let begin_preview = json!({
            "batch_seq": 12,
            "replace_queued": true,
            "updates": [
                {
                    "op": "begin",
                    "command_id": "cmd_ink_1",
                    "command_type": "computer.ink",
                    "preview": {"type": "computer.ink", "text": "Hello"}
                }
            ]
        });
        let b0 = acc.ingest_batch(&begin_preview);
        assert!(b0.replace_queued);
        assert!(b0.commands.is_empty());
        assert_eq!(b0.previews.len(), 1);

        let ready_preview = json!({
            "batch_seq": 12,
            "replace_queued": true,
            "updates": [
                {"op": "ready", "command_id": "cmd_ink_1"}
            ]
        });
        let b1 = acc.ingest_batch(&ready_preview);
        assert!(b1.replace_queued);
        assert_eq!(b1.commands.len(), 1);
        assert_eq!(b1.commands[0].command["text"], "Hello");

        let moved = resolve_coord_scaled(Some(&json!({"relative": 150})), 400, 1280, 1920);
        assert_eq!(moved, 500);
        let abs = resolve_coord_scaled(Some(&json!({"absolute": 718})), 400, 1280, 1920);
        assert_eq!(abs, 718);
    }
}

#[cfg(test)] mod epoch_tests{
use super::*;
#[test]fn old_block_and_new_epoch_never_replay(){
 let mut a=CommandAccumulator::default();let b=|e,id:&str|json!({"turn_epoch":e,"updates":[{"op":"ready","command_id":id,"command":{"type":"click"}}]});
 assert_eq!(a.ingest_batch_protocol(&b(1,"abc"),true).commands.len(),1);
 assert!(a.ingest_batch_protocol(&b(1,"abc"),true).commands.is_empty());
 a.block_through(1);assert!(a.ingest_batch_protocol(&b(1,"def"),true).commands.is_empty());
 assert_eq!(a.ingest_batch_protocol(&b(2,"def"),true).commands[0].turn_epoch,Some(2));
 assert!(a.ingest_batch_protocol(&b(1,"late"),true).commands.is_empty());
 assert!(a.ingest_batch_protocol(&json!({"updates":[{"op":"ready","command_id":"missing","command":{"type":"click"}}]}),true).commands.is_empty());
}
#[test]fn terminal_strict_notice_not_approval(){
 let v=json!({"type":"computer.safety.finished","event_id":"evt_abc","blocked_id":"block_1","turn_epoch":3,"outcome":"blocked","not_executed":true,"requires_user_action":true,"reason_code":"protected_scope"});
 let t=parse_terminal_notice(&v).unwrap();let ack=t.notice_ack().unwrap();assert_eq!(ack["status"],"blocked_notice_received");assert_eq!(ack["turn_epoch"],3);assert!(ack.get("approved").is_none());
 assert!(parse_terminal_notice(&json!({"type":"computer.safety.finished","event_id":"m","blocked_id":"b","turn_epoch":3,"outcome":"blocked","not_executed":false,"requires_user_action":true,"reason_code":"protected_scope"})).is_none());
}
#[test]fn mixed_epoch_result_stays_individual(){
 let s=build_command_results_json(&[CommandResult{turn_epoch:Some(1),command_id:"a".into(),status:"skipped",timestamp:None,code:None,output:None},CommandResult{turn_epoch:Some(2),command_id:"b".into(),status:"interrupted",timestamp:None,code:Some("cancelled_before_commit"),output:None}],true);
 let v:Value=serde_json::from_str(&s).unwrap();assert_eq!(v["results"][0]["turn_epoch"],1);assert_eq!(v["results"][1]["turn_epoch"],2);
}
}
