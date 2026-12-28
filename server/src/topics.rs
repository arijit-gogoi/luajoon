//! Messages for all who listen, for `luajoon.pubsub`. They are outside of Lua, because those who
//! listen are in several Luas.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::Notify;

/// How many messages, and how many bytes, someone can be behind. The same as in pubsub.lua.
const MAX_MESSAGES: usize = 1000;
const MAX_BYTES: usize = 1024 * 1024;

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Default)]
struct Waiting {
    /// All who listen share the text of a message.
    messages: VecDeque<Arc<[u8]>>,
    bytes: usize,
    /// Whether messages were lost. Then it gets no more.
    lost: bool,
}

#[derive(Default)]
struct Inbox {
    waiting: Mutex<Waiting>,
    ready: Arc<Notify>,
}

impl Inbox {
    fn lose(&self) {
        *lock(&self.waiting) = Waiting { lost: true, ..Waiting::default() };
        self.ready.notify_one();
    }

    /// Says whether there was room.
    fn put(&self, text: &Arc<[u8]>) -> bool {
        let mut w = lock(&self.waiting);
        // One message always fits, however long it is.
        if w.messages.len() >= MAX_MESSAGES || !w.messages.is_empty() && w.bytes + text.len() > MAX_BYTES {
            drop(w);
            self.lose();
            return false;
        }
        w.bytes += text.len();
        w.messages.push_back(text.clone());
        drop(w);
        self.ready.notify_one();
        true
    }
}

#[derive(Default)]
struct Channels {
    all: HashMap<Vec<u8>, Vec<Arc<Inbox>>>,
    /// Nothing can come any more.
    closed: bool,
}

/// Who listens to what.
#[derive(Default)]
pub struct Topics(Mutex<Channels>);

impl Topics {
    pub fn publish(&self, channel: &[u8], text: &[u8]) {
        // Locked until all have it, so that everyone gets messages in the same order.
        let mut channels = lock(&self.0);
        let Some(inboxes) = channels.all.get_mut(channel) else { return };
        let text: Arc<[u8]> = text.into();
        inboxes.retain(|inbox| inbox.put(&text));
        if inboxes.is_empty() {
            channels.all.remove(channel);
        }
    }

    /// Get what is published from now on. None if this is closed.
    pub fn subscribe(self: &Arc<Topics>, channel: &[u8]) -> Option<Subscriber> {
        let mut channels = lock(&self.0);
        if channels.closed {
            return None;
        }
        let inbox = Arc::new(Inbox::default());
        channels.all.entry(channel.to_vec()).or_default().push(inbox.clone());
        Some(Subscriber { topics: self.clone(), channel: channel.to_vec(), inbox })
    }

    /// Messages may have been lost, and no more will come.
    pub fn close(&self) {
        let mut channels = lock(&self.0);
        channels.closed = true;
        for inbox in std::mem::take(&mut channels.all).into_values().flatten() {
            inbox.lose();
        }
    }
}

pub enum Next {
    Message(Arc<[u8]>),
    /// There is nothing now.
    Nothing,
    Lost,
}

/// One who listens, until this is dropped.
pub struct Subscriber {
    topics: Arc<Topics>,
    channel: Vec<u8>,
    inbox: Arc<Inbox>,
}

impl Subscriber {
    pub fn take(&self) -> Next {
        let mut w = lock(&self.inbox.waiting);
        if let Some(text) = w.messages.pop_front() {
            w.bytes -= text.len();
            return Next::Message(text);
        }
        if !w.lost {
            return Next::Nothing;
        }
        // For another one who waits.
        self.inbox.ready.notify_one();
        Next::Lost
    }

    /// Ends when there may be something to take, which can be at once.
    pub fn ready(&self) -> impl Future<Output = ()> + Send + 'static {
        let ready = self.inbox.ready.clone();
        async move { ready.notified().await }
    }
}

impl Drop for Subscriber {
    fn drop(&mut self) {
        let mut channels = lock(&self.topics.0);
        if let Some(inboxes) = channels.all.get_mut(&self.channel) {
            inboxes.retain(|inbox| !Arc::ptr_eq(inbox, &self.inbox));
            if inboxes.is_empty() {
                channels.all.remove(&self.channel);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What there is to take, with `-` for lost messages.
    fn all(s: &Subscriber) -> String {
        let mut out = String::new();
        loop {
            match s.take() {
                Next::Message(text) => out += &String::from_utf8_lossy(&text),
                Next::Nothing => return out,
                Next::Lost => return out + "-",
            }
        }
    }

    #[test]
    fn reaches_all_who_listen() {
        let topics = Arc::new(Topics::default());
        topics.publish(b"a", b"0");
        let subscribe = |channel: &[u8]| topics.subscribe(channel).expect("open");
        let (one, two, other) = (subscribe(b"a"), subscribe(b"a"), subscribe(b"b"));
        topics.publish(b"a", b"1");
        topics.publish(b"a", b"2");
        assert_eq!((all(&one), all(&two), all(&other)), ("12".into(), "12".into(), "".into()));
        drop(one);
        topics.publish(b"a", b"3");
        assert_eq!(all(&two), "3");
        drop((two, other));
        assert!(lock(&topics.0).all.is_empty());
    }

    #[test]
    fn gives_up_on_who_is_far_behind() {
        let topics = Arc::new(Topics::default());
        let subscribe = || topics.subscribe(b"a").expect("open");
        let (slow, fast) = (subscribe(), subscribe());
        for _ in 0..MAX_MESSAGES {
            topics.publish(b"a", b"x");
            assert_eq!(all(&fast), "x");
        }
        topics.publish(b"a", b"y");
        assert_eq!((all(&slow), all(&fast)), ("-".into(), "y".into()));
        // One long message fits, and a second doesn't.
        let long = vec![b'z'; MAX_BYTES + 1];
        topics.publish(b"a", &long);
        assert_eq!(all(&fast).len(), long.len());
        topics.publish(b"a", &long);
        topics.publish(b"a", b"x");
        assert_eq!(all(&fast), "-");
        assert!(lock(&topics.0).all.is_empty());
    }

    #[test]
    fn ends_when_closed() {
        let topics = Arc::new(Topics::default());
        let one = topics.subscribe(b"a").expect("open");
        topics.publish(b"a", b"1");
        topics.close();
        assert_eq!(all(&one), "-");
        assert!(topics.subscribe(b"a").is_none());
    }
}
