//! Hears what anyone publishes in a database, for `luajoon.postgres_pubsub`. All servers use one
//! channel of Postgres, and each passes on what someone listens to.

use std::future::poll_fn;
use std::sync::{Arc, Weak};
use std::time::Duration;

use tokio::time::{sleep, timeout};
use tokio_postgres::{AsyncMessage, Client, Config};

use super::stop::Connecting;
use super::tls::Tls;
use super::{connect, Refusal, STOP};
use crate::topics::Topics;

/// How often to ask whether the connection is still there. Nothing else would tell, as this only
/// ever waits.
const LOOK: Duration = Duration::from_secs(30);

/// Connect, and listen for as long as someone has what this gives. It is closed if the connection
/// is lost.
pub async fn start(config: &Config, tls: &Tls) -> Result<Arc<Topics>, Refusal> {
    let topics = Arc::new(Topics::default());
    let heard = Arc::downgrade(&topics);
    let (client, _) = connect(config, tls, "LISTEN luajoon", |c| drop(tokio::spawn(hear(c, heard)))).await?;
    tokio::spawn(watch(client, Arc::downgrade(&topics)));
    Ok(topics)
}

async fn hear(mut connection: Connecting, topics: Weak<Topics>) {
    let mut parts = Parts::default();
    while let Some(Ok(message)) = poll_fn(|cx| connection.poll_message(cx)).await {
        let AsyncMessage::Notification(n) = message else { continue };
        let Some(whole) = parts.add(n.payload()) else { continue };
        if let (Some(topics), Some((channel, text))) = (topics.upgrade(), split(&whole)) {
            topics.publish(channel.as_bytes(), text.as_bytes());
        }
    }
    close(&topics);
}

fn close(topics: &Weak<Topics>) {
    if let Some(topics) = topics.upgrade() {
        topics.close();
    }
}

/// Without the client, the connection ends.
async fn watch(client: Client, topics: Weak<Topics>) {
    while topics.strong_count() > 0 && matches!(timeout(STOP, client.check_connection()).await, Ok(Ok(()))) {
        sleep(LOOK).await;
    }
    close(&topics);
}

/// The message that is coming. Its parts come one after the other, because those of a transaction do.
#[derive(Default)]
struct Parts {
    id: String,
    came: usize,
    text: String,
}

impl Parts {
    /// Take a part, such as `81-3 1 2 text`, which is the first of two. Gives the message when
    /// this was the last.
    fn add(&mut self, part: &str) -> Option<String> {
        let mut words = part.splitn(4, ' ');
        let id = words.next()?;
        let (at, count): (usize, usize) = (words.next()?.parse().ok()?, words.next()?.parse().ok()?);
        let text = words.next()?;
        if at == 1 {
            *self = Parts { id: id.to_string(), ..Parts::default() };
        }
        if self.id != id || at != self.came + 1 {
            return None;
        }
        self.came = at;
        self.text += text;
        (at == count).then(|| std::mem::take(self).text)
    }
}

/// The channel, which begins with its length, and the text after it.
fn split(whole: &str) -> Option<(&str, &str)> {
    let (length, rest) = whole.split_once(':')?;
    rest.split_at_checked(length.parse().ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn puts_parts_together() {
        let mut parts = Parts::default();
        assert_eq!(parts.add("1-1 1 1 3:a bhi you"), Some("3:a bhi you".into()));
        assert_eq!(parts.add("1-2 1 2 x "), None);
        assert_eq!(parts.add("1-2 2 2  y"), Some("x  y".into()));
        // Someone else can send anything on this channel.
        for wrong in ["", "hello", "1 2 3", "1-3 2 2 y", "1-3 x 2 y", "1-3 0 0 "] {
            assert_eq!(parts.add(wrong), None);
        }
        assert_eq!(parts.add("1-4 1 1 "), Some("".into()));
        assert_eq!(split("3:a bhi you"), Some(("a b", "hi you")));
        assert_eq!((split("9:a"), split("a"), split("1:é")), (None, None, None));
    }
}
