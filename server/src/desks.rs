//! Which Lua gets a request, and what happens when one is stuck.
//!
//! Lua that never waits, such as an endless loop, holds up everything else in its Lua, and
//! nothing can stop it from outside. So another Lua takes its place: it gets the requests
//! that haven't begun, and all new ones. The stuck one ends when its last request has.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use tokio::runtime::Handle;
use tokio::sync::OwnedSemaphorePermit;

use crate::engine::{message, Common, Engine, Event, GRACE};
use crate::metrics::Metrics;
use crate::postgres::{self, Lease, Place};
use crate::web::Request;
use crate::{Options, Program};

const STACK: usize = 8 * 1024 * 1024;
/// How often to look for a Lua that is stuck.
const LOOK: Duration = Duration::from_secs(1);
/// How many times in a row it has to do the same thing.
const LOOKS: u32 = 5;

/// What a Lua does now. Lua writes to it, through the FFI since that costs next to nothing,
/// and other threads read it. Both are numbers as Lua has them.
#[repr(C)]
#[derive(Default)]
pub struct Turn {
    /// Goes up whenever it starts with something else.
    count: AtomicU64,
    /// The request that it's for.
    request: AtomicU64,
}

impl Turn {
    pub fn next(&self, request: u64) {
        let count = f64::from_bits(self.count.load(Ordering::Relaxed));
        self.count.store((count + 1.0).to_bits(), Ordering::Relaxed);
        self.request.store((request as f64).to_bits(), Ordering::Relaxed);
    }

    pub fn request(&self) -> u64 {
        f64::from_bits(self.request.load(Ordering::Relaxed)) as u64
    }
}

/// How others reach an engine.
pub struct Desk {
    pub events: Sender<Event>,
    /// Only the engine takes events from it, unless it's stuck.
    pub inbox: Mutex<Receiver<Event>>,
    /// How many requests it has.
    open: AtomicUsize,
    /// Whether it runs Lua now.
    pub busy: AtomicBool,
    pub turn: Turn,
    /// What the requests that haven't ended ask for, also if the visitor has left.
    about: Mutex<HashMap<u64, String>>,
    /// Its places in the semaphores of `luajoon.limits`. They are here so that a Lua that is
    /// stuck doesn't keep them. `None` is one that is still waited for.
    permits: Mutex<HashMap<u64, Option<OwnedSemaphorePermit>>>,
    /// Its connections to Postgres, for the same reason.
    leases: Mutex<HashMap<u64, Place>>,
    /// The turn it was stuck in when another took its place.
    stuck: Mutex<Option<u64>>,
}

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(|e| e.into_inner())
}

impl Desk {
    pub fn new() -> Arc<Desk> {
        let (events, inbox) = channel();
        Arc::new(Desk {
            events,
            inbox: Mutex::new(inbox),
            open: AtomicUsize::new(0),
            busy: AtomicBool::new(false),
            turn: Turn::default(),
            about: Mutex::default(),
            permits: Mutex::default(),
            leases: Mutex::default(),
            stuck: Mutex::default(),
        })
    }

    fn enter(&self, id: u64, about: String) {
        self.open.fetch_add(1, Ordering::Relaxed);
        lock(&self.about).insert(id, about);
    }

    fn leave(&self) {
        self.open.fetch_sub(1, Ordering::Relaxed);
    }

    /// Keep a place in a semaphore, unless this is still stuck.
    pub fn hold(&self, id: u64, permit: OwnedSemaphorePermit) {
        // Locked until it is kept, so that `give_back` can't miss it.
        let mut permits = lock(&self.permits);
        if *lock(&self.stuck) != Some(self.turn.count.load(Ordering::Relaxed)) {
            permits.insert(id, Some(permit));
        }
    }

    /// Begin to wait for a place. It then comes with `grant`.
    pub fn wish(&self, id: u64) {
        lock(&self.permits).insert(id, None);
    }

    /// The same as `hold` for a place that was waited for. `release` can come first, from the
    /// thread of the Lua, and then nobody would give the place back.
    pub fn grant(&self, id: u64, permit: OwnedSemaphorePermit) {
        let mut permits = lock(&self.permits);
        if let Some(place) = permits.get_mut(&id) {
            if *lock(&self.stuck) != Some(self.turn.count.load(Ordering::Relaxed)) {
                *place = Some(permit);
            }
        }
    }

    /// Give a place back, or stop waiting for it.
    pub fn release(&self, id: u64) {
        let permit = lock(&self.permits).remove(&id);
        drop(permit);
    }

    /// Keep a connection, unless this is still stuck. The connection is then closed.
    pub fn keep(&self, id: u64, lease: Lease) {
        let mut leases = lock(&self.leases);
        if *lock(&self.stuck) != Some(self.turn.count.load(Ordering::Relaxed)) {
            leases.insert(id, Arc::new(Mutex::new(Some(lease))));
        }
    }

    pub fn lease(&self, id: u64) -> Option<Place> {
        lock(&self.leases).get(&id).cloned()
    }

    pub fn give(&self, id: u64, clean: bool) {
        if let Some(place) = lock(&self.leases).remove(&id) {
            postgres::give(&place, clean);
        }
    }

    /// This is stuck, so others can have its places.
    fn give_back(&self) {
        let mut permits = lock(&self.permits);
        *lock(&self.stuck) = Some(self.turn.count.load(Ordering::Relaxed));
        // If it goes on after all, it still waits for the others.
        permits.retain(|_, permit| permit.is_none());
        lock(&self.leases).clear();
    }

    /// A request has ended here. Gives what it asked for.
    pub fn forget(&self, id: u64) -> String {
        lock(&self.about).remove(&id).unwrap_or_default()
    }
}

/// A request's place with one of the engines, until this is dropped.
pub struct Seat {
    desk: Mutex<Arc<Desk>>,
}

impl Seat {
    pub fn send(&self, event: Event) {
        // An engine without a receiver has stopped. Who waits for an answer then finds out.
        let _ = lock(&self.desk).events.send(event);
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        lock(&self.desk).leave();
    }
}

pub struct Engines {
    common: Common,
    desks: Mutex<Vec<Arc<Desk>>>,
    /// The Lua for background work, if there is any. It gets no requests, so that heavy
    /// work holds up no visitor.
    background: Option<Arc<Desk>>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl Engines {
    /// Start the threads. Gives what is wrong with the program, if it can't be loaded.
    pub fn start(program: Program, runtime: &Handle, options: &Options) -> Result<Arc<Engines>, String> {
        let mut common =
            Common::new(program, runtime, (options.memory, options.shared), None, options.telemetry.clone())
                .map_err(|e| format!("can't start a thread: {e}"))?;
        common.mails = options.dev.then(|| options.mails.clone());
        let background = common.has_background().then(Desk::new);
        let engines = Engines { common, desks: Mutex::default(), background, threads: Mutex::default() };
        let luas = options.luas + usize::from(engines.background.is_some());
        let (ready, loaded) = sync_channel(luas);
        for _ in 0..options.luas {
            let desk = Desk::new();
            engines.employ(desk.clone(), ready.clone())?;
            lock(&engines.desks).push(desk);
        }
        if let Some(desk) = &engines.background {
            engines.employ(desk.clone(), ready.clone())?;
        }
        drop(ready);
        for _ in 0..luas {
            loaded.recv().unwrap_or_else(|_| Err("a thread of the program stopped".into()))?;
        }
        if let Some(desk) = &engines.background {
            let _ = desk.events.send(Event::Background);
        }
        let engines = Arc::new(engines);
        let watched = Arc::downgrade(&engines);
        let watch = std::thread::Builder::new().name("luajoon-watch".into()).spawn(move || watch(&watched));
        watch.map_err(|e| format!("can't start a thread: {e}"))?;
        Ok(engines)
    }

    pub fn metrics(&self) -> &Arc<Metrics> {
        &self.common.metrics
    }

    /// Start an engine for a desk. `ready` then hears whether it could load the program.
    fn employ(&self, desk: Arc<Desk>, ready: std::sync::mpsc::SyncSender<Result<(), String>>) -> Result<(), String> {
        let mut threads = lock(&self.threads);
        threads.retain(|t| !t.is_finished());
        let common = self.common.clone();
        let body = move || match Engine::new(common, desk) {
            Ok(engine) => {
                let _ = ready.send(Ok(()));
                drop(ready);
                engine.run();
            }
            Err(e) => drop(ready.send(Err(message(&e)))),
        };
        let thread = std::thread::Builder::new().name("luajoon-lua".into()).stack_size(STACK).spawn(body);
        threads.push(thread.map_err(|e| format!("can't start a thread: {e}"))?);
        Ok(())
    }

    /// Choose the engine for a request: one that has nothing to do now, and of those the one
    /// with the fewest requests.
    pub fn seat(&self, id: u64, about: String) -> Arc<Seat> {
        let load = |d: &&Arc<Desk>| (d.busy.load(Ordering::Relaxed), d.open.load(Ordering::Relaxed));
        // Choosing one and taking it is one step, or two requests could take the same one.
        let desks = lock(&self.desks);
        let desk = desks.iter().min_by_key(load).expect("at least one engine").clone();
        desk.enter(id, about);
        // It takes a moment to wake up, in which it shouldn't get all others too.
        desk.busy.store(true, Ordering::Relaxed);
        Arc::new(Seat { desk: Mutex::new(desk) })
    }

    /// Put a new engine in the place of one that is stuck.
    fn replace(&self, old: &Arc<Desk>) -> Result<(), String> {
        let new = Desk::new();
        let (ready, loaded) = sync_channel(1);
        self.employ(new.clone(), ready)?;
        loaded.recv().unwrap_or_else(|_| Err("a thread of the program stopped".into()))?;
        // If this is locked, the engine waits for events, so it isn't stuck any more.
        let Ok(inbox) = old.inbox.try_lock() else {
            let _ = new.events.send(Event::Retire);
            return Ok(());
        };
        old.give_back();
        let mut desks = lock(&self.desks);
        for desk in desks.iter_mut().filter(|d| Arc::ptr_eq(d, old)) {
            *desk = new.clone();
        }
        drop(desks);
        let mut moved = HashSet::new();
        let mut others = Vec::new();
        while let Ok(event) = inbox.try_recv() {
            match event {
                Event::Request(request) => {
                    moved.insert(request.id);
                    hand_over(request, old, &new);
                }
                Event::Left(id) if moved.contains(&id) => drop(new.events.send(Event::Left(id))),
                other => others.push(other),
            }
        }
        for event in others.into_iter().chain([Event::Retire]) {
            let _ = old.events.send(event);
        }
        Ok(())
    }

    /// Interrupt what is left, and wait until it has cleaned up. What is stuck never does. Says
    /// whether all has ended.
    pub fn stop(&self) -> bool {
        for desk in lock(&self.desks).iter().chain(&self.background) {
            let _ = desk.events.send(Event::Stop);
        }
        let end = Instant::now() + GRACE + Duration::from_millis(500);
        loop {
            let ended = lock(&self.threads).iter().all(|t| t.is_finished());
            if ended || Instant::now() >= end {
                return ended;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

fn hand_over(request: Box<Request>, old: &Desk, new: &Arc<Desk>) {
    let seat = request.seat.clone();
    // What the visitor's side sends from now on goes to the new one, after the request.
    let mut desk = lock(&seat.desk);
    old.leave();
    new.enter(request.id, old.forget(request.id));
    *desk = new.clone();
    let _ = new.events.send(Event::Request(request));
}

/// Look for engines that are stuck, for as long as there are engines.
fn watch(engines: &Weak<Engines>) {
    // For each desk: what it did last time, and for how many times.
    let mut seen: Vec<(Weak<Desk>, u64, u32)> = Vec::new();
    loop {
        std::thread::sleep(LOOK);
        let Some(engines) = engines.upgrade() else { return };
        let mut desks = lock(&engines.desks).clone();
        desks.extend(engines.background.clone());
        let mut now = Vec::new();
        for desk in desks {
            let count = desk.turn.count.load(Ordering::Relaxed);
            let before = seen.iter().find(|(d, ..)| d.as_ptr() == Arc::as_ptr(&desk));
            let same = before.filter(|(_, c, _)| *c == count && desk.busy.load(Ordering::Relaxed));
            let looks = same.map_or(0, |(.., looks)| looks + 1);
            let background = engines.background.as_ref().is_some_and(|b| Arc::ptr_eq(b, &desk));
            if looks < LOOKS || background {
                now.push((Arc::downgrade(&desk), count, looks));
                // A second one could do the same work at the same time.
                if background && looks == LOOKS {
                    let seconds = (LOOK * LOOKS).as_secs();
                    eprintln!("luajoon: the background work has run for {seconds} seconds without waiting for anything, and holds up its other tasks");
                }
                continue;
            }
            let about = lock(&desk.about).get(&desk.turn.request()).cloned();
            eprintln!(
                "luajoon: {} has run for {} seconds without waiting for anything, so a new Lua takes over the other requests",
                about.as_deref().unwrap_or("the program"),
                (LOOK * LOOKS).as_secs()
            );
            if let Err(problem) = engines.replace(&desk) {
                eprintln!("luajoon: {problem}");
            }
        }
        seen = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::Semaphore;

    /// A visitor can leave at the moment that a place becomes free for them.
    #[test]
    fn keeps_no_place_for_who_has_left() {
        let (desk, semaphore) = (Desk::new(), Arc::new(Semaphore::new(1)));
        let place = || semaphore.clone().try_acquire_owned().expect("the place is free");
        desk.wish(1);
        desk.grant(1, place());
        assert_eq!(semaphore.available_permits(), 0);
        desk.release(1);
        desk.wish(2);
        let granted = place();
        desk.release(2);
        desk.grant(2, granted);
        assert_eq!(semaphore.available_permits(), 1);
    }

    /// A Lua that was stuck and goes on still gets what it waited for.
    #[test]
    fn keeps_wishes_of_a_stuck_lua() {
        let (desk, semaphore) = (Desk::new(), Arc::new(Semaphore::new(2)));
        let place = || semaphore.clone().try_acquire_owned().expect("a place is free");
        desk.hold(1, place());
        desk.wish(2);
        desk.give_back();
        assert_eq!(semaphore.available_permits(), 2);
        desk.turn.next(0);
        desk.grant(2, place());
        assert_eq!(semaphore.available_permits(), 1);
    }
}
