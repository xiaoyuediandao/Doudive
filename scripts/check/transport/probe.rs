//! Measure a warm WebSocket with identical PCM clock, with / without JPEG.
//! No microphone, screen recording, desktop control or language requests.
use base64::{engine::general_purpose::STANDARD, Engine};
use doudive_ark::realtime::{PACKET_DURATION, PACKET_SAMPLES};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::{collections::HashMap, env, fs, path::Path, time::Duration};
use tokio::time::{timeout, Instant, MissedTickBehavior};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{client::IntoClientRequest, http::HeaderValue, Message},
};

type Error = Box<dyn std::error::Error + Send + Sync>;
const ENDPOINT: &str = "wss://openspeech.bytedance.com/api/v3/realtime";

async fn measure() -> Result<(), Error> {
    let folder = env::args().nth(1).ok_or("Cards missing")?;
    let count: usize = env::args().nth(2).ok_or("Pairs missing")?.parse()?;
    assert!((2..=60).contains(&count));
    let images = [
        "quantity", "slot", "rule", "offset", "capacity", "angle", "link", "middle", "bars",
        "recheck",
    ]
    .map(|name| fs::read(Path::new(&folder).join(format!("{name}.jpg"))).unwrap());
    let (key, _) = doudive_config::resolve_realtime_key();
    if key.is_empty() {
        return Err("Seed-Realtime key missing".into());
    }
    let mut req = ENDPOINT.into_client_request()?;
    let mut header = HeaderValue::from_str(key.expose())?;
    header.set_sensitive(true);
    req.headers_mut().insert("X-Api-Key", header);
    let (mut ws, _) = connect_async_with_config(req, None, true).await?;
    let create = json!({"type":"session.create","session":{
        "model":"1.3.0.0",
        "instructions":"传输测试。只有合成图片与静音。请保持安静。",
        "audio":{"input":{"format":{"type":"pcm","rate":16000}},
        "output":{"format":{"type":"pcm_s16le","rate":24000},"voice":"zh_female_vv_jupiter_bigtts"}}},
        "extension":{"video":{"frame_format":"JPEG","frame_rate":2}}
    });
    ws.send(Message::Text(create.to_string().into())).await?;
    if !matches!(ws.next().await, Some(Ok(Message::Text(ref s))) if s.contains("session.created")) {
        return Err("Session not confirmed".into());
    }
    let pcm =
        json!({"type":"input_audio_buffer.append","audio":STANDARD.encode([0u8;PACKET_SAMPLES*2])})
            .to_string();
    let mut interval = tokio::time::interval(PACKET_DURATION);
    interval.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut pending: HashMap<usize, (Instant, Instant, usize)> = HashMap::new();
    let mut sent = 0;
    let mut tick: usize = 0;
    let mut last_frame = None;
    let mut rows = vec![];
    // ABBA order across pairs. Use 540 ms slots for both arms to keep the 2 fps cap even at boundaries.
    println!("pair,arm,position,jpeg_bytes,write_us,ping_rtt_us,from_start_us");
    while rows.len() < count * 2 {
        tokio::select! {
            received=ws.next()=>{
                match received.ok_or("connection closed")?? {
                    Message::Pong(buf) if buf.len()==8 => {
                        let id=u64::from_be_bytes(buf[..].try_into().unwrap()) as usize;
                        let at=Instant::now();
                        if let Some((start,after,n))=pending.remove(&id){
                            let write=after.duration_since(start).as_micros();
                            let ping=at.duration_since(after).as_micros();
                            let total=at.duration_since(start).as_micros();
                            rows.push((id,n,write,ping,total));
                        }
                    }
                    Message::Text(s) => {
                        let event:Value=serde_json::from_str(&s)?;
                        if matches!(event["type"].as_str(),Some("error"|"session.closed")){
                            return Err("Remote transport error".into())
                        }
                    }
                    Message::Close(_)=>return Err("Closed before all probes returned".into()),
                    _=>{}
                }
            }
            _=interval.tick()=>{
                ws.send(Message::Text(pcm.clone().into())).await?;
                tick+=1;
                if tick<20 || (tick-20)%27!=0 || sent>=count*2 {continue}
                if pending.len()>=3 {return Err("Did not receive WebSocket Pong".into())}
                let image=matches!(sent%4,1|2);
                let jpeg=&images[(sent/2)%images.len()];
                let featured=image.then(||Message::Text(json!({"type":"input_image_buffer.append",
                    "image":STANDARD.encode(jpeg),"frame_id":format!("frame_{}",sent/2+1)}).to_string().into()));
                let bytes=if image{jpeg.len()}else{0};
                let start=Instant::now();
                if let Some(msg)=featured {
                    if last_frame.is_some_and(|at|start.duration_since(at)<Duration::from_millis(510)){
                        return Err("Host unable to maintain frame spacing".into())
                    }
                    last_frame=Some(start);
                    ws.send(msg).await?;
                }
                let after=Instant::now();
                pending.insert(sent,(start,after,bytes));
                ws.send(Message::Ping((sent as u64).to_be_bytes().to_vec().into())).await?;
                sent+=1;
            }
        }
    }
    let _ = ws
        .send(Message::Text(
            json!({"type":"session.close"}).to_string().into(),
        ))
        .await;
    let _ = ws.close(None).await;
    rows.sort_unstable();
    for (id, n, write, ping, total) in rows {
        let arm = if n > 0 { "frame" } else { "control" };
        println!(
            "{},{arm},{},{n},{write},{ping},{total}",
            id / 2 + 1,
            id % 2 + 1
        );
    }
    Ok(())
}

#[tokio::main]
async fn main() {
    match timeout(Duration::from_secs(80), measure()).await {
        Ok(Ok(())) => {}
        // Avoid printing any library diagnostic containing request information.
        Ok(Err(e)) => {
            eprintln!(
                "Transport sample incomplete ({})",
                e.downcast_ref::<tokio_tungstenite::tungstenite::Error>()
                    .map(|_| "socket error")
                    .unwrap_or("protocol or timing")
            );
            std::process::exit(1)
        }
        Err(_) => {
            eprintln!("Deadline exceeded");
            std::process::exit(1)
        }
    }
}
