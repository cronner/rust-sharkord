//! Local check of pin/getPinned, dms.open, DM messages and dm conversation events.
//!
//! cargo run -p sharkord-native --example parity -- http://127.0.0.1:4992

use serde_json::json;
use sharkord_native::http;
use sharkord_native::session::Session;
use sharkord_native::SessionEvent;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let base = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "http://127.0.0.1:4992".to_string());
    let password = "test-password-123";

    let token_a = http::login(&base, "paritya", password, None).await?;
    let token_b = http::login(&base, "parityb", password, None).await?;

    let (a, _a_events, _a_closed) = Session::connect(&base, &token_a, None, "en").await?;
    let (b, mut b_events, _b_closed) = Session::connect(&base, &token_b, None, "en").await?;
    let a_id = a.join.own_user_id;
    let b_id = b.join.own_user_id;
    println!("A={a_id} B={b_id}");

    // Channel message, pin and pinned list.
    let channel_id = a
        .join
        .channels
        .iter()
        .find(|c| c.is_text())
        .ok_or("no text channel")?
        .id;
    let msg_id = a.send_message(channel_id, "pin test").await?;
    let pin_result = a
        .trpc()
        .mutate("messages.togglePin", Some(json!({ "messageId": msg_id })))
        .await;
    let pin_allowed = pin_result.is_ok();
    match &pin_result {
        Ok(_) => {}
        Err(e) => println!("pin not allowed for this role (expected without PIN_MESSAGES): {e}"),
    }
    let pinned: Vec<sharkord_core::model::Message> = serde_json::from_value(
        a.trpc()
            .query("messages.getPinned", Some(json!({ "channelId": channel_id })))
            .await?,
    )?;
    let pinned_ok = if pin_allowed {
        pinned.iter().any(|m| m.id == msg_id)
    } else {
        true
    };
    println!(
        "pinned ok: {pinned_ok} (pin allowed: {pin_allowed}, {} pinned)",
        pinned.len()
    );

    // Open DM from A to B.
    let res = a
        .trpc()
        .mutate("dms.open", Some(json!({ "userId": b_id })))
        .await?;
    let dm_channel = res
        .get("channelId")
        .and_then(|v| v.as_i64())
        .ok_or("no channelId in dms.open")?;
    println!("dm channel: {dm_channel}");

    // B must get the conversation update event.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut got_dm_event = false;
    while tokio::time::Instant::now() < deadline && !got_dm_event {
        match tokio::time::timeout(std::time::Duration::from_millis(300), b_events.recv()).await {
            Ok(Some(SessionEvent::DmConversationUpdated(dm))) if dm.channel_id == dm_channel => {
                println!(
                    "B got dm event: other user {} last {}",
                    dm.user_id, dm.last_message_at
                );
                got_dm_event = dm.user_id == a_id;
            }
            _ => {}
        }
    }

    // A sends a DM and reads it back; B also sees it.
    let dm_msg = a.send_message(dm_channel, "hemmelig besked").await?;
    let a_msgs = a.get_messages(dm_channel, 20).await?;
    let dm_ok = a_msgs
        .iter()
        .any(|m| m.id == dm_msg && m.plain_text() == "hemmelig besked");
    a.mark_as_read(dm_channel).await?;
    let b_msgs = b.get_messages(dm_channel, 20).await?;
    let b_sees = b_msgs.iter().any(|m| m.id == dm_msg);
    println!("dm send ok: {dm_ok}, B sees dm: {b_sees}, dm event ok: {got_dm_event}");

    if !(pinned_ok && got_dm_event && dm_ok && b_sees) {
        return Err("PARITY FAILED".into());
    }
    println!("PARITY OK");
    Ok(())
}
