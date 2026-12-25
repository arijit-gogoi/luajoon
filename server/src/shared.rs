//! The dictionaries of `luajoon.shared`, with the results and problems of nginx's
//! `lua_shared_dict`. They are outside of Lua, so that several Luas could share them.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Tells someone who waits for a queue that there may be something in it.
pub type Wake = Box<dyn FnOnce() + Send>;

/// About what an entry takes besides its key and value.
const ENTRY: usize = 100;

pub const NO_MEMORY: &str = "no memory";

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Text(Vec<u8>),
    Number(f64),
}

impl Item {
    fn size(&self) -> usize {
        match self {
            Item::Text(t) => t.len(),
            Item::Number(_) => 0,
        }
    }
}

enum Held {
    One(Item),
    /// The first is the next to be taken.
    Queue(VecDeque<Item>),
}

struct Entry {
    held: Held,
    size: usize,
    ends: Option<Instant>,
    /// Its place in `Contents::used`.
    turn: u64,
}

#[derive(Default)]
struct Contents {
    all: HashMap<Arc<[u8]>, Entry>,
    /// The keys, the least recently used first.
    used: BTreeMap<u64, Arc<[u8]>>,
    size: usize,
    turns: u64,
    /// Who waits for something in a queue.
    waiting: HashMap<Vec<u8>, Vec<(u64, Wake)>>,
    waits: u64,
}

impl Contents {
    fn remove(&mut self, key: &[u8]) {
        if let Some(entry) = self.all.remove(key) {
            self.used.remove(&entry.turn);
            self.size -= entry.size;
        }
    }

    /// The entry, which becomes the most recently used.
    fn find(&mut self, key: &[u8]) -> Option<&mut Entry> {
        if self.all.get(key)?.ends.is_some_and(|t| t <= Instant::now()) {
            self.remove(key);
            return None;
        }
        self.turns += 1;
        let entry = self.all.get_mut(key)?;
        let key = self.used.remove(&entry.turn)?;
        entry.turn = self.turns;
        self.used.insert(self.turns, key);
        Some(entry)
    }

    /// Make room, by dropping what was used least recently.
    fn room(&mut self, size: usize, limit: usize) -> Result<(), &'static str> {
        if size > limit {
            return Err(NO_MEMORY);
        }
        while self.size + size > limit {
            let Some((_, key)) = self.used.pop_first() else { break };
            self.remove(&key);
        }
        Ok(())
    }

    fn insert(&mut self, key: &[u8], held: Held, size: usize, ends: Option<Instant>) {
        self.turns += 1;
        let key: Arc<[u8]> = key.into();
        self.used.insert(self.turns, key.clone());
        self.all.insert(key, Entry { held, size, ends, turn: self.turns });
        self.size += size;
    }
}

pub struct Dictionary {
    contents: Mutex<Contents>,
    limit: usize,
}

/// When something that lasts so many seconds ends. 0 is forever.
fn ends(seconds: f64) -> Option<Instant> {
    let time = Duration::try_from_secs_f64(seconds).ok().filter(|t| !t.is_zero())?;
    Instant::now().checked_add(time)
}

impl Dictionary {
    fn lock(&self) -> MutexGuard<'_, Contents> {
        self.contents.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Call `with` with the value of a key, if it has one. Nobody else gets anything meanwhile.
    pub fn read<T>(&self, key: &[u8], with: impl FnOnce(Option<&Item>) -> T) -> Result<T, &'static str> {
        match self.lock().find(key).map(|e| &e.held) {
            None => Ok(with(None)),
            Some(Held::One(item)) => Ok(with(Some(item))),
            Some(Held::Queue(_)) => Err("value is a list"),
        }
    }

    #[cfg(test)]
    fn get(&self, key: &[u8]) -> Result<Option<Item>, &'static str> {
        self.read(key, |item| item.cloned())
    }

    pub fn set(&self, key: &[u8], item: Item, seconds: f64) -> Result<(), &'static str> {
        let mut c = self.lock();
        let size = ENTRY + key.len() + item.size();
        c.remove(key);
        c.room(size, self.limit)?;
        c.insert(key, Held::One(item), size, ends(seconds));
        Ok(())
    }

    pub fn add(&self, key: &[u8], item: Item, seconds: f64) -> Result<(), &'static str> {
        let mut c = self.lock();
        if c.find(key).is_some() {
            return Err("exists");
        }
        let size = ENTRY + key.len() + item.size();
        c.room(size, self.limit)?;
        c.insert(key, Held::One(item), size, ends(seconds));
        Ok(())
    }

    pub fn delete(&self, key: &[u8]) {
        self.lock().remove(key);
    }

    pub fn increment(&self, key: &[u8], by: f64, start: f64, seconds: f64) -> Result<f64, &'static str> {
        let mut c = self.lock();
        match c.find(key).map(|e| &mut e.held) {
            Some(Held::One(Item::Number(n))) => {
                *n += by;
                return Ok(*n);
            }
            Some(_) => return Err("not a number"),
            None => {}
        }
        let size = ENTRY + key.len();
        c.room(size, self.limit)?;
        c.insert(key, Held::One(Item::Number(start + by)), size, ends(seconds));
        Ok(start + by)
    }

    /// How many seconds something still lasts. 0 is forever, and None if it isn't there.
    pub fn lasts(&self, key: &[u8]) -> Option<f64> {
        let ends = self.lock().find(key)?.ends;
        Some(ends.map_or(0.0, |t| t.saturating_duration_since(Instant::now()).as_secs_f64()))
    }

    /// The most recently used first.
    pub fn keys(&self, limit: usize) -> Vec<Arc<[u8]>> {
        let c = self.lock();
        let now = Instant::now();
        let lasting = |k: &&Arc<[u8]>| c.all.get(*k).is_some_and(|e| e.ends.is_none_or(|t| t > now));
        c.used.values().rev().filter(lasting).take(limit).cloned().collect()
    }

    /// Add to the end of a queue. Nothing else is dropped for it.
    pub fn push(&self, key: &[u8], item: Item) -> Result<usize, &'static str> {
        let length = self.append(key, item)?;
        // All of them look again, since some may no longer want it.
        let woken = self.lock().waiting.remove(key);
        for (_, wake) in woken.into_iter().flatten() {
            wake();
        }
        Ok(length)
    }

    /// Call `wake` when something is in a queue, which can be at once. Gives a number for
    /// `forget`.
    pub fn wait(&self, key: &[u8], wake: Wake) -> u64 {
        let mut c = self.lock();
        c.waits += 1;
        let number = c.waits;
        // Also if it isn't a queue, so that `pop` can say so.
        if c.find(key).is_some() {
            drop(c);
            wake();
        } else {
            c.waiting.entry(key.to_vec()).or_default().push((number, wake));
        }
        number
    }

    /// Stop waiting.
    pub fn forget(&self, key: &[u8], number: u64) {
        let mut c = self.lock();
        if let Some(all) = c.waiting.get_mut(key) {
            all.retain(|(n, _)| *n != number);
            if all.is_empty() {
                c.waiting.remove(key);
            }
        }
    }

    fn append(&self, key: &[u8], item: Item) -> Result<usize, &'static str> {
        let mut c = self.lock();
        let more = ENTRY + item.size();
        let full = c.size + more + key.len() > self.limit;
        if c.find(key).is_none() {
            if full {
                return Err(NO_MEMORY);
            }
            c.insert(key, Held::Queue(VecDeque::from([item])), more + key.len(), None);
            return Ok(1);
        }
        let Some(entry) = c.all.get_mut(key) else { return Ok(0) };
        let Held::Queue(queue) = &mut entry.held else { return Err("value not a list") };
        if full {
            return Err(NO_MEMORY);
        }
        queue.push_back(item);
        entry.size += more;
        let length = queue.len();
        c.size += more;
        Ok(length)
    }

    pub fn pop(&self, key: &[u8]) -> Result<Option<Item>, &'static str> {
        let mut c = self.lock();
        let Some(entry) = c.find(key) else { return Ok(None) };
        let Held::Queue(queue) = &mut entry.held else { return Err("value not a list") };
        let item = queue.pop_front();
        if queue.is_empty() {
            c.remove(key);
        } else if let Some(item) = &item {
            let less = ENTRY + item.size();
            entry.size -= less;
            c.size -= less;
        }
        Ok(item)
    }
}

/// Every dictionary by its name. The first use of a name makes it.
pub struct Shared {
    all: Mutex<HashMap<String, Arc<Dictionary>>>,
    limit: usize,
}

impl Shared {
    pub fn new(limit: usize) -> Shared {
        Shared { all: Mutex::default(), limit }
    }

    pub fn dictionary(&self, name: String) -> Arc<Dictionary> {
        let mut all = self.all.lock().unwrap_or_else(|e| e.into_inner());
        let new = || Arc::new(Dictionary { contents: Mutex::default(), limit: self.limit });
        all.entry(name).or_insert_with(new).clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &str) -> Item {
        Item::Text(t.into())
    }

    #[test]
    fn drops_what_was_used_least_recently() {
        let d = Shared::new(3 * (ENTRY + 2)).dictionary("d".into());
        for key in ["a", "b", "c"] {
            assert_eq!(d.set(key.as_bytes(), text("x"), 0.0), Ok(()));
        }
        assert_eq!(d.get(b"a"), Ok(Some(text("x"))));
        assert_eq!(d.set(b"d", text("x"), 0.0), Ok(()));
        assert_eq!(d.get(b"b"), Ok(None));
        assert_eq!(d.keys(10).iter().map(|k| k[0]).collect::<Vec<_>>(), [b'd', b'a', b'c']);
        assert_eq!(d.set(b"e", text(&"x".repeat(1000)), 0.0), Err(NO_MEMORY));
        assert_eq!(d.push(b"q", text("x")), Err(NO_MEMORY));
        assert_eq!(d.keys(10).len(), 3);
    }

    #[test]
    fn counts_its_size() {
        let d = Shared::new(10_000).dictionary("d".into());
        for i in 0..50 {
            let key = [b'0' + i % 7];
            d.set(&key, text(&"x".repeat(i as usize)), 0.0).expect("room");
            d.push(b"q", text("job")).expect("room");
            d.increment(b"n", 1.0, 0.0, 0.0).expect("a number");
            if i % 3 == 0 {
                d.pop(b"q").expect("a queue");
                d.delete(&key);
            }
        }
        assert_eq!(d.get(b"n"), Ok(Some(Item::Number(50.0))));
        while d.pop(b"q").expect("a queue").is_some() {}
        for key in d.keys(100) {
            d.delete(&key);
        }
        let c = d.lock();
        assert_eq!((c.size, c.all.len(), c.used.len()), (0, 0, 0));
    }

    #[test]
    fn wakes_who_waits_for_a_queue() {
        let d = Shared::new(10_000).dictionary("d".into());
        let woken = Arc::new(Mutex::new(Vec::new()));
        let wait = |name: &'static str| {
            let woken = woken.clone();
            d.wait(b"q", Box::new(move || woken.lock().expect("a list").push(name)))
        };
        let (_, second) = (wait("a"), wait("b"));
        wait("c");
        d.forget(b"q", second);
        assert!(woken.lock().expect("a list").is_empty());
        d.push(b"q", text("x")).expect("room");
        assert_eq!(*woken.lock().expect("a list"), ["a", "c"]);
        // There is something now, so this doesn't wait.
        wait("d");
        assert_eq!(woken.lock().expect("a list").len(), 3);
        d.pop(b"q").expect("a queue");
        let last = wait("e");
        d.forget(b"q", last);
        assert!(d.lock().waiting.is_empty());
    }

    #[test]
    fn forgets_after_a_time() {
        let d = Shared::new(10_000).dictionary("d".into());
        d.set(b"a", text("x"), 0.005).expect("room");
        assert_eq!(d.add(b"a", text("y"), 0.0), Err("exists"));
        assert!(d.lasts(b"a").is_some_and(|s| s > 0.0 && s <= 0.005));
        std::thread::sleep(Duration::from_millis(10));
        assert_eq!(d.lasts(b"a"), None);
        assert!(d.keys(10).is_empty());
        assert_eq!(d.add(b"a", text("y"), 0.0), Ok(()));
        assert_eq!(d.lasts(b"a"), Some(0.0));
    }
}
