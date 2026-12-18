//! Smoke test against a real Sharkord server.
//!
//! cargo run -p sharkord-native --example smoke -- http://127.0.0.1:4991 [identity]

use sharkord_native::http;
use sharkord_native::session::Session;
use sharkord_native::SessionEvent;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let base = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "http://127.0.0.1:4991".to_string());
    let identity = std::env::args()
        .nth(2)
        .unwrap_or_else(|| format!("rusttest{}", std::process::id()));
    let password = "test-password-123";

    let info = http::fetch_info(&base).await?;
    println!("info: {} ({})", info.name, info.server_id);

    let token = http::login(&base, &identity, password, None).await?;
    println!("logged in, token length {}", token.len());

    let (session, mut events, closed) = Session::connect(&base, &token, None, "en").await?;
    println!(
        "joined {} as user {}: {} channels, {} users",
        session.join.server_name,
        session.join.own_user_id,
        session.join.channels.len(),
        session.join.users.len()
    );

    let channel = session
        .join
        .channels
        .iter()
        .find(|c| c.is_text())
        .ok_or("no text channel in join data")?;
    println!("text channel: #{} (id {})", channel.name, channel.id);

    let before = session.get_messages(channel.id, 20).await?;
    println!("messages before: {}", before.len());

    let text = format!("Hej fra Rust-klienten {}", std::process::id());
    let id = session.send_message(channel.id, &text).await?;
    println!("sent message id {id}");

    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut got_event = false;
    while tokio::time::Instant::now() < deadline {
        match tokio::time::timeout(std::time::Duration::from_millis(500), events.recv()).await {
            Ok(Some(SessionEvent::NewMessage(m))) if m.id == id => {
                got_event = true;
                println!("got newMessage event {}: {:?}", m.id, m.plain_text());
                break;
            }
            Ok(Some(_)) => continue,
            _ => continue,
        }
    }

    let after = session.get_messages(channel.id, 20).await?;
    println!("messages after: {}", after.len());
    let found = after.iter().any(|m| m.id == id && m.plain_text() == text);
    println!("stored message found: {found}");

    session.mark_as_read(channel.id).await?;
    println!("marked as read");

    if closed.borrow().is_some() {
        println!("connection closed: {:?}", *closed.borrow());
    }

    if !(found && got_event) {
        return Err("smoke test failed: message or event missing".into());
    }
    println!("SMOKE OK");
    Ok(())
}
